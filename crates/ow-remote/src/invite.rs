//! Invites: one link that tells another computer where this host is, how to recognize it, and
//! the code to pair with.
//!
//! The link (`openwhisper://pair?…`) and file (`.openwhisper-invite`) are the ones Python
//! OpenWhisper reads and writes (`services/remote_asr/invite.py`). Everything in them is checked
//! before use, because anyone can write one.

use std::collections::{BTreeMap, VecDeque};
use std::io::Read;
use std::net::IpAddr;
use std::path::Path;
use std::sync::Mutex;

use serde_json::{Value, json};
use url::Url;

use crate::RemoteError;
use crate::wire::{clean_name, format_address};

pub const INVITE_FILE_EXTENSION: &str = ".openwhisper-invite";
const MAX_LINK_CHARS: usize = 2048;
const MAX_FILE_BYTES: usize = 16 * 1024;
const MAX_ALTERNATES: usize = 8;

/// A checked invite.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InviteLink {
    pub host: String,
    pub port: u16,
    /// SHA-256 of the host's certificate, 64 upper-case hex digits.
    pub fingerprint: String,
    /// Six digits.
    pub code: String,
    pub name: String,
    /// Other addresses the host may answer at.
    pub alternates: Vec<String>,
}

fn bad(message: impl Into<String>) -> RemoteError {
    RemoteError::InvalidInput(message.into())
}

fn check_host(raw: &str) -> Result<String, RemoteError> {
    if raw.chars().any(char::is_control) {
        return Err(bad("The invite's address is not valid."));
    }
    let host = raw.trim();
    let host = host
        .strip_prefix('[')
        .and_then(|h| h.strip_suffix(']'))
        .unwrap_or(host);
    let label = |part: &str| {
        (1..=63).contains(&part.len())
            && !part.starts_with('-')
            && !part.ends_with('-')
            && part.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
    };
    let name = host.strip_suffix('.').unwrap_or(host);
    if host.len() <= 253 && (host.parse::<IpAddr>().is_ok() || name.split('.').all(label)) {
        Ok(host.to_owned())
    } else {
        Err(bad("The invite's address is not valid."))
    }
}

fn parse_port(raw: &str) -> Result<u16, RemoteError> {
    if !raw.chars().any(char::is_control)
        && raw.trim().bytes().all(|b| b.is_ascii_digit())
        && let Ok(n) = raw.trim().parse()
    {
        return Ok(n);
    }
    Err(bad("The invite's port is not valid."))
}

fn split_alternates(raw: &str) -> Result<Vec<String>, RemoteError> {
    if raw.chars().any(char::is_control) {
        return Err(bad("The invite's addresses are not valid."));
    }
    Ok(raw
        .split(',')
        .filter(|a| !a.trim().is_empty())
        .map(str::to_owned)
        .collect())
}

impl InviteLink {
    /// Check the parts of an invite.
    pub fn new(
        host: &str,
        port: u16,
        fingerprint: &str,
        code: &str,
        name: &str,
        alternates: &[String],
    ) -> Result<Self, RemoteError> {
        let host = check_host(host)?;
        if port == 0 {
            return Err(bad("The invite's port is not valid."));
        }
        if fingerprint
            .chars()
            .chain(code.chars())
            .any(char::is_control)
        {
            return Err(bad("The invite contains control characters."));
        }
        let fingerprint = fingerprint.trim().to_ascii_uppercase();
        if fingerprint.len() != 64 || !fingerprint.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(bad("The invite doesn't say how to recognize the host."));
        }
        let code = code.trim();
        if code.len() != 6 || !code.bytes().all(|b| b.is_ascii_digit()) {
            return Err(bad("The invite's pairing code is not valid."));
        }
        if name.chars().any(char::is_control) {
            return Err(bad("The invite's computer name is not valid."));
        }
        if alternates.len() > MAX_ALTERNATES {
            return Err(bad("The invite lists too many addresses."));
        }
        let mut others = Vec::new();
        for other in alternates {
            let other = check_host(other)?;
            if other != host && !others.contains(&other) {
                others.push(other);
            }
        }
        let name = clean_name(name);
        let link = Self {
            name: if name.is_empty() {
                clean_name(&host)
            } else {
                name
            },
            host,
            port,
            fingerprint,
            code: code.to_owned(),
            alternates: others,
        };
        if link.link().len() > MAX_LINK_CHARS {
            return Err(bad("The invite is too long."));
        }
        Ok(link)
    }

    /// Read a pasted `openwhisper://pair` link, or the contents of an invite file.
    pub fn parse(text: &str) -> Result<Self, RemoteError> {
        if text.trim_start().starts_with('{') {
            Self::from_file(text)
        } else {
            Self::from_link(text)
        }
    }

    fn from_link(text: &str) -> Result<Self, RemoteError> {
        let not_one =
            || bad("That is not a RustyWhisper invite. It starts with openwhisper://pair.");
        if text.chars().any(char::is_control) {
            return Err(not_one());
        }
        let text = text.trim();
        // Check the original authority and path before a URL library can
        // normalize dot segments or silently discard a control character.
        let (base, query) = text.split_once('?').ok_or_else(not_one)?;
        if text.chars().count() > MAX_LINK_CHARS
            || query.contains('#')
            || !base
                .strip_suffix('/')
                .unwrap_or(base)
                .eq_ignore_ascii_case("openwhisper://pair")
        {
            return Err(not_one());
        }
        let mut parts = BTreeMap::new();
        for (key, value) in url::form_urlencoded::parse(query.as_bytes()) {
            if key.chars().chain(value.chars()).any(char::is_control)
                || parts.insert(key, value).is_some()
            {
                return Err(bad("The invite has duplicate or invalid parameters."));
            }
        }
        let part = |key: &str| parts.get(key).map(|s| s.as_ref());
        let needed =
            |key: &str| part(key).ok_or_else(|| bad(format!("The invite is missing its {key}.")));
        let port = parse_port(needed("port")?)?;
        let alternates = split_alternates(part("alt").unwrap_or_default())?;
        Self::new(
            needed("host")?,
            port,
            needed("fp")?,
            needed("code")?,
            part("name").unwrap_or_default(),
            &alternates,
        )
    }

    fn from_file(text: &str) -> Result<Self, RemoteError> {
        let not_one = || bad("That is not a RustyWhisper invite file.");
        if text.len() > MAX_FILE_BYTES {
            return Err(not_one());
        }
        let file: Value = serde_json::from_str(text).map_err(|_| not_one())?;
        let kind = file.get("type").unwrap_or(&json!("openwhisper-invite")) == "openwhisper-invite";
        if !kind || file.get("schema").is_some_and(|v| *v != 1) {
            return Err(not_one());
        }
        let alternates: Vec<String> = match &file["alt"] {
            Value::Null => Vec::new(),
            Value::String(csv) => split_alternates(csv)?,
            list => serde_json::from_value(list.clone()).map_err(|_| not_one())?,
        };
        let text = |key: &str| file[key].as_str().unwrap_or_default();
        if !file["name"].is_null() && !file["name"].is_string() {
            return Err(not_one());
        }
        let port = match &file["port"] {
            Value::String(s) => parse_port(s)?,
            n => n
                .as_u64()
                .and_then(|p| u16::try_from(p).ok())
                .ok_or_else(not_one)?,
        };
        let invite = Self::new(
            text("host"),
            port,
            text("fp"),
            text("code"),
            text("name"),
            &alternates,
        )?;
        if let Some(link) = file.get("uri") {
            let same = Self::from_link(link.as_str().ok_or_else(not_one)?)?;
            if (&same.host, same.port, &same.fingerprint, &same.code)
                != (&invite.host, invite.port, &invite.fingerprint, &invite.code)
            {
                return Err(bad("The invite file contradicts itself."));
            }
        }
        Ok(invite)
    }

    /// Resolve the first invite argument before startup or a second launch.
    /// Never treat a command-line option or an arbitrary document as an invite.
    pub fn from_args(args: &[String]) -> Result<Option<Self>, RemoteError> {
        for arg in args
            .iter()
            .skip(1)
            .map(|a| a.trim())
            .filter(|a| !a.starts_with('-'))
        {
            let lower = arg.to_ascii_lowercase();
            if lower.starts_with("openwhisper://") {
                return Self::from_link(arg).map(Some);
            }
            if lower.ends_with(INVITE_FILE_EXTENSION) {
                if lower.starts_with("file://") {
                    let url = Url::parse(arg).map_err(|_| bad("Invalid invite file location."))?;
                    return Self::from_open_url(&url);
                }
                return Self::load(Path::new(arg)).map(Some);
            }
        }
        Ok(None)
    }

    /// macOS delivers both scheme URLs and Finder documents as open events.
    pub fn from_open_url(url: &Url) -> Result<Option<Self>, RemoteError> {
        match url.scheme() {
            "openwhisper" => Self::from_link(url.as_str()).map(Some),
            "file" if url.host_str().is_none() => {
                let Ok(path) = url.to_file_path() else {
                    return Ok(None);
                };
                if path
                    .extension()
                    .is_some_and(|s| s.eq_ignore_ascii_case("openwhisper-invite"))
                {
                    return Self::load(&path).map(Some);
                }
                Ok(None)
            }
            _ => Ok(None),
        }
    }

    fn load(path: &Path) -> Result<Self, RemoteError> {
        let invalid = || bad("The invite file is missing, too large or unreadable.");
        let meta = path.symlink_metadata().map_err(|_| invalid())?;
        if !meta.is_file() || meta.len() > MAX_FILE_BYTES as u64 {
            return Err(invalid());
        }
        let mut raw = String::new();
        std::fs::File::open(path)
            .map_err(|_| invalid())?
            .take(MAX_FILE_BYTES as u64 + 1)
            .read_to_string(&mut raw)
            .map_err(|_| invalid())?;
        Self::from_file(&raw)
    }

    /// The link to share.
    #[must_use]
    pub fn link(&self) -> String {
        // Spaces as %20, which every reader understands, and not as +.
        let part = |text: &str| {
            url::form_urlencoded::byte_serialize(text.as_bytes())
                .collect::<String>()
                .replace('+', "%20")
        };
        let mut link = format!(
            "openwhisper://pair?host={}&port={}&fp={}&code={}&name={}",
            part(&self.host),
            self.port,
            self.fingerprint,
            self.code,
            part(&self.name)
        );
        if !self.alternates.is_empty() {
            link.push_str("&alt=");
            link.push_str(&part(&self.alternates.join(",")));
        }
        link
    }

    /// The same as a file.
    #[must_use]
    pub fn file(&self) -> String {
        let file = json!({
            "schema": 1,
            "type": "openwhisper-invite",
            "host": self.host,
            "port": self.port,
            "fp": self.fingerprint,
            "code": self.code,
            "name": self.name,
            "alt": self.alternates,
            "uri": self.link(),
        });
        format!("{file:#}\n")
    }

    /// Where the host answers first.
    #[must_use]
    pub fn address(&self) -> String {
        format_address(&self.host, self.port)
    }
}

/// Bounded, process-local handoff. The UI receives a notification without
/// the code, and pulls one validated invitation at a time after it subscribes.
#[derive(Default)]
pub struct InviteInbox(Mutex<VecDeque<InviteLink>>);

impl InviteInbox {
    pub fn push(&self, invite: InviteLink) -> bool {
        let mut pending = self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if pending.len() >= 8 || pending.contains(&invite) {
            return false;
        }
        pending.push_back(invite);
        true
    }

    pub fn take(&self) -> Option<InviteLink> {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .pop_front()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn invite() -> InviteLink {
        InviteLink::new(
            "192.168.1.20",
            47821,
            &"ab".repeat(32),
            "123456",
            "Dana's PC & more",
            &["100.64.0.5".into(), "192.168.1.20".into()],
        )
        .unwrap()
    }

    #[test]
    fn links_and_files_come_back_the_same() {
        let one = invite();
        assert_eq!(one.alternates, ["100.64.0.5"]);
        assert_eq!(InviteLink::parse(&one.link()).unwrap(), one);
        assert_eq!(InviteLink::parse(&one.file()).unwrap(), one);
    }

    #[test]
    fn a_link_from_python_openwhisper_is_read() {
        let link = format!(
            "openwhisper://pair?host=studio.local&port=47821&fp={}&code=004200&name=My%20PC&alt=10.0.0.2%2Cfd00%3A%3A1",
            "AB".repeat(32)
        );
        let read = InviteLink::parse(&link).unwrap();
        assert_eq!(
            (read.name.as_str(), read.code.as_str()),
            ("My PC", "004200")
        );
        assert_eq!(read.alternates, ["10.0.0.2", "fd00::1"]);
        assert_eq!(read.link(), link);
    }

    #[test]
    fn launching_or_opening_a_document_validates_before_delivery() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("room 23.OPENWHISPER-INVITE");
        let doc = Url::from_file_path(&path).unwrap();
        let link = invite();
        let from_args =
            |arg: String| InviteLink::from_args(&["app".into(), "--hidden".into(), arg]);
        assert!(
            from_args("--data=x.openwhisper-invite".into())
                .unwrap()
                .is_none()
        );
        assert!(from_args("openwhisper://pair?host=a".into()).is_err());
        assert_eq!(from_args(link.link()).unwrap(), Some(link.clone()));
        assert!(InviteLink::from_open_url(&doc).is_err());
        std::fs::write(&path, link.file()).unwrap();
        let file = from_args(path.to_string_lossy().into()).unwrap().unwrap();
        assert_eq!(file, link);
        assert_eq!(InviteLink::from_open_url(&doc).unwrap(), Some(file.clone()));
        assert_eq!(from_args(doc.to_string()).unwrap(), Some(file.clone()));
        let inbox = InviteInbox::default();
        assert!(inbox.push(file));
        assert!(
            !inbox.push(
                InviteLink::from_open_url(&Url::parse(&link.link()).unwrap())
                    .unwrap()
                    .unwrap()
            )
        );
        let mut second = link.clone();
        second.host = "studio.example.com".into();
        assert!(inbox.push(second.clone()));
        assert_eq!(inbox.take(), Some(link));
        assert_eq!(inbox.take(), Some(second));
        assert!(inbox.take().is_none());
        std::fs::write(&path, " ".repeat(MAX_FILE_BYTES + 1)).unwrap();
        assert!(InviteLink::from_open_url(&doc).is_err());
        assert!(
            InviteLink::from_open_url(&Url::parse("https://example.org/ignore").unwrap())
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn python_file_accepts_string_port_and_csv_alternates() {
        let mut doc: Value = serde_json::from_str(&invite().file()).unwrap();
        doc["port"] = json!("47821");
        doc["alt"] = json!("100.64.0.5");
        assert_eq!(InviteLink::parse(&doc.to_string()).unwrap(), invite());
        doc["uri"] = Value::Null;
        assert!(InviteLink::parse(&doc.to_string()).is_err());
    }

    #[test]
    fn anything_odd_is_refused() {
        let good = invite().link();
        for bad in [
            "",
            "https://example.com",
            "openwhisper://other?host=a",
            &good.replace("pair?", "pair/x?"),
            &good.replace("&code=123456", ""),
            &good.replace("123456", "12345"),
            &good.replace("host=192.168.1.20", "host=evil.com%2Fx"),
            &good.replace("host=192.168.1.20", "host=a%40b"),
            &good.replace("port=47821", "port=0"),
            &good.replace("port=47821", "port=99999"),
            &good.replace("&port", "&host=10.0.0.9&port"),
            &format!("{good}#x"),
            &format!("{good}&future=1&future=2"),
            &format!("{good}&future=%0A"),
            &good.replace("port=47821", "port=%2B47821"),
            &good.replace("pair?", "pair/a/../?"),
            &good.replace("&code=", "&code=%0D"),
            "{\"type\":\"other\"}",
            &invite().file().replacen("192.168.1.20", "10.0.0.9", 1),
        ] {
            assert!(InviteLink::parse(bad).is_err(), "{bad} was accepted");
        }
    }
}
