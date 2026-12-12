//! The accounts, in a TOML file of `[[account]]` tables, and their
//! passwords: kept by letterbox, in the system's store or its vault, or
//! printed by a command of your own.

use crate::secret::{self, Keeper};
use anyhow::{Context, bail};
use serde::Deserialize;
use std::path::{Path, PathBuf};
use std::process::Command;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Security {
    /// TLS from the start, on port 993.
    #[default]
    Tls,
    /// Plain, then TLS once the server is asked for it, on port 143.
    Starttls,
    /// None at all: for a server on this machine only, as a bridge or a test.
    None,
}

/// How an account signs in.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Auth {
    /// With a password, given to the server.
    #[default]
    Password,
    /// On Microsoft's page, as Microsoft 365 and Outlook.com have it; a
    /// token renewed, not a password, is kept.
    Microsoft,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Account {
    pub name: String,
    pub email: String,
    /// The IMAP server.
    pub host: String,
    pub port: Option<u16>,
    /// The name signed in with, if not the address.
    pub user: Option<String>,
    #[serde(default)]
    pub security: Security,
    #[serde(default)]
    pub auth: Auth,
    /// Microsoft's tenant and client ID signed in with, if not any
    /// organisation's and Thunderbird's.
    pub tenant: Option<String>,
    pub client_id: Option<String>,
    /// Where letterbox keeps its password: the system's store, unless
    /// `"vault"`.
    #[serde(default)]
    pub keep: Keeper,
    /// A shell command that prints the password, as `pass show mail/work`,
    /// instead.
    pub password_command: Option<String>,
    /// The SMTP submission server, when it is not the one guessed from the
    /// address. Port 587, unless `smtp_port` says, or 465 for TLS from the
    /// start.
    pub smtp_host: Option<String>,
    pub smtp_port: Option<u16>,
    /// The folder mail is moved to by `d`, when the server marks none as
    /// Trash. Its path, as the server names it.
    pub trash: Option<String>,
    /// The folder a copy of what is sent is kept in, when the server has
    /// more than one Sent, as Dovecot's Sent and Sent Messages, and shown
    /// as the account's Sent; made if there is none. Its path, as the
    /// server names it. Not on Gmail, which keeps what is sent itself.
    pub sent: Option<String>,
    /// The password as typed, or Microsoft's refresh token as given, while
    /// an account is being added: never written to the file.
    #[serde(skip)]
    pub password: Option<String>,
    /// Why the password could not be found before the TUI started, not to
    /// be asked for again while it has the terminal.
    #[serde(skip)]
    pub missing: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct File {
    #[serde(default)]
    account: Vec<Account>,
    #[serde(default)]
    agent: Option<Agent>,
    #[serde(default)]
    calendar: Option<Calendar>,
}

/// A calendar to read: `[calendar]`, with where its address is kept, as a
/// password is, as it is as good as one.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Calendar {
    #[serde(default)]
    keep: Keeper,
    /// What each address is kept under, in order; a file from before there
    /// could be several has the one.
    #[serde(default)]
    ids: Option<Vec<String>>,
    /// The client of the app the user signed in to Google with, if they did.
    #[serde(default)]
    google: Option<String>,
}

/// An AI agent of your own, started as letterbox opens, to look through new
/// mail and report what it found: `[agent]`, with the `command` to run, as
/// the shell runs it; and how an agent opens letterbox in a terminal of its
/// own, `open`, `{lbx}` in it where letterbox is.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Agent {
    command: Option<String>,
    open: Option<String>,
}

/// `command`, as the system's shell runs it.
pub fn shell(command: &str) -> Command {
    let mut c = Command::new("sh");
    c.args(["-c", command]);
    c
}

/// `word`, as one word to the shell `shell` runs.
pub fn shell_quote(word: &str) -> String {
    format!("'{}'", word.replace('\'', "'\\''"))
}

/// The command of the agent started as letterbox opens, if one is set in
/// the file at `path`.
pub fn agent(path: &Path) -> anyhow::Result<Option<String>> {
    Ok(set(read_file(path)?.agent.and_then(|a| a.command)))
}

/// What Claude Code is told, to look through new mail.
const CLAUDE_ARGS: &str = "-p /mcp__letterbox__mail-triage --allowedTools mcp__letterbox__triage,mcp__letterbox__recent_messages,mcp__letterbox__read_message,mcp__letterbox__suggest_label,mcp__letterbox__slack_recent,mcp__letterbox__slack_read,mcp__letterbox__report_triage";

/// Claude Code looking through new mail, as `lbx agent set` sets it unless
/// told another: by the whole path `found` for it, if any, as a program opened
/// from a launcher may not have the shell's `PATH`.
pub fn claude_agent(found: Option<&str>) -> String {
    let program = found.map_or_else(|| "claude".to_string(), shell_quote);
    format!("{program} {CLAUDE_ARGS}")
}

/// Set the agent started as letterbox opens to `command`, or none, in the
/// file at `path`; all else there kept.
pub fn set_agent(path: &Path, command: Option<&str>) -> anyhow::Result<()> {
    let mut doc = read_doc(path)?;
    match command {
        Some(command) => {
            let table = doc
                .entry("agent")
                .or_insert_with(|| toml_edit::Item::Table(toml_edit::Table::new()));
            table["command"] = toml_edit::value(command);
        }
        None => {
            let left = doc
                .get_mut("agent")
                .and_then(|a| a.as_table_mut())
                .map(|a| {
                    a.remove("command");
                    a.is_empty()
                });
            if left == Some(true) {
                doc.remove("agent");
            }
        }
    }
    write_doc(path, &doc)
}

/// How an agent opens letterbox in a terminal, if it is set in the file
/// at `path`.
pub fn opener(path: &Path) -> anyhow::Result<Option<String>> {
    Ok(set(read_file(path)?.agent.and_then(|a| a.open)))
}

/// A command, unless it is empty.
fn set(command: Option<String>) -> Option<String> {
    command
        .map(|c| c.trim().to_string())
        .filter(|c| !c.is_empty())
}

impl Account {
    pub fn tenant(&self) -> &str {
        self.tenant.as_deref().unwrap_or(crate::oauth::TENANT)
    }

    pub fn client(&self) -> &str {
        self.client_id.as_deref().unwrap_or(crate::oauth::CLIENT_ID)
    }

    pub fn user(&self) -> &str {
        self.user.as_deref().unwrap_or(&self.email)
    }

    /// Where mail is sent: `smtp_host` and `smtp_port` when they are set,
    /// else the submission server guessed, on port 587.
    pub fn submission(&self) -> (String, u16) {
        let host = self
            .smtp_host
            .clone()
            .filter(|h| !h.is_empty())
            .unwrap_or_else(|| guess_outgoing(&self.email, &self.host, self.auth));
        (host, self.smtp_port.unwrap_or(587))
    }

    pub fn port(&self) -> u16 {
        self.port.unwrap_or(match self.security {
            Security::Tls => 993,
            Security::Starttls | Security::None => 143,
        })
    }

    /// The password: printed by `password_command`, or kept by letterbox.
    pub fn password(&self) -> anyhow::Result<String> {
        if let Some(p) = &self.password {
            return Ok(p.clone());
        }
        if let Some(why) = &self.missing {
            bail!("{why}");
        }
        let Some(command) = &self.password_command else {
            return secret::find(self.keep, &self.host, self.user());
        };
        let out = shell(command)
            .output()
            .with_context(|| format!("cannot run {command}"))?;
        if !out.status.success() {
            bail!(
                "{command} gave no password: {}",
                String::from_utf8_lossy(&out.stderr).trim()
            );
        }
        Ok(first_line(&out.stdout))
    }
}

fn first_line(out: &[u8]) -> String {
    String::from_utf8_lossy(out)
        .lines()
        .next()
        .unwrap_or_default()
        .to_string()
}

/// `$XDG_CONFIG_HOME/letterbox/accounts.toml`, else
/// `~/.config/letterbox/accounts.toml`, on macOS too.
pub fn default_path() -> PathBuf {
    let base = std::env::var_os("XDG_CONFIG_HOME")
        .filter(|d| !d.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(".config")
        });
    base.join("letterbox/accounts.toml")
}

/// What the file at `path` holds; nothing if there is no file.
fn read_file(path: &Path) -> anyhow::Result<File> {
    let text = match std::fs::read_to_string(path) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(File::default()),
        Err(e) => return Err(e).with_context(|| format!("cannot read {}", path.display())),
    };
    toml::from_str(&text).with_context(|| format!("cannot read {}", path.display()))
}

/// Where the address of the calendar to read is kept; none if none is set.
pub fn calendar(path: &Path) -> anyhow::Result<Option<Keeper>> {
    Ok(read_file(path)?.calendar.map(|c| c.keep))
}

/// Set where the calendars' addresses are kept, as `keep`; or read none.
pub fn set_calendar(path: &Path, keep: Option<Keeper>) -> anyhow::Result<()> {
    let mut doc = read_doc(path)?;
    match keep {
        Some(keep) => {
            let table = doc
                .entry("calendar")
                .or_insert_with(|| toml_edit::Item::Table(toml_edit::Table::new()));
            table["keep"] = toml_edit::value(keep.name());
        }
        None => {
            doc.remove("calendar");
        }
    }
    write_doc(path, &doc)
}

/// What each calendar's address is kept under, in order; none if none is set.
pub fn calendar_ids(path: &Path) -> anyhow::Result<Vec<String>> {
    Ok(match read_file(path)?.calendar {
        Some(calendar) => calendar
            .ids
            .unwrap_or_else(|| vec![crate::agenda::USER.to_string()]),
        None => Vec::new(),
    })
}

/// Read Google, by the client given, its secrets kept in `keep`. The addresses
/// set stay as they are, and with none set, none is read.
pub fn set_google(path: &Path, keep: Keeper, client: &str) -> anyhow::Result<()> {
    let ids = calendar_ids(path)?;
    let mut doc = read_doc(path)?;
    let table = doc
        .entry("calendar")
        .or_insert_with(|| toml_edit::Item::Table(toml_edit::Table::new()));
    table["keep"] = toml_edit::value(keep.name());
    table["google"] = toml_edit::value(client);
    let ids: toml_edit::Array = ids.iter().map(String::as_str).collect();
    table["ids"] = toml_edit::value(ids);
    write_doc(path, &doc)
}

/// The client of the app the user signed in to Google with, if any.
pub fn google_client(path: &Path) -> anyhow::Result<Option<String>> {
    Ok(read_file(path)?.calendar.and_then(|c| c.google))
}

/// All that is kept for the calendars, by what each is kept under.
pub fn calendar_secrets(path: &Path) -> anyhow::Result<Vec<String>> {
    let mut all = calendar_ids(path)?;
    if google_client(path)?.is_some() {
        all.push(crate::google::SECRET.to_string());
        all.push(crate::google::REFRESH.to_string());
    }
    Ok(all)
}

/// What the next calendar's address is to be kept under, none of `ids`.
pub fn next_calendar_id(ids: &[String]) -> String {
    let mut id = crate::agenda::USER.to_string();
    let mut n = 1;
    while ids.contains(&id) {
        n += 1;
        id = format!("{}-{n}", crate::agenda::USER);
    }
    id
}

/// The calendars set, as what each address is kept under.
pub fn set_calendars(path: &Path, ids: &[String]) -> anyhow::Result<()> {
    let mut doc = read_doc(path)?;
    if let Some(table) = doc.get_mut("calendar").and_then(|c| c.as_table_mut()) {
        let ids: toml_edit::Array = ids.iter().map(String::as_str).collect();
        table["ids"] = toml_edit::value(ids);
    }
    write_doc(path, &doc)
}

/// The accounts in the file at `path`; none if there is no file.
pub fn load(path: &Path) -> anyhow::Result<Vec<Account>> {
    let file = read_file(path)?;
    for a in &file.account {
        if a.security == Security::None && !local(&a.host) {
            bail!(
                "{}: security = \"none\" sends the password unencrypted; it is for a server \
                 on this machine only, not {}",
                a.name,
                a.host
            );
        }
    }
    Ok(file.account)
}

pub(crate) fn local(host: &str) -> bool {
    matches!(host, "localhost" | "127.0.0.1" | "::1")
}

/// What to know of signing in with Microsoft.
pub const MICROSOFT_NOTE: &str = "Signs in on Microsoft's page, in your browser, or with a code \
     on any device: no password is kept here, only a token, renewed.";

fn domain_of(email: &str) -> String {
    email
        .rsplit_once('@')
        .map(|(_, d)| d.trim().to_lowercase())
        .unwrap_or_default()
}

/// A provider whose servers are known: its addresses' domains, its IMAP
/// and submission hosts, what to know to sign in, the page its app
/// passwords are made on, and whether it shows them in four groups of four.
struct Provider {
    domains: &'static [&'static str],
    imap: &'static str,
    smtp: &'static str,
    note: &'static str,
    page: Option<&'static str>,
    grouped: bool,
}

const PROVIDERS: &[Provider] = &[
    Provider {
        domains: &["gmail.com", "googlemail.com"],
        imap: "imap.gmail.com",
        smtp: "smtp.gmail.com",
        note: "Gmail takes an app password, not the account's: with 2-Step Verification on, \
               make one at myaccount.google.com/apppasswords and paste it here.",
        page: Some("https://myaccount.google.com/apppasswords"),
        grouped: true,
    },
    Provider {
        domains: &["icloud.com", "me.com", "mac.com"],
        imap: "imap.mail.me.com",
        smtp: "smtp.mail.me.com",
        note: "iCloud takes an app-specific password, made at account.apple.com under \
               Sign-In and Security.",
        page: Some("https://account.apple.com"),
        grouped: false,
    },
    Provider {
        domains: &["outlook.com", "hotmail.com", "live.com", "msn.com"],
        imap: crate::oauth::IMAP_HOST,
        smtp: crate::oauth::SMTP_HOST,
        note: MICROSOFT_NOTE,
        page: None,
        grouped: false,
    },
    Provider {
        domains: &["yahoo.com", "ymail.com"],
        imap: "imap.mail.yahoo.com",
        smtp: "smtp.mail.yahoo.com",
        note: "Yahoo takes an app password, made in its account security settings.",
        page: Some("https://login.yahoo.com/account/security"),
        grouped: true,
    },
    Provider {
        domains: &["fastmail.com", "fastmail.fm"],
        imap: "imap.fastmail.com",
        smtp: "smtp.fastmail.com",
        note: "Fastmail takes an app password, made in its privacy and security settings.",
        page: Some("https://app.fastmail.com/settings/security"),
        grouped: true,
    },
];

/// The provider of a domain, if it is known.
fn provider(domain: &str) -> Option<&'static Provider> {
    PROVIDERS.iter().find(|p| p.domains.contains(&domain))
}

/// The provider whose IMAP server `host` is, if it is known.
fn provider_at(host: &str) -> Option<&'static Provider> {
    PROVIDERS
        .iter()
        .find(|p| p.imap.eq_ignore_ascii_case(host.trim()))
}

/// The IMAP server of an address, as the large providers have it, else
/// `imap.` and its domain; and what to know to sign in there.
pub fn guess(email: &str) -> (String, Option<&'static str>) {
    let domain = domain_of(email);
    match provider(&domain) {
        Some(p) => (p.imap.to_string(), Some(p.note)),
        None if domain.is_empty() => (String::new(), None),
        None => (format!("imap.{domain}"), None),
    }
}

/// The submission server of an address, as the large providers have it,
/// else `smtp.` and its domain.
pub fn guess_smtp(email: &str) -> String {
    let domain = domain_of(email);
    match provider(&domain) {
        Some(p) => p.smtp.to_string(),
        None if domain.is_empty() => String::new(),
        None => format!("smtp.{domain}"),
    }
}

/// The submission server of an account: Microsoft's, if it signs in
/// there; its provider's, if its IMAP server is a provider's, as a domain
/// of its own on Google Workspace has it; else as its address says.
pub fn guess_outgoing(email: &str, host: &str, auth: Auth) -> String {
    if auth == Auth::Microsoft {
        return crate::oauth::SMTP_HOST.to_string();
    }
    provider_at(host).map_or_else(|| guess_smtp(email), |p| p.smtp.to_string())
}

/// What to know to make an app password for the account at `host`, or
/// else for the address `email`, if its provider takes one: what to say,
/// and the page they are made on.
pub fn app_password_help(email: &str, host: &str) -> Option<(&'static str, &'static str)> {
    provider_at(host)
        .or_else(|| provider(&domain_of(email)))
        .and_then(|p| Some((p.note, p.page?)))
}

/// The password to sign in to `host` with: an app password, as a provider
/// that makes them shows it in four groups of four, run together; else as
/// typed, as elsewhere a space may be in a password.
pub fn app_password(host: &str, typed: &str) -> String {
    let groups: Vec<&str> = typed.split_whitespace().collect();
    let grouped = groups.len() == 4
        && groups
            .iter()
            .all(|g| g.len() == 4 && g.bytes().all(|b| b.is_ascii_alphanumeric()));
    if grouped && provider_at(host).is_some_and(|p| p.grouped) {
        groups.concat()
    } else {
        typed.to_string()
    }
}

/// `account` as a table of the file, what is as it would be without
/// saying left out.
fn table(a: &Account) -> toml_edit::Table {
    let mut t = toml_edit::Table::new();
    t["name"] = toml_edit::value(&a.name);
    t["email"] = toml_edit::value(&a.email);
    t["host"] = toml_edit::value(&a.host);
    if let Some(p) = a.port {
        t["port"] = toml_edit::value(i64::from(p));
    }
    if let Some(u) = a.user.as_ref().filter(|u| **u != a.email) {
        t["user"] = toml_edit::value(u);
    }
    if a.auth == Auth::Microsoft {
        t["auth"] = toml_edit::value("microsoft");
    }
    if let Some(v) = &a.tenant {
        t["tenant"] = toml_edit::value(v);
    }
    if let Some(v) = &a.client_id {
        t["client_id"] = toml_edit::value(v);
    }
    if a.keep == Keeper::Vault && a.password_command.is_none() {
        t["keep"] = toml_edit::value("vault");
    }
    match a.security {
        Security::Tls => {}
        Security::Starttls => t["security"] = toml_edit::value("starttls"),
        Security::None => t["security"] = toml_edit::value("none"),
    }
    if let Some(c) = &a.password_command {
        t["password_command"] = toml_edit::value(c);
    }
    if let Some(h) = &a.smtp_host {
        t["smtp_host"] = toml_edit::value(h);
    }
    if let Some(p) = a.smtp_port {
        t["smtp_port"] = toml_edit::value(i64::from(p));
    }
    if let Some(folder) = &a.trash {
        t["trash"] = toml_edit::value(folder);
    }
    t
}

fn read_doc(path: &Path) -> anyhow::Result<toml_edit::DocumentMut> {
    match std::fs::read_to_string(path) {
        Ok(text) => text
            .parse()
            .with_context(|| format!("cannot read {}", path.display())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Default::default()),
        Err(e) => Err(e).with_context(|| format!("cannot read {}", path.display())),
    }
}

/// Write `doc` to `path` whole, or not at all: to a file beside it first.
fn write_doc(path: &Path, doc: &toml_edit::DocumentMut) -> anyhow::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let tmp = path.with_extension("toml.new");
    std::fs::write(&tmp, doc.to_string())
        .with_context(|| format!("cannot write {}", tmp.display()))?;
    std::fs::rename(&tmp, path).with_context(|| format!("cannot write {}", path.display()))
}

/// Add `account` to the file at `path`, made if there is none, its other
/// accounts and comments kept as they are.
pub fn add(path: &Path, account: &Account) -> anyhow::Result<()> {
    if account.name.trim().is_empty() {
        bail!("an account needs a name");
    }
    if load(path)?
        .iter()
        .any(|a| a.name.eq_ignore_ascii_case(&account.name))
    {
        bail!("there is an account named {} already", account.name);
    }
    let mut doc = read_doc(path)?;
    let accounts = doc
        .entry("account")
        .or_insert_with(|| toml_edit::Item::ArrayOfTables(Default::default()))
        .as_array_of_tables_mut()
        .context("`account` in the file is not a list of [[account]] tables")?;
    accounts.push(table(account));
    write_doc(path, &doc)
}

/// Remember `folder` as Trash for the account named `name`: the folder `d`
/// moves mail to, when the server itself marks none.
pub fn set_trash(path: &Path, name: &str, folder: &str) -> anyhow::Result<()> {
    let mut doc = read_doc(path)?;
    account_table(&mut doc, name)?["trash"] = toml_edit::value(folder);
    write_doc(path, &doc)
}

/// Say in the file at `path` where the account named `name` keeps its
/// password: nothing said for the system's store, as it is the default.
pub fn set_keep(path: &Path, name: &str, keeper: Keeper) -> anyhow::Result<()> {
    let mut doc = read_doc(path)?;
    let table = account_table(&mut doc, name)?;
    match keeper {
        Keeper::Keyring => {
            table.remove("keep");
        }
        Keeper::Vault => table["keep"] = toml_edit::value(keeper.name()),
    }
    write_doc(path, &doc)
}

/// Whether the `[[account]]` table is the account named `name`, in any case.
fn is_named(t: &toml_edit::Table, name: &str) -> bool {
    t.get("name")
        .and_then(toml_edit::Item::as_str)
        .is_some_and(|n| n.eq_ignore_ascii_case(name))
}

/// The `[[account]]` table of the account named `name`.
fn account_table<'a>(
    doc: &'a mut toml_edit::DocumentMut,
    name: &str,
) -> anyhow::Result<&'a mut toml_edit::Table> {
    doc.get_mut("account")
        .and_then(toml_edit::Item::as_array_of_tables_mut)
        .and_then(|accounts| accounts.iter_mut().find(|t| is_named(t, name)))
        .with_context(|| format!("no [[account]] named {name} in the file"))
}

/// Take the account named `name` out of the file at `path`; the account,
/// as it was.
pub fn remove(path: &Path, name: &str) -> anyhow::Result<Account> {
    let account = load(path)?
        .into_iter()
        .find(|a| a.name.eq_ignore_ascii_case(name))
        .ok_or_else(|| anyhow::anyhow!("no account named {name}"))?;
    let mut doc = read_doc(path)?;
    let named = |t: &toml_edit::Table| is_named(t, name);
    let mut header = None;
    if let Some(accounts) = doc
        .get_mut("account")
        .and_then(toml_edit::Item::as_array_of_tables_mut)
    {
        // The comments above the first account are the file's, as its
        // heading: they stay, above the account after it, or at the end.
        if accounts.get(0).is_some_and(named) {
            header = accounts
                .get(0)
                .and_then(|t| t.decor().prefix())
                .and_then(|p| p.as_str())
                .map(str::to_string);
        }
        accounts.retain(|t| !named(t));
        if let Some(h) = &header
            && let Some(first) = accounts.get_mut(0)
        {
            let own = first
                .decor()
                .prefix()
                .and_then(|p| p.as_str())
                .unwrap_or_default()
                .to_string();
            first.decor_mut().set_prefix(format!("{h}{own}"));
            header = None;
        }
    }
    if let Some(h) = header {
        doc.set_trailing(h);
    }
    write_doc(path, &doc)?;
    Ok(account)
}

/// Call the account named `old` `new` in the file at `path`, the file's
/// comments kept, the name's own too; the name, as it is kept. A name is
/// something, and is not another account's.
pub fn rename(path: &Path, old: &str, new: &str) -> anyhow::Result<String> {
    let new = new.trim();
    if new.is_empty() {
        bail!("a name is needed");
    }
    let mut doc = read_doc(path)?;
    let taken = doc
        .get("account")
        .and_then(toml_edit::Item::as_array_of_tables)
        .is_some_and(|a| a.iter().any(|t| is_named(t, new) && !is_named(t, old)));
    if taken {
        bail!("there is an account named {new} already");
    }
    let value = account_table(&mut doc, old)?
        .get_mut("name")
        .and_then(toml_edit::Item::as_value_mut)
        .context("its name is not a string")?;
    let decor = value.decor().clone();
    *value = new.into();
    *value.decor_mut() = decor;
    write_doc(path, &doc)?;
    Ok(new.to_string())
}

/// What `letterbox accounts` shows with none set up.
pub const EXAMPLE: &str = r#"[[account]]
name = "Work"
email = "me@example.com"
host = "imap.example.com"
# port = 993, or 143 with security = "starttls"
# user = "me", if it is not the address
#
# The password is kept by letterbox, as `letterbox accounts add` or A in
# letterbox keeps it: in the system's store, or with keep = "vault" in its
# vault. Or it is printed by a command of yours:
# password_command = "pass show mail/work"
# The server mail is sent through, when it is not the one guessed:
# smtp_host = "smtp.example.com"
# smtp_port = 587
# The folder d moves mail to, when the server marks none as Trash:
# trash = "Deleted Items"
# The folder sent mail is kept in, when the server has more than one Sent:
# sent = "Sent Messages"
"#;
