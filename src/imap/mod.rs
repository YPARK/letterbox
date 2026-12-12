//! An account's mail on its IMAP server, over TLS in pure Rust: rustls,
//! with RustCrypto's algorithms and Mozilla's roots, as paperstack's HTTPS.
//! One connection, opened when first needed and again if it is lost.

mod parse;
pub(crate) mod wire;
pub(crate) use self::parse::*;
pub use self::wire::*;

use crate::config::{Account, Auth, Security};
use crate::index::labels;
use crate::index::record::Indexed;
use crate::mail::{self, Folder, Role, Summary};
use crate::oauth;
use crate::store::{Change, Filed, Flag, Kind, Page, Status, Store, unsupported};
use anyhow::{Context, bail};
use imap_proto::NameAttribute;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::sync::Arc;
use std::time::Duration;

/// What is fetched of each message listed: its flags and size, the
/// headers shown, and the start of its text to preview it by, with the
/// headers needed to decode that.
const LISTED: &str = "(UID FLAGS RFC822.SIZE BODY.PEEK[HEADER.FIELDS (FROM TO CC SUBJECT DATE \
                      MESSAGE-ID CONTENT-TYPE CONTENT-TRANSFER-ENCODING MIME-VERSION)] \
                      BODY.PEEK[TEXT]<0.2048>)";

/// How many times Sent is looked in for the copy a server files itself, and
/// how long apart, before letterbox keeps one of its own.
const SENT_LOOKS: u32 = 4;
/// How many sends in a row found no copy before the server is taken to file
/// none, and looked for once.
const SENT_MISSES: u32 = 3;
const SENT_LOOKED_AFTER: Duration = Duration::from_millis(500);

/// How many times to look in Sent, as the server has done so far: longer where
/// it has filed its own, once where it has been seen not to.
pub fn sent_looks(files_its_own: bool, misses: u32) -> u32 {
    match (files_its_own, misses >= SENT_MISSES) {
        (true, _) => SENT_LOOKS * 3,
        (false, true) => 1,
        (false, false) => SENT_LOOKS,
    }
}

pub struct Imap {
    account: Account,
    /// Whether the server has been seen to file what is sent, and how many
    /// sends in a row it has not.
    files_sent: bool,
    sent_misses: u32,
    session: Option<Session>,
    /// The folder selected, as it was then.
    selected: Option<Selected>,
    /// Whether this connection can `MOVE`. Asked once, and asked again
    /// after the connection is lost.
    can_move: Option<bool>,
    /// What this connection can do, once asked; CONDSTORE is asked for on
    /// it then, where it can be.
    caps: Option<Caps>,
    /// How the server keeps labels, once told.
    kind: Option<Kind>,
}

impl Imap {
    /// Add `raw` to the end of `folder`, with `flags`. The UID it took, if
    /// the server says.
    fn append_flagged(
        &mut self,
        folder: &str,
        raw: &[u8],
        flags: &[imap::types::Flag<'static>],
    ) -> anyhow::Result<Option<u32>> {
        self.run(|s, selected| {
            let mut cmd = s.append(folder, raw);
            for flag in flags {
                cmd.flag(flag.clone());
            }
            let appended = cmd.finish()?;
            if selected.as_ref().is_some_and(|sel| sel.folder == folder) {
                *selected = None;
            }
            Ok(appended.uids.and_then(|uids| match uids.first() {
                Some(imap_proto::UidSetMember::Uid(uid)) => Some(*uid),
                _ => None,
            }))
        })
    }

    pub fn new(account: Account) -> Self {
        Imap {
            account,
            files_sent: false,
            sent_misses: 0,
            session: None,
            selected: None,
            can_move: None,
            caps: None,
            kind: None,
        }
    }

    fn connect(&self) -> anyhow::Result<Session> {
        let a = &self.account;
        let tcp = dial(&a.host, a.port())?;
        let stream = match a.security {
            Security::Tls => tls(&a.host, tcp)?,
            Security::Starttls => {
                starttls(&tcp)?;
                tls(&a.host, tcp)?
            }
            Security::None => Stream::Plain(tcp),
        };
        let mut client = imap::Client::new(stream);
        if a.security != Security::Starttls {
            client
                .read_greeting()
                .with_context(|| format!("{} did not greet letterbox", a.host))?;
        }
        let signed = match a.auth {
            Auth::Password => client.login(a.user(), a.password()?),
            Auth::Microsoft => {
                let token = oauth::access(a)?;
                client.authenticate(
                    "XOAUTH2",
                    &oauth::XOAuth2 {
                        user: a.user().to_string(),
                        token,
                    },
                )
            }
        };
        signed
            .map_err(|(e, _)| e)
            .with_context(|| format!("cannot sign in to {} as {}", a.host, a.user()))
    }

    /// Run `f` in the session, opened first if it is not; once more, on a
    /// new connection, if the old one was lost.
    fn run<R>(
        &mut self,
        mut f: impl FnMut(&mut Session, &mut Option<Selected>) -> imap::Result<R>,
    ) -> anyhow::Result<R> {
        for attempt in 0..2 {
            if self.session.is_none() {
                self.session = Some(self.connect()?);
                self.selected = None;
                self.caps = None;
            }
            let session = self.session.as_mut().expect("opened above");
            let done = f(session, &mut self.selected);
            // Nothing asked for them: what the server says unasked is let go.
            let _ = session.take_all_unsolicited();
            match done {
                Ok(r) => return Ok(r),
                Err(imap::Error::Io(_) | imap::Error::ConnectionLost | imap::Error::Bye(_))
                    if attempt == 0 =>
                {
                    self.session = None;
                    self.can_move = None;
                }
                Err(e) => {
                    if matches!(e, imap::Error::Io(_) | imap::Error::ConnectionLost) {
                        self.session = None;
                        self.can_move = None;
                    }
                    return Err(e).with_context(|| self.account.host.clone());
                }
            }
        }
        unreachable!("the second attempt returns")
    }
}

impl Store for Imap {
    fn folders(&mut self) -> anyhow::Result<Vec<Folder>> {
        let exchange = parse::exchange(&self.account.host);
        let mut folders = self.run(|s, _| {
            let names = s.list(Some(""), Some("*"))?;
            Ok(names
                .iter()
                .map(|n| {
                    let attributes = n.attributes();
                    let has = |x: NameAttribute| attributes.contains(&x);
                    let mut folder = Folder::new(
                        n.name(),
                        n.delimiter(),
                        special(attributes),
                        !has(NameAttribute::NoSelect),
                    );
                    folder.all = has(NameAttribute::All);
                    folder.kept = kept(attributes)
                        || (exchange && parse::exchange_own(n.name(), n.delimiter()));
                    folder
                })
                .collect::<Vec<_>>())
        })?;
        // Gmail files what is sent under its own Sent Mail, as labels, and
        // nowhere else; a label taken for Sent would show none of it.
        if let Some(path) = &self.account.sent
            && !gmail(&self.account.host)
        {
            mail::choose(&mut folders, path, Role::Sent);
        }
        mail::arrange(&mut folders);
        Ok(folders)
    }

    fn counts(&mut self, folder: &str) -> anyhow::Result<(u32, u32)> {
        self.run(|s, _| {
            let m = s.status(folder, "(MESSAGES UNSEEN)")?;
            Ok((m.exists, m.unseen.unwrap_or(0)))
        })
    }

    fn page(&mut self, folder: &str, offset: usize, n: usize) -> anyhow::Result<Page> {
        self.run(|s, selected| {
            let total = select(s, selected, folder, offset == 0)?;
            let hi = (total as usize).saturating_sub(offset);
            if hi == 0 || n == 0 {
                return Ok(Page {
                    summaries: Vec::new(),
                    total,
                });
            }
            let lo = hi.saturating_sub(n - 1).max(1);
            let fetches = s.fetch(format!("{lo}:{hi}"), LISTED)?;
            let mut listed = summaries(&fetches);
            listed.sort_by_key(|l| std::cmp::Reverse(l.0));
            Ok(Page {
                summaries: listed.into_iter().map(|(_, s)| s).collect(),
                total,
            })
        })
    }

    fn raw(&mut self, folder: &str, uid: u32) -> anyhow::Result<Vec<u8>> {
        let raw = self.run(|s, selected| {
            select(s, selected, folder, false)?;
            let fetches = s.uid_fetch(uid.to_string(), "BODY.PEEK[]")?;
            Ok(fetches.iter().find_map(|f| f.body().map(<[u8]>::to_vec)))
        })?;
        raw.ok_or_else(|| anyhow::anyhow!("no message {uid} in {folder}"))
    }

    fn set(&mut self, folder: &str, uid: u32, flag: Flag, on: bool) -> anyhow::Result<()> {
        let sign = if on { '+' } else { '-' };
        self.run(|s, selected| {
            select(s, selected, folder, false)?;
            s.uid_store(
                uid.to_string(),
                format!("{sign}FLAGS.SILENT ({})", flag.imap()),
            )?;
            Ok(())
        })
    }

    fn search(&mut self, folder: &str, words: &str, n: usize) -> anyhow::Result<Vec<Summary>> {
        let query = astring(words);
        self.run(|s, selected| {
            select(s, selected, folder, false)?;
            let uids = match s.uid_search(format!("CHARSET UTF-8 TEXT {query}")) {
                Ok(u) => u,
                // Not every server takes a charset.
                Err(imap::Error::Bad(_) | imap::Error::No(_)) => {
                    s.uid_search(format!("TEXT {query}"))?
                }
                Err(e) => return Err(e),
            };
            let mut uids: Vec<u32> = uids.into_iter().collect();
            uids.sort_unstable_by(|a, b| b.cmp(a));
            uids.truncate(n);
            if uids.is_empty() {
                return Ok(Vec::new());
            }
            let set: Vec<String> = uids.iter().map(u32::to_string).collect();
            let fetches = s.uid_fetch(set.join(","), LISTED)?;
            let mut found: Vec<Summary> = summaries(&fetches).into_iter().map(|(_, s)| s).collect();
            found.sort_by_key(|s| std::cmp::Reverse(s.uid));
            Ok(found)
        })
    }

    fn relocate(
        &mut self,
        from: &str,
        uid: u32,
        to: &str,
        message_id: &str,
    ) -> anyhow::Result<u32> {
        // The new UID comes from the server's COPYUID when it sends one.
        // Otherwise it is found by Message-ID. Guessing the highest UID in
        // the destination would name some other message, and a later
        // expunge would remove that one.
        let known = self.can_move;
        let mut learned = None;
        let found = self.run(|s, selected| {
            select(s, selected, from, false)?;
            let id = if message_id.is_empty() {
                message_id_of(s, uid)?
            } else {
                Some(message_id.to_string())
            };
            let Some(id) = id.filter(|s| !s.is_empty()) else {
                return Ok(Found::NoId);
            };
            let movable = movable(s, known, &mut learned);
            let copied = transfer(s, &uid.to_string(), to, movable)?;
            // The source lost a message, so its cached count no longer holds.
            *selected = None;
            if let Some(uid) = copied {
                return Ok(Found::Uid(uid));
            }
            select(s, selected, to, true)?;
            let found = s.uid_search(format!("HEADER Message-ID {}", astring(&id)))?;
            Ok(match found.into_iter().max() {
                Some(uid) => Found::Uid(uid),
                None => Found::Lost,
            })
        });
        if self.session.is_some() && self.can_move.is_none() {
            self.can_move = learned;
        }
        match found? {
            Found::Uid(uid) => Ok(uid),
            Found::NoId => bail!("it has no Message-ID, so it was left where it is"),
            Found::Lost => {
                bail!("it was moved, but its new place could not be told, so it was not recorded")
            }
        }
    }

    fn move_every(&mut self, from: &str, to: &str) -> anyhow::Result<usize> {
        let known = self.can_move;
        let mut learned = None;
        let moved = self.run(|s, selected| {
            select(s, selected, from, false)?;
            // Every UID up to the highest there now, as one short range: one
            // that comes while this runs takes a higher UID, so it is left
            // where it came, never deleted unmoved.
            let uids = s.uid_search("ALL")?;
            if let Some(highest) = uids.iter().max() {
                let movable = movable(s, known, &mut learned);
                transfer(s, &format!("1:{highest}"), to, movable)?;
                *selected = None;
            }
            Ok(uids.len())
        });
        if self.session.is_some() && self.can_move.is_none() {
            self.can_move = learned;
        }
        moved
    }

    fn uid_of(&mut self, folder: &str, message_id: &str) -> anyhow::Result<Option<u32>> {
        let id = mail::brackets(message_id);
        self.run(|s, selected| {
            select(s, selected, folder, true)?;
            let found = s.uid_search(format!("HEADER Message-ID {}", astring(&id)))?;
            Ok(found.into_iter().max())
        })
    }

    fn append(&mut self, folder: &str, raw: &[u8], seen: bool) -> anyhow::Result<()> {
        let flags: &[imap::types::Flag] = if seen {
            &[imap::types::Flag::Seen]
        } else {
            &[]
        };
        self.append_flagged(folder, raw, flags).map(|_| ())
    }

    fn append_draft(&mut self, folder: &str, raw: &[u8]) -> anyhow::Result<Option<u32>> {
        use imap::types::Flag;
        let told = self.append_flagged(folder, raw, &[Flag::Seen, Flag::Draft])?;
        if told.is_some() {
            return Ok(told);
        }
        // As relocate finds what it moved: by Message-ID, as the highest UID
        // there might be some other message. It is kept by now, so not being
        // able to tell which it is is no failure, for it to be drafted again.
        let Some(id) = mail::field(raw, "Message-ID") else {
            return Ok(None);
        };
        Ok(self.uid_of(folder, &id).ok().flatten())
    }

    fn create(&mut self, path: &str) -> anyhow::Result<()> {
        self.run(|s, _| {
            s.create(path)?;
            Ok(())
        })
    }

    fn delete_folder(&mut self, path: &str) -> anyhow::Result<()> {
        let folders = self.folders()?;
        let Some(folder) = folders.iter().find(|f| f.path == path) else {
            bail!("no folder {path}");
        };
        if let Some(d) = folder.delimiter.as_deref().filter(|d| !d.is_empty()) {
            let under = format!("{path}{d}");
            if folders.iter().any(|f| f.path.starts_with(&under)) {
                bail!("{path} has a folder under it");
            }
        }
        // Counted as it is deleted: a folder deleted with mail in it takes
        // the mail with it, so never one that holds any.
        let (n, _) = self.counts(path)?;
        if n > 0 {
            bail!("{path} is not empty: {n} messages");
        }
        self.run(|s, selected| {
            // Never the folder selected: Exchange will not delete it. One
            // not known, as after a move from it, may be it.
            if selected.as_ref().is_none_or(|x| x.folder == path) {
                select(s, selected, "INBOX", true)?;
            }
            s.delete(path)?;
            Ok(())
        })
    }

    fn address(&self) -> &str {
        &self.account.email
    }

    fn trash(&self) -> Option<&str> {
        self.account.trash.as_deref()
    }

    fn send(&mut self, raw: &[u8]) -> anyhow::Result<String> {
        let sent = crate::smtp::submit(&self.account, raw)?;
        let (host, _) = self.account.submission();
        if keeps_its_own_copy(&self.account.host, &host) {
            return Ok("sent".to_string());
        }
        let folder = match self.sent_folder() {
            Ok(folder) => folder,
            Err(e) => return Ok(format!("sent, and not saved in Sent: {e:#}")),
        };
        if self.filed_by_server(&folder, &sent) {
            return Ok("sent".to_string());
        }
        if let Err(e) = self.append(&folder, &sent, true) {
            return Ok(format!("sent, and not saved in Sent: {e:#}"));
        }
        Ok("sent".to_string())
    }

    fn twin(&self) -> Option<Box<dyn Store>> {
        Some(Box::new(Imap::new(self.account.clone())))
    }

    fn ident(&self) -> String {
        format!("{}@{}", self.account.user(), self.account.host).to_lowercase()
    }

    fn kind(&mut self) -> anyhow::Result<Kind> {
        if let Some(kind) = self.kind {
            return Ok(kind);
        }
        if self.prepare()?.gmail {
            self.kind = Some(Kind::Gmail);
            return Ok(Kind::Gmail);
        }
        let folders = self.folders()?;
        let archive = mail::role_folder(&folders, Role::Archive).map(|f| f.path.clone());
        let keywords = self.run(|s, selected| {
            let mut all = true;
            for folder in std::iter::once("INBOX").chain(archive.as_deref()) {
                select(s, selected, folder, true)?;
                all &= selected.as_ref().is_some_and(|sel| sel.keywords);
            }
            Ok(all)
        })?;
        let kind = if keywords {
            Kind::Keywords
        } else {
            Kind::Folders
        };
        self.kind = Some(kind);
        Ok(kind)
    }

    fn status(&mut self, folder: &str) -> anyhow::Result<Status> {
        // Selected, not asked its STATUS, as RFC 3501 would not have a
        // folder about to be read asked: SELECT says the same, and the
        // fetches that follow find it selected.
        self.prepare()?;
        self.run(|s, selected| {
            let messages = select(s, selected, folder, true)?;
            let sel = selected.clone().unwrap_or_default();
            Ok(Status {
                messages,
                validity: sel.validity,
                next: sel.next,
                modseq: sel.modseq,
            })
        })
    }

    fn fetch_index(&mut self, folder: &str, uids: &[u32]) -> anyhow::Result<Vec<Indexed>> {
        if uids.is_empty() {
            return Ok(Vec::new());
        }
        let gmail = self.prepare()?.gmail;
        let command = format!("UID FETCH {} {}", uid_set(uids), indexed_items(gmail));
        self.run(|s, selected| {
            select(s, selected, folder, false)?;
            let (buf, _) = s.run(&command)?;
            Ok(fetched(&buf).into_iter().filter_map(indexed).collect())
        })
    }

    fn changed(
        &mut self,
        folder: &str,
        since: Option<u64>,
        uids: &[u32],
    ) -> anyhow::Result<Vec<Change>> {
        let caps = self.prepare()?;
        let labels = if caps.gmail { " X-GM-LABELS" } else { "" };
        let command = match since {
            Some(m) if caps.condstore => {
                format!("UID FETCH 1:* (UID FLAGS{labels}) (CHANGEDSINCE {m})")
            }
            _ if uids.is_empty() => return Ok(Vec::new()),
            _ => format!("UID FETCH {} (UID FLAGS{labels})", uid_set(uids)),
        };
        self.run(|s, selected| {
            select(s, selected, folder, false)?;
            let (buf, _) = s.run(&command)?;
            Ok(fetched(&buf)
                .into_iter()
                .filter_map(|f| {
                    let i = indexed(f)?;
                    Some(Change {
                        uid: i.uid,
                        flags: i.flags,
                        labels: i.labels,
                        modseq: i.modseq,
                    })
                })
                .collect())
        })
    }

    fn uids(&mut self, folder: &str) -> anyhow::Result<Vec<u32>> {
        self.run(|s, selected| {
            select(s, selected, folder, true)?;
            let mut uids: Vec<u32> = s.uid_search("ALL")?.into_iter().collect();
            uids.sort_unstable();
            Ok(uids)
        })
    }

    fn label(&mut self, folder: &str, uid: u32, label: &str, on: bool) -> anyhow::Result<()> {
        let sign = if on { '+' } else { '-' };
        let change = match self.kind()? {
            Kind::Gmail => {
                let (folder, uid) = match on {
                    true => (folder.to_string(), uid),
                    false => self.where_to_take_off(folder, uid, label)?,
                };
                let change = format!("{sign}X-GM-LABELS.SILENT ({})", astring(label));
                return self.store_flags(&folder, uid, &change);
            }
            Kind::Keywords => format!("{sign}FLAGS.SILENT ({})", labels::keyword(label)),
            Kind::Folders => return Err(unsupported("keep a label on a message")),
        };
        self.store_flags(folder, uid, &change)
    }

    fn file(
        &mut self,
        folder: &str,
        uid: u32,
        label: &str,
        message_id: &str,
    ) -> anyhow::Result<Filed> {
        let kind = self.kind()?;
        if kind == Kind::Gmail {
            return self.gmail_file(folder, uid, label, None);
        }
        let folders = self.folders()?;
        let role = folders
            .iter()
            .find(|f| f.path == folder)
            .map_or(Role::Other, |f| f.role);
        if kind == Kind::Keywords {
            self.label(folder, uid, label, true)?;
            // A label that is a folder there is: filed into it, from the
            // Inbox or Archive, as a server of folders alone files; Archive
            // would leave the folder asked for empty.
            if matches!(role, Role::Inbox | Role::Archive)
                && let Some(f) = labels::folder_named_by(&folders, label)
                && f.path != folder
            {
                let to = f.path.clone();
                let new = self.relocate(folder, uid, &to, message_id)?;
                return Ok(Filed {
                    moved: Some((to, new)),
                    on_server: true,
                });
            }
            if role != Role::Inbox {
                return Ok(Filed {
                    moved: None,
                    on_server: true,
                });
            }
            let archive = match mail::role_folder(&folders, Role::Archive) {
                Some(f) => f.path.clone(),
                None => {
                    self.create("Archive")?;
                    "Archive".to_string()
                }
            };
            let new = self.relocate(folder, uid, &archive, message_id)?;
            return Ok(Filed {
                moved: Some((archive, new)),
                on_server: true,
            });
        }
        // Folders alone: the first label is the folder it is moved to, from
        // the Inbox or Archive; any other, letterbox keeps.
        if !matches!(role, Role::Inbox | Role::Archive) {
            return Ok(Filed {
                moved: None,
                on_server: false,
            });
        }
        let to = match labels::folder_named_by(&folders, label) {
            Some(f) => f.path.clone(),
            None => {
                let name = labels::folder_name(label.trim());
                self.create(&name)?;
                name
            }
        };
        let new = self.relocate(folder, uid, &to, message_id)?;
        Ok(Filed {
            moved: Some((to, new)),
            on_server: true,
        })
    }

    fn file_from(
        &mut self,
        folder: &str,
        uid: u32,
        label: &str,
        message_id: &str,
        listed: &str,
    ) -> anyhow::Result<Filed> {
        if self.kind()? != Kind::Gmail || listed == label {
            return self.file(folder, uid, label, message_id);
        }
        // A label's folder on Gmail is its name: Gmail's own, under
        // [Gmail], and the Inbox, Sent and the like are not.
        let a_label = self.folders()?.iter().any(|f| {
            f.path == listed
                && f.selectable
                && !f.all
                && matches!(f.role, Role::Other | Role::Archive)
                && !f.path.starts_with('[')
        });
        self.gmail_file(folder, uid, label, a_label.then_some(listed))
    }

    fn archive(&mut self, folder: &str, uid: u32, message_id: &str) -> anyhow::Result<()> {
        if self.kind()? == Kind::Gmail {
            // On Gmail, out of the Inbox is without its label: All Mail
            // has it still.
            let (folder, uid) = self.where_to_take_off(folder, uid, "\\Inbox")?;
            return self.store_flags(&folder, uid, "-X-GM-LABELS.SILENT (\\Inbox)");
        }
        crate::store::to_archive(self, folder, uid, message_id)
    }

    fn rename_label(&mut self, old: &str, new: &str) -> anyhow::Result<()> {
        let kind = self.kind()?;
        let folders = self.folders()?;
        let mut done = false;
        // The folder the label is, renamed where it is, under its parent.
        if let Some(f) = labels::folder_for(&folders, old) {
            let parent = f
                .delimiter
                .as_deref()
                .filter(|d| !d.is_empty())
                .and_then(|d| Some((f.path.rfind(d)?, d)));
            let to = match parent {
                Some((at, d)) => format!("{}{d}{}", &f.path[..at], labels::folder_name(new)),
                None => labels::folder_name(new),
            };
            let from = f.path.clone();
            self.run(|s, selected| {
                *selected = None;
                s.rename(&from, &to)
            })?;
            done = true;
        }
        if kind == Kind::Keywords {
            let (from, to) = (labels::keyword(old), labels::keyword(new));
            let mapped: Vec<String> = folders
                .iter()
                .filter(|f| f.selectable && !matches!(f.role, Role::Junk | Role::Trash))
                .map(|f| f.path.clone())
                .collect();
            for folder in mapped {
                let uids = self.run(|s, selected| {
                    select(s, selected, &folder, false)?;
                    Ok(s.uid_search(format!("KEYWORD {from}"))?
                        .into_iter()
                        .collect::<Vec<u32>>())
                })?;
                if uids.is_empty() {
                    continue;
                }
                let set = uid_set(&uids);
                self.run(|s, selected| {
                    select(s, selected, &folder, false)?;
                    s.uid_store(&set, format!("+FLAGS.SILENT ({to})"))?;
                    s.uid_store(&set, format!("-FLAGS.SILENT ({from})"))?;
                    Ok(())
                })?;
                done = true;
            }
        }
        if !done {
            bail!("the server has no label {old}");
        }
        Ok(())
    }
}

impl Imap {
    /// File the message `uid` of `folder` on Gmail: given `label` first,
    /// so that its folder may be where the others are taken off; then
    /// without the label `from`, if it is moved from one, while it is where
    /// it was; then without the Inbox's.
    fn gmail_file(
        &mut self,
        folder: &str,
        uid: u32,
        label: &str,
        from: Option<&str>,
    ) -> anyhow::Result<Filed> {
        let change = format!("+X-GM-LABELS.SILENT ({})", astring(label));
        self.store_flags(folder, uid, &change)?;
        if let Some(from) = from {
            let (at, n) = self.where_to_take_off(folder, uid, from)?;
            self.store_flags(&at, n, &format!("-X-GM-LABELS.SILENT ({})", astring(from)))?;
        }
        // Filed from the folder of the label taken off, it was not in the
        // Inbox, or it would have been filed from there.
        if from != Some(folder) {
            let (at, n) = self.where_to_take_off(folder, uid, "\\Inbox")?;
            self.store_flags(&at, n, "-X-GM-LABELS.SILENT (\\Inbox)")?;
        }
        Ok(Filed {
            moved: None,
            on_server: true,
        })
    }

    /// Where to take `label` off the message `uid` of `folder`, on Gmail:
    /// where it is, unless `label` is the folder's own, the Inbox's from the
    /// Inbox, which Gmail does not take off, though it says OK. Then where
    /// else it is, found by its Gmail ID: in All Mail, else in the folder of
    /// one of its other labels.
    fn where_to_take_off(
        &mut self,
        folder: &str,
        uid: u32,
        label: &str,
    ) -> anyhow::Result<(String, u32)> {
        let folders = self.folders()?;
        let inbox = folders
            .iter()
            .any(|f| f.path == folder && f.role == Role::Inbox);
        let own = if inbox {
            label == "\\Inbox"
        } else {
            label == folder
        };
        if !own {
            return Ok((folder.to_string(), uid));
        }
        let found = self.run(|s, selected| {
            select(s, selected, folder, false)?;
            let (buf, _) = s.run(format!("UID FETCH {uid} (UID X-GM-MSGID X-GM-LABELS)"))?;
            let Some(it) = fetched(&buf)
                .into_iter()
                .filter_map(indexed)
                .find(|i| i.uid == uid)
            else {
                return Ok(None);
            };
            let Some(id) = it.gmail else {
                return Ok(None);
            };
            let all = folders.iter().filter(|f| f.all);
            let labelled = folders
                .iter()
                .filter(|f| !f.all && it.labels.contains(&f.path));
            for f in all.chain(labelled) {
                if f.path == folder || !f.selectable {
                    continue;
                }
                select(s, selected, &f.path, false)?;
                if let Some(at) = s.uid_search(format!("X-GM-MSGID {id}"))?.into_iter().next() {
                    return Ok(Some((f.path.clone(), at)));
                }
            }
            Ok(None)
        })?;
        found.ok_or_else(|| {
            anyhow::anyhow!(
                "Gmail does not take {label} off in {folder}, and it is in no other folder \
                 shown: show All Mail in IMAP, in Gmail's settings, under Labels"
            )
        })
    }

    /// Change the flags or labels of the message `uid` of `folder`, as
    /// `change` says: `+FLAGS.SILENT (Grant)`, say.
    fn store_flags(&mut self, folder: &str, uid: u32, change: &str) -> anyhow::Result<()> {
        self.run(|s, selected| {
            select(s, selected, folder, false)?;
            s.uid_store(uid.to_string(), change)?;
            Ok(())
        })
    }

    /// What the connection can do, asked once a connection; CONDSTORE is
    /// asked for where the server has it, so that SELECT says a folder's
    /// mod-sequence.
    fn prepare(&mut self) -> anyhow::Result<Caps> {
        if let Some(caps) = self.caps
            && self.session.is_some()
        {
            return Ok(caps);
        }
        let caps = self.run(|s, selected| {
            let c = s.capabilities()?;
            let caps = Caps {
                gmail: c.has_str("X-GM-EXT-1"),
                condstore: c.has_str("CONDSTORE"),
            };
            if caps.condstore && c.has_str("ENABLE") {
                // Without it, CHANGEDSINCE still asks for it, as RFC 7162
                // has it; SELECT then says no mod-sequence.
                let _ = s.run_command_and_check_ok("ENABLE CONDSTORE");
                *selected = None;
            }
            Ok(caps)
        })?;
        self.caps = Some(caps);
        Ok(caps)
    }

    /// Whether the server has filed `sent` in `folder` itself, as Exchange
    /// does, a moment after taking it. Not being able to tell is no: a copy
    /// kept twice is better than none.
    fn filed_by_server(&mut self, folder: &str, sent: &[u8]) -> bool {
        let Some(id) = mail::field(sent, "Message-ID") else {
            return false;
        };
        for look in 0..sent_looks(self.files_sent, self.sent_misses) {
            if look > 0 {
                std::thread::sleep(SENT_LOOKED_AFTER);
            }
            match self.holds(folder, &id) {
                Ok(true) => {
                    self.files_sent = true;
                    self.sent_misses = 0;
                    return true;
                }
                Ok(false) => {}
                Err(_) => return false,
            }
        }
        self.sent_misses += 1;
        false
    }

    /// The Sent folder: the one the account names, else the server's, of
    /// several the one that holds the most, as another client keeps there
    /// what it sends; made only if the server has none.
    fn sent_folder(&mut self) -> anyhow::Result<String> {
        let folders = self.folders()?;
        if let Some(path) = self.account.sent.as_deref()
            && folders.iter().any(|f| f.path == path && f.selectable)
        {
            return Ok(path.to_string());
        }
        let sents = mail::role_folders(&folders, Role::Sent);
        if sents.len() > 1 {
            let mut most: Option<(u32, &str)> = None;
            for f in &sents {
                // One that cannot be counted is passed over, not chosen.
                let Ok((n, _)) = self.counts(&f.path) else {
                    continue;
                };
                if most.is_none_or(|(m, _)| n > m) {
                    most = Some((n, &f.path));
                }
            }
            if let Some((_, path)) = most {
                return Ok(path.to_string());
            }
        }
        if let Some(folder) = sents.first() {
            return Ok(folder.path.clone());
        }
        let mut made = Err(anyhow::anyhow!("nowhere to make Sent"));
        // The one the account names, made as named, before any guessed.
        let named = self
            .account
            .sent
            .clone()
            .filter(|_| !gmail(&self.account.host));
        for path in named.into_iter().chain(new_sent_paths(&folders)) {
            made = self.create(&path).map(|()| path);
            if made.is_ok() {
                break;
            }
        }
        made
    }
}

/// Whether the server of `imap` files a copy of what goes through `smtp`, so
/// none is added: Gmail's, of what its own submission server takes. Through
/// another, or to another's folders, no one has filed it.
pub fn keeps_its_own_copy(imap: &str, smtp: &str) -> bool {
    gmail(imap) && crate::smtp::files_sent(smtp)
}

/// Where a Sent folder may be made on a server with none, the likeliest first:
/// at the top, or under the Inbox, as some servers keep all there and refuse it
/// anywhere else.
pub fn new_sent_paths(folders: &[Folder]) -> Vec<String> {
    let top = "Sent".to_string();
    let Some((inbox, d)) = folders
        .iter()
        .find(|f| f.role == Role::Inbox)
        .and_then(|i| Some((i, i.delimiter.as_deref().filter(|d| !d.is_empty())?)))
    else {
        return vec![top];
    };
    let under = format!("{}{d}Sent", inbox.path);
    let others: Vec<_> = folders.iter().filter(|f| f.role != Role::Inbox).collect();
    if !others.is_empty() && others.iter().all(|f| f.is_within(&inbox.path)) {
        vec![under, top]
    } else {
        vec![top, under]
    }
}

impl Drop for Imap {
    fn drop(&mut self) {
        if let Some(mut s) = self.session.take() {
            let _ = s.logout();
        }
    }
}
