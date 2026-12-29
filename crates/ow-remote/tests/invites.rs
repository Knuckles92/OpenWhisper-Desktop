//! Invites: the web page, and pairing with what it says.

use std::sync::Arc;
use std::time::Duration;

use ow_engine::backend::FakeSpeechBackend;
use ow_remote::RemoteError;
use ow_remote::client::RemoteClient;
use ow_remote::host::{RemoteHostConfig, RemoteHostServer};
use ow_remote::invite::InviteLink;
use ow_remote::invite_server::{HostCard, InviteServer};
use ow_remote::tls::HostIdentity;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

async fn host() -> RemoteHostServer {
    let identity = HostIdentity::generate("OpenWhisper", "Studio").unwrap();
    let cfg = RemoteHostConfig::new("127.0.0.1:0".parse().unwrap(), "Studio", identity);
    let host = RemoteHostServer::start(cfg, Arc::new(FakeSpeechBackend::new()))
        .await
        .unwrap();
    host.code_pairing()
        .open_with_code("246810".into(), Duration::from_secs(60));
    host
}

fn invite(host: &RemoteHostServer, first: &str, others: &[&str]) -> InviteLink {
    let others: Vec<String> = others.iter().map(ToString::to_string).collect();
    InviteLink::new(
        first,
        host.port(),
        host.fingerprint(),
        "246810",
        "<Studio> & Co",
        &others,
    )
    .unwrap()
}

async fn fetch(port: u16, request: &str) -> String {
    let mut stream = tokio::net::TcpStream::connect(("127.0.0.1", port))
        .await
        .unwrap();
    stream.write_all(request.as_bytes()).await.unwrap();
    let mut reply = String::new();
    stream.read_to_string(&mut reply).await.unwrap();
    reply
}

async fn get(port: u16, path: &str, at: &str) -> String {
    fetch(port, &format!("GET {path} HTTP/1.1\r\nHost: {at}\r\n\r\n")).await
}

fn path_of(url: &str) -> &str {
    &url[url.find("/join/").unwrap()..]
}

#[tokio::test]
async fn the_page_pairs_a_new_computer_and_ends_when_told() {
    let host = host().await;
    let card = Arc::new(|| HostCard {
        engine: "Parakeet <v3>".into(),
        shares: vec![("Speech".into(), true), ("Text cleanup".into(), false)],
    });
    let server = InviteServer::start("127.0.0.1:0".parse().unwrap(), card)
        .await
        .unwrap();
    assert!(server.active().is_none());
    let url = server.open(
        invite(&host, "127.0.0.1", &["192.168.7.7"]),
        Duration::from_secs(60),
    );
    let path = path_of(&url);
    let html = get(server.port(), path, "127.0.0.1").await;
    assert!(html.starts_with("HTTP/1.1 200 OK"));
    assert!(html.contains("Connect to &lt;Studio&gt; &amp; Co"));
    assert!(html.contains("Parakeet &lt;v3&gt;") && !html.contains("<Studio>"));
    assert!(html.contains("<svg") && html.contains("script-src 'nonce-"));

    // The file holds the same invite, and pairing with it works.
    let file = path.replace("/join/", "/invite/") + ".openwhisper-invite";
    let reply = get(server.port(), &file, "127.0.0.1").await;
    let read = InviteLink::parse(reply.split("\r\n\r\n").nth(1).unwrap()).unwrap();
    let (at, paired) = RemoteClient::default()
        .pair_with_invite(&read, "Laptop")
        .await
        .unwrap();
    assert_eq!(
        (at.as_str(), paired.host_name.as_str()),
        ("127.0.0.1", "Studio")
    );

    // A visitor who came by another of the host's addresses gets that one first; an address
    // that isn't the host's never gets in.
    let first_host = |reply: String| {
        let body = reply.split("\r\n\r\n").nth(1).unwrap().to_owned();
        InviteLink::parse(&body).unwrap().host
    };
    let by_other = get(server.port(), &file, "192.168.7.7:47822").await;
    assert_eq!(first_host(by_other), "192.168.7.7");
    let by_liar = get(server.port(), &file, "evil.example:47822").await;
    assert_eq!(first_host(by_liar), "127.0.0.1");

    for wrong in ["/", "/join/", "/join/nope", "/join/../secrets", "/invite/x"] {
        let reply = get(server.port(), wrong, "127.0.0.1").await;
        assert!(reply.starts_with("HTTP/1.1 404"), "{wrong}: {reply}");
    }
    let post = fetch(server.port(), &format!("POST {path} HTTP/1.1\r\n\r\n")).await;
    assert!(post.starts_with("HTTP/1.1 405"));
    server.close();
    assert!(server.active().is_none());
    let ended = get(server.port(), path, "127.0.0.1").await;
    assert!(ended.starts_with("HTTP/1.1 410"));
    host.stop().await;
}

#[tokio::test]
async fn an_unreachable_address_is_skipped_and_a_strangers_certificate_stops_it() {
    let host = host().await;
    let quick = RemoteClient::default().with_timeout(Duration::from_millis(500));
    let link = invite(&host, "127.0.0.2", &["127.0.0.1"]);
    let (at, _) = quick.pair_with_invite(&link, "Laptop").await.unwrap();
    assert!(at == "127.0.0.1" || at == "127.0.0.2");

    host.code_pairing()
        .open_with_code("246810".into(), Duration::from_secs(60));
    let mut link = invite(&host, "127.0.0.1", &[]);
    link.fingerprint = "AB".repeat(32);
    let stopped = quick.pair_with_invite(&link, "Laptop").await.unwrap_err();
    assert!(matches!(stopped, RemoteError::CertificateMismatch(_)));
    // The code never left, so it still works.
    assert_eq!(host.registry().list().len(), 1);
    let good = invite(&host, "127.0.0.1", &[]);
    quick.pair_with_invite(&good, "Laptop").await.unwrap();
    host.stop().await;
}
