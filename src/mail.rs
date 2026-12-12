//! Mail as letterbox shows it: folders, in a mail app's order; each
//! message's summary, as listed; and a message read whole. Messages are
//! parsed from their RFC 5322 bytes, whatever store they came from.

use mail_parser::decoders::html::html_to_text;
use mail_parser::{Address, MessageParser, MimeHeaders, PartType};
use serde::{Deserialize, Serialize};

const PREVIEW_CHARS: usize = 240;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Role {
    Inbox,
    Drafts,
    Sent,
    Archive,
    Junk,
    Trash,
    Other,
}

impl Role {
    /// The role a folder plays: by its special-use attribute, as RFC 6154
    /// has servers mark them, else by the names servers give them.
    pub fn of(path: &str, parts: &[String], special: Option<Role>) -> Role {
        if path.eq_ignore_ascii_case("INBOX") {
            return Role::Inbox;
        }
        if let Some(r) = special {
            return r;
        }
        // Joined up, as sent-mail, only where such folders are kept: further
        // down, deleted_items is more likely the user's own.
        let near_top =
            parts.len() == 1 || (parts.len() == 2 && parts[0].eq_ignore_ascii_case("INBOX"));
        let lower = parts.last().map(|n| n.to_lowercase()).unwrap_or_default();
        let read = if near_top {
            lower.replace(['-', '_'], " ")
        } else {
            lower
        };
        match read.as_str() {
            "drafts" | "draft" => Role::Drafts,
            "sent" | "sent items" | "sent messages" | "sent mail" | "sentmail" => Role::Sent,
            "archive" | "archives" => Role::Archive,
            "junk" | "junk email" | "junk e-mail" | "junk e mail" | "spam" | "bulk mail" => {
                Role::Junk
            }
            "trash" | "deleted items" | "deleted messages" | "bin" => Role::Trash,
            _ => Role::Other,
        }
    }

    /// Its name, as the folders of it of every account are named together.
    pub fn name(self) -> &'static str {
        match self {
            Role::Inbox => "Inbox",
            Role::Drafts => "Drafts",
            Role::Sent => "Sent",
            Role::Archive => "Archive",
            Role::Junk => "Junk",
            Role::Trash => "Trash",
            Role::Other => "Other",
        }
    }

    pub fn icon(self) -> &'static str {
        match self {
            Role::Inbox => "✉",
            Role::Drafts => "✎",
            Role::Sent => "➤",
            Role::Archive => "▤",
            Role::Junk => "⊘",
            Role::Trash => "✕",
            Role::Other => "▸",
        }
    }
}

/// The folder of `role`, of those `folders`, to list.
pub fn role_folder(folders: &[Folder], role: Role) -> Option<&Folder> {
    // Those the server marks first; then the nearest the top; then the first.
    folders
        .iter()
        .filter(|f| f.selectable && f.role == role)
        .min_by_key(|f| role_rank(f))
}

/// The folders of `folders` with the role `role` that `role_folder` would
/// choose between, none better than another: more than one where a server
/// marks two alike, as Dovecot's Sent and Sent Messages.
pub fn role_folders(folders: &[Folder], role: Role) -> Vec<&Folder> {
    let Some(best) = role_folder(folders, role).map(role_rank) else {
        return Vec::new();
    };
    folders
        .iter()
        .filter(|f| f.selectable && f.role == role && role_rank(f) == best)
        .collect()
}

fn role_rank(f: &Folder) -> (bool, usize) {
    (!f.marked, parts(&f.path, f.delimiter.as_deref()).len())
}

/// The folder mail is moved to as thrown away, of those `folders`: the one
/// `chosen` for the account, when it is still there, else the one the
/// server marks as Trash.
pub fn trash_folder(folders: &[Folder], chosen: Option<&str>) -> Option<String> {
    if let Some(path) = chosen
        && folders.iter().any(|f| f.path == path && f.selectable)
    {
        return Some(path.to_string());
    }
    role_folder(folders, Role::Trash).map(|f| f.path.clone())
}

/// Make the folder at `path`, of those `folders`, the one taken for `role`:
/// given it, at the top with the others that have one, and marked before
/// any other the server gave it, so whatever asks for that role finds this
/// one. Nothing, if it is not there to open, or is already taken for
/// another role, as the Inbox is.
pub fn choose(folders: &mut [Folder], path: &str, role: Role) {
    if !folders
        .iter()
        .any(|f| f.path == path && f.selectable && (f.role == Role::Other || f.role == role))
    {
        return;
    }
    for f in folders.iter_mut() {
        if f.path == path {
            f.role = role;
            f.marked = true;
            f.depth = 0;
        } else if f.role == role {
            f.marked = false;
        }
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct Folder {
    /// Its name on the server, as commands give it.
    pub path: String,
    /// Its own name, decoded, without its parents'.
    pub name: String,
    #[serde(skip)]
    pub delimiter: Option<String>,
    /// How far under another folder it is shown.
    pub depth: usize,
    pub role: Role,
    /// Whether the server says so of its role, not only its name.
    #[serde(skip)]
    pub marked: bool,
    pub selectable: bool,
    /// Whether it holds every message of the account, as Gmail's All Mail.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub all: bool,
    /// Whether the server keeps it of itself, as Gmail's Starred and
    /// Important: mail in it is marked so, not filed there.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub kept: bool,
    pub total: Option<u32>,
    pub unseen: Option<u32>,
}

impl Folder {
    /// Whether it is within the folder at `path`, under it as deep as it
    /// goes, by its path and its server's delimiter, `/` where none is said.
    pub fn is_within(&self, path: &str) -> bool {
        let delimiter = self.delimiter.as_deref().filter(|d| !d.is_empty());
        self.path
            .strip_prefix(path)
            .is_some_and(|rest| rest.starts_with(delimiter.unwrap_or("/")))
    }

    /// The path of the folder it is in, as its server writes it; empty at
    /// the top.
    pub fn parent(&self) -> &str {
        let delimiter = self.delimiter.as_deref().filter(|d| !d.is_empty());
        self.path
            .rsplit_once(delimiter.unwrap_or("/"))
            .map_or("", |(p, _)| p)
    }

    /// Whether mail is filed in it as the user files: one that holds mail,
    /// kept for no role, and not every message of the account.
    pub fn is_filed(&self) -> bool {
        self.selectable && self.role == Role::Other && !self.all && !self.kept
    }

    pub fn new(
        path: &str,
        delimiter: Option<&str>,
        special: Option<Role>,
        selectable: bool,
    ) -> Self {
        let parts = parts(path, delimiter);
        let leaf = parts.last().cloned().unwrap_or_default();
        let role = Role::of(path, &parts, special);
        Folder {
            path: path.to_string(),
            name: if role == Role::Inbox {
                "Inbox".to_string()
            } else {
                leaf
            },
            delimiter: delimiter.map(str::to_string),
            marked: special.is_some(),
            // Folders with a role are shown at the top, wherever they are.
            depth: if role == Role::Other {
                parts.len().saturating_sub(1)
            } else {
                0
            },
            role,
            selectable,
            all: false,
            kept: false,
            total: None,
            unseen: None,
        }
    }
}

/// A folder's path, decoded, as the names it is under and its own; with
/// nothing a terminal would take as a command, as a server could send.
fn parts(path: &str, delimiter: Option<&str>) -> Vec<String> {
    let decoded = utf7_imap(path);
    match delimiter {
        Some(d) if !d.is_empty() => decoded.split(d).map(controls).collect(),
        _ => vec![controls(&decoded)],
    }
}

/// Put `folders` in a mail app's order: Inbox, Drafts, Sent, Archive, Junk
/// and Trash first, then the rest by name, each under its parent.
pub fn arrange(folders: &mut [Folder]) {
    let roles: std::collections::HashMap<String, Role> =
        folders.iter().map(|f| (f.path.clone(), f.role)).collect();
    let key = |f: &Folder| -> Vec<(Role, String)> {
        if f.role != Role::Other {
            return vec![(f.role, f.path.to_lowercase())];
        }
        let raw: Vec<&str> = match f.delimiter.as_deref() {
            Some(d) if !d.is_empty() => f.path.split(d).collect(),
            _ => vec![f.path.as_str()],
        };
        let names = parts(&f.path, f.delimiter.as_deref());
        (0..raw.len())
            .map(|i| {
                let prefix = raw[..=i].join(f.delimiter.as_deref().unwrap_or(""));
                let role = roles.get(&prefix).copied().unwrap_or(Role::Other);
                // A folder under Inbox stays under it; under Sent, say, it
                // is with the rest, its parent having moved up.
                let role = if role == Role::Inbox {
                    role
                } else {
                    Role::Other
                };
                (
                    role,
                    names.get(i).cloned().unwrap_or_default().to_lowercase(),
                )
            })
            .collect()
    };
    folders.sort_by_cached_key(key);
}

/// A name in IMAP's modified UTF-7 (RFC 3501, 5.1.3), as `Entw&APw-rfe`
/// for `Entwürfe`, decoded; what is not valid is kept as it is.
pub fn utf7_imap(name: &str) -> String {
    let mut out = String::new();
    let mut rest = name;
    while let Some(at) = rest.find('&') {
        out.push_str(&rest[..at]);
        let after = &rest[at + 1..];
        let Some(end) = after.find('-') else {
            out.push_str(&rest[at..]);
            return out;
        };
        let encoded = &after[..end];
        if encoded.is_empty() {
            out.push('&');
        } else {
            match decode_utf16_base64(encoded) {
                Some(s) => out.push_str(&s),
                None => out.push_str(&rest[at..at + 2 + end]),
            }
        }
        rest = &after[end + 1..];
    }
    out.push_str(rest);
    out
}

fn decode_utf16_base64(s: &str) -> Option<String> {
    let mut bits: u32 = 0;
    let mut n = 0;
    let mut bytes = Vec::new();
    for c in s.chars() {
        let v = match c {
            'A'..='Z' => c as u32 - 'A' as u32,
            'a'..='z' => c as u32 - 'a' as u32 + 26,
            '0'..='9' => c as u32 - '0' as u32 + 52,
            '+' => 62,
            ',' => 63,
            _ => return None,
        };
        bits = (bits << 6) | v;
        n += 6;
        if n >= 8 {
            n -= 8;
            bytes.push((bits >> n) as u8);
            bits &= (1 << n) - 1;
        }
    }
    let units: Vec<u16> = bytes
        .as_chunks::<2>()
        .0
        .iter()
        .map(|p| u16::from_be_bytes([p[0], p[1]]))
        .collect();
    String::from_utf16(&units).ok()
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Flags {
    pub seen: bool,
    pub flagged: bool,
    pub answered: bool,
}

/// A message as it is listed.
#[derive(Clone, Debug, Default, Serialize)]
pub struct Summary {
    pub uid: u32,
    /// The sender's name, else their address.
    pub from: String,
    pub address: String,
    pub to: String,
    pub subject: String,
    /// Seconds since 1970, as the message is dated.
    pub date: Option<i64>,
    #[serde(flatten)]
    pub flags: Flags,
    /// The first words of its text.
    pub preview: String,
    pub size: u32,
    /// Its `Message-ID`, as the header has it, with the brackets; empty
    /// when it has none.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub message_id: String,
}

/// The summary of a message from its header, and as much of its text after
/// the header as there is, as the first `PREVIEW_BYTES` of it.
pub fn summary(uid: u32, flags: Flags, size: u32, raw: &[u8]) -> Summary {
    let parsed = MessageParser::default().parse(raw);
    let Some(m) = parsed else {
        return Summary {
            uid,
            from: String::new(),
            address: String::new(),
            to: String::new(),
            subject: String::new(),
            date: None,
            flags,
            preview: String::new(),
            size,
            message_id: String::new(),
        };
    };
    let first = m.from().and_then(Address::first);
    let address = first
        .and_then(|a| a.address())
        .map(clean)
        .unwrap_or_default();
    let from = first
        .and_then(|a| a.name())
        .map(clean)
        .filter(|n| !n.is_empty())
        .unwrap_or_else(|| address.clone());
    let preview = preview(&listed_text(&m, raw), PREVIEW_CHARS);
    Summary {
        uid,
        from,
        address,
        to: m.to().map(addresses).unwrap_or_default().join(", "),
        subject: m.subject().map(clean).unwrap_or_default(),
        date: m.date().map(|d| d.to_timestamp()),
        flags,
        preview,
        size,
        message_id: m
            .message_id()
            .map(clean)
            .filter(|s| !s.is_empty())
            .map(|s| brackets(&s))
            .unwrap_or_default(),
    }
}

/// Whether the folder at `path` of `folders` has the role `role`.
pub fn role_is(folders: &[Folder], path: &str, role: Role) -> bool {
    folders.iter().any(|f| f.path == path && f.role == role)
}

/// The text of `raw`, as much of a message as is fetched to list it: a server
/// gives only its start, and a part cut off before its boundary is not read as
/// a part at all, so its parts are ended where that lost the text. Cut in the
/// middle of a line, it is read to its last whole line too: base64 or
/// quoted-printable cut mid-line is not decoded, and would be given as it is.
pub fn listed_text(parsed: &mail_parser::Message, raw: &[u8]) -> String {
    fn text_of(m: &mail_parser::Message) -> Option<String> {
        m.body_text(0)
            .map(|t| t.into_owned())
            .filter(|t| !t.trim().is_empty())
    }
    let parse = |raw: &[u8]| text_of(&MessageParser::default().parse(raw)?);
    let as_parsed = text_of(parsed);
    let whole = whole_lines(raw);
    if whole.len() < raw.len() {
        let trimmed = match ended(whole) {
            Some(ended) => parse(&ended),
            None => parse(whole),
        };
        // Its text all in one line, nothing is left trimmed: read as it came.
        // Where the two agree, all of it was decoded, and its last line, whole
        // or not, is kept: a message that ends without a line's end is not
        // cut at all.
        match (trimmed, as_parsed) {
            (Some(t), Some(p)) if p.starts_with(t.trim_end()) => return p,
            (Some(t), _) => return t,
            (None, Some(p)) => return p,
            (None, None) => {}
        }
        return parse(&ended(raw).unwrap_or_default()).unwrap_or_default();
    }
    as_parsed
        .or_else(|| parse(&ended(raw)?))
        .unwrap_or_default()
}

/// `raw` up to the end of its last whole line; all of it if it has none.
fn whole_lines(raw: &[u8]) -> &[u8] {
    match raw.iter().rposition(|b| *b == b'\n') {
        Some(at) => &raw[..=at],
        None => raw,
    }
}

/// `raw` with each boundary it declares closed, the last declared first;
/// nothing if it declares none.
fn ended(raw: &[u8]) -> Option<Vec<u8>> {
    const DECLARED: &[u8] = b"boundary=";
    let mut boundaries: Vec<&[u8]> = Vec::new();
    let mut at = 0;
    while let Some(found) = raw[at..]
        .windows(DECLARED.len())
        .position(|w| w.eq_ignore_ascii_case(DECLARED))
    {
        at += found + DECLARED.len();
        let rest = &raw[at..];
        let value = match rest.strip_prefix(b"\"") {
            Some(quoted) => quoted.split(|b| *b == b'"').next(),
            None => rest.split(|b| b.is_ascii_whitespace() || *b == b';').next(),
        };
        if let Some(value) = value.filter(|v| !v.is_empty()) {
            boundaries.push(value);
        }
    }
    if boundaries.is_empty() {
        return None;
    }
    let mut out = raw.to_vec();
    for b in boundaries.iter().rev() {
        out.extend_from_slice(b"\r\n--");
        out.extend_from_slice(b);
        out.extend_from_slice(b"--\r\n");
    }
    Some(out)
}

/// The text's first words, no more than `chars` of them, on one line, without
/// what it quotes.
pub fn preview(text: &str, chars: usize) -> String {
    let words = text
        .lines()
        .filter(|l| !l.trim_start().starts_with('>'))
        .flat_map(str::split_whitespace);
    let mut out = String::new();
    for w in words {
        if out.chars().count() + w.chars().count() > chars {
            break;
        }
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(w);
    }
    clean(&out)
}

#[derive(Clone, Debug, Serialize)]
pub struct Attachment {
    pub name: String,
    pub mime: String,
    pub size: usize,
}

/// A message read whole.
#[derive(Clone, Debug, Serialize)]
pub struct Message {
    pub uid: u32,
    pub subject: String,
    pub from: String,
    pub to: Vec<String>,
    pub cc: Vec<String>,
    pub reply_to: Vec<String>,
    pub date: Option<i64>,
    pub message_id: Option<String>,
    /// Its text: the plain part, else what its HTML says.
    pub text: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub html: Option<String>,
    pub attachments: Vec<Attachment>,
    /// The web addresses it links to, in its text or its HTML, in order,
    /// each once.
    pub links: Vec<String>,
    #[serde(skip)]
    pub raw: Vec<u8>,
}

pub fn message(uid: u32, raw: Vec<u8>) -> anyhow::Result<Message> {
    let m = MessageParser::default()
        .parse(&raw)
        .ok_or_else(|| anyhow::anyhow!("message {uid} cannot be read"))?;
    let list = |a: Option<&Address>| a.map(addresses).unwrap_or_default();
    let html = m
        .parts
        .iter()
        .any(|p| matches!(p.body, PartType::Html(_)))
        .then(|| m.body_html(0).map(|h| h.into_owned()))
        .flatten();
    let attachments = m.attachments().map(attachment).collect();
    let text = plain(&m).map(|t| body(&t)).unwrap_or_default();
    let links = links(&text, html.as_deref());
    let message = Message {
        uid,
        subject: m.subject().map(clean).unwrap_or_default(),
        from: list(m.from()).join(", "),
        to: list(m.to()),
        cc: list(m.cc()),
        reply_to: list(m.reply_to()),
        date: m.date().map(|d| d.to_timestamp()),
        message_id: m.message_id().map(clean),
        text,
        html,
        attachments,
        links,
        raw: Vec::new(),
    };
    Ok(Message { raw, ..message })
}

/// The most links a message is taken to have.
const LINKS: usize = 200;

/// The web addresses in `text`, and in `html`'s links, in order, each once:
/// without the punctuation that ends a sentence after one, or the brackets
/// around it.
pub fn links(text: &str, html: Option<&str>) -> Vec<String> {
    let mut found: Vec<String> = Vec::new();
    let mut add = |url: Option<String>| {
        if let Some(url) = url
            && !found.contains(&url)
            && found.len() < LINKS
        {
            found.push(url);
        }
    };
    let words = |s: &str| -> Vec<String> {
        let mut out = Vec::new();
        let mut rest = s;
        while let Some(at) = rest.find("http") {
            let from = &rest[at..];
            if is_web(from) {
                let end = from
                    .find(|c: char| c.is_whitespace() || "<>\"'`".contains(c))
                    .unwrap_or(from.len());
                out.push(from[..end].to_string());
                rest = &from[end..];
            } else {
                rest = &from[4..];
            }
        }
        out
    };
    for w in words(text) {
        add(web_address(&w));
    }
    if let Some(h) = html {
        let mut rest = h;
        while let Some(at) = rest.find("href=") {
            let from = &rest[at + 5..];
            let quote = from.chars().next().filter(|c| *c == '"' || *c == '\'');
            let value = match quote {
                Some(q) => from[1..].split(q).next().unwrap_or_default(),
                None => from
                    .split(|c: char| c.is_whitespace() || c == '>')
                    .next()
                    .unwrap_or_default(),
            };
            add(href_address(value));
            rest = from;
        }
    }
    found
}

/// Whether `s` is a web address, by its scheme.
pub(crate) fn is_web(s: &str) -> bool {
    s.starts_with("https://") || s.starts_with("http://")
}

/// `url` as `links` keeps it, if it is a web address: without the
/// punctuation that ends a sentence after one, or the brackets around it.
fn web_address(url: &str) -> Option<String> {
    let url = url
        .trim_end_matches(['.', ',', ';', ':', '!', '?', ')', ']', '>', '\'', '"'])
        .replace("&amp;", "&");
    (is_web(&url) && url.len() > 10).then(|| clean(&url))
}

/// The address an HTML link's `href` gives, its entities read, as `links`
/// keeps it: one way for both `links` and `link_names`, so each finds the
/// other's.
fn href_address(href: &str) -> Option<String> {
    web_address(&crate::papers::decode(href.trim()))
}

/// What each of `links` is called: the text of the first link to it in
/// `html` that has any; else, behind a redirect, where it goes; else none.
pub fn link_names(links: &[String], html: Option<&str>) -> Vec<Option<String>> {
    let anchors = html.map(crate::papers::anchors).unwrap_or_default();
    let mut named: std::collections::HashMap<String, String> = Default::default();
    for (href, inner, _) in &anchors {
        let Some(url) = href_address(href) else {
            continue;
        };
        if named.contains_key(&url) {
            continue;
        }
        let text = clean(&crate::papers::clean(&crate::papers::text_of(inner)));
        if !text.is_empty() && text != url {
            named.insert(url, text);
        }
    }
    links
        .iter()
        .map(|url| {
            named
                .get(url)
                .cloned()
                .or_else(|| Some(crate::papers::unwrapped(url)).filter(|to| to != url))
        })
        .collect()
}

/// The attachments of a message, by name, and what they hold.
pub fn attachments(raw: &[u8]) -> Vec<(Attachment, Vec<u8>)> {
    let Some(m) = MessageParser::default().parse(raw) else {
        return Vec::new();
    };
    m.attachments()
        .map(|p| (attachment(p), p.contents().to_vec()))
        .collect()
}

/// The images a message's HTML shows from its own parts, by `cid:`: each
/// part's Content-ID, its type, and what it holds.
pub fn inline_images(raw: &[u8]) -> Vec<(String, String, Vec<u8>)> {
    let Some(m) = MessageParser::default().parse(raw) else {
        return Vec::new();
    };
    m.parts
        .iter()
        .filter_map(|p| {
            let id = p.content_id()?.trim_matches(['<', '>']).to_string();
            let c = p.content_type()?;
            let mime = format!("{}/{}", c.ctype(), c.subtype()?).to_lowercase();
            mime.starts_with("image/")
                .then(|| (id, mime, p.contents().to_vec()))
        })
        .collect()
}

/// An attachment as it is listed: its name, its type, its size. A part
/// that says no type is taken as bytes.
fn attachment(p: &mail_parser::MessagePart) -> Attachment {
    Attachment {
        name: p
            .attachment_name()
            .map(clean)
            .unwrap_or_else(|| "unnamed".into()),
        mime: p
            .content_type()
            .map(|c| match c.subtype() {
                Some(s) => clean(&format!("{}/{s}", c.ctype())),
                None => clean(c.ctype()),
            })
            .filter(|m| !m.is_empty())
            .unwrap_or_else(|| "application/octet-stream".into()),
        size: p.contents().len(),
    }
}

/// `Name <address>`, or either alone, for each in `a`.
fn addresses(a: &Address) -> Vec<String> {
    a.iter()
        .map(|x| match (x.name().map(clean), x.address().map(clean)) {
            (Some(n), Some(a)) if !n.is_empty() && n != a => format!("{} <{a}>", phrase(&n)),
            (_, Some(a)) => a,
            (Some(n), None) => n,
            (None, None) => String::new(),
        })
        .filter(|s| !s.is_empty())
        .collect()
}

/// A name as written before its address: quoted, as it came, when it holds
/// what would part it from its address or from the next, as `Yan, Joseph`.
fn phrase(name: &str) -> String {
    if name.contains([',', ';', ':', '<', '>', '@', '"', '\\', '(', ')', '[', ']']) {
        format!("\"{}\"", name.replace('\\', "\\\\").replace('"', "\\\""))
    } else {
        name.to_string()
    }
}

/// A message's text: its plain text, else its HTML read in lines, a line
/// for each heading, block and row.
fn plain<'x>(m: &'x mail_parser::Message<'x>) -> Option<std::borrow::Cow<'x, str>> {
    match m.text_part(0).map(|p| &p.body) {
        Some(PartType::Html(h)) => Some(html_to_text(&blocks(h)).into()),
        _ => m.body_text(0),
    }
}

/// The plain part of a message, just as it was written, line ends made one
/// and nothing a terminal would take as a command; none if it has only HTML.
pub fn plain_text(raw: &[u8]) -> Option<String> {
    let m = MessageParser::default().parse(raw)?;
    let PartType::Text(text) = &m.text_part(0)?.body else {
        return None;
    };
    Some(
        text.replace("\r\n", "\n")
            .chars()
            .filter(|c| !c.is_control() || matches!(c, '\n' | '\t'))
            .collect(),
    )
}

/// The tags of HTML that begin and end a line of it read as text:
/// mail-parser ends one only at `<br>` and `</p>`.
const BLOCKS: &[&str] = &[
    "div",
    "h1",
    "h2",
    "h3",
    "h4",
    "h5",
    "h6",
    "li",
    "tr",
    "table",
    "ul",
    "ol",
    "blockquote",
    "pre",
    "hr",
    "section",
    "article",
    "header",
    "footer",
];

/// What mail-parser leaves out of the text, nothing in it read.
const UNREAD: &[&str] = &["head", "script", "style", "template"];

/// `html` with a `<br>` at each tag of a block, begun or ended, but where
/// a line has just ended, and none in what is not read.
fn blocks(html: &str) -> String {
    let mut out = String::with_capacity(html.len());
    let mut rest = html;
    let mut unread: Option<&str> = None;
    // A line just ended, or nothing written yet: no line more.
    let mut ended = true;
    while let Some(at) = rest.find('<') {
        let Some(end) = tag_end(&rest[at..]).map(|e| at + e) else {
            break;
        };
        let text = &rest[..at];
        ended &= text.trim().is_empty();
        out.push_str(text);
        let tag = &rest[at + 1..end - 1];
        let closing = tag.starts_with('/');
        let name = tag
            .trim_start_matches('/')
            .split(|c: char| c.is_whitespace() || c == '/')
            .next()
            .unwrap_or("");
        match unread {
            Some(u) => {
                if closing && name.eq_ignore_ascii_case(u) {
                    unread = None;
                }
            }
            None => {
                if !closing && let Some(u) = UNREAD.iter().find(|u| u.eq_ignore_ascii_case(name)) {
                    unread = Some(u);
                } else if BLOCKS.iter().any(|b| b.eq_ignore_ascii_case(name)) && !ended {
                    out.push_str("<br>");
                    ended = true;
                } else if name.eq_ignore_ascii_case("br")
                    || closing && name.eq_ignore_ascii_case("p")
                {
                    ended = true;
                }
            }
        }
        out.push_str(&rest[at..end]);
        rest = &rest[end..];
    }
    out.push_str(rest);
    out
}

/// Where the tag `s` begins with ends, past its `>`: a comment at its
/// `-->`, else at the first `>` outside an attribute's quotes.
fn tag_end(s: &str) -> Option<usize> {
    if s.starts_with("<!--") {
        return s.find("-->").map(|e| e + 3);
    }
    let (mut quote, mut last) = (None, ' ');
    for (i, c) in s.char_indices() {
        match (quote, c) {
            (Some(q), c) if c == q => quote = None,
            (None, '"' | '\'') if last == '=' => quote = Some(c),
            (None, '>') => return Some(i + 1),
            _ => {}
        }
        if !c.is_whitespace() {
            last = c;
        }
    }
    None
}

/// A message's text, its lines ended alike, without the blank lines it ends
/// with or more than one blank line together, and with nothing a terminal
/// would take as a command.
fn body(text: &str) -> String {
    let mut out = String::new();
    let mut blanks = 0;
    for line in text.lines() {
        let line = controls(&line.replace('\t', "    "));
        let line = line.trim_end();
        if line.is_empty() {
            blanks += 1;
            continue;
        }
        if !out.is_empty() {
            out.push_str(if blanks > 0 { "\n\n" } else { "\n" });
        }
        blanks = 0;
        out.push_str(line);
    }
    out
}

/// `s` without control characters: mail is from strangers, and an escape
/// in it would otherwise reach the terminal.
pub fn clean(s: &str) -> String {
    controls(s).trim().to_string()
}

/// `s` without control characters but its line breaks: what a server says
/// as why something failed, shown a line at a time.
pub fn clean_lines(s: &str) -> String {
    s.lines().map(controls).collect::<Vec<_>>().join("\n")
}

pub fn controls(s: &str) -> String {
    s.chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect()
}

/// The value of the header `name` in `raw`, unfolded onto one line; none
/// when the message has no such header. The header block ends at the first
/// blank line.
pub fn field(raw: &[u8], name: &str) -> Option<String> {
    let text = header_block(raw);
    let mut value: Option<String> = None;
    let mut matches = false;
    for line in text.lines() {
        if line.starts_with([' ', '\t']) {
            if matches {
                let v = value.get_or_insert_with(String::new);
                if !v.is_empty() {
                    v.push(' ');
                }
                v.push_str(line.trim());
            }
            continue;
        }
        let Some((n, v)) = line.split_once(':') else {
            matches = false;
            continue;
        };
        matches = n.trim().eq_ignore_ascii_case(name);
        if matches {
            value = Some(v.trim().to_string());
        }
    }
    value.filter(|v| !v.is_empty())
}

/// `id` with the angle brackets a `Message-ID` is written in, unless it
/// already has them.
pub(crate) fn brackets(id: &str) -> String {
    let id = id.trim();
    if id.starts_with('<') {
        id.to_string()
    } else {
        format!("<{id}>")
    }
}

fn header_block(raw: &[u8]) -> String {
    String::from_utf8_lossy(&raw[..header_end(raw)]).into_owned()
}

/// Where the headers end: the earlier of `\r\n\r\n` and `\n\n`, or the
/// whole message when it has no blank line. Only that prefix is decoded.
pub(crate) fn header_end(raw: &[u8]) -> usize {
    let mut i = 0;
    while i + 1 < raw.len() {
        if raw[i] == b'\n' && raw[i + 1] == b'\n' {
            return i;
        }
        if i + 3 < raw.len()
            && raw[i] == b'\r'
            && raw[i + 1] == b'\n'
            && raw[i + 2] == b'\r'
            && raw[i + 3] == b'\n'
        {
            return i;
        }
        i += 1;
    }
    raw.len()
}

/// The folder of `folders` at the path `name`, as the user reads it, whatever
/// its case: the server keeps names otherwise (modified UTF-7).
pub fn folder_named<'a>(folders: &'a [Folder], name: &str) -> Option<&'a Folder> {
    let wanted = crate::index::fold(name);
    folders
        .iter()
        .find(|f| crate::index::fold(&utf7_imap(&f.path)) == wanted)
}

/// The folders of `folders` that share a role, each role with more than
/// one: Sent and Sent Messages, Junk and Spam, Trash and Deleted Messages,
/// as a server and the clients on it may each make their own.
pub fn same_role(folders: &[Folder]) -> Vec<(Role, Vec<String>)> {
    let mut found: Vec<(Role, Vec<String>)> = Vec::new();
    for f in folders.iter().filter(|f| role_shared(f)) {
        match found.iter_mut().find(|(r, _)| *r == f.role) {
            Some((_, paths)) => paths.push(f.path.clone()),
            None => found.push((f.role, vec![f.path.clone()])),
        }
    }
    found.retain(|(_, paths)| paths.len() > 1);
    found
}

/// Whether `f` is a folder of a role another may share and be merged into:
/// Sent, Drafts, Archive, Junk or Trash, selectable, never the Inbox nor
/// one that holds all or the server keeps of itself.
pub fn role_shared(f: &Folder) -> bool {
    f.selectable
        && !f.all
        && !f.kept
        && matches!(
            f.role,
            Role::Drafts | Role::Sent | Role::Archive | Role::Junk | Role::Trash
        )
}

/// The pairs of `folders` mail is filed in side by side, under one parent,
/// of nearly one name: the same but for case, spaces and marks, or one the
/// other but for an ending (Bill and Bills, Grant and Grants), as two
/// folders made for one thing would be. Never of two parents, nor of a word
/// more (Home and Homework).
pub fn look_alike(folders: &[Folder]) -> Vec<[String; 2]> {
    let plain = |f: &Folder| -> String {
        f.name
            .chars()
            .filter(|c| c.is_alphanumeric())
            .flat_map(char::to_lowercase)
            .collect()
    };
    // Each with its name made plain, and how many letters that has: letters,
    // not bytes, as an accented name is longer in bytes.
    let named: Vec<(&Folder, String, usize)> = folders
        .iter()
        .filter(|f| f.is_filed())
        .map(|f| {
            let p = plain(f);
            let n = p.chars().count();
            (f, p, n)
        })
        .collect();
    let mut pairs = Vec::new();
    for (i, (a, pa, na)) in named.iter().enumerate() {
        for (b, pb, nb) in &named[i + 1..] {
            let [(short, s), (long, l)] = if na <= nb {
                [(pa, *na), (pb, *nb)]
            } else {
                [(pb, *nb), (pa, *na)]
            };
            let alike = short == long || (s >= 4 && l - s <= 3 && long.starts_with(short.as_str()));
            if a.parent() == b.parent() && alike {
                pairs.push([a.path.clone(), b.path.clone()]);
            }
        }
    }
    pairs
}
