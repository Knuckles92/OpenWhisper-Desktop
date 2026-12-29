//! The web page a new computer opens to be set up as a client of this host.
//!
//! It is served on the local network only while an invite is open, at an address that holds a
//! random key. It uses plain HTTP: a browser would warn about the host's own certificate. The
//! link on the page carries that certificate's fingerprint, and OpenWhisper checks it.

use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use base64::Engine as _;
use rand::RngCore;
use subtle::ConstantTimeEq;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::Semaphore;

use crate::RemoteError;
use crate::invite::{INVITE_FILE_EXTENSION, InviteLink};
use crate::wire::{format_address, format_sas, short_fingerprint};

pub const DEFAULT_INVITE_PORT: u16 = 47822;
/// How long an invite works.
pub const INVITE_TTL: Duration = Duration::from_secs(15 * 60);
const RELEASES_URL: &str = "https://github.com/Knuckles92/OpenWhisper/releases/latest";
const MAX_REQUEST_BYTES: usize = 8 * 1024;
const MAX_VISITORS: usize = 16;

/// What the page says about this host.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct HostCard {
    pub engine: String,
    /// What it shares, in words, and whether that is on.
    pub shares: Vec<(String, bool)>,
}

/// Reads the page's facts when somebody opens it.
pub type HostCardSource = Arc<dyn Fn() -> HostCard + Send + Sync>;

struct Session {
    key: String,
    invite: InviteLink,
    ends: Instant,
}

/// Serves one invite at a time. Dropping it closes the page.
pub struct InviteServer {
    address: SocketAddr,
    session: Arc<Mutex<Option<Session>>>,
    task: tokio::task::JoinHandle<()>,
}

impl InviteServer {
    pub async fn start(bind: SocketAddr, card: HostCardSource) -> Result<Self, RemoteError> {
        let listener = TcpListener::bind(bind).await?;
        let address = listener.local_addr()?;
        let session: Arc<Mutex<Option<Session>>> = Arc::default();
        let shared = Arc::clone(&session);
        let visitors = Arc::new(Semaphore::new(MAX_VISITORS));
        let task = tokio::spawn(async move {
            loop {
                let Ok((stream, _)) = listener.accept().await else {
                    continue;
                };
                let Ok(place) = Arc::clone(&visitors).try_acquire_owned() else {
                    continue;
                };
                let (session, card) = (Arc::clone(&shared), Arc::clone(&card));
                tokio::spawn(async move {
                    let _place = place;
                    let answer = answer(stream, &session, &card);
                    let _ = tokio::time::timeout(Duration::from_secs(10), answer).await;
                });
            }
        });
        Ok(Self {
            address,
            session,
            task,
        })
    }

    /// Close the page and wait until its port is free.
    pub async fn stop(mut self) {
        self.task.abort();
        let _ = (&mut self.task).await;
    }

    #[must_use]
    pub fn port(&self) -> u16 {
        self.address.port()
    }

    /// Open an invite, ending any earlier one. Returns the page's address.
    pub fn open(&self, invite: InviteLink, ttl: Duration) -> String {
        let mut bytes = [0u8; 24];
        rand::rngs::OsRng.fill_bytes(&mut bytes);
        let key = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes);
        let page = format!(
            "http://{}/join/{key}",
            format_address(&invite.host, self.port())
        );
        *lock(&self.session) = Some(Session {
            key,
            invite,
            ends: Instant::now() + ttl,
        });
        page
    }

    /// End the invite. Its page then says so.
    pub fn close(&self) {
        if let Some(session) = lock(&self.session).as_mut() {
            session.ends = Instant::now();
        }
    }

    /// The open invite and how long it still works.
    #[must_use]
    pub fn active(&self) -> Option<(InviteLink, Duration)> {
        let session = lock(&self.session);
        let session = session.as_ref()?;
        let left = session.ends.checked_duration_since(Instant::now())?;
        (!left.is_zero()).then(|| (session.invite.clone(), left))
    }
}

impl Drop for InviteServer {
    fn drop(&mut self) {
        self.task.abort();
    }
}

fn lock(session: &Mutex<Option<Session>>) -> std::sync::MutexGuard<'_, Option<Session>> {
    session
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

struct Reply {
    status: &'static str,
    kind: &'static str,
    /// Extra headers, each ending in CRLF.
    headers: String,
    body: String,
}

impl Reply {
    fn plain(status: &'static str, text: &str) -> Self {
        Self {
            status,
            kind: "text/plain; charset=utf-8",
            headers: "Content-Security-Policy: default-src 'none'\r\n".to_owned(),
            body: format!("{text}\n"),
        }
    }
}

async fn answer(
    mut stream: TcpStream,
    session: &Mutex<Option<Session>>,
    card: &HostCardSource,
) -> std::io::Result<()> {
    let mut head = Vec::new();
    while !head.windows(4).any(|w| w == b"\r\n\r\n") {
        let mut part = [0u8; 1024];
        let read = stream.read(&mut part).await?;
        if read == 0 || head.len() + read > MAX_REQUEST_BYTES {
            return Ok(());
        }
        head.extend_from_slice(&part[..read]);
    }
    let head = String::from_utf8_lossy(&head);
    let mut first = head.lines().next().unwrap_or_default().split(' ');
    let (method, path) = (
        first.next().unwrap_or_default(),
        first.next().unwrap_or_default(),
    );
    let asked_at = head
        .lines()
        .filter_map(|line| line.split_once(':'))
        .find(|(name, _)| name.eq_ignore_ascii_case("host"))
        .map_or("", |(_, value)| value.trim());
    let reply = match method {
        "GET" | "HEAD" => route(path, asked_at, session, card),
        _ => Reply::plain("405 Method Not Allowed", "Method not allowed."),
    };
    let mut out = format!(
        "HTTP/1.1 {}\r\nContent-Type: {}\r\nContent-Length: {}\r\n{}\
         X-Content-Type-Options: nosniff\r\nReferrer-Policy: no-referrer\r\n\
         X-Frame-Options: DENY\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n",
        reply.status,
        reply.kind,
        reply.body.len(),
        reply.headers,
    );
    if method == "GET" {
        out.push_str(&reply.body);
    }
    stream.write_all(out.as_bytes()).await?;
    stream.shutdown().await
}

fn route(
    path: &str,
    asked_at: &str,
    session: &Mutex<Option<Session>>,
    card: &HostCardSource,
) -> Reply {
    let path = path.split('?').next().unwrap_or_default();
    let (key, file) = if let Some(key) = path.strip_prefix("/join/") {
        (key, false)
    } else if let Some(key) = path
        .strip_prefix("/invite/")
        .and_then(|rest| rest.strip_suffix(INVITE_FILE_EXTENSION))
    {
        (key, true)
    } else {
        return Reply::plain("404 Not Found", "Not found.");
    };
    let (invite, left) = {
        let session = lock(session);
        let Some(session) = session
            .as_ref()
            .filter(|s| bool::from(s.key.as_bytes().ct_eq(key.as_bytes())))
        else {
            return Reply::plain("404 Not Found", "Invite not found.");
        };
        let left = session.ends.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Reply::plain("410 Gone", "This invite has ended. Ask for a new one.");
        }
        (invite_for(&session.invite, asked_at), left)
    };
    if file {
        return Reply {
            status: "200 OK",
            kind: "application/json; charset=utf-8",
            headers: format!(
                "Content-Disposition: attachment; filename=\"openwhisper{INVITE_FILE_EXTENSION}\"\r\n"
            ),
            body: invite.file(),
        };
    }
    let mut bytes = [0u8; 16];
    rand::rngs::OsRng.fill_bytes(&mut bytes);
    let nonce = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes);
    Reply {
        status: "200 OK",
        kind: "text/html; charset=utf-8",
        headers: format!(
            "Content-Security-Policy: default-src 'none'; style-src 'nonce-{nonce}'; \
             script-src 'nonce-{nonce}'; form-action 'none'; frame-ancestors 'none'; \
             base-uri 'none'\r\n"
        ),
        body: page(&invite, &card(), key, left, &nonce),
    }
}

/// Put the address the visitor used first, when it really is one of this host's. The Host header
/// is the visitor's word, so an unknown one never gets into the invite.
fn invite_for(invite: &InviteLink, asked_at: &str) -> InviteLink {
    let asked = asked_at.rsplit_once(':').map_or(asked_at, |(host, _)| host);
    let asked = asked.trim_start_matches('[').trim_end_matches(']');
    let mut invite = invite.clone();
    if let Some(at) = invite.alternates.iter().position(|a| a == asked) {
        std::mem::swap(&mut invite.alternates[at], &mut invite.host);
    }
    invite
}

fn escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#39;")
}

fn page(invite: &InviteLink, card: &HostCard, key: &str, left: Duration, nonce: &str) -> String {
    let name = escape(&invite.name);
    let link = invite.link();
    let shares: String = card
        .shares
        .iter()
        .map(|(what, on)| {
            format!(
                "<li class=\"{}\">{}<span>{}</span></li>",
                if *on { "on" } else { "" },
                escape(what),
                if *on { "On" } else { "Off" }
            )
        })
        .collect();
    let engine = if card.engine.is_empty() {
        String::new()
    } else {
        format!("<p>Speech engine: {}</p>", escape(&card.engine))
    };
    format!(
        r#"<!DOCTYPE html>
<html lang="en">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<title>Connect to {name}</title>
<style nonce="{nonce}">
body {{ margin: 0; padding: 28px 16px 48px; background: #f6f7f9; color: #14171f; font: 15px/1.5 system-ui, sans-serif; }}
main {{ max-width: 640px; margin: 0 auto; }}
h1 {{ margin: 0 0 4px; font-size: 26px; }}
h2 {{ margin: 0 0 6px; font-size: 17px; }}
p {{ margin: 0 0 12px; color: #596070; }}
section {{ margin-top: 16px; padding: 18px; background: #fff; border: 1px solid #dfe3ea; border-radius: 10px; }}
a.button, button {{ display: inline-block; margin: 0 8px 8px 0; padding: 9px 14px; border: 1px solid #c5cbd6; border-radius: 8px; background: #fff; color: #14171f; font: inherit; text-decoration: none; cursor: pointer; }}
a.main {{ background: #2458d3; border-color: #2458d3; color: #fff; font-weight: 600; }}
input {{ box-sizing: border-box; width: 100%; padding: 9px; border: 1px solid #c5cbd6; border-radius: 8px; font: 12px ui-monospace, monospace; }}
.pair {{ display: flex; flex-wrap: wrap; gap: 18px; align-items: center; margin-top: 14px; }}
.pair svg {{ width: 160px; height: 160px; }}
dl {{ display: grid; grid-template-columns: auto 1fr; gap: 4px 14px; margin: 0; flex: 1; }}
dt {{ color: #596070; }}
dd {{ margin: 0; font-family: ui-monospace, monospace; font-weight: 600; overflow-wrap: anywhere; }}
ul {{ margin: 0; padding: 0; list-style: none; }}
li {{ display: flex; justify-content: space-between; padding: 7px 0; border-top: 1px solid #eceff4; color: #596070; }}
li.on {{ color: #14171f; }}
li.on span {{ color: #15803d; font-weight: 600; }}
@media (prefers-color-scheme: dark) {{
body {{ background: #0f1218; color: #eef1f6; }}
section, a.button, button, input {{ background: #181c25; border-color: #2c3340; color: #eef1f6; }}
a.main {{ background: #3b6fe8; border-color: #3b6fe8; }}
p, dt, li {{ color: #9aa4b5; }}
li {{ border-color: #262c38; }}
li.on {{ color: #eef1f6; }}
li.on span {{ color: #4ade80; }}
}}
</style>
</head>
<body>
<main>
<h1>Connect to {name}</h1>
<p>This invite works for about {minutes} more minute{s}. {name} does the work; this computer needs no speech model or keys.</p>
<section>
<h2>1. Install OpenWhisper</h2>
<p>Skip this if it is already on this computer.</p>
<a class="button" href="{RELEASES_URL}">Get OpenWhisper</a>
</section>
<section>
<h2>2. Pair</h2>
<p>If the button does nothing, copy the invite and paste it in OpenWhisper under Settings, Remote engine.</p>
<a class="button main" href="{link}">Connect to {name}</a>
<button type="button" id="copy">Copy invite</button>
<a class="button" href="/invite/{key}{INVITE_FILE_EXTENSION}">Download invite file</a>
<input id="link" readonly value="{link}" aria-label="Invite link">
<div class="pair">
<dl>
<dt>Address</dt><dd>{address}</dd>
<dt>Pairing code</dt><dd>{code}</dd>
<dt>Host identity</dt><dd>{identity}</dd>
</dl>
{qr}
</div>
</section>
<section>
<h2>What {name} shares</h2>
{engine}
<ul>{shares}</ul>
</section>
</main>
<script nonce="{nonce}">
const link = document.getElementById("link");
const copy = document.getElementById("copy");
copy.addEventListener("click", () => {{
  link.select();
  copy.textContent = document.execCommand("copy") ? "Copied" : "Press Ctrl+C to copy";
}});
</script>
</body>
</html>
"#,
        minutes = left.as_secs().div_ceil(60),
        s = if left.as_secs() > 60 { "s" } else { "" },
        link = escape(&link),
        address = escape(&invite.address()),
        code = format_sas(&invite.code),
        identity = short_fingerprint(&invite.fingerprint, 4),
        qr = crate::qr::svg(&link).unwrap_or_default(),
    )
}
