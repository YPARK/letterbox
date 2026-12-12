//! What a server can do, as it says, and what it fetches read into the
//! index: UID sets, Gmail's IDs and labels, the UIDs a move gives.
use super::*;

/// What a connection can do, as far as the map asks.
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Caps {
    /// Gmail's labels and IDs: `X-GM-EXT-1`.
    pub(super) gmail: bool,
    /// Mod-sequences: CONDSTORE, asked for on the connection.
    pub(super) condstore: bool,
}

/// What the index fetches of each message: what is listed, and its
/// `List-Id`; on Gmail, its IDs and labels too.
pub(crate) fn indexed_items(gmail: bool) -> String {
    let gmail = if gmail {
        " X-GM-MSGID X-GM-THRID X-GM-LABELS"
    } else {
        ""
    };
    format!(
        "(UID FLAGS RFC822.SIZE BODY.PEEK[HEADER.FIELDS (FROM TO CC SUBJECT DATE MESSAGE-ID \
         IN-REPLY-TO REFERENCES LIST-ID LIST-UNSUBSCRIBE PRECEDENCE CONTENT-TYPE \
         CONTENT-TRANSFER-ENCODING \
         MIME-VERSION)] \
         BODY.PEEK[TEXT]<0.2048>{gmail})"
    )
}

/// `uids` as an IMAP set, runs of them as ranges: `1:4,7,9:12`.
pub(crate) fn uid_set(uids: &[u32]) -> String {
    let mut sorted = uids.to_vec();
    sorted.sort_unstable();
    sorted.dedup();
    let mut parts: Vec<String> = Vec::new();
    let mut i = 0;
    while i < sorted.len() {
        let start = sorted[i];
        let mut end = start;
        while i + 1 < sorted.len() && sorted[i + 1] == end + 1 {
            i += 1;
            end = sorted[i];
        }
        parts.push(if start == end {
            start.to_string()
        } else {
            format!("{start}:{end}")
        });
        i += 1;
    }
    parts.join(",")
}

/// Each `FETCH` in a server's answer, with what it holds: read here, not
/// by the imap crate, which keeps Gmail's IDs to itself.
pub(super) fn fetched(buf: &[u8]) -> Vec<Vec<imap_proto::AttributeValue<'_>>> {
    let mut out = Vec::new();
    let mut rest = buf;
    while !rest.is_empty() {
        match imap_proto::parser::parse_response(rest) {
            Ok((left, imap_proto::Response::Fetch(_, attributes))) => {
                out.push(attributes);
                rest = left;
            }
            Ok((left, _)) => rest = left,
            Err(_) => break,
        }
    }
    out
}

/// A message as the index takes it, from what was fetched of it.
pub(super) fn indexed(attributes: Vec<imap_proto::AttributeValue<'_>>) -> Option<Indexed> {
    use imap_proto::{AttributeValue as A, MessageSection, SectionPath};
    let mut i = Indexed::default();
    let (mut uid, mut header, mut text) = (None, Vec::new(), Vec::new());
    for a in attributes {
        match a {
            A::Uid(u) => uid = Some(u),
            A::Flags(names) => {
                let (flags, keywords) = flags_named(names.iter().map(|n| n.as_ref()));
                i.flags = flags;
                i.labels.extend(keywords);
            }
            A::Rfc822Size(n) => i.size = n,
            A::GmailLabels(labels) => i.labels.extend(labels.iter().map(|l| l.to_string())),
            A::GmailMsgId(id) => i.gmail = Some(id),
            A::GmailThrId(id) => i.thread = Some(id),
            A::ModSeq(m) => i.modseq = Some(m),
            A::BodySection {
                section: Some(SectionPath::Full(MessageSection::Header)),
                data: Some(d),
                ..
            } => header = d.to_vec(),
            A::BodySection {
                section: Some(SectionPath::Full(MessageSection::Text)),
                data: Some(d),
                ..
            } => text = d.to_vec(),
            _ => {}
        }
    }
    i.uid = uid?;
    header.extend(text);
    i.raw = header;
    Some(i)
}

/// Whether `host` is Exchange Online's, Microsoft 365's or Outlook.com's.
pub(super) fn exchange(host: &str) -> bool {
    let host = host.to_ascii_lowercase();
    host == "outlook.office365.com"
        || host == "imap-mail.outlook.com"
        || host.ends_with(".outlook.com")
}

/// The folders Exchange makes of itself, at the top, for Outlook's calendar,
/// contacts, notes and the like: never mail filed by the user, and never
/// removed, as Exchange refuses (DELETE failed). Each is listed over IMAP,
/// unmarked.
pub(super) const EXCHANGE_OWN: &[&str] = &[
    "Calendar",
    "Contacts",
    "Conversation History",
    "Journal",
    "Notes",
    "Outbox",
    "RSS Feeds",
    "RSS Subscriptions",
    "Sync Issues",
    "Tasks",
];

/// Whether the folder at `path` is one Exchange makes of itself, or under one.
pub(super) fn exchange_own(path: &str, delimiter: Option<&str>) -> bool {
    let top = match delimiter.filter(|d| !d.is_empty()) {
        Some(d) => path.split(d).next().unwrap_or(path),
        None => path,
    };
    EXCHANGE_OWN.iter().any(|own| own.eq_ignore_ascii_case(top))
}

pub(super) fn gmail(host: &str) -> bool {
    matches!(
        host.to_ascii_lowercase().as_str(),
        "imap.gmail.com" | "imap.googlemail.com"
    )
}

/// Where a moved message was found again, or why it was not.
pub(super) enum Found {
    Uid(u32),
    /// It has no `Message-ID`, and was left unmoved.
    NoId,
    /// It was moved, and the search did not find it.
    Lost,
}

/// The one UID `COPYUID` names as the copy, when the response has one.
pub(super) fn copied_uid(response: &[u8]) -> Option<u32> {
    let text = String::from_utf8_lossy(response);
    let rest = text.split("[COPYUID ").nth(1)?;
    let inside = rest.split(']').next()?;
    let mut parts = inside.split_whitespace();
    parts.next()?;
    parts.next()?;
    let dest = parts.next()?;
    if parts.next().is_some() {
        return None;
    }
    if let Ok(uid) = dest.parse() {
        return Some(uid);
    }
    let (start, end) = dest.split_once(':')?;
    let start: u32 = start.parse().ok()?;
    let end: u32 = end.parse().ok()?;
    (start == end).then_some(start)
}

/// Whether the server takes MOVE: as `known`, else asked once, and what it
/// said kept in `learned`; a server that cannot say is taken not to.
pub(super) fn movable(s: &mut Session, known: Option<bool>, learned: &mut Option<bool>) -> bool {
    if let Some(m) = known.or(*learned) {
        return m;
    }
    match s.capabilities() {
        Ok(caps) => {
            let m = caps.has_str("MOVE");
            *learned = Some(m);
            m
        }
        Err(_) => false,
    }
}

/// Move the messages `set` of the selected folder to `to`: in one step with
/// MOVE, else copied and then deleted, which a server that stops halfway can
/// leave in both. The new UID of the first, where the server says it.
pub(super) fn transfer(
    s: &mut Session,
    set: &str,
    to: &str,
    movable: bool,
) -> imap::Result<Option<u32>> {
    let command = if movable { "MOVE" } else { "COPY" };
    let (buf, _) = s.run(format!("UID {command} {set} {}", astring(to)))?;
    if !movable {
        s.uid_store(set, "+FLAGS.SILENT (\\Deleted)")?;
        s.uid_expunge(set)?;
    }
    Ok(copied_uid(&buf))
}

/// The message's `Message-ID`, from its header only. The search for a
/// moved message uses it when the server did not send `COPYUID`.
pub(super) fn message_id_of(s: &mut Session, uid: u32) -> imap::Result<Option<String>> {
    let fetches = s.uid_fetch(uid.to_string(), "BODY.PEEK[HEADER]")?;
    let raw = fetches.iter().find_map(|f| f.header()).unwrap_or_default();
    Ok(mail::field(raw, "Message-ID"))
}

#[cfg(test)]
mod exchange_tests {
    use super::{exchange, exchange_own};

    #[test]
    fn exchange_s_own_folders_are_known_and_mail_s_are_not() {
        assert!(exchange("outlook.office365.com"));
        assert!(!exchange("email.stat.ubc.ca"));
        for own in [
            "Journal",
            "Calendar",
            "Calendar/Birthdays",
            "notes",
            "Conversation History",
        ] {
            assert!(exchange_own(own, Some("/")), "{own}");
        }
        for mail in [
            "Office",
            "Journals",
            "Projects/Journal",
            "Inbox",
            "Sent Items",
        ] {
            assert!(!exchange_own(mail, Some("/")), "{mail}");
        }
    }
}
