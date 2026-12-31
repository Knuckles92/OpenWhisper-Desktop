mod common;

/// Runs only the desktop's ordinary OpenWhisper search. No pairing, credentials,
/// microphone, remote jobs, deep search, or machine identifiers in test output.
#[tokio::test]
#[ignore = "requires a network with an existing RustyWhisper engine"]
async fn discover_existing_openwhisper_engines() {
    let h = common::build_harness(vec![]);
    // The shared test harness deliberately reports Tailscale as uninstalled.
    // Only this opt-in test reads real status. Supply that exact snapshot to
    // the controller without enabling identity checks or changing the host.
    let status = ow_remote::tailscale::Tailnet::default().status(true).await;
    let online = status
        .peers
        .iter()
        .filter(|p| p.online && p.is_desktop())
        .count();
    eprintln!("Tailscale {}, online desktops {online}", status.state);
    let cli = ow_remote::FakeTailscaleCli {
        status: (*status).clone(),
        ..Default::default()
    };
    let controller = h.controller.with_tailscale_cli(std::sync::Arc::new(cli));
    let hosts = controller.scan_remote_hosts(false).await;
    let compatible = hosts.iter().filter(|h| h.compatible).count();
    let via_tailnet = hosts.iter().filter(|h| h.via_tailscale).count();
    eprintln!(
        "RustyWhisper hosts found {}, compatible {compatible}, via Tailscale {via_tailnet}",
        hosts.len()
    );
    assert!(compatible > 0, "No compatible host announced itself");
}
