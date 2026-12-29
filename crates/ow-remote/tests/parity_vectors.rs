//! Golden-vector parity tests for `ow-remote`.
//!
//! Covers all 7 upstream case modules in `tools/parity/cases/`:
//! 1. `tools/parity/cases/services.lan_address.py`
//! 2. `tools/parity/cases/services.remote_asr.protocol.py`
//! 3. `tools/parity/cases/services.remote_asr.discovery.py`
//! 4. `tools/parity/cases/services.remote_asr.settings.py`
//! 5. `tools/parity/cases/services.remote_asr.tailscale.py`
//! 6. `tools/parity/cases/services.remote_asr.activity.py`
//! 7. `tools/parity/cases/services.remote_asr.tailscale_whois.py`
//!
//! Preserves intentional contracts documented in `docs/port/differences.md`
//! (`a17-backup-transfer`, `a17-direct-history`, `a17-host-mcp-link`,
//! `a17-no-precision-control`, `a17-paired-mcp`, `a17-retention`).

use std::sync::Arc;

use ow_remote::activity::{FakeActivityClock, HostActivity, empty_snapshot};
use ow_remote::discovery::{
    DiscoveryHostInfo, FakeTailscaleCli, LanCard, allowed_sender, broadcast_targets, encode_reply,
    is_tailscale_address, make_query, own_tailscale_device, parse_query, parse_reply,
    parse_tailscale_status, parse_tailscale_whois, sweep_addresses,
};
use ow_remote::lan_address::{
    LanInterface, LanKind, best_lan_address_from, classify_interface, discover_lan_ipv4_from,
    is_usable_ipv4, local_ipv4_addresses_from, prefix_length,
};
use ow_remote::pairing::{
    PAIRING_ROUTES, RECORD_LOCATIONS, TOKEN_CREDENTIAL, load_client_pairing,
    remember_host_addresses_for_pairing, rename_client_host_pairing, token_credential,
};
use ow_remote::wire::{
    CLOSE_BAD_REQUEST, CLOSE_BUSY, CLOSE_ENGINE_CHANGED, CLOSE_TIMEOUT, CLOSE_UNAUTHORIZED,
    CODE_ENGINE_RELOADING, DEFAULT_PORT, ENGINE_PATH, MAX_AUDIO_BYTES, MAX_AUDIO_SECONDS,
    MAX_HEADER_BYTES, MAX_HINT_CHARS, MAX_HINT_PHRASES, MAX_NAME, MAX_REPLY_BYTES,
    MAX_REQUEST_BYTES, PAIRING_NONCE_BYTES, PROTOCOL_VERSION, QUERY_BYTES, QUERY_MAGIC,
    REPLY_MAGIC, SAMPLE_RATE, SAS_DIGITS, certificate_fingerprint, clean_name, decode_audio,
    dumps_compact, encode_audio, format_address, format_sas, header_phrases, hex_decode,
    hex_encode_lower, pack_audio_request, pack_payload_request, pack_request, pairing_commitment,
    pairing_sas, parse_address, payload_audio, short_fingerprint, token_digest, unpack_frame,
};
use serde_json::{Value, json};

// ===========================================================================
// 1. tools/parity/cases/services.lan_address.py
// ===========================================================================

fn iface(
    name: &str,
    address: &str,
    prefix: u8,
    point_to_point: bool,
    description: &str,
    if_type: Option<u32>,
) -> LanInterface {
    LanInterface {
        name: name.to_owned(),
        address: address.to_owned(),
        prefix,
        point_to_point,
        description: description.to_owned(),
        if_type,
    }
}

fn arch_laptop_interfaces() -> Vec<LanInterface> {
    vec![
        iface("wlo1", "192.168.0.118", 24, false, "", None),
        iface("tailscale0", "100.82.22.3", 32, true, "", None),
        iface("br-7ba443d1c480", "172.18.0.1", 16, false, "", None),
        iface("docker0", "172.17.0.1", 16, false, "", None),
        iface("proton0", "10.2.0.2", 32, true, "", None),
    ]
}

fn windows_desktop_interfaces() -> Vec<LanInterface> {
    vec![
        iface(
            "Tailscale",
            "100.65.148.53",
            32,
            false,
            "Tailscale Tunnel",
            Some(53),
        ),
        iface(
            "Ethernet",
            "192.168.0.206",
            24,
            false,
            "Realtek(R) PCI(e) Ethernet Controller",
            Some(6),
        ),
        iface(
            "vEthernet (WSL (Hyper-V firewall))",
            "172.21.32.1",
            20,
            false,
            "Hyper-V Virtual Ethernet Adapter",
            Some(6),
        ),
        iface(
            "ProtonVPN",
            "10.2.0.2",
            32,
            false,
            "ProtonVPN Tunnel",
            Some(53),
        ),
    ]
}

#[test]
fn lan_address_usable_and_prefix_length_golden_vectors() {
    let usable_cases = [
        ("192.168.0.118", true),
        ("10.0.0.1", true),
        ("8.8.8.8", true),
        ("100.64.0.1", true),
        ("127.0.0.1", false),
        ("127.1.2.3", false),
        ("0.0.0.0", false),
        ("169.254.1.1", false),
        ("224.0.0.1", false),
        ("239.255.255.250", false),
        ("255.255.255.255", false),
        ("240.0.0.1", false),
        ("::1", false),
        ("fe80::1", false),
        ("2001:db8::1", false),
        ("::ffff:192.168.0.1", false),
        ("", false),
        ("junk", false),
        ("192.168.0.1%3", false),
        ("192.168.000.1", false),
        ("1.2.3", false),
        (" 10.0.0.1", false),
        ("10.0.0.256", false),
    ];
    for (addr, expected) in usable_cases {
        assert_eq!(is_usable_ipv4(addr), expected, "usable({addr:?})");
    }

    let mask_cases: &[([u8; 4], u8)] = &[
        ([255, 255, 255, 0], 24),
        ([255, 255, 0, 0], 16),
        ([255, 255, 255, 255], 32),
        ([0, 0, 0, 0], 0),
        ([255, 255, 240, 0], 20),
        ([255, 0, 255, 0], 0),
        ([128, 0, 0, 0], 1),
        ([255, 255, 255, 252], 30),
    ];
    for &(mask, expected) in mask_cases {
        assert_eq!(prefix_length(&mask), expected, "prefix_length({mask:?})");
    }
}

#[test]
fn lan_address_classify_and_ranking_golden_vectors() {
    // Arch laptop adapters
    let arch = arch_laptop_interfaces();
    assert_eq!(classify_interface(&arch[0]).unwrap().kind, LanKind::Lan);
    assert_eq!(
        classify_interface(&arch[1]).unwrap().kind,
        LanKind::Tailscale
    );
    assert_eq!(classify_interface(&arch[2]).unwrap().kind, LanKind::Virtual);
    assert_eq!(classify_interface(&arch[3]).unwrap().kind, LanKind::Virtual);
    assert_eq!(classify_interface(&arch[4]).unwrap().kind, LanKind::Vpn);

    // Windows desktop adapters + physical NIC flag
    let win = windows_desktop_interfaces();
    assert_eq!(
        classify_interface(&win[0]).unwrap().kind,
        LanKind::Tailscale
    );
    let eth = classify_interface(&win[1]).unwrap();
    assert_eq!(eth.kind, LanKind::Lan);
    assert!(eth.physical);
    assert!(eth.is_private());
    assert_eq!(classify_interface(&win[2]).unwrap().kind, LanKind::Virtual);
    assert_eq!(classify_interface(&win[3]).unwrap().kind, LanKind::Vpn);

    // Edge adapters from WINDOWS_MORE, POSIX_MORE, and _CLASSIFY
    assert!(
        classify_interface(&iface(
            "Wi-Fi",
            "192.168.1.23",
            24,
            false,
            "Intel(R) Wi-Fi 6 AX201 160MHz",
            Some(71)
        ))
        .unwrap()
        .physical
    );
    assert_eq!(
        classify_interface(&iface(
            "OpenVPN TAP",
            "10.8.0.6",
            24,
            false,
            "TAP-Windows Adapter V9",
            Some(6)
        ))
        .unwrap()
        .kind,
        LanKind::Vpn
    );
    assert_eq!(
        classify_interface(&iface(
            "Ethernet 3",
            "192.168.56.1",
            24,
            false,
            "VirtualBox Host-Only Ethernet Adapter",
            Some(6)
        ))
        .unwrap()
        .kind,
        LanKind::Virtual
    );
    assert_eq!(
        classify_interface(&iface(
            "Wi-Fi",
            "192.168.5.9",
            24,
            false,
            "Npcap Loopback Adapter",
            Some(71)
        ))
        .unwrap()
        .kind,
        LanKind::Virtual
    );
    assert_eq!(
        classify_interface(&iface("eth0", "100.64.0.1", 24, false, "", None))
            .unwrap()
            .kind,
        LanKind::Tailscale
    );
    assert_eq!(
        classify_interface(&iface("eth0", "100.128.0.1", 24, false, "", None))
            .unwrap()
            .kind,
        LanKind::Lan
    );
    assert_eq!(
        classify_interface(&iface("TailScale-x", "192.168.5.5", 24, false, "", None))
            .unwrap()
            .kind,
        LanKind::Tailscale
    );
    assert_eq!(
        classify_interface(&iface(
            "eth9",
            "192.168.5.6",
            24,
            false,
            "my TAILSCALE",
            None
        ))
        .unwrap()
        .kind,
        LanKind::Tailscale
    );
    assert_eq!(
        classify_interface(&iface("eth2", "10.10.10.10", 32, false, "", None))
            .unwrap()
            .kind,
        LanKind::Vpn
    );
    assert_eq!(
        classify_interface(&iface("UTUN3", "10.12.0.1", 24, false, "", None))
            .unwrap()
            .kind,
        LanKind::Vpn
    );
    assert_eq!(
        classify_interface(&iface("zt7nnig26", "10.147.17.5", 24, false, "", None))
            .unwrap()
            .kind,
        LanKind::Vpn
    );
    assert_eq!(
        classify_interface(&iface("Bridge0", "192.168.2.1", 24, false, "", None))
            .unwrap()
            .kind,
        LanKind::Virtual
    );
    assert_eq!(
        classify_interface(&iface("awdl0", "192.168.3.1", 24, false, "", None))
            .unwrap()
            .kind,
        LanKind::Virtual
    );
    assert!(classify_interface(&iface("lo", "127.0.0.1", 8, false, "", None)).is_none());
    assert!(classify_interface(&iface("eth0", "169.254.1.1", 16, false, "", None)).is_none());
    assert!(classify_interface(&iface("Ethernet", "fe80::1", 64, false, "", None)).is_none());

    // LAN wins over VPN even when VPN holds the default route
    assert_eq!(
        discover_lan_ipv4_from(Some(&arch), Some("10.2.0.2"), &[]).as_deref(),
        Some("192.168.0.118")
    );
    assert_eq!(
        discover_lan_ipv4_from(Some(&win), Some("10.2.0.2"), &[]).as_deref(),
        Some("192.168.0.206")
    );

    // Only VPN + Docker bridge -> VPN offered; only Docker/Tailscale -> None
    assert_eq!(
        best_lan_address_from(
            Some(&[arch[4].clone(), arch[3].clone()]),
            Some("10.2.0.2"),
            &[]
        )
        .unwrap()
        .kind,
        LanKind::Vpn
    );
    assert!(best_lan_address_from(Some(&[arch[3].clone()]), None, &[]).is_none());
    assert!(best_lan_address_from(Some(&[arch[2].clone(), arch[1].clone()]), None, &[]).is_none());

    // Default route breaks tie between two LAN interfaces; private beats public
    let two_lans = vec![
        iface("eth0", "192.168.1.5", 24, false, "", None),
        iface("eth1", "10.0.0.8", 24, false, "", None),
    ];
    assert_eq!(
        discover_lan_ipv4_from(Some(&two_lans), Some("10.0.0.8"), &[]).as_deref(),
        Some("10.0.0.8")
    );
    let pub_and_priv = vec![
        iface("eth0", "8.8.8.8", 24, false, "", None),
        iface("eth1", "192.168.7.7", 24, false, "", None),
    ];
    assert_eq!(
        discover_lan_ipv4_from(Some(&pub_and_priv), Some("8.8.8.8"), &[]).as_deref(),
        Some("192.168.7.7")
    );

    // Physical card beats non-physical card on tie
    let phys_tie = vec![
        iface("Other", "10.0.0.9", 24, false, "NIC", Some(1)),
        iface("Ethernet", "10.0.0.8", 24, false, "NIC", Some(6)),
    ];
    assert_eq!(
        discover_lan_ipv4_from(Some(&phys_tie), None, &[]).as_deref(),
        Some("10.0.0.8")
    );

    // Fallback when listing is None or empty: route first, then hostname; loopback skipped
    assert_eq!(
        discover_lan_ipv4_from(None, Some("192.168.1.44"), &["127.0.1.1"]).as_deref(),
        Some("192.168.1.44")
    );
    assert_eq!(
        discover_lan_ipv4_from(Some(&[]), Some("127.0.0.1"), &["127.0.1.1", "10.0.0.8"]).as_deref(),
        Some("10.0.0.8")
    );
    assert!(discover_lan_ipv4_from(None, Some("0.0.0.0"), &["224.0.0.1", "::1"]).is_none());

    // Listed computer never consults hostname, but missed route probe is added
    let missed_route = local_ipv4_addresses_from(
        Some(&[arch[3].clone()]),
        Some("192.168.0.50"),
        &["10.99.99.99"],
    );
    assert_eq!(missed_route[0].address, "192.168.0.50");
    assert!(!missed_route.iter().any(|a| a.address == "10.99.99.99"));

    // Duplicates and unusable listed addresses are dropped
    let dup_list = vec![
        iface("eth0", "192.168.1.5", 24, false, "", None),
        iface("eth0:1", "192.168.1.5", 24, false, "", None),
        iface("lo", "127.0.0.1", 8, false, "", None),
        iface("apipa", "169.254.3.4", 16, false, "", None),
        iface("none", "0.0.0.0", 0, false, "", None),
    ];
    let ranked = local_ipv4_addresses_from(Some(&dup_list), None, &[]);
    assert_eq!(ranked.len(), 1);
    assert_eq!(ranked[0].address, "192.168.1.5");
}

// ===========================================================================
// 2. tools/parity/cases/services.remote_asr.protocol.py
// ===========================================================================

#[test]
fn remote_protocol_constants_and_pcm16_golden_vectors() {
    assert_eq!(PROTOCOL_VERSION, 1);
    assert_eq!(DEFAULT_PORT, 47821);
    assert_eq!(ENGINE_PATH, "/openwhisper/v1/engine");
    assert_eq!(SAMPLE_RATE, 16_000);
    assert_eq!(MAX_AUDIO_SECONDS, 120);
    assert_eq!(MAX_HEADER_BYTES, 65_536);
    assert_eq!(MAX_AUDIO_BYTES, 3_840_000);
    assert_eq!(MAX_REQUEST_BYTES, 4 + 65_536 + 3_840_000);
    assert_eq!(MAX_REPLY_BYTES, 8 * 1024 * 1024);
    assert_eq!(CLOSE_UNAUTHORIZED, 4401);
    assert_eq!(CLOSE_BAD_REQUEST, 4400);
    assert_eq!(CLOSE_TIMEOUT, 4408);
    assert_eq!(CLOSE_ENGINE_CHANGED, 4409);
    assert_eq!(CLOSE_BUSY, 4429);
    assert_eq!(CODE_ENGINE_RELOADING, "engine_reloading");
    assert_eq!(MAX_NAME, 60);
    assert_eq!(MAX_HINT_PHRASES, 50);
    assert_eq!(MAX_HINT_CHARS, 64);
    assert_eq!(PAIRING_NONCE_BYTES, 32);
    assert_eq!(SAS_DIGITS, 6);

    // Half-to-even ties from _HALF_TIES
    let half_ties: [f32; 9] = [
        0.5 / 32768.0,
        1.5 / 32768.0,
        2.5 / 32768.0,
        -0.5 / 32768.0,
        -1.5 / 32768.0,
        -2.5 / 32768.0,
        32766.5 / 32768.0,
        -32767.5 / 32768.0,
        32767.5 / 32768.0,
    ];
    let encoded_ties = encode_audio(&half_ties);
    let expected_i16: [i16; 9] = [0, 2, 2, 0, -2, -2, 32766, -32768, 32767];
    let expected_bytes: Vec<u8> = expected_i16.iter().flat_map(|v| v.to_le_bytes()).collect();
    assert_eq!(encoded_ties, expected_bytes);

    // Infinity & extreme values clip cleanly
    let extremes = encode_audio(&[f32::INFINITY, f32::NEG_INFINITY, 1e30, -1e30]);
    let expected_ext: Vec<u8> = [32767i16, -32768, 32767, -32768]
        .iter()
        .flat_map(|v| v.to_le_bytes())
        .collect();
    assert_eq!(extremes, expected_ext);

    // Decode exact vectors & odd byte count refusal
    assert_eq!(decode_audio(&[]).unwrap(), Vec::<f32>::new());
    assert_eq!(decode_audio(&[0x00, 0x80]).unwrap(), vec![-1.0]);
    assert_eq!(
        decode_audio(&[0xff, 0x7f]).unwrap(),
        vec![32767.0 / 32768.0]
    );
    assert_eq!(
        decode_audio(&[0x00]).unwrap_err().to_string(),
        "Audio payload has an odd byte count"
    );

    // payload_audio exact boundary (3,840,000 ok; 3,840,001 & 3,840,002 rejected)
    assert_eq!(
        payload_audio(&vec![0u8; 3_840_000]).unwrap().len(),
        1_920_000
    );
    assert_eq!(
        payload_audio(&vec![0u8; 3_840_001])
            .unwrap_err()
            .to_string(),
        "Request audio is too long"
    );
    assert_eq!(
        payload_audio(&vec![0u8; 3_840_002])
            .unwrap_err()
            .to_string(),
        "Request audio is too long"
    );
    assert_eq!(
        payload_audio(&vec![0u8; 3_839_999])
            .unwrap_err()
            .to_string(),
        "Audio payload has an odd byte count"
    );
}

#[test]
fn remote_protocol_framing_size_boundaries_and_refusals() {
    // ASCII-escaped compact JSON header + audio/payload packing
    let unicode_hdr = json!({
        "device_name": "Zo\u{00eb}'s \u{1F4BB} laptop",
        "op": "x",
        "text": "\u{6f22}\u{5b57} e\u{0301} \u{00e9}"
    });
    let compact = dumps_compact(&unicode_hdr).unwrap();
    assert!(compact.is_ascii());
    assert!(compact.contains("\\ud83d\\udcbb"));
    assert!(compact.contains("\\u00eb"));

    let audio_frame = pack_audio_request(&json!({"op": "transcribe"}), &[0.0, 0.5, -0.5]).unwrap();
    let unpacked = unpack_frame(&audio_frame, true).unwrap();
    assert_eq!(unpacked.header, json!({"op": "transcribe"}));
    assert_eq!(unpacked.payload.len(), 6);

    let payload_frame = pack_payload_request(
        &json!({"op": "records_put", "record_id": "r1", "name": "audio.wav"}),
        &[1, 2, 3],
    )
    .unwrap();
    assert_eq!(
        unpack_frame(&payload_frame, true).unwrap().payload,
        vec![1, 2, 3]
    );

    // 64 KiB header boundary (`{"phrases":[""]}` = 16 bytes)
    assert!(pack_request(&json!({"phrases": ["x".repeat(65_520)]})).is_ok());
    assert_eq!(
        pack_request(&json!({"phrases": ["x".repeat(65_521)]}))
            .unwrap_err()
            .to_string(),
        "Request header is too large"
    );
    // Non-ASCII `\u00e9` expands to 6 ASCII bytes: 16 + 10920*6 = 65536 (ok), 10921 -> too large
    assert!(pack_request(&json!({"phrases": ["\u{00e9}".repeat(10_920)]})).is_ok());
    assert!(pack_request(&json!({"phrases": ["\u{00e9}".repeat(10_921)]})).is_err());
    // Astral `\u{1F4BB}` expands to 12 ASCII bytes: 16 + 5460*12 = 65536 (ok), 5461 -> too large
    assert!(pack_request(&json!({"phrases": ["\u{1F4BB}".repeat(5_460)]})).is_ok());
    assert!(pack_request(&json!({"phrases": ["\u{1F4BB}".repeat(5_461)]})).is_err());

    // Unpack exact 65536 vs 65537 boundary & invalid lengths
    let mut exact_64k = Vec::with_capacity(4 + 65_536 + 3);
    exact_64k.extend_from_slice(&65_536u32.to_be_bytes());
    exact_64k.push(b'{');
    exact_64k.extend(std::iter::repeat_n(b' ', 65_534));
    exact_64k.push(b'}');
    exact_64k.extend_from_slice(&[0, 0, 0]);
    let ok_64k = unpack_frame(&exact_64k, true).unwrap();
    assert_eq!(ok_64k.header, json!({}));
    assert_eq!(ok_64k.payload.len(), 3);

    let mut over_64k = Vec::with_capacity(4 + 65_537);
    over_64k.extend_from_slice(&65_537u32.to_be_bytes());
    over_64k.push(b'{');
    over_64k.extend(std::iter::repeat_n(b' ', 65_535));
    over_64k.push(b'}');
    assert_eq!(
        unpack_frame(&over_64k, true).unwrap_err().to_string(),
        "Request header length is invalid"
    );

    // Refusals: non-binary, truncated, zero-length, non-JSON, non-object, invalid UTF-8
    assert_eq!(
        unpack_frame(b"text frame", false).unwrap_err().to_string(),
        "Requests must be binary frames"
    );
    assert_eq!(
        unpack_frame(&[], true).unwrap_err().to_string(),
        "Request frame is truncated"
    );
    assert_eq!(
        unpack_frame(&[0, 0, 0, 0], true).unwrap_err().to_string(),
        "Request header is not JSON"
    );
    assert_eq!(
        unpack_frame(&[0, 0, 0, 4, b'n', b'u', b'l', b'l'], true)
            .unwrap_err()
            .to_string(),
        "Request header must be an object"
    );
    assert_eq!(
        unpack_frame(&[0, 0, 0, 3, b'[', b'1', b']'], true)
            .unwrap_err()
            .to_string(),
        "Request header must be an object"
    );
    assert_eq!(
        unpack_frame(
            &[0, 0, 0, 8, b'{', b'"', b'a', b'"', b':', b'"', 0xff, b'"'],
            true
        )
        .unwrap_err()
        .to_string(),
        "Request header is not JSON"
    );
}

#[test]
fn remote_protocol_phrases_names_fingerprints_sas_and_addresses() {
    // header_phrases: whitespace collapse (incl. \x1c..\x1f), 64/65 char limit, 50 phrase cap
    assert_eq!(
        header_phrases(&json!({"phrases": ["Ksenia", "  Kuber   netes "]})),
        vec!["Ksenia", "Kuber netes"]
    );
    assert!(header_phrases(&json!({"phrases": "Ksenia"})).is_empty());
    assert!(
        header_phrases(&json!({"phrases": [null, 3, "", "  ", true, ["x"], {"y": 1}]})).is_empty()
    );
    assert_eq!(
        header_phrases(&json!({
            "phrases": [
                "x".repeat(64),
                "y".repeat(65),
                "\u{00e9}".repeat(64),
                "\u{00e9}".repeat(65),
                "\u{1F4BB}".repeat(64)
            ]
        })),
        vec![
            "x".repeat(64),
            "\u{00e9}".repeat(64),
            "\u{1F4BB}".repeat(64)
        ]
    );
    let mut sixty = vec!["x".repeat(65)];
    sixty.extend((0..60).map(|i| format!("w{i}")));
    let capped = header_phrases(&json!({"phrases": sixty}));
    assert_eq!(capped.len(), 50);
    assert_eq!(capped[0], "w0");
    assert_eq!(capped[49], "w49");
    assert_eq!(
        header_phrases(
            &json!({"phrases": ["a\tb\nc\u{00a0}d\u{2003}e\u{3000}f", "\u{200b}", " \x1c\x1d\x1e\x1f "]})
        ),
        vec!["a b c d e f", "\u{200b}"]
    );

    // certificate_fingerprint, short_fingerprint, token_digest
    assert_eq!(
        certificate_fingerprint(&[]),
        "E3B0C44298FC1C149AFBF4C8996FB92427AE41E4649B934CA495991B7852B855"
    );
    assert_eq!(
        short_fingerprint(&"ab".repeat(32), 5),
        "ABAB-ABAB-ABAB-ABAB-ABAB"
    );
    assert_eq!(short_fingerprint("ab-cd:ef 01", 5), "ABCD-EF01");
    assert_eq!(short_fingerprint(&"ab".repeat(32), 0), "");
    assert_eq!(short_fingerprint(&"ab".repeat(32), 1), "ABAB");
    assert_eq!(
        token_digest(""),
        "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
    );

    // clean_name: Python str.isprintable() parity (drops \x00, \x1b, \t, \n, \u00a0, \u200b, \u2028, \u3000)
    assert_eq!(clean_name("  devbox  "), "devbox");
    assert_eq!(clean_name("dev\x00box\x1b"), "devbox");
    assert_eq!(
        clean_name("Zo\u{00eb} \u{1F4BB} laptop"),
        "Zo\u{00eb} \u{1F4BB} laptop"
    );
    assert_eq!(clean_name(&"a".repeat(70)).chars().count(), 60);
    assert_eq!(clean_name(&"\u{00e9}".repeat(61)).chars().count(), 60);
    assert_eq!(clean_name("\u{200b} x \u{2028}"), "x");
    assert_eq!(clean_name("\t\n"), "");
    assert_eq!(clean_name("x\u{00a0}y"), "xy");
    assert_eq!(clean_name("\u{00a0}x\u{00a0}"), "x");
    assert_eq!(clean_name("  \u{3000}name\u{3000} "), "name");
    assert_eq!(clean_name("line\nbreak"), "linebreak");

    // pairing_commitment, pairing_sas, format_sas
    let h_nonce = [0x68u8; 32];
    let c_nonce = [0x63u8; 32];
    assert_eq!(pairing_commitment(&h_nonce).len(), 64);
    let sas_upper = pairing_sas(&h_nonce, &c_nonce, &"AB".repeat(32));
    let sas_lower = pairing_sas(&h_nonce, &c_nonce, &"ab".repeat(32));
    assert_eq!(sas_upper, sas_lower);
    // \u00df uppercases to "SS" (ASCII); \u0131 uppercases to "I" (ASCII); emoji -> '?'
    assert_eq!(
        pairing_sas(&h_nonce, &c_nonce, "\u{00df}"),
        pairing_sas(&h_nonce, &c_nonce, "SS")
    );
    assert_eq!(
        pairing_sas(&h_nonce, &c_nonce, "\u{0131}"),
        pairing_sas(&h_nonce, &c_nonce, "I")
    );
    assert_eq!(
        pairing_sas(&h_nonce, &c_nonce, "\u{1F4BB}"),
        pairing_sas(&h_nonce, &c_nonce, "?")
    );
    assert_eq!(format_sas("123456"), "123 456");
    assert_eq!(format_sas("12345"), "12345");
    assert_eq!(format_sas("1234567"), "1234567");
    assert_eq!(format_sas(""), "");
    assert_eq!(format_sas("000000"), "000 000");

    // parse_address & format_address
    assert_eq!(
        parse_address("devbox", DEFAULT_PORT).unwrap(),
        ("devbox".into(), 47821)
    );
    assert_eq!(
        parse_address("192.168.1.20:5000", DEFAULT_PORT).unwrap(),
        ("192.168.1.20".into(), 5000)
    );
    assert_eq!(
        parse_address("[fe80::1]:6000", DEFAULT_PORT).unwrap(),
        ("fe80::1".into(), 6000)
    );
    assert_eq!(
        parse_address("fe80::1", DEFAULT_PORT).unwrap(),
        ("fe80::1".into(), 47821)
    );
    assert_eq!(
        parse_address("https://devbox.local:7000/whatever", DEFAULT_PORT).unwrap(),
        ("devbox.local".into(), 7000)
    );
    assert_eq!(
        parse_address("WSS://Host:80", DEFAULT_PORT).unwrap(),
        ("Host".into(), 80)
    );
    assert_eq!(
        parse_address("ws://[fe80::1%3]:9/x", DEFAULT_PORT).unwrap(),
        ("fe80::1%3".into(), 9)
    );
    assert_eq!(
        parse_address("host:+5", DEFAULT_PORT).unwrap(),
        ("host".into(), 5)
    );
    assert_eq!(
        parse_address("host: 7 ", DEFAULT_PORT).unwrap(),
        ("host".into(), 7)
    );
    assert_eq!(
        parse_address("host:1_000", DEFAULT_PORT).unwrap(),
        ("host".into(), 1000)
    );
    assert_eq!(
        parse_address("host:\u{0663}", DEFAULT_PORT).unwrap(),
        ("host".into(), 3)
    );
    assert_eq!(
        parse_address("host:65535", DEFAULT_PORT).unwrap(),
        ("host".into(), 65535)
    );
    assert_eq!(
        parse_address("devbox", 8000).unwrap(),
        ("devbox".into(), 8000)
    );
    assert_eq!(
        parse_address("devbox:9", 8000).unwrap(),
        ("devbox".into(), 9)
    );

    // Exact error texts
    assert_eq!(
        parse_address("", DEFAULT_PORT).unwrap_err().to_string(),
        "Enter the host's address, such as 192.168.1.20 or devbox.local"
    );
    assert_eq!(
        parse_address("[fe80::1", DEFAULT_PORT)
            .unwrap_err()
            .to_string(),
        "The IPv6 address is missing its closing bracket"
    );
    assert_eq!(
        parse_address("[::1]x", DEFAULT_PORT)
            .unwrap_err()
            .to_string(),
        "Put the port after the bracket, as in [fe80::1]:47821"
    );
    assert_eq!(
        parse_address("host:notaport", DEFAULT_PORT)
            .unwrap_err()
            .to_string(),
        "The port must be a number"
    );
    assert_eq!(
        parse_address("host:\u{00b2}", DEFAULT_PORT)
            .unwrap_err()
            .to_string(),
        "The port must be a number"
    );
    assert_eq!(
        parse_address(&format!("host:1{}", "0".repeat(5000)), DEFAULT_PORT)
            .unwrap_err()
            .to_string(),
        "The port must be a number"
    );
    assert_eq!(
        parse_address("host:0", DEFAULT_PORT)
            .unwrap_err()
            .to_string(),
        "The port must be between 1 and 65535"
    );
    assert_eq!(
        parse_address("host:65536", DEFAULT_PORT)
            .unwrap_err()
            .to_string(),
        "The port must be between 1 and 65535"
    );
    assert_eq!(
        parse_address("host:-1", DEFAULT_PORT)
            .unwrap_err()
            .to_string(),
        "The port must be between 1 and 65535"
    );
    assert_eq!(
        parse_address("host:99999999999999999999999", DEFAULT_PORT)
            .unwrap_err()
            .to_string(),
        "The port must be between 1 and 65535"
    );
    assert_eq!(
        parse_address("a b", DEFAULT_PORT).unwrap_err().to_string(),
        "The host's address is not valid"
    );
    assert_eq!(
        parse_address("host\u{00a0}x", DEFAULT_PORT)
            .unwrap_err()
            .to_string(),
        "The host's address is not valid"
    );

    assert_eq!(format_address("devbox", 47821), "devbox:47821");
    assert_eq!(format_address("fe80::1", 1), "[fe80::1]:1");
    assert_eq!(format_address("::1", 47821), "[::1]:47821");
}

// ===========================================================================
// 3. tools/parity/cases/services.remote_asr.discovery.py
// ===========================================================================

#[test]
fn remote_discovery_query_reply_sender_broadcast_and_sweep_golden_vectors() {
    let nonce = [0x6eu8; 16];
    let other = [0x6fu8; 16];
    let fp = "AB".repeat(32);

    // make_query / parse_query exact padding and length checks
    let q = make_query(&nonce);
    assert_eq!(q.len(), QUERY_BYTES);
    assert!(q.starts_with(QUERY_MAGIC));
    assert_eq!(parse_query(&q).as_deref(), Some(nonce.as_slice()));
    assert!(parse_query(&q[..511]).is_none());
    let mut longer = q.clone();
    longer.push(0);
    assert_eq!(parse_query(&longer).as_deref(), Some(nonce.as_slice()));
    let wrong_magic = [b"OWHISPER?2".as_slice(), &nonce, &[0u8; 486]].concat();
    assert!(parse_query(&wrong_magic).is_none());

    // encode_reply 3-stage trim (full, minimal engine, 16-char name, and unencodable >512)
    let base_info = DiscoveryHostInfo {
        name: "devbox".into(),
        port: 47821,
        fingerprint: fp.clone(),
        approval: true,
        engine: json!({"label": "Parakeet TDT 0.6B v3", "device": "cuda", "available": true, "family": "parakeet"}),
    };
    let enc = encode_reply(&nonce, &base_info).unwrap();
    assert!(enc.len() <= QUERY_BYTES);
    assert!(enc.starts_with(REPLY_MAGIC));
    let parsed = parse_reply(&enc, &nonce, "192.168.1.20").unwrap();
    assert_eq!(parsed.where_str(), "192.168.1.20:47821");
    assert!(parsed.compatible());
    assert!(parse_reply(&enc, &other, "192.168.1.20").is_none());

    // CJK 60-char name + long label triggers stage-3 name trim to 16 chars
    let cjk_info = DiscoveryHostInfo {
        name: "\u{6f22}".repeat(60),
        port: 47821,
        fingerprint: fp.clone(),
        approval: true,
        engine: json!({"label": "L".repeat(300), "available": true}),
    };
    let cjk_enc = encode_reply(&nonce, &cjk_info).unwrap();
    assert!(cjk_enc.len() <= QUERY_BYTES);
    let cjk_parsed = parse_reply(&cjk_enc, &nonce, "10.0.0.1").unwrap();
    assert_eq!(cjk_parsed.host_name.chars().count(), 16);

    // 600-char fingerprint cannot fit 512 bytes even after stage 3 -> None
    let impossible = DiscoveryHostInfo {
        fingerprint: "F".repeat(600),
        ..base_info
    };
    assert!(encode_reply(&nonce, &impossible).is_none());

    // parse_reply coercion & rejection edge cases
    let make_reply = |obj: Value| -> Vec<u8> {
        let body = serde_json::to_string(&obj).unwrap();
        [REPLY_MAGIC, body.as_bytes()].concat()
    };
    let nonce_hex = hex_encode_lower(&nonce);
    assert!(
        parse_reply(
            &make_reply(json!({"n": nonce_hex, "fp": "not hex", "port": 47821})),
            &nonce,
            "x"
        )
        .is_none()
    );
    assert!(
        parse_reply(
            &make_reply(json!({"n": nonce_hex, "fp": fp, "port": 0})),
            &nonce,
            "x"
        )
        .is_none()
    );
    assert!(
        parse_reply(
            &make_reply(json!({"n": nonce_hex, "fp": fp, "port": 65536})),
            &nonce,
            "x"
        )
        .is_none()
    );
    assert!(
        parse_reply(
            &make_reply(json!({"n": nonce_hex, "fp": fp, "port": true})),
            &nonce,
            "x"
        )
        .is_none()
    );
    assert!(
        parse_reply(
            &make_reply(json!({"n": nonce_hex, "fp": fp, "port": 47821.0})),
            &nonce,
            "x"
        )
        .is_none()
    );
    assert!(
        parse_reply(
            &make_reply(json!({"n": nonce_hex, "fp": fp, "port": "47821"})),
            &nonce,
            "x"
        )
        .is_none()
    );

    let p_str = parse_reply(&make_reply(json!({"n": nonce_hex, "fp": "ab".repeat(32), "port": 65535, "protocol": "2", "approval": "true", "name": "  dev\x00box\u{200b}  "})), &nonce, "x").unwrap();
    assert_eq!(p_str.fingerprint, fp);
    assert_eq!(p_str.protocol, 2);
    assert!(!p_str.compatible());
    assert!(p_str.approval);
    assert_eq!(p_str.host_name, "devbox");

    assert!(
        parse_reply(
            &make_reply(json!({"n": nonce_hex, "fp": fp, "port": 1, "protocol": null})),
            &nonce,
            "x"
        )
        .is_none()
    );
    assert!(
        parse_reply(
            &make_reply(json!({"n": nonce_hex, "fp": fp, "port": 1, "protocol": "x"})),
            &nonce,
            "x"
        )
        .is_none()
    );
    let p_missing_proto = parse_reply(
        &make_reply(json!({"n": nonce_hex, "fp": fp, "port": 47821})),
        &nonce,
        "fe80::1",
    )
    .unwrap();
    assert_eq!(p_missing_proto.protocol, 0);
    assert_eq!(p_missing_proto.host_name, "fe80::1");
    assert_eq!(p_missing_proto.where_str(), "[fe80::1]:47821");

    // allowed_sender golden vectors
    let sender_cases = [
        ("192.168.1.20", true),
        ("10.0.0.5", true),
        ("172.16.0.1", true),
        ("127.0.0.1", true),
        ("169.254.1.1", true),
        ("100.64.0.5", true),
        ("100.127.255.255", true),
        ("100.128.0.1", false),
        ("100.63.255.255", false),
        ("8.8.8.8", false),
        ("224.0.0.1", false),
        ("nonsense", false),
        ("fe80::1", true),
        ("fd00::1", true),
        ("fc00::1", true),
        ("::1", true),
        ("2001:db8::1", true),
        ("2607:f8b0::1", false),
        ("::ffff:192.168.1.1", true),
        ("::ffff:8.8.8.8", false),
        ("::ffff:224.0.0.1", false),
        ("::ffff:0.0.0.0", false),
        ("::ffff:100.64.0.5", true),
        ("::ffff:127.0.0.1", true),
        ("0.0.0.0", false),
        ("::", false),
        ("ff02::1", false),
        ("fe80::1%eth0", true),
        ("192.168.1.20 ", false),
        ("198.18.0.1", true),
        ("192.0.0.8", true),
        ("64:ff9b::1", false),
        ("fec0::1", false),
    ];
    for (addr, expected) in sender_cases {
        assert_eq!(allowed_sender(addr), expected, "allowed_sender({addr:?})");
    }

    // broadcast_targets & sweep_addresses
    assert_eq!(broadcast_targets(&[]), vec!["255.255.255.255"]);
    assert_eq!(
        broadcast_targets(&[
            LanCard {
                address: "10.1.2.3".into(),
                prefix: 8,
                lan: true,
                is_private: true
            },
            LanCard {
                address: "192.168.1.20".into(),
                prefix: 24,
                lan: true,
                is_private: true
            },
            LanCard {
                address: "192.168.1.21".into(),
                prefix: 24,
                lan: true,
                is_private: true
            },
            LanCard {
                address: "172.16.5.4".into(),
                prefix: 31,
                lan: true,
                is_private: true
            },
            LanCard {
                address: "172.16.5.4".into(),
                prefix: 7,
                lan: true,
                is_private: true
            },
            LanCard {
                address: "192.168.9.9".into(),
                prefix: 24,
                lan: false,
                is_private: true
            },
        ]),
        vec!["10.255.255.255", "192.168.1.255", "255.255.255.255"]
    );

    let sweep_30 = sweep_addresses(&[LanCard {
        address: "192.168.1.20".into(),
        prefix: 30,
        lan: true,
        is_private: true,
    }]);
    assert_eq!(sweep_30, vec!["192.168.1.21", "192.168.1.22"]);

    // Max 2 subnets swept (`SWEEP_NETWORKS = 2`), skips non-LAN & non-private
    let sweep_cap = sweep_addresses(&[
        LanCard {
            address: "10.0.0.5".into(),
            prefix: 30,
            lan: true,
            is_private: true,
        },
        LanCard {
            address: "172.16.0.9".into(),
            prefix: 30,
            lan: true,
            is_private: true,
        },
        LanCard {
            address: "192.168.7.1".into(),
            prefix: 30,
            lan: true,
            is_private: true,
        },
    ]);
    assert!(!sweep_cap.iter().any(|ip| ip.starts_with("192.168.7.")));
    assert!(sweep_cap.contains(&"10.0.0.6".to_owned()));
    assert!(sweep_cap.contains(&"172.16.0.10".to_owned()));
}

// ===========================================================================
// 4. tools/parity/cases/services.remote_asr.settings.py
// ===========================================================================

#[test]
fn remote_settings_pairing_addresses_rename_and_token_credential_golden_vectors() {
    assert_eq!(TOKEN_CREDENTIAL, "OPENWHISPER_REMOTE_ENGINE_TOKEN");
    assert_eq!(PAIRING_ROUTES, &["code", "tailscale", "approval"]);
    assert_eq!(RECORD_LOCATIONS, &["local", "host", "both"]);

    let fp = "AB".repeat(32);
    let base = json!({
        "remote_engine_client": {
            "host": "192.168.1.20",
            "port": 47821,
            "fingerprint": fp,
            "host_name": "devbox",
            "device_id": "d1",
            "paired_at": "2026-01-02T03:04:05+00:00",
            "alternates": ["100.64.0.2"],
            "via": "approval"
        }
    });
    let pairing = load_client_pairing(&base).unwrap();
    assert_eq!(pairing.address(), "192.168.1.20:47821");
    assert!(!pairing.renamed());
    assert!(!pairing.over_tailscale());
    assert_eq!(pairing.tailscale_fallback(), "100.64.0.2");
    assert_eq!(pairing.name_for("NEW-NAME"), "NEW-NAME");
    assert_eq!(pairing.name_for(""), "devbox");

    // Port validation: string/float accepted, bool/0/65536/null/abc rejected, missing -> 47821
    assert_eq!(
        load_client_pairing(
            &json!({"remote_engine_client": {"host": "h", "fingerprint": fp, "port": "5000"}})
        )
        .unwrap()
        .port,
        5000
    );
    assert_eq!(
        load_client_pairing(
            &json!({"remote_engine_client": {"host": "h", "fingerprint": fp, "port": 5000.9}})
        )
        .unwrap()
        .port,
        5000
    );
    assert_eq!(
        load_client_pairing(&json!({"remote_engine_client": {"host": "h", "fingerprint": fp}}))
            .unwrap()
            .port,
        DEFAULT_PORT
    );
    for bad_port in [
        json!(0),
        json!(65536),
        json!(true),
        json!("abc"),
        json!(null),
        json!([1]),
    ] {
        assert!(
            load_client_pairing(
                &json!({"remote_engine_client": {"host": "h", "fingerprint": fp, "port": bad_port}})
            )
            .is_none(),
            "bad port {bad_port}"
        );
    }

    // Invalid via defaults to "code"; alternates filters non-strings, empties, host itself, duplicates
    let cleaned = load_client_pairing(&json!({
        "remote_engine_client": {
            "host": "192.168.1.20",
            "fingerprint": fp,
            "via": "bogus",
            "host_name": "",
            "alternates": ["192.168.1.20", "", 7, null, "100.64.0.2", "100.64.0.2", "fd7a::1"]
        }
    }))
    .unwrap();
    assert_eq!(cleaned.via, "code");
    assert_eq!(cleaned.host_name, "192.168.1.20");
    assert_eq!(cleaned.alternates, vec!["100.64.0.2", "fd7a::1"]);

    // remember_host_addresses: moved LAN IP replaces primary, preserves tailscale fallback, no-op avoids write
    let (moved, changed) = remember_host_addresses_for_pairing(
        Some(&pairing),
        &"ab".repeat(32),
        "192.168.1.37",
        47821,
        &["192.168.1.37".into(), "100.64.0.2".into()],
    )
    .unwrap();
    assert!(changed);
    assert_eq!(moved.host, "192.168.1.37");
    assert_eq!(moved.alternates, vec!["100.64.0.2"]);
    assert!(pairing.same_pairing(&moved));

    // Re-running with same state -> changed == false (no write)
    let (_, changed_again) = remember_host_addresses_for_pairing(
        Some(&moved),
        &fp,
        "192.168.1.37",
        47821,
        &["192.168.1.37".into(), "100.64.0.2".into()],
    )
    .unwrap();
    assert!(!changed_again);

    // Hostname primary is never overwritten by IP move; known tailnet alternate preserved when unlisted
    let mut hostname_pairing = pairing.clone();
    hostname_pairing.host = "devbox.local".into();
    hostname_pairing.alternates = vec!["192.168.1.20".into(), "100.64.0.2".into()];
    let (kept_name, ch) = remember_host_addresses_for_pairing(
        Some(&hostname_pairing),
        &fp,
        "192.168.1.37",
        47821,
        &["192.168.1.37".into()],
    )
    .unwrap();
    assert!(ch);
    assert_eq!(kept_name.host, "devbox.local");
    assert_eq!(kept_name.alternates, vec!["192.168.1.37", "100.64.0.2"]);

    // Mismatched fingerprint -> None
    assert!(
        remember_host_addresses_for_pairing(
            Some(&pairing),
            &"CD".repeat(32),
            "10.0.0.1",
            47821,
            &["10.0.0.1".into()]
        )
        .is_none()
    );

    // rename_client_host_pairing: sets paired_name, overrides name_for(reported), reverts on empty/original
    let mut orig = pairing.clone();
    orig.host_name = "DESKTOP-4K2J9".into();
    orig.paired_name = None;
    let (renamed, ch1) = rename_client_host_pairing(&orig, Some(" Studio PC "));
    assert!(ch1);
    assert!(renamed.renamed());
    assert_eq!(renamed.host_name, "Studio PC");
    assert_eq!(renamed.paired_name.as_deref(), Some("DESKTOP-4K2J9"));
    assert_eq!(renamed.name_for("NEW-NAME"), "Studio PC");

    let (reverted, ch2) = rename_client_host_pairing(&renamed, Some(""));
    assert!(ch2);
    assert!(!reverted.renamed());
    assert_eq!(reverted.host_name, "DESKTOP-4K2J9");
    assert_eq!(reverted.paired_name, None);

    let (noop, ch3) = rename_client_host_pairing(&orig, Some("DESKTOP-4K2J9"));
    assert!(!ch3);
    assert_eq!(noop, orig);

    // token_credential: matches default dir case/separator-insensitively, scopes alternate data roots
    let root = "C:\\fv-golden-nonexistent";
    assert_eq!(
        token_credential(
            &format!("{root}\\Local\\OpenWhisper"),
            &format!("{root}\\local\\openwhisper")
        ),
        TOKEN_CREDENTIAL
    );
    assert_eq!(
        token_credential(
            &format!("{root}/Local/OpenWhisper"),
            &format!("{root}\\Local\\OpenWhisper\\")
        ),
        TOKEN_CREDENTIAL
    );
    let scoped_a = token_credential(
        &format!("{root}\\checkout\\data"),
        &format!("{root}\\Local\\OpenWhisper"),
    );
    let scoped_b = token_credential(
        &format!("{root}\\Checkout\\.\\x\\..\\Data"),
        &format!("{root}\\Local\\OpenWhisper"),
    );
    assert_eq!(scoped_a, scoped_b);
    assert!(scoped_a.starts_with(&format!("{TOKEN_CREDENTIAL}_")));
    assert_eq!(scoped_a.len(), TOKEN_CREDENTIAL.len() + 1 + 12);
}

// ===========================================================================
// 5. tools/parity/cases/services.remote_asr.tailscale.py
// ===========================================================================

#[test]
fn remote_tailscale_address_and_status_golden_vectors() {
    let addr_cases = [
        ("100.64.0.2", true),
        ("100.127.255.254", true),
        ("100.128.0.1", false),
        ("100.63.255.255", false),
        ("100.64.0.0", true),
        ("100.100.100.100", true),
        ("192.168.1.20", false),
        ("127.0.0.1", false),
        ("fd7a:115c:a1e0::9636:1603", true),
        ("FD7A:115C:A1E0::1", true),
        ("fd7a:115c:a1e0:ffff:ffff:ffff:ffff:ffff", true),
        ("fd7a:115c:a1e1::1", false),
        ("fd7a:115c:a1df::1", false),
        ("::ffff:100.64.0.2", true),
        ("::ffff:192.168.0.1", false),
        ("::100.64.0.1", false),
        ("fe80::1%eth0", false),
        ("fd7a:115c:a1e0::1%3", true),
        ("100.64.0.1%5", false),
        ("100.64.0.1%", false),
        ("devbox.local", false),
        ("", false),
        ("junk", false),
        (" 100.64.0.1", false),
        ("100.64.0.1/32", false),
        ("100.064.0.1", false),
    ];
    for (addr, expected) in addr_cases {
        assert_eq!(
            is_tailscale_address(addr),
            expected,
            "is_tailscale_address({addr:?})"
        );
    }

    let owner = "owner@example.com";
    let status_doc = json!({
        "BackendState": "Running",
        "Self": {"HostName": "LAPTOP-1", "DNSName": "laptop.tail0000.ts.net.", "UserID": 1,
                 "TailscaleIPs": ["100.64.0.1", "fd7a:115c:a1e0::1"]},
        "CurrentTailnet": {"Name": owner, "MagicDNSSuffix": "tail0000.ts.net"},
        "User": {"1": {"LoginName": owner}, "2": {"LoginName": "friend@example.com"},
                 "3": {"LoginName": "tagged-devices"}},
        "Peer": {
            "a": {"HostName": "devbox", "DNSName": "devbox.tail0000.ts.net.", "OS": "linux",
                  "Online": true, "UserID": 1, "TailscaleIPs": ["100.64.0.2", "fd7a:115c:a1e0::2"]},
            "b": {"HostName": "friends-pc", "DNSName": "friends-pc.tail0000.ts.net.",
                  "OS": "windows", "Online": true, "UserID": 2, "TailscaleIPs": ["100.64.0.3"]},
            "c": {"HostName": "gpu-server", "DNSName": "gpu.tail0000.ts.net.", "OS": "linux",
                  "Online": true, "UserID": 3, "Tags": ["tag:server"],
                  "TailscaleIPs": ["100.64.0.4"]},
            "d": {"HostName": "localhost", "DNSName": "phone.tail0000.ts.net.", "OS": "iOS",
                  "Online": true, "UserID": 1, "TailscaleIPs": ["100.64.0.5"]},
            "e": {"HostName": "Shared Mac", "DNSName": "mac.other.ts.net.", "OS": "macOS",
                  "Online": false, "UserID": 1, "ShareeNode": true,
                  "TailscaleIPs": ["100.64.0.6"]},
        }
    });
    let st = parse_tailscale_status(&status_doc);
    assert!(st.running());
    assert_eq!(st.state, "running");
    assert_eq!(st.owner, owner);
    assert_eq!(st.self_ip, "100.64.0.1");
    assert_eq!(st.tailnet, owner);
    assert_eq!(st.peers.len(), 5);
    // Mine peers come first (devbox, phone), sorted case-insensitively; tagged & sharee are NOT mine
    assert!(st.peers[0].mine && st.peers[0].name == "devbox" && st.peers[0].is_desktop());
    assert!(st.peers[1].mine && st.peers[1].name == "phone" && !st.peers[1].is_desktop());
    assert!(!st.peers[2].mine);
    assert!(!st.peers.iter().find(|p| p.ip == "100.64.0.4").unwrap().mine);
    assert!(
        st.peers
            .iter()
            .find(|p| p.ip == "100.64.0.4")
            .unwrap()
            .tagged
    );
    assert!(!st.peers.iter().find(|p| p.ip == "100.64.0.6").unwrap().mine);

    // Backend states
    for (raw, expected) in [
        ("Running", "running"),
        ("Stopped", "stopped"),
        ("NoState", "starting"),
        ("NeedsLogin", "needs_login"),
        ("NeedsMachineAuth", "needs_login"),
        ("Starting", "starting"),
        ("", "unavailable"),
        ("running", "unavailable"),
        ("Weird", "unavailable"),
    ] {
        let parsed = parse_tailscale_status(&json!({"BackendState": raw}));
        assert_eq!(parsed.state, expected, "BackendState={raw:?}");
    }

    // CIDR stripping, IPv6-only peer skipped, tagged Self owns nothing
    let cidr_doc = json!({
        "BackendState": "Running",
        "Self": {"HostName": "s", "UserID": 1, "Tags": ["tag:server"], "TailscaleIPs": ["100.64.0.1/32"]},
        "User": {"1": {"LoginName": owner}},
        "Peer": {
            "v6only": {"HostName": "v6", "TailscaleIPs": ["fd7a:115c:a1e0::9"]},
            "cidr": {"HostName": "c", "DNSName": "", "UserID": "1", "TailscaleIPs": ["100.64.0.9/32"]},
            "junk": "not a node"
        }
    });
    let st_cidr = parse_tailscale_status(&cidr_doc);
    assert_eq!(st_cidr.self_ip, "100.64.0.1");
    assert!(st_cidr.owner.is_empty());
    assert_eq!(st_cidr.peers.len(), 1);
    assert_eq!(st_cidr.peers[0].ip, "100.64.0.9");
    assert!(!st_cidr.peers[0].mine);
}

// ===========================================================================
// 6. tools/parity/cases/services.remote_asr.activity.py
// ===========================================================================

#[test]
fn remote_activity_scripted_counters_events_rounding_and_reset_golden_vectors() {
    assert_eq!(empty_snapshot(0.0)["serial"], 0);
    assert_eq!(empty_snapshot(1000.5)["since"], 1000.5);

    let clock = Arc::new(FakeActivityClock::new(1000.0));
    let activity = HostActivity::with_clock(clock.clone(), 60);

    // _HOST_MODE sequence
    activity.connected("d1", "laptop");
    clock.tick(5.0);
    activity.transcribed("d1", "laptop", 8.8, 0.4);
    activity.previewed("d1", "laptop");
    clock.tick(5.0);
    activity.transcribed("d2", "desk", 2.0, 0.1);
    activity.paired("d3", "studio", "tailscale");
    activity.switched("desk", "Parakeet TDT 0.6B v3");
    clock.tick(0.5);
    activity.failed("d2", "desk", "the engine fell over");
    activity.renamed("d2", "Kitchen desk");
    activity.renamed("nobody", "ghost");
    activity.disconnected("d1", "laptop");

    let snap = activity.snapshot(None);
    assert_eq!(snap["totals"]["transcriptions"], 2);
    assert_eq!(snap["totals"]["audio_s"], 10.8);
    assert_eq!(snap["totals"]["host_s"], 0.5);
    assert_eq!(snap["totals"]["previews"], 1);
    assert_eq!(snap["totals"]["errors"], 1);
    assert_eq!(snap["devices"]["d2"]["name"], "Kitchen desk");
    // Events are newest-first and d2's past events reflect rename
    let events = snap["events"].as_array().unwrap();
    assert_eq!(events[0]["kind"], "disconnected");
    assert_eq!(events[1]["kind"], "failed");
    assert_eq!(events[1]["name"], "Kitchen desk");

    // Connection refcounting: duplicate connect/disconnect emits only on first/last
    let conn_act = HostActivity::with_clock(clock.clone(), 60);
    conn_act.connected("d1", "laptop");
    conn_act.connected("d1", "laptop");
    conn_act.disconnected("d1", "laptop");
    assert_eq!(
        conn_act.snapshot(None)["events"].as_array().unwrap().len(),
        1
    );
    conn_act.disconnected("d1", "laptop");
    conn_act.disconnected("d1", "laptop");
    assert_eq!(
        conn_act.snapshot(None)["events"].as_array().unwrap().len(),
        2
    );

    // Reset clears counters/events, advances since, and keeps serial monotonically rising
    let before_serial = activity.snapshot(None)["serial"].as_u64().unwrap();
    clock.tick(1000.0);
    activity.reset();
    let after_reset = activity.snapshot(None);
    assert!(after_reset["serial"].as_u64().unwrap() > before_serial);
    assert_eq!(after_reset["totals"]["transcriptions"], 0);
    assert!(after_reset["events"].as_array().unwrap().is_empty());

    // Failure reason single-line collapse and 160-char truncation with ellipsis
    let fail_act = HostActivity::with_clock(clock.clone(), 60);
    fail_act.failed("d1", "laptop", &"x".repeat(160));
    fail_act.failed("d1", "laptop", &"x".repeat(161));
    fail_act.failed(
        "d1",
        "laptop",
        "  tabs\tand\r\nnewlines\u{2003}and em spaces  ",
    );
    let fail_events = fail_act.snapshot(None)["events"]
        .as_array()
        .unwrap()
        .clone();
    assert_eq!(fail_events[0]["reason"], "tabs and newlines and em spaces");
    let trunc_161 = fail_events[1]["reason"].as_str().unwrap();
    assert_eq!(trunc_161.chars().count(), 160);
    assert!(trunc_161.ends_with('\u{2026}'));
    assert_eq!(
        fail_events[2]["reason"].as_str().unwrap().chars().count(),
        160
    );
    assert!(
        !fail_events[2]["reason"]
            .as_str()
            .unwrap()
            .ends_with('\u{2026}')
    );

    // Rounding and snapshot limits (0, -1, 1, 2, 100) + ring cap
    let cap_act = HostActivity::with_clock(clock, 3);
    for i in 0..5 {
        cap_act.switched("laptop", &format!("model {i}"));
    }
    assert_eq!(
        cap_act.snapshot(None)["events"].as_array().unwrap().len(),
        3
    );
    assert_eq!(
        cap_act.snapshot(Some(0))["events"]
            .as_array()
            .unwrap()
            .len(),
        0
    );
    assert_eq!(
        cap_act.snapshot(Some(-1))["events"]
            .as_array()
            .unwrap()
            .len(),
        0
    );
    assert_eq!(
        cap_act.snapshot(Some(2))["events"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    assert_eq!(cap_act.snapshot(Some(1))["events"][0]["label"], "model 4");
}

// ===========================================================================
// 7. tools/parity/cases/services.remote_asr.tailscale_whois.py
// ===========================================================================

#[tokio::test]
async fn remote_tailscale_whois_and_own_device_golden_vectors() {
    let owner = "owner@example.com";
    let devbox = json!({
        "Node": {"Name": "devbox.tail0000.ts.net.", "ComputedName": "devbox", "Tags": null},
        "UserProfile": {"LoginName": owner, "DisplayName": "Owner"}
    });
    let tagged = json!({
        "Node": {"Name": "gpu.tail0000.ts.net.", "ComputedName": "gpu", "Tags": ["tag:server"]},
        "UserProfile": {"LoginName": "tagged-devices"}
    });

    // Valid Tailscale IPv4, IPv6, and IPv4-mapped IPv6
    let id = parse_tailscale_whois(&devbox, "100.64.0.2").unwrap();
    assert_eq!(id.name, "devbox");
    assert_eq!(id.owner, owner);
    assert!(!id.tagged);

    assert!(parse_tailscale_whois(&devbox, "::ffff:100.64.0.2").is_some());
    assert!(parse_tailscale_whois(&devbox, "fd7a:115c:a1e0::9").is_some());

    // Non-Tailscale addresses return None
    assert!(parse_tailscale_whois(&devbox, "192.168.1.20").is_none());
    assert!(parse_tailscale_whois(&devbox, "devbox").is_none());
    assert!(parse_tailscale_whois(&devbox, "fe80::1%eth0").is_none());

    // Tagged nodes (via Tags or LoginName=="tagged-devices") always have empty owner
    let id_tagged = parse_tailscale_whois(&tagged, "100.64.0.4").unwrap();
    assert!(id_tagged.tagged);
    assert!(id_tagged.owner.is_empty());

    let id_tagged_owner = parse_tailscale_whois(
        &json!({"Node": {"Name": "gpu.tail0000.ts.net.", "Tags": ["tag:server"]}, "UserProfile": {"LoginName": owner}}),
        "100.64.0.4",
    )
    .unwrap();
    assert!(id_tagged_owner.tagged);
    assert!(id_tagged_owner.owner.is_empty());

    let id_fallback_addr = parse_tailscale_whois(
        &json!({"Node": {"ComputedName": "", "Name": "..."}, "UserProfile": {"LoginName": null}}),
        "100.64.0.8",
    )
    .unwrap();
    assert_eq!(id_fallback_addr.name, "100.64.0.8");
    assert!(id_fallback_addr.owner.is_empty());
    assert!(!id_fallback_addr.tagged);

    // Non-object JSON returns None
    assert!(parse_tailscale_whois(&json!([]), "100.64.0.14").is_none());

    // own_tailscale_device checks
    let mut cli = FakeTailscaleCli::default();
    cli.whois_map.insert("100.64.0.2".into(), id.clone());
    cli.whois_map.insert("fd7a:115c:a1e0::2".into(), id.clone());
    cli.whois_map.insert("100.64.0.4".into(), id_tagged);

    // Matching untagged owner on Tailscale (v4, v4-mapped, v6)
    assert!(
        own_tailscale_device("100.64.0.2", "100.64.0.1", owner, &cli)
            .await
            .is_some()
    );
    assert!(
        own_tailscale_device("::ffff:100.64.0.2", "::ffff:100.64.0.1", owner, &cli)
            .await
            .is_some()
    );
    assert!(
        own_tailscale_device("fd7a:115c:a1e0::2", "fd7a:115c:a1e0::1", owner, &cli)
            .await
            .is_some()
    );

    // Refusals: tagged, wrong/case-mismatched owner, empty owner, non-tailnet remote or local
    assert!(
        own_tailscale_device("100.64.0.4", "100.64.0.1", owner, &cli)
            .await
            .is_none()
    );
    assert!(
        own_tailscale_device("100.64.0.2", "100.64.0.1", &owner.to_uppercase(), &cli)
            .await
            .is_none()
    );
    assert!(
        own_tailscale_device("100.64.0.2", "100.64.0.1", "", &cli)
            .await
            .is_none()
    );
    assert!(
        own_tailscale_device("100.64.0.2", "192.168.1.5", owner, &cli)
            .await
            .is_none()
    );
    assert!(
        own_tailscale_device("192.168.1.9", "100.64.0.1", owner, &cli)
            .await
            .is_none()
    );

    // Sanity check hex helper roundtrip used by wire vectors
    assert_eq!(hex_decode("6e6f").unwrap(), vec![0x6e, 0x6f]);
}
