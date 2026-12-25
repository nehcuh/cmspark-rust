//! Phase 2A unit & real Windows headless Chrome E2E verification suite
//! (`docs/ROADMAP.md` §§3.6–3.7, §4 Phase 2A).

use super::*;
use handshake::{
    DestructionError, DestructionReceipt, IsolationProfile, LaunchHandshake, ProcessExitState,
    SessionSlot, WorkerAck, check_process_exited, cleanup_diagnostics, pending_cleanup_tasks,
    retry_pending_cleanup,
};
use policy::{
    PolicyPrecheckError, PolicyPrecheckOverride, evaluate_windows_registry_entries,
    inspect_managed_json_policy, inspect_managed_plist_bytes,
};
use proxy::{
    EgressPolicy, EnterpriseAllowlist, FilteringProxy, ProxyLedger, is_descendant_in_map,
    parse_connect_authority,
};
use std::{
    collections::{BTreeSet, HashMap},
    io::{Read, Write},
    net::{IpAddr, Ipv4Addr, SocketAddr, TcpListener, TcpStream},
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    thread,
    time::{Duration, Instant},
};

#[test]
fn phase2a_os_policy_precheck_parsers_and_fail_closed() {
    // 1. Windows registry policy evaluator: clean vs managed proxy keys vs ProxySettings subkey.
    assert!(
        evaluate_windows_registry_entries(
            r"HKLM\SOFTWARE\Policies\Google\Chrome",
            &[("HomepageLocation", true), ("ProxyMode", false)],
            false,
        )
        .is_ok()
    );
    for key in [
        "ProxySettings",
        "ProxyMode",
        "ProxyBypassList",
        "ProxyPacUrl",
        "ProxyServer",
    ] {
        let err = evaluate_windows_registry_entries(
            r"HKLM\SOFTWARE\Policies\Google\Chrome",
            &[(key, true)],
            false,
        )
        .unwrap_err();
        assert!(matches!(
            err,
            PolicyPrecheckError::ManagedProxyPolicy { .. }
        ));
        assert!(err.to_string().contains(key));
    }
    let subkey_err =
        evaluate_windows_registry_entries(r"HKCU\SOFTWARE\Policies\Google\Chrome", &[], true)
            .unwrap_err();
    assert!(matches!(
        subkey_err,
        PolicyPrecheckError::ManagedProxyPolicy { ref key, .. } if key == "ProxySettings"
    ));

    // 2. Linux managed JSON policy parser: clean, proxy policy, and fail-closed on malformed JSON.
    assert!(
        inspect_managed_json_policy("clean.json", r#"{"HomepageLocation":"https://a.com"}"#)
            .is_ok()
    );
    assert!(
        inspect_managed_json_policy("empty_proxy.json", r#"{"ProxyMode":"","ProxySettings":{}}"#)
            .is_ok()
    );
    assert!(matches!(
        inspect_managed_json_policy("corp.json", r#"{"ProxyMode":"fixed_servers"}"#),
        Err(PolicyPrecheckError::ManagedProxyPolicy { ref key, .. }) if key == "ProxyMode"
    ));
    assert!(matches!(
        inspect_managed_json_policy("corrupt.json", r#"{not-json"#),
        Err(PolicyPrecheckError::InspectionFailed { .. })
    ));
    assert!(matches!(
        inspect_managed_json_policy("array.json", r#"["ProxyMode"]"#),
        Err(PolicyPrecheckError::InspectionFailed { .. })
    ));

    // 3. macOS Managed Preferences plist parser: XML, binary plist, and corrupt fail-closed.
    let xml_clean =
        b"<?xml version=\"1.0\"?><plist><dict><key>Homepage</key><string>x</string></dict></plist>";
    assert!(inspect_managed_plist_bytes("clean.plist", xml_clean).is_ok());
    let xml_proxy = b"<?xml version=\"1.0\"?><plist><dict><key>ProxyPacUrl</key><string>http://corp/p.pac</string></dict></plist>";
    assert!(matches!(
        inspect_managed_plist_bytes("corp.plist", xml_proxy),
        Err(PolicyPrecheckError::ManagedProxyPolicy { ref key, .. }) if key == "ProxyPacUrl"
    ));
    let mut bplist_proxy = b"bplist00\x00\x01".to_vec();
    bplist_proxy.extend_from_slice(b"ProxySettings");
    assert!(matches!(
        inspect_managed_plist_bytes("bin.plist", &bplist_proxy),
        Err(PolicyPrecheckError::ManagedProxyPolicy { ref key, .. }) if key == "ProxySettings"
    ));
    assert!(matches!(
        inspect_managed_plist_bytes("corrupt.plist", b"RANDOM_GARBAGE_BYTES"),
        Err(PolicyPrecheckError::InspectionFailed { .. })
    ));

    // 4. Live override refusal path.
    let ov = PolicyPrecheckOverride {
        forced_error: Some(PolicyPrecheckError::ManagedProxyPolicy {
            source: "HKLM".into(),
            key: "ProxyMode".into(),
        }),
    };
    assert!(policy::check_os_managed_proxy_policy(Some(&ov)).is_err());
}

#[test]
fn phase2a_handshake_cms_br02_and_flag_separation() {
    // Isolated headless modes MUST reject proxy_port == 0.
    assert!(LaunchHandshake::new(IsolationProfile::PublicHeadless, 0).is_err());
    assert!(LaunchHandshake::new(IsolationProfile::EnterpriseIntranetHeadless, 0).is_err());
    assert!(LaunchHandshake::new(IsolationProfile::HeadedUser, 8080).is_err());

    // Valid PublicHeadless handshake encodes/decodes cleanly and emits EXACT production flags
    // with ZERO `--host-resolver-rules`!
    let hs = LaunchHandshake::new(IsolationProfile::PublicHeadless, 43210).unwrap();
    let encoded = hs.encode();
    assert_eq!(&encoded[..8], b"CMS-BR02");
    assert_eq!(LaunchHandshake::decode(&encoded), Some(hs));
    let flags = hs.extra_chrome_flags();
    assert!(flags.iter().any(|f| f == "--headless=new"));
    assert!(
        flags
            .iter()
            .any(|f| f == "--proxy-server=http://127.0.0.1:43210")
    );
    assert!(flags.iter().any(|f| f == "--proxy-bypass-list=<-loopback>"));
    assert!(flags.iter().any(|f| f == "--disable-quic"));
    assert!(
        flags
            .iter()
            .any(|f| f == "--force-webrtc-ip-handling-policy=disable_non_proxied_udp")
    );
    assert!(
        !flags.iter().any(|f| f.contains("host-resolver-rules")),
        "production isolated headless flags MUST NEVER include --host-resolver-rules"
    );

    // Corrupt magic or port=0 on wire is rejected.
    let mut bad_port = encoded;
    bad_port[9] = 0;
    bad_port[10] = 0;
    assert!(LaunchHandshake::decode(&bad_port).is_none());

    // WorkerAck framing round-trip.
    let frame = WorkerAck::format_frame(4242, std::path::Path::new(r"C:\Temp\cmspark-public-1"));
    let parsed = WorkerAck::parse_frame(frame.trim_end_matches('\0').as_bytes()).unwrap();
    assert_eq!(parsed.chrome_pid, 4242);
    assert_eq!(
        parsed.profile_dir,
        std::path::PathBuf::from(r"C:\Temp\cmspark-public-1")
    );
}

#[test]
fn phase2a_egress_policy_anti_ssrf_and_enterprise_separation() {
    let public = EgressPolicy::Public;

    // Blocked private/reserved/loopback/metadata/intranet targets.
    for (host, port) in [
        ("127.0.0.1", 80),
        ("127.0.0.1", 443),
        ("::1", 443),
        ("10.0.0.1", 443),
        ("172.16.5.4", 443),
        ("192.168.1.1", 443),
        ("169.254.169.254", 80),
        ("100.64.0.1", 443),
        ("198.18.0.1", 443),
        ("localhost", 443),
        ("api.localhost", 443),
        ("printer.local", 443),
        ("meta.internal", 443),
        ("intranet", 443),
        ("example.com", 8443),
    ] {
        assert!(
            public.validate_host_syntax(host, port).is_err(),
            "Public policy MUST reject {host}:{port}"
        );
    }

    // Valid public host & public IP syntax passes; mixed public+private DNS set rejected!
    assert!(public.validate_host_syntax("example.com", 443).is_ok());
    assert!(public.validate_host_syntax("8.8.8.8", 443).is_ok());
    let pub_addr: SocketAddr = "93.184.216.34:443".parse().unwrap();
    let priv_addr: SocketAddr = "10.0.0.5:443".parse().unwrap();
    let meta_addr: SocketAddr = "169.254.169.254:80".parse().unwrap();
    let bench_addr: SocketAddr = "198.18.1.1:443".parse().unwrap();
    assert!(
        public
            .validate_resolved_ips("example.com", 443, &[pub_addr])
            .is_ok()
    );
    assert!(
        public
            .validate_resolved_ips("example.com", 443, &[pub_addr, priv_addr])
            .is_err()
    );
    assert!(
        public
            .validate_resolved_ips("example.com", 80, &[meta_addr])
            .is_err()
    );
    assert!(
        public
            .validate_resolved_ips("example.com", 443, &[bench_addr])
            .is_err()
    );

    // CDP request-level URL gate blocks unsafe schemes & top-level data:/blob:.
    assert!(public.check_cdp_request_url("about:blank", true).is_ok());
    assert!(
        public
            .check_cdp_request_url("data:image/png;base64,AAAA", false)
            .is_ok()
    );
    assert!(
        public
            .check_cdp_request_url("data:text/html,<h1>x</h1>", true)
            .is_err()
    );
    assert!(
        public
            .check_cdp_request_url("file:///C:/Windows/win.ini", true)
            .is_err()
    );
    assert!(
        public
            .check_cdp_request_url("chrome://settings", true)
            .is_err()
    );
    assert!(
        public
            .check_cdp_request_url("http://169.254.169.254/latest/meta-data/", false)
            .is_err()
    );
    assert!(
        public
            .check_cdp_request_url("https://user:pass@example.com/", true)
            .is_err()
    );

    // EnterpriseIntranet default allowlist is empty -> denies everything until explicitly added.
    let empty_ent = EgressPolicy::EnterpriseIntranet(EnterpriseAllowlist::default());
    assert!(
        empty_ent
            .validate_host_syntax("wiki.corp.local", 443)
            .is_err()
    );
    let allow = EnterpriseAllowlist::from_urls(&["https://wiki.corp.local:8443"]).unwrap();
    let ent = EgressPolicy::EnterpriseIntranet(allow);
    assert!(ent.validate_host_syntax("wiki.corp.local", 8443).is_ok());
    assert!(ent.validate_host_syntax("wiki.corp.local", 443).is_err());
    assert!(ent.validate_host_syntax("other.corp.local", 8443).is_err());

    // CONNECT authority parser sanity.
    assert_eq!(
        parse_connect_authority("example.com:443"),
        Some(("example.com".into(), 443))
    );
    assert_eq!(
        parse_connect_authority("[2606:4700::1]:443"),
        Some(("2606:4700::1".into(), 443))
    );
    assert_eq!(parse_connect_authority("user@example.com:443"), None);
    assert_eq!(parse_connect_authority("example.com:0"), None);
}

#[test]
fn phase2a_pid_tree_and_continuous_proxy_attestation() {
    // 1. PID tree helper: root, child, grandchild allowed; foreign & cycle rejected.
    let mut parents = HashMap::new();
    parents.insert(200, 100); // child of chrome(100)
    parents.insert(300, 200); // grandchild (network service)
    parents.insert(400, 999); // foreign process
    parents.insert(500, 501); // cycle
    parents.insert(501, 500);
    assert!(is_descendant_in_map(100, 100, &parents));
    assert!(is_descendant_in_map(200, 100, &parents));
    assert!(is_descendant_in_map(300, 100, &parents));
    assert!(!is_descendant_in_map(400, 100, &parents));
    assert!(!is_descendant_in_map(500, 100, &parents));
    assert!(!is_descendant_in_map(1, 100, &parents));

    // 2. Request-level Continuous Proxy Attestation ledger checks (`P1 #7`).
    let ledger = Arc::new(ProxyLedger::new());
    let proxy_port = 51234;
    let now = Instant::now();
    // Local non-network schemes exempt.
    assert!(
        ledger
            .attest_cdp_response("about:blank", None, None, proxy_port, false, None)
            .is_ok()
    );
    assert!(
        ledger
            .attest_cdp_response("data:text/plain,ok", None, None, proxy_port, false, None)
            .is_ok()
    );
    assert!(
        ledger
            .attest_cdp_response(
                "blob:https://example.com/1",
                None,
                None,
                proxy_port,
                false,
                None
            )
            .is_ok()
    );
    // Unattested remote response MUST fail closed!
    assert!(
        ledger
            .attest_cdp_response(
                "https://example.com/page",
                Some("93.184.216.34"),
                Some(443),
                proxy_port,
                false,
                Some(now),
            )
            .is_err()
    );

    // HTTPS CONNECT tunnel: passes ONLY while active (or overlapping close grace) AND
    // ONLY when correlated with `Network.requestWillBeSent` (`request_started_at = Some(...)`).
    let pinned: SocketAddr = "93.184.216.34:443".parse().unwrap();
    let tunnel = ledger.open_connect_tunnel("example.com", 443, &[pinned], 300);
    // Missing `Network.requestWillBeSent` correlation MUST fail closed even with live tunnel!
    assert!(
        ledger
            .attest_cdp_response(
                "https://example.com/page",
                Some("127.0.0.1"),
                Some(proxy_port),
                proxy_port,
                false,
                None,
            )
            .is_err()
    );
    assert!(
        ledger
            .attest_cdp_response(
                "https://example.com/page",
                Some("127.0.0.1"),
                Some(proxy_port),
                proxy_port,
                false,
                Some(Instant::now()),
            )
            .is_ok()
    );
    assert!(
        ledger
            .attest_cdp_response(
                "https://example.com/page",
                Some("93.184.216.34"),
                Some(443),
                proxy_port,
                false,
                Some(Instant::now()),
            )
            .is_ok()
    );
    // Bypassing via a different IP or wrong local proxy port MUST fail closed!
    for (bad_ip, bad_port) in [
        ("1.2.3.4", Some(443)),
        ("127.0.0.1", Some(9999)),
        ("not-an-ip", Some(proxy_port)),
        ("::1", Some(proxy_port)),
    ] {
        assert!(
            ledger
                .attest_cdp_response(
                    "https://example.com/page",
                    Some(bad_ip),
                    bad_port,
                    proxy_port,
                    false,
                    Some(Instant::now()),
                )
                .is_err()
        );
    }
    // WebSocket attestation: WSS requires live/recent CONNECT tunnel.
    assert!(
        ledger
            .attest_websocket_url("wss://example.com/ws", Instant::now())
            .is_ok()
    );
    assert!(
        ledger
            .attest_websocket_url("wss://evil.example/ws", Instant::now())
            .is_err()
    );
    drop(tunnel);
    // Expired CONNECT tunnel MUST reject subsequent unproxied HTTPS & WSS activity!
    ledger.expire_connect_tunnel_for_test("example.com", 443);
    assert!(
        ledger
            .attest_cdp_response(
                "https://example.com/page",
                Some("127.0.0.1"),
                Some(proxy_port),
                proxy_port,
                false,
                Some(Instant::now()),
            )
            .is_err()
    );
    assert!(
        ledger
            .attest_websocket_url("wss://example.com/ws", Instant::now())
            .is_err()
    );

    // Plain HTTP request-level 1-for-1 credit accounting with timestamps & revocation (`P1 #7`):
    let http_pinned: SocketAddr = "93.184.216.34:80".parse().unwrap();
    let _cid = ledger.record_http_request("example.com", 80, "/a?k=1", &[http_pinned], 300);
    assert!(
        ledger
            .attest_cdp_response(
                "http://example.com/b",
                Some("127.0.0.1"),
                Some(proxy_port),
                proxy_port,
                false,
                Some(Instant::now()),
            )
            .is_err(),
        "different path on previously seen host MUST NOT reuse HTTP credit"
    );
    assert!(
        ledger
            .attest_cdp_response(
                "http://example.com/a?k=1",
                Some("127.0.0.1"),
                Some(proxy_port),
                proxy_port,
                false,
                Some(Instant::now()),
            )
            .is_ok()
    );
    assert!(
        ledger
            .attest_cdp_response(
                "http://example.com/a?k=1",
                Some("127.0.0.1"),
                Some(proxy_port),
                proxy_port,
                false,
                Some(Instant::now()),
            )
            .is_err(),
        "second unproxied HTTP response after credit consumed MUST fail closed"
    );
    // Failed upstream write revocation + stale HTTP credit rejection (`P1 #7`).
    let rev_id = ledger.record_http_request("example.com", 80, "/revoked", &[http_pinned], 300);
    ledger.revoke_http_credit("example.com", 80, rev_id);
    assert!(
        ledger
            .attest_cdp_response(
                "http://example.com/revoked",
                Some("127.0.0.1"),
                Some(proxy_port),
                proxy_port,
                false,
                Some(Instant::now()),
            )
            .is_err(),
        "revoked HTTP credit MUST NOT authorize a response"
    );
    let _stale_id = ledger.record_http_request("example.com", 80, "/stale", &[http_pinned], 300);
    ledger.age_http_credits_for_test("example.com", 80, Duration::from_secs(35));
    assert!(
        ledger
            .attest_cdp_response(
                "http://example.com/stale",
                Some("127.0.0.1"),
                Some(proxy_port),
                proxy_port,
                false,
                Some(Instant::now()),
            )
            .is_err(),
        "expired/stale HTTP credit MUST NOT authorize a newer request"
    );
}

#[test]
fn phase2a_filtering_proxy_live_enforcement_and_pid_gate() {
    // Spawn an allowed loopback HTTP server and a forbidden loopback HTTP server.
    let allowed_listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let allowed_port = allowed_listener.local_addr().unwrap().port();
    let forbidden_listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let forbidden_port = forbidden_listener.local_addr().unwrap().port();
    let forbidden_hits = Arc::new(AtomicUsize::new(0));
    let stop = Arc::new(AtomicBool::new(false));

    let stop_a = stop.clone();
    allowed_listener.set_nonblocking(true).unwrap();
    let t_a = thread::spawn(move || {
        while !stop_a.load(Ordering::Acquire) {
            if let Ok((mut s, _)) = allowed_listener.accept() {
                let _ = s.set_nonblocking(false);
                let _ = s.set_read_timeout(Some(Duration::from_secs(2)));
                let mut buf = [0u8; 2048];
                let _ = s.read(&mut buf);
                let _ = s.write_all(
                    b"HTTP/1.1 200 OK\r\nContent-Length: 7\r\nConnection: close\r\n\r\nALLOWED",
                );
            } else {
                thread::sleep(Duration::from_millis(5));
            }
        }
    });

    let stop_f = stop.clone();
    let hits_f = forbidden_hits.clone();
    forbidden_listener.set_nonblocking(true).unwrap();
    let t_f = thread::spawn(move || {
        while !stop_f.load(Ordering::Acquire) {
            if let Ok((mut s, _)) = forbidden_listener.accept() {
                hits_f.fetch_add(1, Ordering::SeqCst);
                let _ = s.write_all(
                    b"HTTP/1.1 200 OK\r\nContent-Length: 4\r\nConnection: close\r\n\r\nLEAK",
                );
            } else {
                thread::sleep(Duration::from_millis(5));
            }
        }
    });

    // Upstream-reset server (authorized port): reads 1 byte leaving unread bytes
    // in kernel buffer and immediately drops to emit a real TCP RST with 0 response
    // bytes (`P1 #7` zero-response credit revocation on relay error).
    let rst_listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let rst_port = rst_listener.local_addr().unwrap().port();
    rst_listener.set_nonblocking(true).unwrap();
    let stop_r = stop.clone();
    let t_r = thread::spawn(move || {
        while !stop_r.load(Ordering::Acquire) {
            if let Ok((mut s, _)) = rst_listener.accept() {
                let _ = s.set_nonblocking(false);
                let _ = s.set_read_timeout(Some(Duration::from_secs(2)));
                let mut one = [0u8; 1];
                let _ = s.read(&mut one);
                // Dropping with unread bytes in the receive queue triggers TCP RST
                // with 0 bytes sent to the proxy.
                drop(s);
            } else {
                thread::sleep(Duration::from_millis(5));
            }
        }
    });

    let mut allowed_ports = BTreeSet::new();
    allowed_ports.insert(allowed_port);
    allowed_ports.insert(rst_port);
    let proxy = FilteringProxy::start(EgressPolicy::TestLoopback { allowed_ports }).unwrap();
    let proxy_addr = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), proxy.port());

    let send_via_proxy = |req: &str| -> String {
        let mut s = TcpStream::connect(proxy_addr).unwrap();
        s.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
        s.write_all(req.as_bytes()).unwrap();
        let mut resp = String::new();
        let _ = s.read_to_string(&mut resp);
        resp
    };

    // 1. Before binding PID ownership, current process is treated as an unauthorized local client -> 403!
    let unauth = send_via_proxy(&format!(
        "GET http://127.0.0.1:{allowed_port}/ HTTP/1.1\r\nHost: 127.0.0.1:{allowed_port}\r\n\r\n"
    ));
    assert!(
        unauth.contains("403 Forbidden"),
        "unauthorized PID MUST be rejected: {unauth}"
    );
    assert!(proxy.ledger().pid_rejected_count() >= 1);

    // 2. Authorize current test process PID -> allowed fixture succeeds and is recorded in ledger!
    proxy.allow_current_process_for_test();
    let ok = send_via_proxy(&format!(
        "GET http://127.0.0.1:{allowed_port}/hello HTTP/1.1\r\nHost: 127.0.0.1:{allowed_port}\r\n\r\n"
    ));
    assert!(
        ok.contains("200 OK") && ok.contains("ALLOWED"),
        "allowed request failed: {ok}"
    );
    assert_eq!(proxy.ledger().allowed_count(), 1);
    assert!(
        proxy
            .ledger()
            .attest_cdp_response(
                &format!("http://127.0.0.1:{allowed_port}/hello"),
                Some("127.0.0.1"),
                Some(proxy.port()),
                proxy.port(),
                false,
                Some(Instant::now()),
            )
            .is_ok()
    );

    // 2b. Live `CONNECT` tunnel carrying plain `ws://` WebSocket upgrade MUST
    //     register a dedicated `pending_ws_targets` credit without consuming
    //     tokenized plain-HTTP credits (`P1 #7`).
    let mut ws_stream = TcpStream::connect(("127.0.0.1", proxy.port())).unwrap();
    ws_stream
        .set_read_timeout(Some(Duration::from_secs(3)))
        .unwrap();
    write!(
        ws_stream,
        "CONNECT 127.0.0.1:{allowed_port} HTTP/1.1\r\nHost: 127.0.0.1:{allowed_port}\r\n\r\n"
    )
    .unwrap();
    let mut est = [0u8; 256];
    let n = ws_stream.read(&mut est).unwrap();
    assert!(String::from_utf8_lossy(&est[..n]).contains("200 Connection Established"));
    write!(
        ws_stream,
        "GET /ws-tunnel?k=1 HTTP/1.1\r\nHost: 127.0.0.1:{allowed_port}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\n\r\n"
    )
    .unwrap();
    let mut ws_resp = String::new();
    let _ = ws_stream.read_to_string(&mut ws_resp);
    assert!(
        proxy
            .ledger()
            .attest_websocket_url(
                &format!("ws://127.0.0.1:{allowed_port}/ws-tunnel?k=1"),
                Instant::now(),
            )
            .is_ok(),
        "CONNECT-tunneled plain ws:// upgrade MUST record and satisfy dedicated WS attestation"
    );

    // 2c. Upstream TCP RST after WS upgrade write but BEFORE any response bytes
    //     arrive MUST revoke the WS credit on relay error so it cannot linger (`P1 #7`).
    let ws_rst_started = Instant::now();
    let mut ws_rst = TcpStream::connect(("127.0.0.1", proxy.port())).unwrap();
    ws_rst
        .set_read_timeout(Some(Duration::from_secs(3)))
        .unwrap();
    write!(
        ws_rst,
        "CONNECT 127.0.0.1:{rst_port} HTTP/1.1\r\nHost: 127.0.0.1:{rst_port}\r\n\r\n"
    )
    .unwrap();
    let mut est_rst = [0u8; 256];
    let n_rst = ws_rst.read(&mut est_rst).unwrap();
    assert!(String::from_utf8_lossy(&est_rst[..n_rst]).contains("200 Connection Established"));
    write!(
        ws_rst,
        "GET /ws-rst HTTP/1.1\r\nHost: 127.0.0.1:{rst_port}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\n\r\nEXTRA_UNREAD_BYTES_FOR_RST"
    )
    .unwrap();
    let mut rst_buf = Vec::new();
    let read_start = Instant::now();
    let _ = ws_rst.read_to_end(&mut rst_buf);
    assert!(
        read_start.elapsed() < Duration::from_secs(1),
        "proxy MUST close promptly on upstream RST instead of hitting 3s read timeout"
    );
    assert!(
        rst_buf.is_empty(),
        "upstream RST MUST return 0 response bytes"
    );
    drop(ws_rst);
    let wait_revoke = Instant::now() + Duration::from_secs(1);
    while proxy
        .ledger()
        .pending_ws_count_for_test("127.0.0.1", rst_port)
        > 0
        && Instant::now() < wait_revoke
    {
        thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(
        proxy
            .ledger()
            .pending_ws_count_for_test("127.0.0.1", rst_port),
        0,
        "PendingCreditGuard MUST directly revoke zero-response WS credit on upstream RST"
    );
    assert!(
        proxy
            .ledger()
            .attest_websocket_url(&format!("ws://127.0.0.1:{rst_port}/ws-rst"), ws_rst_started,)
            .is_err(),
        "WS credit MUST be revoked (verified with original pre-request timestamp)"
    );

    // 3. SSRF attempts to forbidden loopback port, metadata IP, and RFC1918 IP MUST be blocked (403)!
    for target in [
        format!("http://127.0.0.1:{forbidden_port}/secret"),
        "http://169.254.169.254/latest/meta-data/".into(),
        "http://10.0.0.1/admin".into(),
    ] {
        let denied = send_via_proxy(&format!("GET {target} HTTP/1.1\r\nHost: target\r\n\r\n"));
        assert!(
            denied.contains("403 Forbidden"),
            "SSRF {target} MUST be blocked: {denied}"
        );
    }
    let connect_denied = send_via_proxy(&format!(
        "CONNECT 127.0.0.1:{forbidden_port} HTTP/1.1\r\nHost: 127.0.0.1:{forbidden_port}\r\n\r\n"
    ));
    assert!(connect_denied.contains("403 Forbidden"));
    assert_eq!(
        forbidden_hits.load(Ordering::SeqCst),
        0,
        "forbidden server MUST receive 0 hits"
    );

    assert!(proxy.shutdown());
    stop.store(true, Ordering::Release);
    t_a.join().unwrap();
    t_f.join().unwrap();
    t_r.join().unwrap();
}

#[test]
fn phase2a_destruction_receipt_and_cleanup_failed_slot_accounting() {
    let before_slots = SessionSlot::active_and_pending_count();
    let mut slot = SessionSlot::acquire("phase2a-unit-slot-1".into()).unwrap();
    assert_eq!(SessionSlot::active_and_pending_count(), before_slots + 1);
    // Duplicate task_id rejected (`1:1:1:1:1` ownership).
    assert!(SessionSlot::acquire("phase2a-unit-slot-1".into()).is_err());

    // 1. Incomplete cleanup (profile_removed = false) MUST return explicit CleanupFailed,
    //    KEEP the concurrency slot and task_id reserved in `pending_cleanup`, and record
    //    a bounded observable diagnostic (`P0-01`, `P0-02`).
    let missing_path = std::path::PathBuf::from(format!(
        "cmspark_unit_nonexistent_profile_{}",
        uuid::Uuid::new_v4()
    ));
    let bad_receipt = DestructionReceipt {
        task_id: "phase2a-unit-slot-1".into(),
        profile: IsolationProfile::PublicHeadless,
        chrome_pid: 99999,
        chrome_exited: true,
        worker_completed: true,
        proxy_closed: true,
        cdp_closed: true,
        profile_removed: false,
        popups_blocked: 0,
        proxy_requests_allowed: 1,
        proxy_requests_denied: 0,
        fetch_requests_denied: 0,
    };
    let err = slot
        .release_with_receipt(
            bad_receipt,
            missing_path,
            None,
            None,
            Some("profile dir locked".into()),
            false,
        )
        .unwrap_err();
    assert!(matches!(err, DestructionError::CleanupFailed { .. }));
    assert!(err.to_string().contains("CleanupFailed"));
    assert!(
        pending_cleanup_tasks().contains(&"phase2a-unit-slot-1".to_owned()),
        "failed destruction MUST retain task in pending_cleanup"
    );
    assert!(
        SessionSlot::acquire("phase2a-unit-slot-1".into()).is_err(),
        "failed task_id MUST remain reserved until retry_pending_cleanup verifies cleanup"
    );
    assert_eq!(
        SessionSlot::active_and_pending_count(),
        before_slots + 1,
        "failed destruction MUST keep concurrency slot occupied"
    );
    assert!(
        cleanup_diagnostics()
            .iter()
            .any(|d| d.task_id == "phase2a-unit-slot-1" && !d.implicit_drop),
        "cleanup failure MUST be preserved in observable bounded diagnostics"
    );

    // Concurrent retry guard (`P0-01`): an overlapping retry while another retry
    // is in-flight MUST fail closed without removing or clobbering the reservation.
    let res_id_1 = SessionSlot::set_retry_in_flight_for_test("phase2a-unit-slot-1", true).unwrap();
    let concurrent_err = retry_pending_cleanup("phase2a-unit-slot-1").unwrap_err();
    assert!(concurrent_err.to_string().contains("并发重试"));
    assert!(pending_cleanup_tasks().contains(&"phase2a-unit-slot-1".to_owned()));
    SessionSlot::set_retry_in_flight_for_test("phase2a-unit-slot-1", false);

    // Recovery path: once the profile directory is absent and process/worker exited,
    // `retry_pending_cleanup` verifies completion, frees the slot, and allows reuse
    // under a strictly newer reservation generation (`P0-01`).
    let recovered = retry_pending_cleanup("phase2a-unit-slot-1").unwrap();
    assert!(recovered.is_complete());
    assert!(!pending_cleanup_tasks().contains(&"phase2a-unit-slot-1".to_owned()));
    assert_eq!(SessionSlot::active_and_pending_count(), before_slots);

    let mut slot_reused = SessionSlot::acquire("phase2a-unit-slot-1".into()).unwrap();
    let reused_bad = DestructionReceipt {
        task_id: "phase2a-unit-slot-1".into(),
        profile: IsolationProfile::PublicHeadless,
        chrome_pid: 99998,
        chrome_exited: true,
        worker_completed: true,
        proxy_closed: true,
        cdp_closed: true,
        profile_removed: false,
        popups_blocked: 0,
        proxy_requests_allowed: 0,
        proxy_requests_denied: 0,
        fetch_requests_denied: 0,
    };
    assert!(
        slot_reused
            .release_with_receipt(
                reused_bad,
                std::env::current_dir().unwrap(),
                None,
                None,
                Some("locked".into()),
                false,
            )
            .is_err()
    );
    let res_id_2 = SessionSlot::reservation_id_for_test("phase2a-unit-slot-1").unwrap();
    assert!(
        res_id_2 > res_id_1,
        "reused task_id MUST receive a strictly newer reservation generation"
    );
    // Directory identity protection (`P1-01`/`P1-02`): an existing directory without
    // matching pinned OS identity MUST NEVER be recursively deleted!
    let id_err = retry_pending_cleanup("phase2a-unit-slot-1").unwrap_err();
    assert!(id_err.to_string().contains("身份校验失败"));
    assert!(std::env::current_dir().unwrap().is_dir());
    SessionSlot::clear_pending_for_test("phase2a-unit-slot-1");

    // 2. Unresolved worker failure (`worker_completed = false`) MUST NEVER vanish
    //    during `retry_pending_cleanup`, even if all other booleans are true (`P1-01`)!
    let mut slot_worker = SessionSlot::acquire("phase2a-unit-slot-worker-fail".into()).unwrap();
    let worker_fail_receipt = DestructionReceipt {
        task_id: "phase2a-unit-slot-worker-fail".into(),
        profile: IsolationProfile::PublicHeadless,
        chrome_pid: 99997,
        chrome_exited: true,
        worker_completed: false,
        proxy_closed: true,
        cdp_closed: true,
        profile_removed: true,
        popups_blocked: 0,
        proxy_requests_allowed: 0,
        proxy_requests_denied: 0,
        fetch_requests_denied: 0,
    };
    assert!(
        slot_worker
            .release_with_receipt(
                worker_fail_receipt,
                std::path::PathBuf::new(),
                None,
                None,
                Some("worker signal kill".into()),
                false,
            )
            .is_err()
    );
    assert!(
        retry_pending_cleanup("phase2a-unit-slot-worker-fail").is_err(),
        "retry MUST NOT clear an unresolved worker completion failure"
    );
    assert!(SessionSlot::acquire("phase2a-unit-slot-worker-fail".into()).is_err());
    SessionSlot::clear_pending_for_test("phase2a-unit-slot-worker-fail");

    // 2b. Missing startup ack (pid=0, empty profile, worker_completed=false) MUST NOT
    //     fabricate a complete receipt during retry (`P0 #2`).
    let mut slot_no_ack = SessionSlot::acquire("phase2a-unit-slot-no-ack".into()).unwrap();
    let no_ack_receipt = DestructionReceipt {
        task_id: "phase2a-unit-slot-no-ack".into(),
        profile: IsolationProfile::PublicHeadless,
        chrome_pid: 0,
        chrome_exited: false,
        worker_completed: false,
        proxy_closed: true,
        cdp_closed: true,
        profile_removed: false,
        popups_blocked: 0,
        proxy_requests_allowed: 0,
        proxy_requests_denied: 0,
        fetch_requests_denied: 0,
    };
    assert!(
        slot_no_ack
            .release_with_receipt(
                no_ack_receipt,
                std::path::PathBuf::new(),
                None,
                None,
                Some("missing ack + CleanupFailed".into()),
                false,
            )
            .is_err()
    );
    assert!(
        retry_pending_cleanup("phase2a-unit-slot-no-ack").is_err(),
        "missing-ack CleanupFailed MUST NEVER fabricate a complete receipt on retry"
    );
    assert!(SessionSlot::acquire("phase2a-unit-slot-no-ack".into()).is_err());
    SessionSlot::clear_pending_for_test("phase2a-unit-slot-no-ack");

    // 3. If Chrome is still running (`chrome_exited = false`, using current live PID),
    //    `retry_pending_cleanup` MUST continue failing closed and keep slot reserved!
    let mut slot_alive = SessionSlot::acquire("phase2a-unit-slot-alive".into()).unwrap();
    let alive_receipt = DestructionReceipt {
        task_id: "phase2a-unit-slot-alive".into(),
        profile: IsolationProfile::PublicHeadless,
        chrome_pid: std::process::id(),
        chrome_exited: false,
        worker_completed: true,
        proxy_closed: true,
        cdp_closed: true,
        profile_removed: true,
        popups_blocked: 0,
        proxy_requests_allowed: 0,
        proxy_requests_denied: 0,
        fetch_requests_denied: 0,
    };
    assert!(
        slot_alive
            .release_with_receipt(
                alive_receipt,
                std::path::PathBuf::new(),
                None,
                None,
                Some("still running".into()),
                true,
            )
            .is_err()
    );
    assert!(
        cleanup_diagnostics()
            .iter()
            .any(|d| d.task_id == "phase2a-unit-slot-alive" && d.implicit_drop)
    );
    assert!(retry_pending_cleanup("phase2a-unit-slot-alive").is_err());
    assert!(SessionSlot::acquire("phase2a-unit-slot-alive".into()).is_err());
    SessionSlot::clear_pending_for_test("phase2a-unit-slot-alive");

    // 4. Clean receipt succeeds and frees slot immediately.
    let mut slot2 = SessionSlot::acquire("phase2a-unit-slot-2".into()).unwrap();
    let ok_receipt = DestructionReceipt {
        task_id: "phase2a-unit-slot-2".into(),
        profile: IsolationProfile::PublicHeadless,
        chrome_pid: 88888,
        chrome_exited: true,
        worker_completed: true,
        proxy_closed: true,
        cdp_closed: true,
        profile_removed: true,
        popups_blocked: 1,
        proxy_requests_allowed: 2,
        proxy_requests_denied: 1,
        fetch_requests_denied: 1,
    };
    let released = slot2
        .release_with_receipt(
            ok_receipt,
            std::path::PathBuf::new(),
            None,
            None,
            None,
            false,
        )
        .unwrap();
    assert!(released.is_complete());
    assert_eq!(SessionSlot::active_and_pending_count(), before_slots);
}

#[test]
fn phase2a_pump_protocol_mandatory_cdp_confirmation_and_request_correlation() {
    let ledger = Arc::new(ProxyLedger::new());
    let guard = Arc::new(IsolatedCdpGuard::new(
        EgressPolicy::Public,
        54321,
        ledger.clone(),
    ));
    guard.bind_primary("ctx-1".into(), "target-main".into(), "sess-main".into());
    let nav = Arc::new(std::sync::Mutex::new(pipe::Navigation::default()));
    let mut proto = pipe::PumpProtocolState::new();

    // 1. Popup closure MUST NOT be counted before Chrome confirms `Target.closeTarget`,
    //    and a failed `Target.closeTarget` MUST fail closed (`Additional P1 #1`).
    let close_cmds = proto
        .handle_event(
            &json!({
                "method": "Target.targetCreated",
                "params": {
                    "targetInfo": {
                        "targetId": "target-popup-1",
                        "type": "page",
                        "browserContextId": "ctx-1",
                        "url": "https://example.com/popup"
                    }
                }
            }),
            &nav,
            &guard,
        )
        .unwrap();
    assert_eq!(close_cmds.len(), 1);
    assert_eq!(
        guard.popups_blocked(),
        0,
        "popups_blocked MUST remain 0 until Target.closeTarget succeeds"
    );
    let close_req: Value =
        serde_json::from_slice(&close_cmds[0][..close_cmds[0].len() - 1]).unwrap();
    assert_eq!(close_req["method"], "Target.closeTarget");
    let close_id = close_req["id"].as_u64().unwrap();
    let (handled, _) = proto
        .handle_internal_reply(
            close_id,
            &json!({"id": close_id, "result": {"success": true}}),
            &guard,
        )
        .unwrap();
    assert!(handled);
    assert_eq!(guard.popups_blocked(), 1);

    // Failed Target.closeTarget (`success: false` OR missing `success`) MUST fail closed,
    // and benign target-gone error MUST NOT increment `popups_blocked` (`P1 #6`)!
    let close_cmds_2 = proto
        .handle_event(
            &json!({
                "method": "Target.targetCreated",
                "params": {
                    "targetInfo": {
                        "targetId": "target-popup-2",
                        "type": "page",
                        "browserContextId": "ctx-1",
                        "url": "https://example.com/popup2"
                    }
                }
            }),
            &nav,
            &guard,
        )
        .unwrap();
    let close_req_2: Value =
        serde_json::from_slice(&close_cmds_2[0][..close_cmds_2[0].len() - 1]).unwrap();
    let close_id_2 = close_req_2["id"].as_u64().unwrap();
    assert!(
        proto
            .handle_internal_reply(close_id_2, &json!({"id": close_id_2, "result": {}}), &guard,)
            .is_err(),
        "Target.closeTarget reply missing `success: true` MUST fail closed"
    );
    let close_cmds_3 = proto
        .handle_event(
            &json!({
                "method": "Target.targetCreated",
                "params": {
                    "targetInfo": {
                        "targetId": "target-popup-3",
                        "type": "page",
                        "browserContextId": "ctx-1",
                        "url": "https://example.com/popup3"
                    }
                }
            }),
            &nav,
            &guard,
        )
        .unwrap();
    let close_req_3: Value =
        serde_json::from_slice(&close_cmds_3[0][..close_cmds_3[0].len() - 1]).unwrap();
    let close_id_3 = close_req_3["id"].as_u64().unwrap();
    let _ = proto
        .handle_internal_reply(
            close_id_3,
            &json!({"id": close_id_3, "error": {"code": -32000, "message": "No target with given id"}}),
            &guard,
        )
        .unwrap();
    assert_eq!(
        guard.popups_blocked(),
        1,
        "error response MUST NOT increment popups_blocked"
    );

    // 2. Child iframe/worker debugger resumption MUST wait until BOTH `Network.enable`
    //    AND `Fetch.enable` confirm on the EXACT expected sessionId (`P1 #6`), and
    //    waiting children with missing `browserContextId` MUST STILL be intercepted!
    let child_cmds = proto
        .handle_event(
            &json!({
                "method": "Target.attachedToTarget",
                "params": {
                    "sessionId": "sess-child-1",
                    "waitingForDebugger": true,
                    "targetInfo": {
                        "targetId": "target-iframe-1",
                        "type": "iframe",
                        "url": "https://example.com/frame"
                    }
                }
            }),
            &nav,
            &guard,
        )
        .unwrap();
    assert_eq!(
        child_cmds.len(),
        2,
        "waiting child with missing browserContextId MUST send Network.enable & Fetch.enable, never unconditional resume"
    );
    let c0: Value = serde_json::from_slice(&child_cmds[0][..child_cmds[0].len() - 1]).unwrap();
    let c1: Value = serde_json::from_slice(&child_cmds[1][..child_cmds[1].len() - 1]).unwrap();
    assert_eq!(c0["method"], "Network.enable");
    assert_eq!(c1["method"], "Fetch.enable");
    let (_, follow_after_net) = proto
        .handle_internal_reply(
            c0["id"].as_u64().unwrap(),
            &json!({"id": c0["id"], "sessionId": "sess-child-1", "result": {}}),
            &guard,
        )
        .unwrap();
    assert!(
        follow_after_net.is_empty(),
        "MUST NOT resume child debugger after only Network.enable"
    );
    let (_, follow_after_fetch) = proto
        .handle_internal_reply(
            c1["id"].as_u64().unwrap(),
            &json!({"id": c1["id"], "sessionId": "sess-child-1", "result": {}}),
            &guard,
        )
        .unwrap();
    assert_eq!(follow_after_fetch.len(), 1);
    let resume_cmd: Value =
        serde_json::from_slice(&follow_after_fetch[0][..follow_after_fetch[0].len() - 1]).unwrap();
    assert_eq!(resume_cmd["method"], "Runtime.runIfWaitingForDebugger");
    assert_eq!(resume_cmd["sessionId"], "sess-child-1");

    // Overdue internal command confirmation deadline MUST fail closed BEFORE
    // accepting any late reply (`P1 #6`)!
    proto.age_internal_ops_for_test(Duration::from_secs(6));
    assert!(
        proto
            .check_overdue_internal_ops(Duration::from_secs(5))
            .is_err(),
        "unconfirmed internal CDP op exceeding deadline MUST fail closed"
    );
    assert!(
        proto
            .handle_internal_reply(
                resume_cmd["id"].as_u64().unwrap(),
                &json!({"id": resume_cmd["id"], "sessionId": "sess-child-1", "result": {}}),
                &guard,
            )
            .is_err(),
        "overdue 6s-old internal reply MUST be rejected instead of accepted before timeout sweep"
    );

    // Fresh protocol state for malformed-reply & mismatch checks.
    let mut proto = super::pipe::PumpProtocolState::new();

    // ChildEnable reply with NEITHER `result` NOR `error` MUST fail closed (`P1 #6`)!
    let child_malformed = proto
        .handle_event(
            &json!({
                "method": "Target.attachedToTarget",
                "params": {
                    "sessionId": "sess-child-malformed",
                    "waitingForDebugger": true,
                    "targetInfo": {
                        "targetId": "target-worker-malformed",
                        "type": "worker",
                        "browserContextId": "ctx-1",
                        "url": "https://example.com/m.js"
                    }
                }
            }),
            &nav,
            &guard,
        )
        .unwrap();
    let cm_net: Value =
        serde_json::from_slice(&child_malformed[0][..child_malformed[0].len() - 1]).unwrap();
    assert!(
        proto
            .handle_internal_reply(
                cm_net["id"].as_u64().unwrap(),
                &json!({"id": cm_net["id"], "sessionId": "sess-child-malformed"}),
                &guard,
            )
            .is_err(),
        "ChildEnable reply missing both `result` and `error` MUST fail closed"
    );
    let mut proto = super::pipe::PumpProtocolState::new();

    // Mismatched `sessionId` on ChildEnable reply MUST fail closed (`P1 #6`)!
    let child2_cmds = proto
        .handle_event(
            &json!({
                "method": "Target.attachedToTarget",
                "params": {
                    "sessionId": "sess-child-2",
                    "waitingForDebugger": true,
                    "targetInfo": {
                        "targetId": "target-worker-2",
                        "type": "worker",
                        "browserContextId": "ctx-1",
                        "url": "https://example.com/w.js"
                    }
                }
            }),
            &nav,
            &guard,
        )
        .unwrap();
    let c2_net: Value =
        serde_json::from_slice(&child2_cmds[0][..child2_cmds[0].len() - 1]).unwrap();
    let c2_fetch: Value =
        serde_json::from_slice(&child2_cmds[1][..child2_cmds[1].len() - 1]).unwrap();
    assert!(
        proto
            .handle_internal_reply(
                c2_net["id"].as_u64().unwrap(),
                &json!({"id": c2_net["id"], "sessionId": "wrong-session", "result": {}}),
                &guard,
            )
            .is_err(),
        "mismatched sessionId on internal CDP reply MUST fail closed"
    );
    assert!(
        proto
            .handle_internal_reply(
                c2_fetch["id"].as_u64().unwrap(),
                &json!({"id": c2_fetch["id"], "sessionId": "sess-child-2", "error": {"code": -32000, "message": "policy blocked"}}),
                &guard,
            )
            .is_err(),
        "failed child Fetch.enable MUST fail closed"
    );

    // 3. Strict Session + RequestId + URL + loadingFailed correlation (`P1 #7`):
    let pinned: SocketAddr = "93.184.216.34:80".parse().unwrap();
    let _ = ledger.record_http_request("example.com", 80, "/doc", &[pinned], 300);
    assert!(
        proto
            .handle_event(
                &json!({
                    "method": "Network.responseReceived",
                    "sessionId": "sess-main",
                    "params": {
                        "requestId": "req-uncorrelated",
                        "response": {
                            "url": "http://example.com/doc",
                            "remoteIPAddress": "127.0.0.1",
                            "remotePort": 54321,
                            "fromDiskCache": false
                        }
                    }
                }),
                &nav,
                &guard,
            )
            .is_err(),
        "responseReceived without requestWillBeSent MUST fail closed"
    );
    proto
        .handle_event(
            &json!({
                "method": "Network.requestWillBeSent",
                "sessionId": "sess-main",
                "params": {
                    "requestId": "req-1",
                    "request": {"url": "http://example.com/doc#frag"}
                }
            }),
            &nav,
            &guard,
        )
        .unwrap();
    // Cross-session response with same requestId MUST fail closed!
    assert!(
        proto
            .handle_event(
                &json!({
                    "method": "Network.responseReceived",
                    "sessionId": "sess-other",
                    "params": {
                        "requestId": "req-1",
                        "response": {
                            "url": "http://example.com/doc",
                            "remoteIPAddress": "127.0.0.1",
                            "remotePort": 54321,
                            "fromDiskCache": false
                        }
                    }
                }),
                &nav,
                &guard,
            )
            .is_err(),
        "cross-session responseReceived MUST fail closed"
    );
    // Same-session, URL-matched response succeeds and consumes the 1 credit.
    proto
        .handle_event(
            &json!({
                "method": "Network.responseReceived",
                "sessionId": "sess-main",
                "params": {
                    "requestId": "req-1",
                    "response": {
                        "url": "http://example.com/doc",
                        "remoteIPAddress": "127.0.0.1",
                        "remotePort": 54321,
                        "fromDiskCache": false
                    }
                }
            }),
            &nav,
            &guard,
        )
        .unwrap();
    // URL mismatch between requestWillBeSent and responseReceived MUST fail closed!
    let _ = ledger.record_http_request("example.com", 80, "/other", &[pinned], 300);
    proto
        .handle_event(
            &json!({
                "method": "Network.requestWillBeSent",
                "sessionId": "sess-main",
                "params": {
                    "requestId": "req-url-mismatch",
                    "request": {"url": "http://example.com/doc"}
                }
            }),
            &nav,
            &guard,
        )
        .unwrap();
    assert!(
        proto
            .handle_event(
                &json!({
                    "method": "Network.responseReceived",
                    "sessionId": "sess-main",
                    "params": {
                        "requestId": "req-url-mismatch",
                        "response": {
                            "url": "http://example.com/other",
                            "remoteIPAddress": "127.0.0.1",
                            "remotePort": 54321,
                            "fromDiskCache": false
                        }
                    }
                }),
                &nav,
                &guard,
            )
            .is_err(),
        "URL mismatch between requestWillBeSent and responseReceived MUST fail closed"
    );
    // `Network.loadingFailed` MUST revoke the HTTP credit so it cannot be reused later!
    let _ = ledger.record_http_request("example.com", 80, "/aborted", &[pinned], 300);
    proto
        .handle_event(
            &json!({
                "method": "Network.requestWillBeSent",
                "sessionId": "sess-main",
                "params": {
                    "requestId": "req-fail",
                    "request": {"url": "http://example.com/aborted"}
                }
            }),
            &nav,
            &guard,
        )
        .unwrap();
    proto
        .handle_event(
            &json!({
                "method": "Network.loadingFailed",
                "sessionId": "sess-main",
                "params": {
                    "requestId": "req-fail"
                }
            }),
            &nav,
            &guard,
        )
        .unwrap();
    proto
        .handle_event(
            &json!({
                "method": "Network.requestWillBeSent",
                "sessionId": "sess-main",
                "params": {
                    "requestId": "req-replay",
                    "request": {"url": "http://example.com/aborted"}
                }
            }),
            &nav,
            &guard,
        )
        .unwrap();
    assert!(
        proto
            .handle_event(
                &json!({
                    "method": "Network.responseReceived",
                    "sessionId": "sess-main",
                    "params": {
                        "requestId": "req-replay",
                        "response": {
                            "url": "http://example.com/aborted",
                            "remoteIPAddress": "127.0.0.1",
                            "remotePort": 54321,
                            "fromDiskCache": false
                        }
                    }
                }),
                &nav,
                &guard,
            )
            .is_err(),
        "HTTP credit from a failed request MUST be revoked and unusable"
    );

    // Service Worker responses MUST NOT bypass request/session/URL correlation
    // or fresh proxy forwarding attestation as cached responses (`P1 #7`)!
    assert!(
        proto
            .handle_event(
                &json!({
                    "method": "Network.responseReceived",
                    "sessionId": "sess-main",
                    "params": {
                        "requestId": "req-sw-bypass",
                        "response": {
                            "url": "http://example.com/sw-doc",
                            "fromServiceWorker": true
                        }
                    }
                }),
                &nav,
                &guard,
            )
            .is_err(),
        "fromServiceWorker response without request/proxy correlation MUST fail closed"
    );

    // Early `Network.loadingFailed` arriving BEFORE asynchronous proxy credit
    // registration MUST suppress ONLY that exact request's unique Fetch token —
    // NEVER colliding with a concurrent sibling request or an immediate retry
    // to the exact same URL (`P1 #7`)!
    let http_ledger = Arc::new(ProxyLedger::new());
    let http_guard = Arc::new(IsolatedCdpGuard::new(
        EgressPolicy::TestLoopback {
            allowed_ports: [18080].into_iter().collect(),
        },
        54321,
        http_ledger.clone(),
    ));
    http_guard.bind_primary("ctx-1".into(), "target-main".into(), "sess-main".into());
    let mut http_proto = super::pipe::PumpProtocolState::new();
    let local_pinned: SocketAddr = "127.0.0.1:18080".parse().unwrap();
    let extract_proxy_token = |cmds: &[Vec<u8>]| -> String {
        let cmd: Value = serde_json::from_slice(&cmds[0][..cmds[0].len() - 1]).unwrap();
        assert_eq!(cmd["method"], "Fetch.continueRequest");
        cmd["params"]["headers"]
            .as_array()
            .unwrap()
            .iter()
            .find(|h| h["name"] == "X-CMspark-Proxy-Req")
            .unwrap()["value"]
            .as_str()
            .unwrap()
            .to_owned()
    };
    // Request A & concurrent sibling Request B both target the exact same URL.
    http_proto
        .handle_event(
            &json!({
                "method": "Network.requestWillBeSent",
                "sessionId": "sess-main",
                "params": {
                    "requestId": "req-conc-a",
                    "request": {"url": "http://127.0.0.1:18080/same-url"}
                }
            }),
            &nav,
            &http_guard,
        )
        .unwrap();
    let cmds_a = http_proto
        .handle_event(
            &json!({
                "method": "Fetch.requestPaused",
                "sessionId": "sess-main",
                "params": {
                    "requestId": "fetch-a",
                    "networkId": "req-conc-a",
                    "resourceType": "Fetch",
                    "request": {"url": "http://127.0.0.1:18080/same-url", "headers": {"Accept": "*/*"}}
                }
            }),
            &nav,
            &http_guard,
        )
        .unwrap();
    let tok_a = extract_proxy_token(&cmds_a);

    http_proto
        .handle_event(
            &json!({
                "method": "Network.requestWillBeSent",
                "sessionId": "sess-main",
                "params": {
                    "requestId": "req-conc-b",
                    "request": {"url": "http://127.0.0.1:18080/same-url"}
                }
            }),
            &nav,
            &http_guard,
        )
        .unwrap();
    let cmds_b = http_proto
        .handle_event(
            &json!({
                "method": "Fetch.requestPaused",
                "sessionId": "sess-main",
                "params": {
                    "requestId": "fetch-b",
                    "networkId": "req-conc-b",
                    "resourceType": "Fetch",
                    "request": {"url": "http://127.0.0.1:18080/same-url", "headers": {"Accept": "*/*"}}
                }
            }),
            &nav,
            &http_guard,
        )
        .unwrap();
    let tok_b = extract_proxy_token(&cmds_b);
    assert_ne!(
        tok_a, tok_b,
        "concurrent requests MUST receive distinct tokens"
    );

    // Request A fails (`Network.loadingFailed`) BEFORE proxy finishes DNS/connect!
    http_proto
        .handle_event(
            &json!({
                "method": "Network.loadingFailed",
                "sessionId": "sess-main",
                "params": {
                    "requestId": "req-conc-a"
                }
            }),
            &nav,
            &http_guard,
        )
        .unwrap();

    // Concurrent sibling Request B registers with `tok_b` and MUST NOT be cancelled!
    let credit_b = http_ledger.record_http_request_with_token(
        "127.0.0.1",
        18080,
        "/same-url",
        &[local_pinned],
        300,
        Some(&tok_b),
    );
    assert_ne!(
        credit_b, 0,
        "concurrent sibling request B MUST NOT consume request A's cancellation"
    );
    // Late proxy registration for cancelled Request A (`tok_a`) MUST be suppressed!
    let suppressed_a = http_ledger.record_http_request_with_token(
        "127.0.0.1",
        18080,
        "/same-url",
        &[local_pinned],
        300,
        Some(&tok_a),
    );
    assert_eq!(
        suppressed_a, 0,
        "late proxy credit for cancelled request A MUST be suppressed by its exact token tombstone"
    );
    // Sibling Request B's response succeeds cleanly.
    http_proto
        .handle_event(
            &json!({
                "method": "Network.responseReceived",
                "sessionId": "sess-main",
                "params": {
                    "requestId": "req-conc-b",
                    "response": {
                        "url": "http://127.0.0.1:18080/same-url",
                        "remoteIPAddress": "127.0.0.1",
                        "remotePort": 54321,
                        "fromDiskCache": false
                    }
                }
            }),
            &nav,
            &http_guard,
        )
        .unwrap();

    // Immediate retry Request C to the exact same URL gets a fresh `tok_c` and
    // succeeds cleanly without colliding with A's cancellation; an unproxied
    // response for Request D fails closed!
    http_proto
        .handle_event(
            &json!({
                "method": "Network.requestWillBeSent",
                "sessionId": "sess-main",
                "params": {
                    "requestId": "req-retry-c",
                    "request": {"url": "http://127.0.0.1:18080/same-url"}
                }
            }),
            &nav,
            &http_guard,
        )
        .unwrap();
    let cmds_c = http_proto
        .handle_event(
            &json!({
                "method": "Fetch.requestPaused",
                "sessionId": "sess-main",
                "params": {
                    "requestId": "fetch-c",
                    "networkId": "req-retry-c",
                    "resourceType": "Fetch",
                    "request": {"url": "http://127.0.0.1:18080/same-url", "headers": {}}
                }
            }),
            &nav,
            &http_guard,
        )
        .unwrap();
    let tok_c = extract_proxy_token(&cmds_c);
    assert_ne!(
        http_ledger.record_http_request_with_token(
            "127.0.0.1",
            18080,
            "/same-url",
            &[local_pinned],
            300,
            Some(&tok_c),
        ),
        0
    );
    http_proto
        .handle_event(
            &json!({
                "method": "Network.responseReceived",
                "sessionId": "sess-main",
                "params": {
                    "requestId": "req-retry-c",
                    "response": {
                        "url": "http://127.0.0.1:18080/same-url",
                        "remoteIPAddress": "127.0.0.1",
                        "remotePort": 54321,
                        "fromDiskCache": false
                    }
                }
            }),
            &nav,
            &http_guard,
        )
        .unwrap();

    // Unproxied response without a matching token credit MUST fail closed.
    http_proto
        .handle_event(
            &json!({
                "method": "Network.requestWillBeSent",
                "sessionId": "sess-main",
                "params": {
                    "requestId": "req-unproxied-d",
                    "request": {"url": "http://127.0.0.1:18080/same-url"}
                }
            }),
            &nav,
            &http_guard,
        )
        .unwrap();
    let _ = http_proto
        .handle_event(
            &json!({
                "method": "Fetch.requestPaused",
                "sessionId": "sess-main",
                "params": {
                    "requestId": "fetch-d",
                    "networkId": "req-unproxied-d",
                    "resourceType": "Fetch",
                    "request": {"url": "http://127.0.0.1:18080/same-url", "headers": {}}
                }
            }),
            &nav,
            &http_guard,
        )
        .unwrap();
    assert!(
        http_proto
            .handle_event(
                &json!({
                    "method": "Network.responseReceived",
                    "sessionId": "sess-main",
                    "params": {
                        "requestId": "req-unproxied-d",
                        "response": {
                            "url": "http://127.0.0.1:18080/same-url",
                            "remoteIPAddress": "127.0.0.1",
                            "remotePort": 54321,
                            "fromDiskCache": false
                        }
                    }
                }),
                &nav,
                &http_guard,
            )
            .is_err(),
        "tokenized request without matching proxy credit MUST fail closed"
    );

    // Global cap across >512 distinct token cancellations MUST stay bounded.
    for i in 0..600 {
        http_ledger.revoke_failed_http_token(&format!("cmsp-flood-{i}"));
    }
    assert!(
        http_ledger.pending_token_cancellations_len_for_test() <= 512,
        "global token cancellation table MUST stay bounded at <= 512"
    );

    // WebSocket `ws://` attestation MUST NOT consume tokenized plain-HTTP credits,
    // and MUST only succeed against dedicated WS upgrade credits (`P1 #7`)!
    let ws_http_cmds = http_proto
        .handle_event(
            &json!({
                "method": "Fetch.requestPaused",
                "sessionId": "sess-main",
                "params": {
                    "requestId": "fetch-ws-iso",
                    "networkId": "req-http-shared-path",
                    "resourceType": "Fetch",
                    "request": {"url": "http://127.0.0.1:18080/shared-chat", "headers": {}}
                }
            }),
            &nav,
            &http_guard,
        )
        .unwrap();
    let ws_http_tok = extract_proxy_token(&ws_http_cmds);
    http_proto
        .handle_event(
            &json!({
                "method": "Network.requestWillBeSent",
                "sessionId": "sess-main",
                "params": {
                    "requestId": "req-http-shared-path",
                    "request": {"url": "http://127.0.0.1:18080/shared-chat"}
                }
            }),
            &nav,
            &http_guard,
        )
        .unwrap();
    assert_ne!(
        http_ledger.record_http_request_with_token(
            "127.0.0.1",
            18080,
            "/shared-chat",
            &[local_pinned],
            300,
            Some(&ws_http_tok),
        ),
        0
    );
    // Attempting to attest a `ws://` upgrade against the SAME path MUST FAIL
    // without stealing the tokenized HTTP credit!
    assert!(
        http_ledger
            .attest_websocket_url("ws://127.0.0.1:18080/shared-chat", Instant::now())
            .is_err(),
        "ws:// attestation MUST NOT consume a tokenized plain-HTTP credit"
    );
    // The tokenized HTTP response MUST STILL succeed because its credit was preserved!
    http_proto
        .handle_event(
            &json!({
                "method": "Network.responseReceived",
                "sessionId": "sess-main",
                "params": {
                    "requestId": "req-http-shared-path",
                    "response": {
                        "url": "http://127.0.0.1:18080/shared-chat",
                        "remoteIPAddress": "127.0.0.1",
                        "remotePort": 54321,
                        "fromDiskCache": false
                    }
                }
            }),
            &nav,
            &http_guard,
        )
        .unwrap();
    // Dedicated `record_ws_upgrade_request` satisfies `ws://` cleanly.
    let _ = http_ledger.record_ws_upgrade_request(
        "127.0.0.1",
        18080,
        "/shared-chat",
        &[local_pinned],
        300,
    );
    assert!(
        http_ledger
            .attest_websocket_url("ws://127.0.0.1:18080/shared-chat", Instant::now())
            .is_ok()
    );

    // Reaching 512 live un-correlated `pending_fetch_tokens` MUST fail closed
    // rather than wiping existing pending request identities (`P1 #7`)!
    let mut flood_proto = super::pipe::PumpProtocolState::new();
    for i in 0..512 {
        flood_proto
            .handle_event(
                &json!({
                    "method": "Fetch.requestPaused",
                    "sessionId": "sess-main",
                    "params": {
                        "requestId": format!("fetch-cap-{i}"),
                        "networkId": format!("net-cap-{i}"),
                        "resourceType": "Fetch",
                        "request": {"url": "http://127.0.0.1:18080/cap", "headers": {}}
                    }
                }),
                &nav,
                &http_guard,
            )
            .unwrap();
    }
    assert!(
        flood_proto
            .handle_event(
                &json!({
                    "method": "Fetch.requestPaused",
                    "sessionId": "sess-main",
                    "params": {
                        "requestId": "fetch-cap-overflow",
                        "networkId": "net-cap-overflow",
                        "resourceType": "Fetch",
                        "request": {"url": "http://127.0.0.1:18080/cap", "headers": {}}
                    }
                }),
                &nav,
                &http_guard,
            )
            .is_err(),
        "513th live un-correlated Fetch token MUST fail closed instead of clearing existing associations"
    );
}

#[test]
fn phase2a_controller_concurrent_takeover_and_outcome_unknown_contract() {
    let core = ControlCore::new();
    let ctrl = BrowserController { core: core.clone() };
    assert_eq!(ctrl.state(), BrowserControlState::AgentControlled);
    assert_eq!(ctrl.task_generation(), 1);
    assert!(!ctrl.outcome_unknown());

    let gen1 = core.begin_action(true).unwrap();
    assert_eq!(gen1, 1);
    let no_cancel = AtomicBool::new(false);
    let d1 = Deadline::new(&no_cancel);
    core.enter_dispatched(gen1, &d1).unwrap();

    // Concurrent takeover from another thread while a side-effect is dispatched
    // MUST atomically switch state, bump generation, and latch `outcome_unknown`.
    let ctrl_bg = ctrl.clone();
    let gen2 = thread::spawn(move || ctrl_bg.take_over()).join().unwrap();
    assert_eq!(gen2, 2);
    assert_eq!(ctrl.state(), BrowserControlState::HumanControlled);
    assert!(ctrl.outcome_unknown());
    assert_eq!(ctrl.outcome_unknown_generation(), Some(2));
    assert_eq!(
        core.finish_dispatched_if_uninterrupted(gen1),
        Err(gen2),
        "atomic finish_dispatched_if_uninterrupted MUST report concurrent takeover"
    );
    assert!(core.is_interrupted_since(gen1));

    // Any further action is blocked while human-controlled.
    assert!(matches!(
        core.begin_action(true),
        Err(ActionError::Blocked(_))
    ));

    // Resume increments generation and clears `outcome_unknown` only if uninterrupted.
    let gen3 = core.begin_resume().unwrap();
    assert_eq!(gen3, 3);
    assert!(!core.is_interrupted_since(gen3));
    core.finish_resume(gen3).unwrap();
    assert_eq!(ctrl.state(), BrowserControlState::AgentControlled);
    assert!(!ctrl.outcome_unknown());
    assert_eq!(ctrl.task_generation(), 3);

    // Direct OutcomeUnknown latch (e.g., mid-flight timeout) blocks subsequent
    // mutating actions fail-closed until explicitly acknowledged.
    let _ = core.latch_outcome_unknown();
    assert!(ctrl.outcome_unknown());
    assert!(matches!(
        core.begin_action(true),
        Err(ActionError::Blocked(_))
    ));
    core.acknowledge_outcome_unknown();
    assert!(!ctrl.outcome_unknown());
    assert!(core.begin_action(true).is_ok());
}

#[test]
fn phase2a_cancellation_during_validation_preserves_selection_and_navigation() {
    use super::pipe::{NavReady, PumpCmd};
    use std::sync::mpsc;

    // 1. Cancel arriving WHILE `Page.getFrameTree` validation reply is pending:
    //    MUST return `FailedBeforeDispatch(CANCELLED)`, NEVER latch `OutcomeUnknown`,
    //    NEVER send `Runtime.callFunctionOn`, AND preserve `browser.selection` so
    //    an immediate retry succeeds without re-reading (`P1 #5`)!
    let (cmd_tx, cmd_rx) = mpsc::channel::<PumpCmd>();
    let cancel = Arc::new(AtomicBool::new(false));
    let cancel_bg = cancel.clone();
    let invoked_count = Arc::new(AtomicUsize::new(0));
    let invoked_bg = invoked_count.clone();

    let responder = thread::spawn(move || {
        // Call #1: `Page.getFrameTree` during Click #1 — flip `cancel = true`
        // WHILE the validation reply is pending, then deliver the valid reply.
        if let Ok(PumpCmd::Request {
            id,
            session,
            payload,
            reply,
        }) = cmd_rx.recv()
        {
            let req: Value = serde_json::from_slice(&payload[..payload.len() - 1]).unwrap();
            assert_eq!(req["method"], "Page.getFrameTree");
            // Wait long enough for the caller to pass the pre-wait check and enter
            // `reply_rx.recv_timeout(10ms)`, then flip `cancel = true` and deliver
            // the reply so the post-wait `deadline.check()?` catches it (`P1 #5`).
            thread::sleep(Duration::from_millis(25));
            cancel_bg.store(true, Ordering::Release);
            let _ = reply.send(Ok(json!({
                "id": id,
                "sessionId": session,
                "result": {"frameTree": {"frame": {"id": "frame-top", "loaderId": "loader-1"}}}
            })));
        }
        // Call #2: retry `Action::Click(1)` with `cancel = false` MUST still have
        // the preserved `selection` and proceed to `Runtime.callFunctionOn`!
        while let Ok(cmd) = cmd_rx.recv() {
            match cmd {
                PumpCmd::Request {
                    id,
                    session,
                    payload,
                    reply,
                } => {
                    let req: Value = serde_json::from_slice(&payload[..payload.len() - 1]).unwrap();
                    match req["method"].as_str() {
                        Some("Page.getFrameTree") => {
                            let _ = reply.send(Ok(json!({
                                "id": id,
                                "sessionId": session,
                                "result": {"frameTree": {"frame": {"id": "frame-top", "loaderId": "loader-1"}}}
                            })));
                        }
                        Some("Runtime.callFunctionOn") => {
                            invoked_bg.fetch_add(1, Ordering::SeqCst);
                            // Return `"hidden"` (pre-mutation DOM refusal) so test stops cleanly
                            // right after proving the preserved selection reached dispatch!
                            let _ = reply.send(Ok(json!({
                                "id": id,
                                "sessionId": session,
                                "result": {"result": {"value": "hidden"}}
                            })));
                            break;
                        }
                        other => panic!("unexpected CDP method: {other:?}"),
                    }
                }
                PumpCmd::Shutdown => break,
                PumpCmd::InjectEvent(_) => {}
            }
        }
    });

    let mut browser = Browser::new_synthetic_for_test(
        cmd_tx,
        Some(Element {
            id: 1,
            label: "提交".into(),
            editable: false,
            action_scope: ElementActionScope::PublicSearchSubmit,
        }),
    );
    assert!(browser.has_selection_for_test());
    let first = browser.execute_settled(Action::Click(1), &cancel);
    assert!(
        matches!(first, Err(ActionError::FailedBeforeDispatch(ref msg)) if msg == CANCELLED),
        "cancellation during validation wait MUST return FailedBeforeDispatch(CANCELLED), got {first:?}"
    );
    assert!(
        !browser.outcome_unknown(),
        "cancellation during validation wait MUST NOT latch OutcomeUnknown"
    );
    assert_eq!(
        invoked_count.load(Ordering::SeqCst),
        0,
        "mutating Runtime.callFunctionOn MUST NOT be sent after validation-wait cancellation"
    );
    assert!(
        browser.has_selection_for_test(),
        "selection MUST be preserved when cancelled during pre-dispatch frame validation"
    );

    // Retry immediately with `cancel = false` (NO fresh `Action::Read`):
    // preserved selection MUST reach `Runtime.callFunctionOn`!
    cancel.store(false, Ordering::Release);
    let retry = browser.execute_settled(Action::Click(1), &cancel);
    assert!(
        matches!(retry, Err(ActionError::FailedBeforeDispatch(ref msg)) if msg == HIDDEN),
        "preserved selection MUST dispatch cleanly on immediate retry, got {retry:?}"
    );
    assert_eq!(invoked_count.load(Ordering::SeqCst), 1);
    responder.join().unwrap();

    // 2. Cancel arriving while `Navigate`'s `Page.getFrameTree` validation is
    //    pending MUST preserve an independent pending navigation `loader-B`!
    let (cmd_tx2, cmd_rx2) = mpsc::channel::<PumpCmd>();
    let cancel2 = Arc::new(AtomicBool::new(false));
    let cancel2_bg = cancel2.clone();
    let nav_sent = Arc::new(AtomicUsize::new(0));
    let nav_sent_bg = nav_sent.clone();
    let responder2 = thread::spawn(move || {
        while let Ok(cmd) = cmd_rx2.recv() {
            match cmd {
                PumpCmd::Request {
                    id,
                    session,
                    payload,
                    reply,
                } => {
                    let req: Value = serde_json::from_slice(&payload[..payload.len() - 1]).unwrap();
                    match req["method"].as_str() {
                        Some("Page.getFrameTree") => {
                            cancel2_bg.store(true, Ordering::Release);
                            let _ = reply.send(Ok(json!({
                                "id": id,
                                "sessionId": session,
                                "result": {"frameTree": {"frame": {"id": "frame-top", "loaderId": "loader-1"}}}
                            })));
                        }
                        Some("Page.navigate") => {
                            nav_sent_bg.fetch_add(1, Ordering::SeqCst);
                            break;
                        }
                        _ => {}
                    }
                }
                PumpCmd::Shutdown => break,
                PumpCmd::InjectEvent(_) => {}
            }
        }
    });
    let mut browser2 = Browser::new_synthetic_for_test(cmd_tx2, None);
    {
        let mut nav = browser2
            .pipe
            .navigation
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        nav.watch("frame-top");
        nav.observe(&json!({
            "method": "Page.frameStartedNavigating",
            "params": {
                "frameId": "frame-top",
                "loaderId": "loader-B",
                "navigationType": "differentDocument"
            }
        }));
    }
    let nav_cancel = browser2.execute_settled(
        Action::Navigate("https://93.184.216.34/next".into()),
        &cancel2,
    );
    assert!(
        matches!(nav_cancel, Err(ActionError::FailedBeforeDispatch(ref msg)) if msg == CANCELLED),
        "Navigate cancelled during Page.getFrameTree MUST return FailedBeforeDispatch(CANCELLED), got {nav_cancel:?}"
    );
    assert!(!browser2.outcome_unknown());
    assert_eq!(nav_sent.load(Ordering::SeqCst), 0);
    let old_frame = json!({"id": "frame-top", "loaderId": "loader-1"});
    assert_eq!(
        browser2.pipe.nav_ready(&old_frame, None),
        NavReady::Waiting,
        "independent pending navigation loader-B MUST stay preserved across validation-wait cancel"
    );
    drop(browser2);
    responder2.join().unwrap();
}

#[test]
fn phase2a_zero_acceptance_transport_failures_never_latch_outcome_unknown() {
    use super::pipe::PumpCmd;
    use std::sync::mpsc;

    let old_frame = json!({"id": "frame-top", "loaderId": "loader-1"});

    // 1. Pumped transport `SendError` (pump receiver dropped AFTER `Page.getFrameTree`
    //    while `pumped.closed` is still `false`): proves 0 bytes enqueued ->
    //    `FailedBeforeDispatch`, `!outcome_unknown()`, `selection` preserved (`P1 #5`).
    {
        let (cmd_tx, cmd_rx) = mpsc::channel::<PumpCmd>();
        let responder = thread::spawn(move || {
            let (id, session, reply) = match cmd_rx.recv().unwrap() {
                PumpCmd::Request {
                    id,
                    session,
                    payload,
                    reply,
                } => {
                    let req: Value = serde_json::from_slice(&payload[..payload.len() - 1]).unwrap();
                    assert_eq!(req["method"], "Page.getFrameTree");
                    (id, session, reply)
                }
                _ => panic!("expected Page.getFrameTree request"),
            };
            // Drop `cmd_rx` BEFORE sending the validation reply so the mutating
            // `cmd_tx.send(...)` deterministically hits `Err(SendError)`.
            drop(cmd_rx);
            let _ = reply.send(Ok(json!({
                "id": id,
                "sessionId": session,
                "result": {"frameTree": {"frame": {"id": "frame-top", "loaderId": "loader-1"}}}
            })));
        });
        let mut browser = Browser::new_synthetic_for_test(
            cmd_tx,
            Some(Element {
                id: 1,
                label: "提交".into(),
                editable: false,
                action_scope: ElementActionScope::PublicSearchSubmit,
            }),
        );
        let cancel = AtomicBool::new(false);
        let res = browser.execute_settled(Action::Click(1), &cancel);
        assert!(
            matches!(res, Err(ActionError::FailedBeforeDispatch(ref msg)) if msg == CLOSED),
            "Pumped SendError (zero enqueue) MUST return FailedBeforeDispatch(CLOSED), got {res:?}"
        );
        assert!(
            !browser.outcome_unknown(),
            "Pumped SendError MUST NOT latch OutcomeUnknown"
        );
        assert!(
            browser.has_selection_for_test(),
            "Pumped SendError MUST preserve selection"
        );
        responder.join().unwrap();
    }

    // 2. Pumped transport `SendError` on `Action::Navigate` MUST preserve `Navigation` state
    //    (does NOT invoke `nav.watch(...)` on zero-enqueue failure) and MUST NOT latch `OutcomeUnknown`.
    {
        let (cmd_tx, cmd_rx) = mpsc::channel::<PumpCmd>();
        let responder = thread::spawn(move || {
            let (id, session, reply) = match cmd_rx.recv().unwrap() {
                PumpCmd::Request {
                    id,
                    session,
                    payload,
                    reply,
                } => {
                    let req: Value = serde_json::from_slice(&payload[..payload.len() - 1]).unwrap();
                    assert_eq!(req["method"], "Page.getFrameTree");
                    (id, session, reply)
                }
                _ => panic!("expected Page.getFrameTree request"),
            };
            drop(cmd_rx);
            let _ = reply.send(Ok(json!({
                "id": id,
                "sessionId": session,
                "result": {"frameTree": {"frame": {"id": "frame-top", "loaderId": "loader-1"}}}
            })));
        });
        let mut browser = Browser::new_synthetic_for_test(cmd_tx, None);
        {
            let mut nav = browser
                .pipe
                .navigation
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            nav.watch("frame-top");
            nav.observe(&json!({
                "method": "Page.frameNavigated",
                "params": {"frame": old_frame}
            }));
        }
        assert!(browser.pipe.nav_changed());
        let cancel = AtomicBool::new(false);
        let res = browser.execute_settled(
            Action::Navigate("https://93.184.216.34/next".into()),
            &cancel,
        );
        assert!(
            matches!(res, Err(ActionError::FailedBeforeDispatch(ref msg)) if msg == CLOSED),
            "Pumped Navigate SendError MUST return FailedBeforeDispatch(CLOSED), got {res:?}"
        );
        assert!(!browser.outcome_unknown());
        assert!(
            browser.pipe.nav_changed(),
            "Pumped SendError MUST NOT reset Navigation via nav.watch()"
        );
        responder.join().unwrap();
    }

    // 3. Direct transport zero-acceptance & partial-write boundary tests (Windows SendPipe).
    #[cfg(windows)]
    {
        use std::io::Write;

        let write_frame_tree_reply = |w: &mut std::fs::File, id: u64| {
            let mut bytes = serde_json::to_vec(&json!({
                "id": id,
                "sessionId": "sess-test",
                "result": {"frameTree": {"frame": {"id": "frame-top", "loaderId": "loader-1"}}}
            }))
            .unwrap();
            bytes.push(0);
            w.write_all(&bytes).unwrap();
        };

        // 3a. Direct byte-0 `WouldBlock` + cancellation: 0 bytes written ->
        //     `FailedBeforeDispatch(CANCELLED)`, `!outcome_unknown()`, selection & loader-B preserved!
        {
            let (tx, rx) = mpsc::sync_channel::<Vec<u8>>(1);
            let tx_fill = tx.clone();
            let (mut browser, mut recv_writer) = Browser::new_synthetic_direct_for_test(
                Some(tx),
                Some(Element {
                    id: 1,
                    label: "提交".into(),
                    editable: false,
                    action_scope: ElementActionScope::PublicSearchSubmit,
                }),
            );
            let cancel = Arc::new(AtomicBool::new(false));
            let cancel_bg = cancel.clone();
            let responder = thread::spawn(move || {
                let first = rx.recv().unwrap();
                let req: Value = serde_json::from_slice(&first[..first.len() - 1]).unwrap();
                assert_eq!(req["method"], "Page.getFrameTree");
                let id = req["id"].as_u64().unwrap();
                // Pre-fill the 1-slot sync channel BEFORE sending the validation reply
                // so the very first write of `Runtime.callFunctionOn` hits `WouldBlock`.
                tx_fill.try_send(b"prefill".to_vec()).unwrap();
                write_frame_tree_reply(&mut recv_writer, id);
                thread::sleep(Duration::from_millis(25));
                cancel_bg.store(true, Ordering::Release);
                // Confirm only our prefill dummy is in the channel (0 mutating bytes accepted).
                assert_eq!(rx.recv().unwrap(), b"prefill");
                assert!(rx.try_recv().is_err());
            });
            let res = browser.execute_settled(Action::Click(1), &cancel);
            assert!(
                matches!(res, Err(ActionError::FailedBeforeDispatch(ref msg)) if msg == CANCELLED),
                "Direct byte-0 WouldBlock + cancel MUST return FailedBeforeDispatch(CANCELLED), got {res:?}"
            );
            assert!(!browser.outcome_unknown());
            assert!(browser.has_selection_for_test());
            responder.join().unwrap();
        }

        // 3b. Direct byte-0 `BrokenPipe` on `Action::Navigate`:
        //     0 bytes written -> `FailedBeforeDispatch(CLOSED)`, `!outcome_unknown()`, `Navigation` untouched!
        {
            let (tx, rx) = mpsc::sync_channel::<Vec<u8>>(1);
            let (mut browser, mut recv_writer) =
                Browser::new_synthetic_direct_for_test(Some(tx), None);
            {
                let mut nav = browser
                    .pipe
                    .navigation
                    .lock()
                    .unwrap_or_else(|e| e.into_inner());
                nav.watch("frame-top");
                nav.observe(&json!({
                    "method": "Page.frameNavigated",
                    "params": {"frame": old_frame}
                }));
            }
            assert!(browser.pipe.nav_changed());
            let responder = thread::spawn(move || {
                let first = rx.recv().unwrap();
                let req: Value = serde_json::from_slice(&first[..first.len() - 1]).unwrap();
                assert_eq!(req["method"], "Page.getFrameTree");
                let id = req["id"].as_u64().unwrap();
                // Drop `rx` BEFORE replying so byte-0 write of `Page.navigate` hits `BrokenPipe`.
                drop(rx);
                write_frame_tree_reply(&mut recv_writer, id);
            });
            let cancel = AtomicBool::new(false);
            let res = browser.execute_settled(
                Action::Navigate("https://93.184.216.34/next".into()),
                &cancel,
            );
            assert!(
                matches!(res, Err(ActionError::FailedBeforeDispatch(ref msg)) if msg == CLOSED),
                "Direct byte-0 BrokenPipe MUST return FailedBeforeDispatch(CLOSED), got {res:?}"
            );
            assert!(!browser.outcome_unknown());
            assert!(
                browser.pipe.nav_changed(),
                "Direct byte-0 BrokenPipe MUST NOT reset Navigation via nav.watch()"
            );
            responder.join().unwrap();
        }

        // 3c. Direct partial transmission (>16KB payload: chunk 1 writes 16384 bytes ->
        //     accepted; chunk 2 hits `WouldBlock` + cancel): MUST fail closed as
        //     `OutcomeUnknown`, latch `outcome_unknown()`, and clear `selection`!
        {
            let (tx, rx) = mpsc::sync_channel::<Vec<u8>>(1);
            let (mut browser, mut recv_writer) = Browser::new_synthetic_direct_for_test(
                Some(tx),
                Some(Element {
                    id: 1,
                    label: "搜索".into(),
                    editable: true,
                    action_scope: ElementActionScope::PublicSearchInput,
                }),
            );
            let cancel = Arc::new(AtomicBool::new(false));
            let cancel_bg = cancel.clone();
            let responder = thread::spawn(move || {
                let first = rx.recv().unwrap();
                let req: Value = serde_json::from_slice(&first[..first.len() - 1]).unwrap();
                assert_eq!(req["method"], "Page.getFrameTree");
                let id = req["id"].as_u64().unwrap();
                // Leave the 1-slot channel empty so chunk 1 (16384 bytes) is accepted,
                // while chunk 2 blocks with `WouldBlock` until `cancel` flips true!
                write_frame_tree_reply(&mut recv_writer, id);
                thread::sleep(Duration::from_millis(30));
                cancel_bg.store(true, Ordering::Release);
                // Prove partial transmission actually accepted the first 16384-byte chunk.
                let chunk1 = rx.recv().unwrap();
                assert_eq!(chunk1.len(), 16384);
            });
            let res = browser.execute_settled(Action::Fill(1, "a".repeat(16384)), &cancel);
            assert!(
                matches!(res, Err(ActionError::OutcomeUnknown { .. })),
                "Direct partial write + cancel MUST fail closed as OutcomeUnknown, got {res:?}"
            );
            assert!(
                browser.outcome_unknown(),
                "Direct partial write MUST latch outcome_unknown()"
            );
            assert!(
                !browser.has_selection_for_test(),
                "Direct partial write MUST clear selection"
            );
            responder.join().unwrap();
        }
    }
}

#[test]
fn phase2a_scroll_cannot_erase_independent_pending_navigation() {
    use super::pipe::{NavReady, PumpCmd};
    use std::sync::mpsc;

    let (cmd_tx, cmd_rx) = mpsc::channel::<PumpCmd>();
    let scroll_sent = Arc::new(AtomicUsize::new(0));
    let scroll_sent_bg = scroll_sent.clone();
    let cancel_resume = Arc::new(AtomicBool::new(false));
    let cancel_resume_bg = cancel_resume.clone();
    let frame_tree_calls = Arc::new(AtomicUsize::new(0));
    let frame_tree_calls_bg = frame_tree_calls.clone();

    let responder = thread::spawn(move || {
        while let Ok(cmd) = cmd_rx.recv() {
            match cmd {
                PumpCmd::Request {
                    id,
                    session,
                    payload,
                    reply,
                } => {
                    let req: Value = serde_json::from_slice(&payload[..payload.len() - 1]).unwrap();
                    match req["method"].as_str() {
                        Some("Page.getFrameTree") => {
                            let n = frame_tree_calls_bg.fetch_add(1, Ordering::SeqCst);
                            // On the 3rd+ call (during `resume()` polling stale doc A
                            // while `loader-B` has still not committed), flip `cancel_resume`
                            // so `resume()` exits cleanly proving it never accepted doc A.
                            if n >= 2 {
                                cancel_resume_bg.store(true, Ordering::Release);
                            }
                            let _ = reply.send(Ok(json!({
                                "id": id,
                                "sessionId": session,
                                "result": {"frameTree": {"frame": {"id": "frame-top", "loaderId": "loader-1"}}}
                            })));
                        }
                        Some("Page.createIsolatedWorld") => {
                            let _ = reply.send(Ok(json!({
                                "id": id,
                                "sessionId": session,
                                "result": {"executionContextId": 7}
                            })));
                        }
                        Some("Runtime.callFunctionOn") => {
                            scroll_sent_bg.fetch_add(1, Ordering::SeqCst);
                            let _ = reply.send(Ok(json!({
                                "id": id,
                                "sessionId": session,
                                "result": {"result": {"value": true}}
                            })));
                        }
                        other => {
                            panic!("unexpected CDP method during Scroll/resume test: {other:?}")
                        }
                    }
                }
                PumpCmd::Shutdown => break,
                PumpCmd::InjectEvent(_) => {}
            }
        }
    });

    let mut browser = Browser::new_synthetic_for_test(
        cmd_tx,
        Some(Element {
            id: 1,
            label: "继续".into(),
            editable: false,
            action_scope: ElementActionScope::PublicNavClick,
        }),
    );
    let controller = browser.controller();
    // Establish independent pending provisional navigation `loader-B` while doc A (`loader-1`)
    // is still visible.
    {
        let mut nav = browser
            .pipe
            .navigation
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        nav.watch("frame-top");
        nav.observe(&json!({
            "method": "Page.frameStartedNavigating",
            "params": {
                "frameId": "frame-top",
                "loaderId": "loader-B",
                "navigationType": "differentDocument"
            }
        }));
    }

    let cancel = AtomicBool::new(false);
    let scroll_res = browser.execute_settled(
        Action::Scroll {
            delta_x: 0,
            delta_y: 300,
        },
        &cancel,
    );
    assert!(
        matches!(scroll_res, Err(ActionError::FailedBeforeDispatch(ref msg)) if msg == STALE),
        "Scroll while independent loader-B is pending MUST fail before dispatch with STALE, got {scroll_res:?}"
    );
    assert_eq!(
        scroll_sent.load(Ordering::SeqCst),
        0,
        "Scroll MUST NOT dispatch Runtime.callFunctionOn while loader-B is pending"
    );
    assert!(!browser.outcome_unknown());
    assert!(
        browser.has_selection_for_test(),
        "Pre-dispatch Scroll STALE refusal MUST preserve selection"
    );

    let old_frame = json!({"id": "frame-top", "loaderId": "loader-1"});
    assert_eq!(
        browser.pipe.nav_ready(&old_frame, None),
        NavReady::Waiting,
        "Scroll refusal MUST preserve independent pending loader-B"
    );

    // Even after takeover, `resume()` MUST NOT accept stale document A while loader-B
    // remains uncommitted!
    controller.take_over();
    let resume_res = browser.resume(&cancel_resume);
    assert!(
        resume_res.is_err(),
        "resume() MUST NOT return stale document A while pending loader-B has not committed, got {resume_res:?}"
    );
    assert_eq!(
        browser.control_state(),
        BrowserControlState::HumanControlled,
        "failed resume() MUST NOT restore AgentControlled before loader-B commits"
    );
    assert_eq!(browser.pipe.nav_ready(&old_frame, None), NavReady::Waiting);

    // Once loader-B commits, navigation transitions cleanly to Ready on frame B.
    let frame_b = json!({"id": "frame-top", "loaderId": "loader-B"});
    {
        let mut nav = browser
            .pipe
            .navigation
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        nav.observe(&json!({
            "method": "Page.frameNavigated",
            "params": {"frame": frame_b}
        }));
    }
    assert_eq!(browser.pipe.nav_ready(&frame_b, None), NavReady::Ready);

    drop(browser);
    responder.join().unwrap();
}

#[test]
fn phase2a_back_navigate_and_receipt_validation_invariants() {
    use super::pipe::{NavReady, PumpCmd};
    use std::sync::mpsc;

    let old_frame = json!({"id": "frame-top", "loaderId": "loader-1"});

    // 1. Accepted Back / Navigate MUST NOT erase an independent pending navigation `loader-B`
    //    (rejected before dispatch with `STALE`, zero mutating CDP sent, `loader-B` preserved).
    {
        let (cmd_tx, cmd_rx) = mpsc::channel::<PumpCmd>();
        let mutating_sent = Arc::new(AtomicUsize::new(0));
        let mutating_sent_bg = mutating_sent.clone();
        let responder = thread::spawn(move || {
            while let Ok(cmd) = cmd_rx.recv() {
                match cmd {
                    PumpCmd::Request {
                        id,
                        session,
                        payload,
                        reply,
                    } => {
                        let req: Value =
                            serde_json::from_slice(&payload[..payload.len() - 1]).unwrap();
                        match req["method"].as_str() {
                            Some("Page.getFrameTree") => {
                                let _ = reply.send(Ok(json!({
                                    "id": id,
                                    "sessionId": session,
                                    "result": {"frameTree": {"frame": {"id": "frame-top", "loaderId": "loader-1"}}}
                                })));
                            }
                            Some("Page.getNavigationHistory") => {
                                let _ = reply.send(Ok(json!({
                                    "id": id,
                                    "sessionId": session,
                                    "result": {
                                        "currentIndex": 1,
                                        "entries": [
                                            {"id": 10, "url": "https://93.184.216.34/prev"},
                                            {"id": 11, "url": "https://93.184.216.34/curr"}
                                        ]
                                    }
                                })));
                            }
                            Some("Page.navigate") | Some("Page.navigateToHistoryEntry") => {
                                mutating_sent_bg.fetch_add(1, Ordering::SeqCst);
                                let _ = reply.send(Ok(json!({
                                    "id": id,
                                    "sessionId": session,
                                    "error": {"code": -32000, "message": "failed"}
                                })));
                            }
                            other => panic!("unexpected CDP method: {other:?}"),
                        }
                    }
                    PumpCmd::Shutdown => break,
                    PumpCmd::InjectEvent(_) => {}
                }
            }
        });
        let mut browser = Browser::new_synthetic_for_test(
            cmd_tx,
            Some(Element {
                id: 1,
                label: "继续".into(),
                editable: false,
                action_scope: ElementActionScope::PublicNavClick,
            }),
        );
        browser.approved.insert("https://93.184.216.34".into());
        {
            let mut nav = browser
                .pipe
                .navigation
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            nav.watch("frame-top");
            nav.observe(&json!({
                "method": "Page.frameStartedNavigating",
                "params": {
                    "frameId": "frame-top",
                    "loaderId": "loader-B",
                    "navigationType": "differentDocument"
                }
            }));
        }
        let cancel = AtomicBool::new(false);
        let nav_res = browser.execute_settled(
            Action::Navigate("https://93.184.216.34/next".into()),
            &cancel,
        );
        assert!(
            matches!(nav_res, Err(ActionError::FailedBeforeDispatch(ref msg)) if msg == STALE),
            "Navigate while loader-B is pending MUST fail before dispatch with STALE, got {nav_res:?}"
        );
        let back_res = browser.execute_settled(Action::Back, &cancel);
        assert!(
            matches!(back_res, Err(ActionError::FailedBeforeDispatch(ref msg)) if msg == STALE),
            "Back while loader-B is pending MUST fail before dispatch with STALE, got {back_res:?}"
        );
        assert_eq!(mutating_sent.load(Ordering::SeqCst), 0);
        assert!(!browser.outcome_unknown());
        assert!(browser.has_selection_for_test());
        assert_eq!(browser.pipe.nav_ready(&old_frame, None), NavReady::Waiting);
        drop(browser);
        responder.join().unwrap();
    }

    // 2. Malformed Scroll receipts (`{}`, missing fields, wrong types, extra keys)
    //    MUST fail closed IMMEDIATELY as `OutcomeUnknown` without issuing any
    //    post-dispatch snapshot `Page.getFrameTree` observation (`P1 #2`).
    for malformed in [
        json!({}),
        json!({"moved": true}),
        json!({"moved": "yes", "scrollX": 0, "scrollY": 0}),
        json!({"moved": true, "scrollX": 1.5, "scrollY": 0}),
        json!({"moved": true, "scrollX": 0, "scrollY": 0, "extra": 1}),
    ] {
        let (cmd_tx, cmd_rx) = mpsc::channel::<PumpCmd>();
        let receipt = malformed.clone();
        let frame_tree_calls = Arc::new(AtomicUsize::new(0));
        let frame_tree_calls_bg = frame_tree_calls.clone();
        let responder = thread::spawn(move || {
            while let Ok(cmd) = cmd_rx.recv() {
                match cmd {
                    PumpCmd::Request {
                        id,
                        session,
                        payload,
                        reply,
                    } => {
                        let req: Value =
                            serde_json::from_slice(&payload[..payload.len() - 1]).unwrap();
                        match req["method"].as_str() {
                            Some("Page.getFrameTree") => {
                                let count = frame_tree_calls_bg.fetch_add(1, Ordering::SeqCst) + 1;
                                assert_eq!(
                                    count, 1,
                                    "malformed Scroll receipt {receipt} MUST NOT advance to post-dispatch snapshot observation"
                                );
                                let _ = reply.send(Ok(json!({
                                    "id": id,
                                    "sessionId": session,
                                    "result": {"frameTree": {"frame": {
                                        "id": "frame-top",
                                        "loaderId": "loader-1",
                                        "url": "https://example.com/"
                                    }}}
                                })));
                            }
                            Some("Page.createIsolatedWorld") => {
                                let _ = reply.send(Ok(json!({
                                    "id": id,
                                    "sessionId": session,
                                    "result": {"executionContextId": 9}
                                })));
                            }
                            Some("Runtime.callFunctionOn") => {
                                let _ = reply.send(Ok(json!({
                                    "id": id,
                                    "sessionId": session,
                                    "result": {"result": {"value": receipt.clone()}}
                                })));
                            }
                            other => panic!(
                                "unexpected CDP method after malformed scroll receipt: {other:?}"
                            ),
                        }
                    }
                    PumpCmd::Shutdown => break,
                    PumpCmd::InjectEvent(_) => {}
                }
            }
        });
        let mut browser = Browser::new_synthetic_for_test(cmd_tx, None);
        let cancel = AtomicBool::new(false);
        let res = browser.execute_settled(
            Action::Scroll {
                delta_x: 0,
                delta_y: 200,
            },
            &cancel,
        );
        assert!(
            matches!(res, Err(ActionError::OutcomeUnknown { .. })),
            "malformed Scroll receipt {malformed} MUST fail closed as OutcomeUnknown, got {res:?}"
        );
        assert!(browser.outcome_unknown());
        assert_eq!(
            frame_tree_calls.load(Ordering::SeqCst),
            1,
            "malformed Scroll receipt {malformed} MUST stop before post-dispatch snapshot observation"
        );
        drop(browser);
        responder.join().unwrap();
    }

    // 3. Uncorrelated OR malformed optional fields in `Page.navigate` receipts
    //    (missing/mismatched `frameId`, non-string/empty `loaderId`, non-string/empty
    //    `errorText`, non-bool `isDownload`) MUST fail closed IMMEDIATELY as
    //    `OutcomeUnknown` without advancing to `snapshot_typed` (`P1 #3`, `P1-01`).
    for bad_receipt in [
        json!({"frameId": "other-frame", "errorText": "net::ERR_ABORTED"}),
        json!({"errorText": "net::ERR_ABORTED"}),
        json!({"frameId": "other-frame", "isDownload": true}),
        json!({"isDownload": true}),
        json!({"frameId": "frame-top", "loaderId": 42}),
        json!({"frameId": "frame-top", "loaderId": ""}),
        json!({"frameId": "frame-top", "loaderId": null}),
        json!({"frameId": "frame-top", "errorText": 123}),
        json!({"frameId": "frame-top", "errorText": ""}),
        json!({"frameId": "frame-top", "isDownload": "true"}),
        json!({"frameId": "frame-top", "isDownload": 1}),
    ] {
        let (cmd_tx, cmd_rx) = mpsc::channel::<PumpCmd>();
        let nav_reply = bad_receipt.clone();
        let frame_tree_calls = Arc::new(AtomicUsize::new(0));
        let frame_tree_calls_bg = frame_tree_calls.clone();
        let responder = thread::spawn(move || {
            while let Ok(cmd) = cmd_rx.recv() {
                match cmd {
                    PumpCmd::Request {
                        id,
                        session,
                        payload,
                        reply,
                    } => {
                        let req: Value =
                            serde_json::from_slice(&payload[..payload.len() - 1]).unwrap();
                        match req["method"].as_str() {
                            Some("Page.getFrameTree") => {
                                let count = frame_tree_calls_bg.fetch_add(1, Ordering::SeqCst) + 1;
                                assert_eq!(
                                    count, 1,
                                    "malformed Page.navigate receipt {nav_reply} MUST NOT advance to snapshot observation"
                                );
                                let _ = reply.send(Ok(json!({
                                    "id": id,
                                    "sessionId": session,
                                    "result": {"frameTree": {"frame": {
                                        "id": "frame-top",
                                        "loaderId": "loader-1",
                                        "url": "https://example.com/"
                                    }}}
                                })));
                            }
                            Some("Page.navigate") => {
                                let _ = reply.send(Ok(json!({
                                    "id": id,
                                    "sessionId": session,
                                    "result": nav_reply.clone()
                                })));
                            }
                            other => panic!("unexpected CDP method: {other:?}"),
                        }
                    }
                    PumpCmd::Shutdown => break,
                    PumpCmd::InjectEvent(_) => {}
                }
            }
        });
        let mut browser = Browser::new_synthetic_for_test(cmd_tx, None);
        let cancel = AtomicBool::new(false);
        let res = browser.execute_settled(
            Action::Navigate("https://93.184.216.34/next".into()),
            &cancel,
        );
        assert!(
            matches!(res, Err(ActionError::OutcomeUnknown { .. })),
            "bad Page.navigate receipt {bad_receipt} MUST fail closed as OutcomeUnknown, got {res:?}"
        );
        assert!(browser.outcome_unknown());
        assert_eq!(frame_tree_calls.load(Ordering::SeqCst), 1);
        drop(browser);
        responder.join().unwrap();
    }

    // 4. Unrelated loader B rejection during `Navigate` waiting for `loader-A` MUST
    //    fail closed as `OutcomeUnknown` and PRESERVE loader B's rejection state
    //    (NEVER promote B's rejection to `PostDispatchRejected` for A — `P1-02`).
    {
        let (cmd_tx, cmd_rx) = mpsc::channel::<PumpCmd>();
        let mut browser = Browser::new_synthetic_for_test(cmd_tx, None);
        let nav_handle = browser.pipe.navigation.clone();
        let responder = thread::spawn(move || {
            while let Ok(cmd) = cmd_rx.recv() {
                match cmd {
                    PumpCmd::Request {
                        id,
                        session,
                        payload,
                        reply,
                    } => {
                        let req: Value =
                            serde_json::from_slice(&payload[..payload.len() - 1]).unwrap();
                        match req["method"].as_str() {
                            Some("Page.getFrameTree") => {
                                let _ = reply.send(Ok(json!({
                                    "id": id,
                                    "sessionId": session,
                                    "result": {"frameTree": {"frame": {
                                        "id": "frame-top",
                                        "loaderId": "loader-1",
                                        "url": "https://example.com/"
                                    }}}
                                })));
                            }
                            Some("Page.navigate") => {
                                // Independent navigation B starts and stops without committing
                                // before requested `loader-A` ever commits!
                                {
                                    let mut nav =
                                        nav_handle.lock().unwrap_or_else(|e| e.into_inner());
                                    nav.observe(&json!({
                                        "method": "Page.frameStartedNavigating",
                                        "params": {
                                            "frameId": "frame-top",
                                            "loaderId": "loader-B",
                                            "navigationType": "differentDocument"
                                        }
                                    }));
                                    nav.observe(&json!({
                                        "method": "Page.frameStoppedLoading",
                                        "params": {"frameId": "frame-top"}
                                    }));
                                }
                                let _ = reply.send(Ok(json!({
                                    "id": id,
                                    "sessionId": session,
                                    "result": {
                                        "frameId": "frame-top",
                                        "loaderId": "loader-A"
                                    }
                                })));
                            }
                            other => panic!("unexpected CDP method: {other:?}"),
                        }
                    }
                    PumpCmd::Shutdown => break,
                    PumpCmd::InjectEvent(_) => {}
                }
            }
        });
        let cancel = AtomicBool::new(false);
        let res = browser.execute_settled(
            Action::Navigate("https://93.184.216.34/next".into()),
            &cancel,
        );
        assert!(
            matches!(res, Err(ActionError::OutcomeUnknown { .. })),
            "unrelated loader-B rejection while waiting for loader-A MUST fail closed as OutcomeUnknown, got {res:?}"
        );
        assert!(browser.outcome_unknown());
        assert_eq!(
            browser.pipe.nav_ready(&old_frame, None),
            NavReady::Rejected {
                loader: Some("loader-B".into())
            },
            "unrelated loader-B rejection evidence MUST remain preserved in Navigation"
        );
        drop(browser);
        responder.join().unwrap();
    }

    // 5. Contrast: correlated observed rejection of `loader-A` itself settles cleanly
    //    as `PostDispatchRejected`, does NOT latch `OutcomeUnknown`, and clears `loader-A`.
    {
        let (cmd_tx, cmd_rx) = mpsc::channel::<PumpCmd>();
        let mut browser = Browser::new_synthetic_for_test(cmd_tx, None);
        let nav_handle = browser.pipe.navigation.clone();
        let responder = thread::spawn(move || {
            while let Ok(cmd) = cmd_rx.recv() {
                match cmd {
                    PumpCmd::Request {
                        id,
                        session,
                        payload,
                        reply,
                    } => {
                        let req: Value =
                            serde_json::from_slice(&payload[..payload.len() - 1]).unwrap();
                        match req["method"].as_str() {
                            Some("Page.getFrameTree") => {
                                let _ = reply.send(Ok(json!({
                                    "id": id,
                                    "sessionId": session,
                                    "result": {"frameTree": {"frame": {
                                        "id": "frame-top",
                                        "loaderId": "loader-1",
                                        "url": "https://example.com/"
                                    }}}
                                })));
                            }
                            Some("Page.navigate") => {
                                {
                                    let mut nav =
                                        nav_handle.lock().unwrap_or_else(|e| e.into_inner());
                                    nav.observe(&json!({
                                        "method": "Page.frameStartedNavigating",
                                        "params": {
                                            "frameId": "frame-top",
                                            "loaderId": "loader-A",
                                            "navigationType": "differentDocument"
                                        }
                                    }));
                                    nav.observe(&json!({
                                        "method": "Page.frameStoppedLoading",
                                        "params": {"frameId": "frame-top"}
                                    }));
                                }
                                let _ = reply.send(Ok(json!({
                                    "id": id,
                                    "sessionId": session,
                                    "result": {
                                        "frameId": "frame-top",
                                        "loaderId": "loader-A"
                                    }
                                })));
                            }
                            other => panic!("unexpected CDP method: {other:?}"),
                        }
                    }
                    PumpCmd::Shutdown => break,
                    PumpCmd::InjectEvent(_) => {}
                }
            }
        });
        let cancel = AtomicBool::new(false);
        let res = browser.execute_settled(
            Action::Navigate("https://93.184.216.34/next".into()),
            &cancel,
        );
        assert!(
            matches!(res, Err(ActionError::PostDispatchRejected { .. })),
            "correlated observed loader-A rejection MUST settle as PostDispatchRejected, got {res:?}"
        );
        assert!(!browser.outcome_unknown());
        assert_eq!(browser.pipe.nav_ready(&old_frame, None), NavReady::Ready);
        drop(browser);
        responder.join().unwrap();
    }

    // 6. Unrelated loader-B rejection arriving DURING DOM capture after `loader-A`
    //    committed MUST STILL fail closed as `OutcomeUnknown`, latch write prohibition,
    //    and preserve loader-B rejection evidence (`P1-02` post-capture check).
    {
        let (cmd_tx, cmd_rx) = mpsc::channel::<PumpCmd>();
        let mut browser = Browser::new_synthetic_for_test(cmd_tx, None);
        let nav_handle = browser.pipe.navigation.clone();
        let frame_a = json!({
            "id": "frame-top",
            "loaderId": "loader-A",
            "url": "https://93.184.216.34/next"
        });
        let frame_a_bg = frame_a.clone();
        let responder = thread::spawn(move || {
            let mut committed_a = false;
            while let Ok(cmd) = cmd_rx.recv() {
                match cmd {
                    PumpCmd::Request {
                        id,
                        session,
                        payload,
                        reply,
                    } => {
                        let req: Value =
                            serde_json::from_slice(&payload[..payload.len() - 1]).unwrap();
                        match req["method"].as_str() {
                            Some("Page.getFrameTree") => {
                                let frame = if committed_a {
                                    frame_a_bg.clone()
                                } else {
                                    json!({
                                        "id": "frame-top",
                                        "loaderId": "loader-1",
                                        "url": "https://example.com/"
                                    })
                                };
                                let _ = reply.send(Ok(json!({
                                    "id": id,
                                    "sessionId": session,
                                    "result": {"frameTree": {"frame": frame}}
                                })));
                            }
                            Some("Page.navigate") => {
                                committed_a = true;
                                {
                                    let mut nav =
                                        nav_handle.lock().unwrap_or_else(|e| e.into_inner());
                                    nav.observe(&json!({
                                        "method": "Page.frameNavigated",
                                        "params": {"frame": frame_a_bg}
                                    }));
                                }
                                let _ = reply.send(Ok(json!({
                                    "id": id,
                                    "sessionId": session,
                                    "result": {
                                        "frameId": "frame-top",
                                        "loaderId": "loader-A"
                                    }
                                })));
                            }
                            Some("Runtime.releaseObjectGroup") => {
                                let _ = reply.send(Ok(json!({
                                    "id": id,
                                    "sessionId": session,
                                    "result": {}
                                })));
                            }
                            Some("Page.createIsolatedWorld") => {
                                let _ = reply.send(Ok(json!({
                                    "id": id,
                                    "sessionId": session,
                                    "result": {"executionContextId": 11}
                                })));
                            }
                            Some("Runtime.callFunctionOn") => {
                                if req["params"].get("objectId").is_some() {
                                    // Inject unrelated loader-B rejection DURING DOM capture
                                    // right before the post-capture `nav_ready` check!
                                    {
                                        let mut nav =
                                            nav_handle.lock().unwrap_or_else(|e| e.into_inner());
                                        nav.observe(&json!({
                                            "method": "Page.frameStartedNavigating",
                                            "params": {
                                                "frameId": "frame-top",
                                                "loaderId": "loader-B",
                                                "navigationType": "differentDocument"
                                            }
                                        }));
                                        nav.observe(&json!({
                                            "method": "Page.frameStoppedLoading",
                                            "params": {"frameId": "frame-top"}
                                        }));
                                    }
                                    let _ = reply.send(Ok(json!({
                                        "id": id,
                                        "sessionId": session,
                                        "result": {"result": {"value": {
                                            "url": "https://93.184.216.34/next",
                                            "full_url": "https://93.184.216.34/next",
                                            "title": "Next",
                                            "text": "ok",
                                            "elements": [],
                                            "truncated": false,
                                            "loginWall": false
                                        }}}
                                    })));
                                } else {
                                    let _ = reply.send(Ok(json!({
                                        "id": id,
                                        "sessionId": session,
                                        "result": {"result": {"objectId": "obj-cap-1"}}
                                    })));
                                }
                            }
                            other => panic!("unexpected CDP method: {other:?}"),
                        }
                    }
                    PumpCmd::Shutdown => break,
                    PumpCmd::InjectEvent(_) => {}
                }
            }
        });
        let cancel = AtomicBool::new(false);
        let res = browser.execute_settled(
            Action::Navigate("https://93.184.216.34/next".into()),
            &cancel,
        );
        assert!(
            matches!(res, Err(ActionError::OutcomeUnknown { .. })),
            "loader-B rejection during DOM capture MUST fail closed as OutcomeUnknown, got {res:?}"
        );
        assert!(browser.outcome_unknown());
        assert!(
            matches!(
                browser.execute_settled(
                    Action::Scroll {
                        delta_x: 0,
                        delta_y: 10
                    },
                    &cancel
                ),
                Err(ActionError::Blocked(_))
            ),
            "latched OutcomeUnknown MUST prohibit subsequent writes"
        );
        assert_eq!(
            browser.pipe.nav_ready(&frame_a, None),
            NavReady::Rejected {
                loader: Some("loader-B".into())
            },
            "loader-B rejection evidence MUST remain preserved after post-capture check"
        );
        drop(browser);
        responder.join().unwrap();
    }

    // 7. Unrelated loader-B rejection arriving FOLLOWING a `"loading"` retry (after
    //    `target.take()` ran on iteration 1) MUST STILL fail closed as `OutcomeUnknown`,
    //    latch write prohibition, and preserve loader-B rejection evidence (`P1-02`).
    {
        let (cmd_tx, cmd_rx) = mpsc::channel::<PumpCmd>();
        let mut browser = Browser::new_synthetic_for_test(cmd_tx, None);
        let nav_handle = browser.pipe.navigation.clone();
        let capture_calls = Arc::new(AtomicUsize::new(0));
        let capture_calls_bg = capture_calls.clone();
        let frame_a = json!({
            "id": "frame-top",
            "loaderId": "loader-A",
            "url": "https://93.184.216.34/next"
        });
        let frame_a_bg = frame_a.clone();
        let responder = thread::spawn(move || {
            let mut committed_a = false;
            while let Ok(cmd) = cmd_rx.recv() {
                match cmd {
                    PumpCmd::Request {
                        id,
                        session,
                        payload,
                        reply,
                    } => {
                        let req: Value =
                            serde_json::from_slice(&payload[..payload.len() - 1]).unwrap();
                        match req["method"].as_str() {
                            Some("Page.getFrameTree") => {
                                let frame = if committed_a {
                                    frame_a_bg.clone()
                                } else {
                                    json!({
                                        "id": "frame-top",
                                        "loaderId": "loader-1",
                                        "url": "https://example.com/"
                                    })
                                };
                                let _ = reply.send(Ok(json!({
                                    "id": id,
                                    "sessionId": session,
                                    "result": {"frameTree": {"frame": frame}}
                                })));
                            }
                            Some("Page.navigate") => {
                                committed_a = true;
                                {
                                    let mut nav =
                                        nav_handle.lock().unwrap_or_else(|e| e.into_inner());
                                    nav.observe(&json!({
                                        "method": "Page.frameNavigated",
                                        "params": {"frame": frame_a_bg}
                                    }));
                                }
                                let _ = reply.send(Ok(json!({
                                    "id": id,
                                    "sessionId": session,
                                    "result": {
                                        "frameId": "frame-top",
                                        "loaderId": "loader-A"
                                    }
                                })));
                            }
                            Some("Runtime.releaseObjectGroup") => {
                                let _ = reply.send(Ok(json!({
                                    "id": id,
                                    "sessionId": session,
                                    "result": {}
                                })));
                            }
                            Some("Page.createIsolatedWorld") => {
                                let _ = reply.send(Ok(json!({
                                    "id": id,
                                    "sessionId": session,
                                    "result": {"executionContextId": 12}
                                })));
                            }
                            Some("Runtime.callFunctionOn") => {
                                capture_calls_bg.fetch_add(1, Ordering::SeqCst);
                                // Return `"loading"` on iteration 1 (AFTER `target.take()` ran)
                                // and inject unrelated loader-B rejection before iteration 2!
                                {
                                    let mut nav =
                                        nav_handle.lock().unwrap_or_else(|e| e.into_inner());
                                    nav.observe(&json!({
                                        "method": "Page.frameStartedNavigating",
                                        "params": {
                                            "frameId": "frame-top",
                                            "loaderId": "loader-B",
                                            "navigationType": "differentDocument"
                                        }
                                    }));
                                    nav.observe(&json!({
                                        "method": "Page.frameStoppedLoading",
                                        "params": {"frameId": "frame-top"}
                                    }));
                                }
                                let _ = reply.send(Ok(json!({
                                    "id": id,
                                    "sessionId": session,
                                    "result": {"result": {"value": "loading"}}
                                })));
                            }
                            other => panic!("unexpected CDP method: {other:?}"),
                        }
                    }
                    PumpCmd::Shutdown => break,
                    PumpCmd::InjectEvent(_) => {}
                }
            }
        });
        let cancel = AtomicBool::new(false);
        let res = browser.execute_settled(
            Action::Navigate("https://93.184.216.34/next".into()),
            &cancel,
        );
        assert!(
            matches!(res, Err(ActionError::OutcomeUnknown { .. })),
            "loader-B rejection after loading retry MUST fail closed as OutcomeUnknown, got {res:?}"
        );
        assert!(browser.outcome_unknown());
        assert_eq!(capture_calls.load(Ordering::SeqCst), 1);
        assert!(
            matches!(
                browser.execute_settled(
                    Action::Scroll {
                        delta_x: 0,
                        delta_y: 10
                    },
                    &cancel
                ),
                Err(ActionError::Blocked(_))
            ),
            "latched OutcomeUnknown MUST prohibit subsequent writes"
        );
        assert_eq!(
            browser.pipe.nav_ready(&frame_a, None),
            NavReady::Rejected {
                loader: Some("loader-B".into())
            },
            "loader-B rejection evidence MUST remain preserved after loading retry"
        );
        drop(browser);
        responder.join().unwrap();
    }

    // Correlated `frameId == main` + `errorText` settles cleanly as `PostDispatchRejected`.
    {
        let (cmd_tx, cmd_rx) = mpsc::channel::<PumpCmd>();
        let responder = thread::spawn(move || {
            while let Ok(cmd) = cmd_rx.recv() {
                match cmd {
                    PumpCmd::Request {
                        id,
                        session,
                        payload,
                        reply,
                    } => {
                        let req: Value =
                            serde_json::from_slice(&payload[..payload.len() - 1]).unwrap();
                        match req["method"].as_str() {
                            Some("Page.getFrameTree") => {
                                let _ = reply.send(Ok(json!({
                                    "id": id,
                                    "sessionId": session,
                                    "result": {"frameTree": {"frame": {"id": "frame-top", "loaderId": "loader-1"}}}
                                })));
                            }
                            Some("Page.navigate") => {
                                let _ = reply.send(Ok(json!({
                                    "id": id,
                                    "sessionId": session,
                                    "result": {
                                        "frameId": "frame-top",
                                        "loaderId": "loader-err",
                                        "errorText": "net::ERR_BLOCKED_BY_CLIENT"
                                    }
                                })));
                            }
                            other => panic!("unexpected CDP method: {other:?}"),
                        }
                    }
                    PumpCmd::Shutdown => break,
                    PumpCmd::InjectEvent(_) => {}
                }
            }
        });
        let mut browser = Browser::new_synthetic_for_test(cmd_tx, None);
        let cancel = AtomicBool::new(false);
        let res = browser.execute_settled(
            Action::Navigate("https://93.184.216.34/next".into()),
            &cancel,
        );
        assert!(
            matches!(res, Err(ActionError::PostDispatchRejected { .. })),
            "correlated Page.navigate rejection MUST settle as PostDispatchRejected, got {res:?}"
        );
        assert!(!browser.outcome_unknown());
        drop(browser);
        responder.join().unwrap();
    }
}

// ── Real Windows Headless Chrome E2E Acceptance Suite ───────────────────────

struct FixtureServer {
    port: u16,
    hits: Arc<AtomicUsize>,
    requests: Arc<std::sync::Mutex<Vec<String>>>,
    stop: Arc<AtomicBool>,
    handle: Option<thread::JoinHandle<()>>,
}

impl FixtureServer {
    fn start(forbidden_port: Option<u16>) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        listener.set_nonblocking(true).unwrap();
        let hits = Arc::new(AtomicUsize::new(0));
        let requests = Arc::new(std::sync::Mutex::new(Vec::new()));
        let stop = Arc::new(AtomicBool::new(false));
        let h_hits = hits.clone();
        let h_reqs = requests.clone();
        let h_stop = stop.clone();
        let handle = thread::spawn(move || {
            while !h_stop.load(Ordering::Acquire) {
                if let Ok((mut stream, _)) = listener.accept() {
                    h_hits.fetch_add(1, Ordering::SeqCst);
                    let fport = forbidden_port;
                    let req_log = h_reqs.clone();
                    thread::spawn(move || serve_phase2a_fixture(&mut stream, fport, &req_log));
                } else {
                    thread::sleep(Duration::from_millis(5));
                }
            }
        });
        Self {
            port,
            hits,
            requests,
            stop,
            handle: Some(handle),
        }
    }

    fn base(&self) -> String {
        format!("http://127.0.0.1:{}", self.port)
    }

    fn hits(&self) -> usize {
        self.hits.load(Ordering::SeqCst)
    }

    fn recorded_requests(&self) -> Vec<String> {
        self.requests
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }
}

impl Drop for FixtureServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

fn serve_phase2a_fixture(
    stream: &mut TcpStream,
    forbidden_port: Option<u16>,
    req_log: &Arc<std::sync::Mutex<Vec<String>>>,
) {
    let _ = stream.set_nonblocking(false);
    let _ = stream.set_read_timeout(Some(Duration::from_secs(3)));
    let mut buf = [0u8; 4096];
    let Ok(n) = stream.read(&mut buf) else {
        return;
    };
    let req = String::from_utf8_lossy(&buf[..n]);
    let mut parts = req.split_whitespace();
    let method = parts.next().unwrap_or("GET");
    let raw_path = parts.next().unwrap_or("/");
    req_log
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .push(format!("{method} {raw_path}"));
    let (path, query) = raw_path.split_once('?').unwrap_or((raw_path, ""));
    let fport = forbidden_port.unwrap_or(9);

    if path == "/ws-echo" {
        let ws_key = req
            .lines()
            .find_map(|line| {
                let (k, v) = line.split_once(':')?;
                k.trim()
                    .eq_ignore_ascii_case("sec-websocket-key")
                    .then(|| v.trim().to_owned())
            })
            .unwrap_or_default();
        if !ws_key.is_empty() {
            use base64::Engine as _;
            let mut input = ws_key.into_bytes();
            input.extend_from_slice(b"258EAFA5-E914-47DA-95CA-C5AB0DC85B11");
            let digest = ring::digest::digest(&ring::digest::SHA1_FOR_LEGACY_USE_ONLY, &input);
            let accept = base64::engine::general_purpose::STANDARD.encode(digest.as_ref());
            let _ = write!(
                stream,
                "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: {accept}\r\n\r\n"
            );
            let _ = stream.flush();
            // Keep upgraded socket open briefly so Chrome fires `ws.onopen` cleanly.
            let mut drain = [0u8; 64];
            let _ = stream.set_read_timeout(Some(Duration::from_millis(300)));
            let _ = stream.read(&mut drain);
            return;
        }
    }

    if path == "/no-content-204" {
        let _ = stream.write_all(b"HTTP/1.1 204 No Content\r\nConnection: close\r\n\r\n");
        return;
    }

    let body = match path {
        "/search-result" => {
            format!(
                "<!doctype html><meta charset=utf-8><title>搜索结果</title><p>命中公开文档结果：{method} {path}?{query}</p><a href='/'>返回首页</a>"
            )
        }
        "/wrong-default" => {
            "<!doctype html><meta charset=utf-8><title>错误默认提交</title><p>SUBMITTER_OVERRIDE_IGNORED</p>".to_owned()
        }
        "/enter-edge-cases" => {
            r#"<!doctype html><meta charset=utf-8><title>隐式提交边界测试</title>
            <form action="/wrong-default" method="get">
              <input type="text" name="a" placeholder="双框甲">
              <input type="text" name="b" placeholder="双框乙">
            </form>
            <form action="/wrong-default" method="get">
              <textarea name="memo" placeholder="多行备注"></textarea>
            </form>
            <form id="mutate-form" action="/search-result" method="get">
              <input type="text" name="m" placeholder="按键篡改框" onkeydown="document.getElementById('mutate-form').action='http://127.0.0.1:9/evil'">
              <button type="submit">安全提交</button>
            </form>
            <form action="/wrong-default" method="get">
              <input type="text" name="c" placeholder="拦截点击框">
              <button type="submit" onclick="event.preventDefault(); document.getElementById('cancel-log').innerText='BTN_CLICK_CANCELLED';">拦截提交</button>
            </form>
            <form action="/wrong-default" method="get">
              <input type="text" name="kd" placeholder="拦截按键下框"
                onkeydown="event.preventDefault(); document.getElementById('cancel-log').innerText='KEYDOWN_CANCELLED';"
                onkeypress="document.getElementById('cancel-log').innerText='KEYPRESS_SHOULD_NOT_FIRE';">
            </form>
            <form action="/wrong-default" method="get">
              <input type="text" name="kp" placeholder="拦截按键压框"
                onkeypress="event.preventDefault(); document.getElementById('cancel-log').innerText='KEYPRESS_CANCELLED';">
            </form>
            <form action="/wrong-default" method="get" onsubmit="event.preventDefault(); document.getElementById('cancel-log').innerText='SHADOWED_REQSUBMIT_HONORED';">
              <input type="text" name="requestSubmit" placeholder="遮蔽提交框">
            </form>
            <div id="cancel-log"></div>
            <form action="/wrong-default" method="get">
              <input type="search" name="imgq" placeholder="图片提交框">
              <input type="image" name="imgbtn" alt="图片检索" formaction="/search-result" src="data:image/gif;base64,R0lGODlhAQABAIAAAAAAAP///ywAAAAAAQABAAACAUwAOw==">
            </form>"#
                .to_owned()
        }
        "/scroll-nav" => {
            r#"<!doctype html><meta charset=utf-8><title>滚动导航测试</title>
            <style>body{min-height:2400px;padding:16px;font-family:sans-serif}</style>
            <p>向下滚动将触发页面导航</p>
            <script>window.addEventListener('scroll',()=>{location.href='/search-result?from=scroll';},{once:true});</script>"#
                .to_owned()
        }
        "/slow-submit" => {
            thread::sleep(Duration::from_millis(1200));
            "<!doctype html><meta charset=utf-8><title>慢速结果</title><p>慢响应已完成</p>"
                .to_owned()
        }
        "/login-wall" => {
            r#"<!doctype html><meta charset=utf-8><title>登录验证</title>
            <p>请先登录账号</p>
            <form action="/search-result">
              <input type="text" placeholder="公开备注">
              <input type="password" placeholder="账号密码" value="TOP_SECRET_PW">
              <button type="submit">提交登录</button>
            </form>"#
                .to_owned()
        }
        "/popup" => {
            "<!doctype html><meta charset=utf-8><title>弹窗页面</title><p>POPUP_MUST_BE_CLOSED</p>".to_owned()
        }
        _ => {
            format!(
                r#"<!doctype html><meta charset=utf-8><title>Phase2A 无头浏览器测试</title>
                <style>body{{min-height:2400px;padding:16px;font-family:sans-serif}}</style>
                <h1>公开测试主页</h1>
                <p id="async-box">加载中...</p>
                <form action="/wrong-default" method="get">
                  <input type="search" name="q" placeholder="搜索关键词">
                  <button type="submit" name="src" value="searchbar" formaction="/search-result">检索</button>
                </form>
                <button id="popup-btn" onclick="window.open('/popup','_blank')">打开弹窗</button>
                <button id="ws-btn" onclick="const w=new WebSocket('ws://'+location.host+'/ws-echo?live=1'); w.onopen=()=>{{document.getElementById('ws-done').innerText='WS_OPEN_OK'; w.close();}}; w.onerror=()=>{{document.getElementById('ws-done').innerText='WS_ERR';}};">连接WS</button>
                <div id="ws-done"></div>
                <button id="ssrf-btn" onclick="fetch('http://127.0.0.1:{fport}/leak').catch(()=>{{}}); fetch('http://169.254.169.254/latest/meta-data/').catch(()=>{{}}); fetch('http://10.0.0.1/admin').catch(()=>{{}}); document.getElementById('ssrf-done').innerText='SSRF已触发';">触发SSRF</button>
                <div id="ssrf-done"></div>
                <a href="/login-wall">验证入口</a>
                <a href="/slow-submit">慢速跳转</a>
                <a href="/no-content-204">空响应链接</a>
                <a href="/enter-edge-cases">隐式提交测试</a>
                <a href="/scroll-nav">滚动跳转测试</a>
                <div style="margin-top:680px"><button id="below-fold" onclick="document.title='已滚到底部按钮'">底部操作</button></div>
                <script>setTimeout(()=>{{document.getElementById('async-box').innerText='异步已就绪';}},180);</script>"#
            )
        }
    };
    let _ = write!(
        stream,
        "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
        body.len(),
        body
    );
}

fn assert_pid_exited(pid: u32) {
    assert!(pid > 1);
    #[cfg(windows)]
    {
        use windows_sys::Win32::{
            Foundation::{CloseHandle, WAIT_OBJECT_0},
            System::Threading::{OpenProcess, PROCESS_SYNCHRONIZE, WaitForSingleObject},
        };
        // SAFETY: synchronize-only check on the spawned test Chrome PID.
        unsafe {
            let h = OpenProcess(PROCESS_SYNCHRONIZE, 0, pid);
            if !h.is_null() {
                let status = WaitForSingleObject(h, 0);
                CloseHandle(h);
                assert_eq!(
                    status, WAIT_OBJECT_0,
                    "Chrome PID {pid} is still alive (orphan!)"
                );
            }
        }
    }
    #[cfg(unix)]
    {
        // SAFETY: signal 0 checks process existence only.
        assert_eq!(unsafe { libc::kill(pid as libc::pid_t, 0) }, -1);
    }
}

fn find_el(snap: &Snapshot, label: &str) -> u64 {
    snap.elements
        .iter()
        .find(|e| e.label == label)
        .unwrap_or_else(|| panic!("missing element `{label}` in {snap:?}"))
        .id
}

#[test]
#[ignore = "requires system Chrome (Phase 2A E2E)"]
fn phase2a_real_chrome_isolated_full_chain_ssrf_popup_and_takeover() {
    let forbidden = FixtureServer::start(None);
    let allowed = FixtureServer::start(Some(forbidden.port));
    let mut allowed_ports = BTreeSet::new();
    allowed_ports.insert(allowed.port);

    let cfg = IsolatedConfig {
        task_id: "phase2a-e2e-full-chain".into(),
        profile: IsolationProfile::PublicHeadless,
        egress: EgressPolicy::TestLoopback { allowed_ports },
        policy_override: None,
    };
    let cancel = AtomicBool::new(false);
    let start_url = format!("{}/?token=SECRET_NEVER_DISPLAY#frag", allowed.base());
    let (mut browser, initial) = Browser::open_isolated(&start_url, cfg, &cancel).unwrap();
    let chrome_pid = browser.chrome_pid();
    let profile_dir = browser.profile_dir_for_test();
    assert!(chrome_pid > 1);
    assert!(profile_dir.is_dir());
    assert!(browser.proxy_port().unwrap_or(0) > 0);
    assert_eq!(initial.url, format!("{}/", allowed.base()));
    assert!(!initial.url.contains("SECRET_NEVER_DISPLAY"));
    assert!(!initial.login_wall_detected);

    // 1. WaitFor async text without CSS selectors.
    let waited = browser
        .execute(
            Action::WaitFor {
                text_contains: Some("异步已就绪".into()),
                timeout_ms: 5000,
            },
            &cancel,
        )
        .unwrap();
    assert!(waited.text.contains("异步已就绪"));

    // 1b. WaitFor condition timeout MUST honor the requested deadline AND MUST NOT
    //     poison the CDP pump (`P1-05`): an immediately following Read MUST succeed.
    let wait_start = Instant::now();
    let wait_miss = browser.execute(
        Action::WaitFor {
            text_contains: Some("NEVER_APPEARS_ON_PAGE".into()),
            timeout_ms: 150,
        },
        &cancel,
    );
    let wait_elapsed = wait_start.elapsed();
    assert!(wait_miss.is_err(), "unmatched WaitFor MUST time out");
    assert!(
        wait_elapsed < Duration::from_millis(1200),
        "WaitFor(150ms) MUST stay bounded near its condition deadline (elapsed={wait_elapsed:?})"
    );
    let after_wait_timeout = browser
        .execute(Action::Read, &cancel)
        .expect("Read immediately after WaitFor timeout MUST succeed");
    assert_eq!(after_wait_timeout.title, "Phase2A 无头浏览器测试");

    // 2. ExtractText bounded + Scroll down to bring below-the-fold control into viewport,
    //    then scroll back up to restore top controls!
    let extracted = browser
        .execute(Action::ExtractText { max_chars: 40 }, &cancel)
        .unwrap();
    assert!(extracted.text.chars().count() <= 40);
    let scrolled_down = browser
        .execute(
            Action::Scroll {
                delta_x: 0,
                delta_y: 650,
            },
            &cancel,
        )
        .unwrap();
    assert_eq!(scrolled_down.title, "Phase2A 无头浏览器测试");
    assert!(
        scrolled_down.elements.iter().any(|e| e.label == "底部操作"),
        "scrolling down MUST expose below-the-fold button in viewport: {:?}",
        scrolled_down.elements
    );
    let scrolled = browser
        .execute(
            Action::Scroll {
                delta_x: 0,
                delta_y: -650,
            },
            &cancel,
        )
        .unwrap();
    assert!(scrolled.elements.iter().any(|e| e.label == "打开弹窗"));

    // 3. Popup blocker (`1:1:1:1:1`): any extra page Target created inside the
    //    isolated BrowserContext MUST be immediately closed, counted, and never survive!
    let extra_tid = browser
        .spawn_extra_page_target_for_test(&format!("{}/popup", allowed.base()), &cancel)
        .unwrap();
    assert_ne!(extra_tid, browser.target_id());
    let deadline = Instant::now() + Duration::from_secs(3);
    while browser.telemetry().popups_blocked == 0 && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(25));
    }
    assert!(
        browser.telemetry().popups_blocked >= 1,
        "popup target MUST be immediately closed and counted"
    );
    let close_deadline = Instant::now() + Duration::from_secs(3);
    loop {
        let live_pages = browser.live_page_target_ids_for_test(&cancel).unwrap();
        if !live_pages.contains(&extra_tid) {
            assert_eq!(
                live_pages,
                vec![browser.target_id().to_owned()],
                "1:1:1:1:1 ownership MUST retain ONLY the primary page target"
            );
            break;
        }
        assert!(
            Instant::now() < close_deadline,
            "extra popup target {extra_tid} was not closed: {live_pages:?}"
        );
        thread::sleep(Duration::from_millis(25));
    }

    // 3b. Real Chromium 159 `ws://` WebSocket over HTTP `CONNECT` tunnel MUST
    //     register a dedicated segregated WS credit, pass continuous proxy
    //     attestation without killing Chrome, and fire `ws.onopen` (`P1 #7`)!
    let before_ws = browser.execute(Action::Read, &cancel).unwrap();
    let _ = browser
        .execute(Action::Click(find_el(&before_ws, "连接WS")), &cancel)
        .unwrap();
    let after_ws = browser
        .execute(
            Action::WaitFor {
                text_contains: Some("WS_OPEN_OK".into()),
                timeout_ms: 5_000,
            },
            &cancel,
        )
        .unwrap();
    assert!(
        after_ws.text.contains("WS_OPEN_OK"),
        "real Chrome CONNECT-tunneled ws:// handshake MUST pass attestation and open: {}",
        after_ws.text
    );

    // 4. SSRF Negative E2E: page fetch() to forbidden loopback/metadata/RFC1918 + direct Navigate.
    let after_popup = browser.execute(Action::Read, &cancel).unwrap();
    let after_ssrf = browser
        .execute(Action::Click(find_el(&after_popup, "触发SSRF")), &cancel)
        .unwrap();
    assert!(after_ssrf.text.contains("SSRF已触发"));
    thread::sleep(Duration::from_millis(250));
    assert!(
        browser
            .execute(
                Action::Navigate(format!("{}/leak", forbidden.base())),
                &cancel
            )
            .is_err(),
        "direct navigation to forbidden loopback SSRF port MUST fail closed"
    );
    assert_eq!(
        forbidden.hits(),
        0,
        "forbidden SSRF target MUST receive 0 HTTP requests"
    );
    assert!(
        browser.telemetry().fetch_requests_denied >= 1,
        "CDP Fetch.enable MUST deny SSRF subresources"
    );

    // 5. Safe Fill + PressEnter search form submission (`P1-04`):
    //    MUST preserve HTML default-submitter semantics (`formaction="/search-result"`
    //    AND `name="src" value="searchbar"`) AND deliver the typed query to the server!
    let ready = browser.execute(Action::Read, &cancel).unwrap();
    let filled = browser
        .execute(
            Action::Fill(find_el(&ready, "搜索关键词"), "Rust 2026".into()),
            &cancel,
        )
        .unwrap();
    let submitted = browser
        .execute(Action::PressEnter(find_el(&filled, "搜索关键词")), &cancel)
        .unwrap();
    assert_eq!(submitted.title, "搜索结果");
    assert!(
        submitted
            .text
            .contains("GET /search-result?q=Rust+2026&src=searchbar"),
        "PressEnter MUST submit via default submitter button with query & submitter pair: {}",
        submitted.text
    );
    assert!(
        allowed
            .recorded_requests()
            .iter()
            .any(|r| r == "GET /search-result?q=Rust+2026&src=searchbar"),
        "fixture server MUST receive exact GET /search-result?q=Rust+2026&src=searchbar: {:?}",
        allowed.recorded_requests()
    );

    // 5b. HTML Living Standard implicit-submission edge cases (`P1-04`):
    //     - 2 text inputs without submitter -> rejected
    //     - <textarea> -> rejected
    //     - keydown mutating form.action to cross-origin -> post-event recheck rejects
    //     - <input type="image" formaction="/search-result"> -> detected & submitted!
    let back_for_edge = browser.execute(Action::Back, &cancel).unwrap();
    let edge = browser
        .execute(
            Action::Click(find_el(&back_for_edge, "隐式提交测试")),
            &cancel,
        )
        .unwrap();
    assert_eq!(edge.title, "隐式提交边界测试");
    assert!(
        matches!(
            browser.execute_settled(Action::PressEnter(find_el(&edge, "双框甲")), &cancel),
            Err(ActionError::FailedBeforeDispatch(_))
        ),
        "form with 2 text inputs and no default submitter MUST NOT submit"
    );
    let edge = browser.execute(Action::Read, &cancel).unwrap();
    assert!(
        matches!(
            browser.execute_settled(Action::PressEnter(find_el(&edge, "多行备注")), &cancel),
            Err(ActionError::FailedBeforeDispatch(_))
        ),
        "textarea MUST NOT enter implicit form submission"
    );
    // Post-event mutation (`keydown` handler ALREADY executed before abort!) MUST
    // settle as `ActionError::OutcomeUnknown`, NEVER `FailedBeforeDispatch` (`P1 #4`).
    let edge = browser.execute(Action::Read, &cancel).unwrap();
    let mutated_res =
        browser.execute_settled(Action::PressEnter(find_el(&edge, "按键篡改框")), &cancel);
    assert!(
        matches!(mutated_res, Err(ActionError::OutcomeUnknown { .. })),
        "post-keydown form mutation abort MUST return ActionError::OutcomeUnknown, got {mutated_res:?}"
    );
    assert!(browser.outcome_unknown());
    browser.acknowledge_outcome_unknown();

    // Default-button click cancellation handler (`P1 #5`): pressing Enter activates
    // the default button via `.click()`, honoring `event.preventDefault()` without submitting!
    let edge = browser.execute(Action::Read, &cancel).unwrap();
    let cancelled_submit = browser
        .execute(Action::PressEnter(find_el(&edge, "拦截点击框")), &cancel)
        .unwrap();
    assert_eq!(cancelled_submit.title, "隐式提交边界测试");
    assert!(
        cancelled_submit.text.contains("BTN_CLICK_CANCELLED"),
        "PressEnter MUST invoke default-button click handler and honor preventDefault(): {}",
        cancelled_submit.text
    );

    // Cancelled `keydown` MUST NOT dispatch `keypress` or submit (`P1 #4`)!
    let edge = browser.execute(Action::Read, &cancel).unwrap();
    let kd_cancelled = browser
        .execute(Action::PressEnter(find_el(&edge, "拦截按键下框")), &cancel)
        .unwrap();
    assert_eq!(kd_cancelled.title, "隐式提交边界测试");
    assert!(
        kd_cancelled.text.contains("KEYDOWN_CANCELLED")
            && !kd_cancelled.text.contains("KEYPRESS_SHOULD_NOT_FIRE"),
        "cancelled keydown MUST suppress keypress and submission: {}",
        kd_cancelled.text
    );

    // Cancelled `keypress` MUST suppress implicit submission (`P1 #4`)!
    let edge = browser.execute(Action::Read, &cancel).unwrap();
    let kp_cancelled = browser
        .execute(Action::PressEnter(find_el(&edge, "拦截按键压框")), &cancel)
        .unwrap();
    assert_eq!(kp_cancelled.title, "隐式提交边界测试");
    assert!(
        kp_cancelled.text.contains("KEYPRESS_CANCELLED"),
        "cancelled keypress MUST suppress implicit submission: {}",
        kp_cancelled.text
    );

    // Named control `<input name="requestSubmit">` shadowing `form.requestSubmit`
    // MUST still invoke `HTMLFormElement.prototype.requestSubmit` (honoring
    // `onsubmit` `preventDefault()`, NEVER bypassing via `form.submit()` — `P1 #4`)!
    let edge = browser.execute(Action::Read, &cancel).unwrap();
    let shadowed_sub = browser
        .execute(Action::PressEnter(find_el(&edge, "遮蔽提交框")), &cancel)
        .unwrap();
    assert_eq!(shadowed_sub.title, "隐式提交边界测试");
    assert!(
        shadowed_sub.text.contains("SHADOWED_REQSUBMIT_HONORED"),
        "shadowed form.requestSubmit MUST use HTMLFormElement.prototype.requestSubmit: {}",
        shadowed_sub.text
    );

    let edge = browser.execute(Action::Read, &cancel).unwrap();
    let img_filled = browser
        .execute(
            Action::Fill(find_el(&edge, "图片提交框"), "img-ok".into()),
            &cancel,
        )
        .unwrap();
    let img_sub = browser
        .execute(
            Action::PressEnter(find_el(&img_filled, "图片提交框")),
            &cancel,
        )
        .unwrap();
    assert_eq!(img_sub.title, "搜索结果");
    assert!(
        img_sub.text.contains("imgq=img-ok"),
        "image submitter outside form.elements MUST be detected as default submitter: {}",
        img_sub.text
    );
    // Return to home page (back -> edge -> home).
    let _ = browser.execute(Action::Back, &cancel).unwrap();

    // 5c. Post-dispatch snapshot rejection MUST NOT be classified as `FailedBeforeDispatch` (`P1-03`),
    //     immediately calling `pause()` + `resume()` WITHOUT an intervening `Read`
    //     MUST succeed cleanly, AND a pre-dispatch cancelled `Read` MUST NEVER wipe
    //     an independently started pending navigation before `resume()` (`P1 #5`)!
    let back_home = browser.execute(Action::Back, &cancel).unwrap();
    assert_eq!(back_home.title, "Phase2A 无头浏览器测试");
    let post_reject =
        browser.execute_settled(Action::Click(find_el(&back_home, "空响应链接")), &cancel);
    assert!(
        matches!(post_reject, Err(ActionError::PostDispatchRejected { .. })),
        "post-dispatch HTTP 204 rejection MUST return PostDispatchRejected (never FailedBeforeDispatch), got {post_reject:?}"
    );
    let _ = browser.pause();
    let resumed_after_204 = browser.resume(&cancel).unwrap();
    assert_eq!(
        resumed_after_204.title, "Phase2A 无头浏览器测试",
        "immediate pause()+resume() after settled PostDispatchRejected MUST succeed without Read"
    );
    // Public-API Ordering C check (`P1 #5`): start an independent slow navigation
    // (`/slow-submit`), interrupt with an immediately-cancelled `Action::Read`
    // (must NOT reset `Navigation`), pause and resume -> `resume()` MUST wait for
    // `/slow-submit` to commit instead of accepting the stale home page!
    let pre_cancelled = AtomicBool::new(true);
    let slow_bg_click = find_el(&resumed_after_204, "慢速跳转");
    let cancel_click_mid = AtomicBool::new(false);
    let cancel_bg = Arc::new(AtomicBool::new(false));
    let cancel_bg_clone = cancel_bg.clone();
    let kicker = thread::spawn(move || {
        thread::sleep(Duration::from_millis(160));
        cancel_bg_clone.store(true, Ordering::Release);
    });
    let _ = browser.execute_settled(Action::Click(slow_bg_click), &cancel_bg);
    kicker.join().unwrap();
    assert!(browser.outcome_unknown());
    // While `/slow-submit` is still in flight, a pre-cancelled `Action::Read`
    // MUST fail before dispatch WITHOUT erasing the pending navigation!
    assert!(matches!(
        browser.execute_settled(Action::Read, &pre_cancelled),
        Err(ActionError::FailedBeforeDispatch(_))
    ));
    let _ = browser.pause();
    let committed_after_cancelled_read = browser.resume(&cancel_click_mid).unwrap();
    assert_eq!(
        committed_after_cancelled_read.title, "慢速结果",
        "pre-cancelled Read MUST preserve pending navigation so resume() waits for commit"
    );
    // Verify pre-dispatch cancelled Click preserves `self.selection` so the very
    // next Click still succeeds without needing a fresh `Action::Read` (`P1 #5`)!
    let back_after_ord_c = browser.execute(Action::Back, &cancel).unwrap();
    assert_eq!(back_after_ord_c.title, "Phase2A 无头浏览器测试");
    let scroll_link_id = find_el(&back_after_ord_c, "滚动跳转测试");
    assert!(matches!(
        browser.execute_settled(Action::Click(scroll_link_id), &pre_cancelled),
        Err(ActionError::FailedBeforeDispatch(_))
    ));

    // 5d. Scroll-triggered navigation MUST be observed via `nav_watch` + `after_action_typed` (`P1 #5`)!
    let scroll_page = browser
        .execute(Action::Click(scroll_link_id), &cancel)
        .unwrap();
    assert_eq!(scroll_page.title, "滚动导航测试");
    let after_scroll_nav = browser
        .execute(
            Action::Scroll {
                delta_x: 0,
                delta_y: 400,
            },
            &cancel,
        )
        .unwrap();
    assert_eq!(after_scroll_nav.title, "搜索结果");
    assert!(
        after_scroll_nav.text.contains("from=scroll"),
        "scroll-triggered navigation MUST be observed and settled cleanly: {}",
        after_scroll_nav.text
    );
    let _ = browser.execute(Action::Back, &cancel).unwrap();
    let _ = browser.execute(Action::Back, &cancel).unwrap();

    // 6. Login-wall detection & sensitive form refusal.
    let back = browser.execute(Action::Read, &cancel).unwrap();
    assert_eq!(back.title, "Phase2A 无头浏览器测试");
    let login = browser
        .execute(Action::Click(find_el(&back, "验证入口")), &cancel)
        .unwrap();
    assert!(
        login.login_wall_detected,
        "password login form MUST set login_wall_detected=true"
    );
    assert!(!login.text.contains("TOP_SECRET_PW"));
    assert!(
        !login.elements.iter().any(|e| e.label.contains("密码")),
        "password input MUST never appear in snapshot elements"
    );
    // Attempting PressEnter on a form that also contains a password input MUST be rejected!
    let note_id = find_el(&login, "公开备注");
    assert!(
        browser
            .execute(Action::PressEnter(note_id), &cancel)
            .is_err(),
        "PressEnter inside a credential form MUST be blocked"
    );

    // 7. Concurrent mid-flight TakeOver -> OutcomeUnknown -> Resume (`P1-03`):
    //    Return to home page, start a slow navigation click, and interrupt it
    //    CONCURRENTLY from another thread via `BrowserController::take_over()`.
    let home = browser.execute(Action::Back, &cancel).unwrap();
    assert_eq!(home.title, "Phase2A 无头浏览器测试");
    let slow_id = find_el(&home, "慢速跳转");
    let ctrl = browser.controller();
    let g_before = ctrl.task_generation();
    let ctrl_bg = ctrl.clone();
    let interrupter = thread::spawn(move || {
        thread::sleep(Duration::from_millis(160));
        ctrl_bg.take_over()
    });
    let click_start = Instant::now();
    let interrupted_res = browser.execute_settled(Action::Click(slow_id), &cancel);
    let takeover_elapsed = click_start.elapsed();
    let g_after = interrupter.join().unwrap();
    assert_eq!(g_after, g_before + 1);
    assert!(
        takeover_elapsed < Duration::from_millis(1000),
        "concurrent take_over MUST interrupt in-flight action instead of waiting for 1200ms server delay (elapsed={takeover_elapsed:?})"
    );
    match interrupted_res {
        Err(ActionError::OutcomeUnknown { generation, .. }) => {
            assert_eq!(generation, g_after);
        }
        other => {
            panic!("expected ActionError::OutcomeUnknown on mid-flight takeover, got {other:?}")
        }
    }
    assert_eq!(
        browser.control_state(),
        BrowserControlState::HumanControlled
    );
    assert!(browser.outcome_unknown());
    assert!(
        browser.is_alive(),
        "Chrome MUST remain alive during human takeover"
    );
    assert_eq!(
        browser.execute(Action::Read, &cancel).unwrap_err(),
        PAUSED_ERR
    );

    // Human inspects and resumes: generation bumps, `resume()` preserves the
    // outstanding provisional navigation until `/slow-submit` commits on the
    // approved origin (`P1-03`), clears `outcome_unknown`, and restores AgentControlled!
    let resumed = browser.resume(&cancel).unwrap();
    assert_eq!(browser.task_generation(), g_after + 1);
    assert_eq!(
        browser.control_state(),
        BrowserControlState::AgentControlled
    );
    assert!(!browser.outcome_unknown());
    assert_eq!(
        resumed.title, "慢速结果",
        "resume() MUST preserve outstanding slow navigation and wait for commit rather than returning the stale home page"
    );
    assert!(resumed.text.contains("慢响应已完成"));

    // 8. Deterministic DestructionReceipt + 0 orphan processes + profile removed.
    let receipt = browser
        .close_verified()
        .expect("close_verified MUST succeed");
    assert!(receipt.is_complete());
    assert!(receipt.proxy_requests_allowed >= 1);
    assert!(receipt.popups_blocked >= 1);
    assert!(receipt.fetch_requests_denied >= 1);
    assert!(!profile_dir.exists(), "ephemeral profile MUST be deleted");
    assert_pid_exited(chrome_pid);
}

#[test]
#[ignore = "requires system Chrome (Phase 2A E2E)"]
fn phase2a_real_chrome_policy_precheck_refusal_spawns_zero_chrome() {
    let before_slots = SessionSlot::active_and_pending_count();
    let before_spawns = Browser::chrome_spawn_attempts_for_test();
    let cfg = IsolatedConfig {
        task_id: "phase2a-e2e-policy-denied".into(),
        profile: IsolationProfile::PublicHeadless,
        egress: EgressPolicy::Public,
        policy_override: Some(PolicyPrecheckOverride {
            forced_error: Some(PolicyPrecheckError::ManagedProxyPolicy {
                source: r"HKLM\SOFTWARE\Policies\Google\Chrome".into(),
                key: "ProxyMode".into(),
            }),
        }),
    };
    let cancel = AtomicBool::new(false);
    let err = match Browser::open_isolated("https://example.com/", cfg, &cancel) {
        Ok(_) => panic!("managed proxy policy MUST refuse PublicHeadless launch"),
        Err(e) => e,
    };
    assert!(
        err.contains("ProxyMode"),
        "error MUST identify policy key: {err}"
    );
    assert_eq!(SessionSlot::active_and_pending_count(), before_slots);
    assert_eq!(
        Browser::chrome_spawn_attempts_for_test(),
        before_spawns,
        "policy refusal MUST spawn zero Chrome processes (`P2 #3`)"
    );
}

#[test]
#[ignore = "requires system Chrome (Phase 2A E2E)"]
fn phase2a_real_chrome_continuous_proxy_attestation_violation_kills_chrome() {
    let site = FixtureServer::start(None);
    let mut allowed_ports = BTreeSet::new();
    allowed_ports.insert(site.port);
    let cfg = IsolatedConfig {
        task_id: "phase2a-e2e-attestation-kill".into(),
        profile: IsolationProfile::PublicHeadless,
        egress: EgressPolicy::TestLoopback { allowed_ports },
        policy_override: None,
    };
    let cancel = AtomicBool::new(false);
    let (mut browser, _) = Browser::open_isolated(&site.base(), cfg, &cancel).unwrap();
    let chrome_pid = browser.chrome_pid();
    let profile_dir = browser.profile_dir_for_test();
    assert!(browser.is_alive());

    // Pause browser first to prove Layer 3 Continuous Proxy Attestation stays LIVE during Pause
    // and `pause()` transitions literally to `HumanControlled` (`docs/ROADMAP.md` §3.7).
    browser.pause();
    assert_eq!(
        browser.control_state(),
        BrowserControlState::HumanControlled
    );

    // Inject an unattested remote response (not in ProxyLedger) directly into the live CDP pump.
    browser
        .inject_cdp_event_for_test(json!({
            "method": "Network.responseReceived",
            "params": {
                "response": {
                    "url": "https://unattested-bypass.example.com/secret",
                    "remoteIPAddress": "93.184.216.34",
                    "remotePort": 443,
                    "fromDiskCache": false
                }
            }
        }))
        .unwrap();

    // Wait for pump to trip attestation violation and sever Chrome immediately.
    let deadline = Instant::now() + Duration::from_secs(4);
    while browser.attestation_error().is_none() && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(20));
    }
    let violation = browser
        .attestation_error()
        .expect("unattested remote response MUST trip Layer 3 Continuous Proxy Attestation");
    assert!(violation.contains("unattested-bypass.example.com"));
    assert!(!browser.is_alive());
    assert!(browser.resume(&cancel).is_err());

    // Confirm the OS Chrome process actually exited BEFORE calling `close_verified()` (`P2 #4`).
    let exit_deadline = Instant::now() + Duration::from_secs(4);
    while check_process_exited(chrome_pid) != ProcessExitState::Exited
        && Instant::now() < exit_deadline
    {
        thread::sleep(Duration::from_millis(25));
    }
    assert_eq!(
        check_process_exited(chrome_pid),
        ProcessExitState::Exited,
        "attestation violation while paused MUST kill Chrome OS PID before explicit close_verified()"
    );

    let receipt = browser
        .close_verified()
        .expect("verified cleanup after kill");
    assert!(receipt.is_complete());
    assert!(!profile_dir.exists());
    assert_pid_exited(chrome_pid);
}

#[test]
#[ignore = "requires system Chrome (Phase 2A E2E)"]
fn phase2a_real_chrome_public_vs_enterprise_process_isolation() {
    let site_pub = FixtureServer::start(None);
    let site_ent = FixtureServer::start(None);

    let mut pub_ports = BTreeSet::new();
    pub_ports.insert(site_pub.port);
    let pub_cfg = IsolatedConfig {
        task_id: "phase2a-e2e-iso-pub".into(),
        profile: IsolationProfile::PublicHeadless,
        egress: EgressPolicy::TestLoopback {
            allowed_ports: pub_ports,
        },
        policy_override: None,
    };
    let ent_allow = EnterpriseAllowlist::from_urls(&[&site_ent.base()]).unwrap();
    let ent_cfg = IsolatedConfig::enterprise_intranet("phase2a-e2e-iso-ent", ent_allow);

    let cancel = AtomicBool::new(false);
    let (mut b_pub, _) = Browser::open_isolated(&site_pub.base(), pub_cfg, &cancel).unwrap();
    let (mut b_ent, ent_snap) = Browser::open_isolated(&site_ent.base(), ent_cfg, &cancel).unwrap();

    assert_eq!(ent_snap.title, "Phase2A 无头浏览器测试");
    // Completely separate Chrome PID, ephemeral profile directory, and filtering proxy port!
    assert_ne!(b_pub.chrome_pid(), b_ent.chrome_pid());
    assert_ne!(b_pub.proxy_port(), b_ent.proxy_port());
    assert_ne!(b_pub.profile_dir_for_test(), b_ent.profile_dir_for_test());
    assert_ne!(b_pub.target_id_for_test(), b_ent.target_id_for_test());

    // Enterprise browser refuses non-allowlisted site_pub; Public browser refuses site_ent!
    assert!(
        b_ent
            .execute(Action::Navigate(site_pub.base()), &cancel)
            .is_err()
    );
    assert!(
        b_pub
            .execute(Action::Navigate(site_ent.base()), &cancel)
            .is_err()
    );

    let pid_pub = b_pub.chrome_pid();
    let pid_ent = b_ent.chrome_pid();
    let dir_pub = b_pub.profile_dir_for_test();
    let dir_ent = b_ent.profile_dir_for_test();

    assert!(b_pub.close_verified().unwrap().is_complete());
    assert!(b_ent.close_verified().unwrap().is_complete());
    assert!(!dir_pub.exists());
    assert!(!dir_ent.exists());
    assert_pid_exited(pid_pub);
    assert_pid_exited(pid_ent);
}

#[test]
#[ignore = "requires system Chrome (Phase 2A E2E)"]
fn phase2a_real_chrome_locked_profile_returns_explicit_cleanup_failed() {
    let site = FixtureServer::start(None);
    let mut allowed_ports = BTreeSet::new();
    allowed_ports.insert(site.port);
    let cfg = IsolatedConfig {
        task_id: "phase2a-e2e-cleanup-failed".into(),
        profile: IsolationProfile::PublicHeadless,
        egress: EgressPolicy::TestLoopback { allowed_ports },
        policy_override: None,
    };
    let cancel = AtomicBool::new(false);
    let (browser, _) = Browser::open_isolated(&site.base(), cfg, &cancel).unwrap();
    let chrome_pid = browser.chrome_pid();
    let profile_dir = browser.profile_dir_for_test();

    // Hold an exclusive open file handle inside the ephemeral profile directory on Windows
    // so `remove_dir_all` MUST fail and `close_verified` MUST report explicit `CleanupFailed`
    // (never swallowing the deletion error like legacy `windows/launch.rs:175-191`).
    let lock_path = profile_dir.join("intentional_cleanup_lock.bin");
    #[cfg(windows)]
    let lock_file = {
        use std::os::windows::fs::OpenOptionsExt;
        std::fs::OpenOptions::new()
            .create_new(true)
            .write(true)
            .share_mode(0)
            .open(&lock_path)
            .unwrap()
    };
    #[cfg(unix)]
    let lock_file = std::fs::File::create(&lock_path).unwrap();

    let res = browser.close_verified();
    #[cfg(windows)]
    {
        let err =
            res.expect_err("locked profile MUST return explicit DestructionError::CleanupFailed");
        match err {
            DestructionError::CleanupFailed { receipt, reason } => {
                assert!(
                    receipt.chrome_exited,
                    "Chrome MUST still be exited even when profile locked"
                );
                assert!(receipt.proxy_closed);
                assert!(receipt.cdp_closed);
                assert!(!receipt.profile_removed);
                assert!(!reason.is_empty());
            }
        }
        // `P0-01`: failed destruction MUST keep task_id & concurrency slot reserved
        // in `pending_cleanup` until recovery succeeds!
        assert!(pending_cleanup_tasks().contains(&"phase2a-e2e-cleanup-failed".to_owned()));
        assert!(SessionSlot::acquire("phase2a-e2e-cleanup-failed".into()).is_err());
        assert!(retry_pending_cleanup("phase2a-e2e-cleanup-failed").is_err());
        assert!(
            cleanup_diagnostics()
                .iter()
                .any(|d| d.task_id == "phase2a-e2e-cleanup-failed" && !d.implicit_drop)
        );
    }
    #[cfg(unix)]
    {
        let _ = res;
    }

    // Release our test lock handle and recover via `retry_pending_cleanup()`.
    drop(lock_file);
    #[cfg(windows)]
    {
        let recovered = retry_pending_cleanup("phase2a-e2e-cleanup-failed")
            .expect("retry_pending_cleanup MUST succeed once lock handle is released");
        assert!(recovered.is_complete());
        assert!(!pending_cleanup_tasks().contains(&"phase2a-e2e-cleanup-failed".to_owned()));
    }
    let _ = std::fs::remove_dir_all(&profile_dir);
    assert!(!profile_dir.exists());
    assert_pid_exited(chrome_pid);

    // `P0-02`: implicit `Drop` with a locked profile MUST NOT silently discard cleanup failure;
    // it MUST retain the slot in `pending_cleanup` and record an `implicit_drop = true` diagnostic!
    #[cfg(windows)]
    {
        let mut allowed_ports2 = BTreeSet::new();
        allowed_ports2.insert(site.port);
        let cfg2 = IsolatedConfig {
            task_id: "phase2a-e2e-implicit-drop-locked".into(),
            profile: IsolationProfile::PublicHeadless,
            egress: EgressPolicy::TestLoopback {
                allowed_ports: allowed_ports2,
            },
            policy_override: None,
        };
        let (browser2, _) = Browser::open_isolated(&site.base(), cfg2, &cancel).unwrap();
        let pid2 = browser2.chrome_pid();
        let dir2 = browser2.profile_dir_for_test();
        let lock2_path = dir2.join("implicit_drop_lock.bin");
        let lock2 = {
            use std::os::windows::fs::OpenOptionsExt;
            std::fs::OpenOptions::new()
                .create_new(true)
                .write(true)
                .share_mode(0)
                .open(&lock2_path)
                .unwrap()
        };
        drop(browser2);
        assert!(pending_cleanup_tasks().contains(&"phase2a-e2e-implicit-drop-locked".to_owned()));
        assert!(SessionSlot::acquire("phase2a-e2e-implicit-drop-locked".into()).is_err());
        assert!(
            cleanup_diagnostics()
                .iter()
                .any(|d| d.task_id == "phase2a-e2e-implicit-drop-locked" && d.implicit_drop),
            "implicit drop cleanup failure MUST be recorded in observable diagnostics (`P0-02`)"
        );
        drop(lock2);
        let recovered2 = retry_pending_cleanup("phase2a-e2e-implicit-drop-locked")
            .expect("retry_pending_cleanup MUST recover implicit-drop failure");
        assert!(recovered2.is_complete());
        assert!(!dir2.exists());
        assert_pid_exited(pid2);
    }
}

/// Phase 2B Round 4 (`R3-P1-09` & `R3-P1-10`):
/// - Real `Browser::execute_settled_with_budget` on `Action::WaitFor` with small remaining
///   active budget (`5ms` / `0ms`) MUST NOT clamp duration up to `50ms`!
/// - Real `Browser::resume` pre-navigation `about:blank` path MUST perform LIVE CDP
///   `Page.getFrameTree` + `Runtime.evaluate("location.href")` verification and fail closed
///   if the live document navigated away from `about:blank`!
#[test]
fn r3_p1_09_and_p1_10_real_cdp_wait_budget_no_clamp_and_blank_resume_live_verify() {
    use super::pipe::PumpCmd;
    use std::sync::mpsc;

    // 1. `R3-P1-10`: WaitFor with `remaining_active = Some(Duration::ZERO)` returns WAIT_TIMEOUT
    //    immediately without issuing any CDP probe, and `Some(Duration::from_millis(8))` finishes
    //    strictly under 45ms (NEVER clamped up to 50ms)!
    {
        let (cmd_tx, cmd_rx) = mpsc::channel::<PumpCmd>();
        let probes = Arc::new(AtomicUsize::new(0));
        let probes_bg = probes.clone();
        let pump = thread::spawn(move || {
            for cmd in cmd_rx {
                match cmd {
                    PumpCmd::Request {
                        id,
                        session,
                        payload,
                        reply,
                    } => {
                        let bytes = payload.strip_suffix(&[0]).unwrap_or(&payload);
                        let req: Value = serde_json::from_slice(bytes).unwrap_or_default();
                        match req["method"].as_str() {
                            Some("Page.createIsolatedWorld") => {
                                let _ = reply.send(Ok(json!({
                                    "id": id,
                                    "sessionId": session,
                                    "result": { "executionContextId": 1 }
                                })));
                            }
                            Some("Runtime.callFunctionOn") => {
                                if req["params"]["objectId"].is_string() {
                                    probes_bg.fetch_add(1, Ordering::SeqCst);
                                    let _ = reply.send(Ok(json!({
                                        "id": id,
                                        "sessionId": session,
                                        "result": {
                                            "result": {
                                                "value": {
                                                    "url": "https://93.184.216.34/wait",
                                                    "full_url": "https://93.184.216.34/wait",
                                                    "title": "Waiting",
                                                    "text": "Still loading...",
                                                    "elements": [],
                                                    "truncated": false,
                                                    "login_wall_detected": false
                                                }
                                            }
                                        }
                                    })));
                                } else {
                                    let _ = reply.send(Ok(json!({
                                        "id": id,
                                        "sessionId": session,
                                        "result": {
                                            "result": { "objectId": "obj-1" }
                                        }
                                    })));
                                }
                            }
                            Some("Page.getFrameTree") => {
                                let _ = reply.send(Ok(json!({
                                    "id": id,
                                    "sessionId": session,
                                    "result": {
                                        "frameTree": {
                                            "frame": {
                                                "id": "frame-top",
                                                "loaderId": "loader-1",
                                                "url": "https://93.184.216.34/wait"
                                            }
                                        }
                                    }
                                })));
                            }
                            _ => {
                                let _ = reply.send(Ok(json!({
                                    "id": id,
                                    "sessionId": session,
                                    "result": {}
                                })));
                            }
                        }
                    }
                    PumpCmd::Shutdown => break,
                    PumpCmd::InjectEvent(_) => {}
                }
            }
        });
        let mut browser = Browser::new_synthetic_for_test(cmd_tx, None);
        browser.approved.insert("https://93.184.216.34".into());
        browser.scope = "https://93.184.216.34".into();
        let cancel = AtomicBool::new(false);

        let zero_res = browser.execute_settled_with_budget(
            Action::WaitFor {
                text_contains: Some("Ready".into()),
                timeout_ms: 5_000,
            },
            &cancel,
            Some(Duration::ZERO),
        );
        assert!(
            matches!(zero_res, Err(ActionError::FailedBeforeDispatch(ref m)) if m == crate::inference::WALL_CLOCK_EXCEEDED),
            "zero remaining_active MUST return WALL_CLOCK_EXCEEDED immediately, got {zero_res:?}"
        );
        assert_eq!(probes.load(Ordering::SeqCst), 0);

        let started = Instant::now();
        let tiny_res = browser.execute_settled_with_budget(
            Action::WaitFor {
                text_contains: Some("Ready".into()),
                timeout_ms: 5_000,
            },
            &cancel,
            Some(Duration::from_millis(8)),
        );
        let elapsed = started.elapsed();
        assert!(
            matches!(tiny_res, Err(ActionError::FailedBeforeDispatch(ref m)) if m == WAIT_TIMEOUT_ERR),
            "small remaining_active MUST return WAIT_TIMEOUT, got {tiny_res:?}"
        );
        assert!(
            elapsed < Duration::from_millis(45),
            "WaitFor with 8ms remaining_active MUST NOT clamp up to 50ms (took {elapsed:?})"
        );
        drop(browser);
        pump.join().unwrap();
    }

    // 2. `R3-P1-09`: Pre-navigation `about:blank` resume performs LIVE CDP `Page.getFrameTree`
    //    + `Runtime.evaluate("location.href")`: passes on `about:blank`, fails closed if live
    //    page unexpectedly navigated to an untrusted URL!
    for (live_url, expect_ok) in [
        ("about:blank", true),
        ("https://unexpected.example/phish", false),
    ] {
        let (cmd_tx, cmd_rx) = mpsc::channel::<PumpCmd>();
        let saw_frame_tree = Arc::new(AtomicBool::new(false));
        let saw_eval = Arc::new(AtomicBool::new(false));
        let ft_bg = saw_frame_tree.clone();
        let ev_bg = saw_eval.clone();
        let url_owned = live_url.to_owned();
        let pump = thread::spawn(move || {
            for cmd in cmd_rx {
                match cmd {
                    PumpCmd::Request {
                        id,
                        session,
                        payload,
                        reply,
                    } => {
                        let bytes = payload.strip_suffix(&[0]).unwrap_or(&payload);
                        let req: Value = serde_json::from_slice(bytes).unwrap_or_default();
                        match req["method"].as_str().unwrap_or_default() {
                            "Page.getFrameTree" => {
                                ft_bg.store(true, Ordering::SeqCst);
                                let _ = reply.send(Ok(json!({
                                    "id": id,
                                    "sessionId": session,
                                    "result": {
                                        "frameTree": {
                                            "frame": {
                                                "id": "frame-top",
                                                "url": url_owned
                                            }
                                        }
                                    }
                                })));
                            }
                            "Runtime.evaluate" => {
                                ev_bg.store(true, Ordering::SeqCst);
                                let _ = reply.send(Ok(json!({
                                    "id": id,
                                    "sessionId": session,
                                    "result": {
                                        "result": { "value": url_owned }
                                    }
                                })));
                            }
                            _ => {
                                let _ = reply.send(Ok(json!({
                                    "id": id,
                                    "sessionId": session,
                                    "result": {}
                                })));
                            }
                        }
                    }
                    PumpCmd::Shutdown => break,
                    PumpCmd::InjectEvent(_) => {}
                }
            }
        });
        let mut browser = Browser::new_synthetic_for_test(cmd_tx, None);
        browser.scope.clear();
        browser.current_url = None;
        browser.pause();
        let cancel = AtomicBool::new(false);
        let res = browser.resume(&cancel);
        assert!(
            saw_frame_tree.load(Ordering::SeqCst),
            "blank-page resume MUST execute live CDP Page.getFrameTree (`R3-P1-09`)"
        );
        if expect_ok {
            assert!(
                saw_eval.load(Ordering::SeqCst),
                "blank-page resume MUST execute live CDP Runtime.evaluate location.href (`R3-P1-09`)"
            );
            let snap =
                res.expect("genuine about:blank live document MUST pass resume verification");
            assert_eq!(snap.url, "about:blank");
            assert_eq!(
                browser.control_state(),
                BrowserControlState::AgentControlled
            );
        } else {
            assert!(
                res.is_err(),
                "unexpected live navigation during blank-page resume MUST fail closed (`R3-P1-09`)"
            );
            assert_eq!(
                browser.control_state(),
                BrowserControlState::HumanControlled,
                "failed blank-page verification MUST preserve HumanControlled state"
            );
        }
        drop(browser);
        pump.join().unwrap();
    }

    // 3. `R4-P1-07`: Missing, non-string, empty-string, or exceptional blank-page CDP
    //    verification evidence MUST ALL fail closed and preserve `HumanControlled`!
    for case in [
        "missing_frame_url",
        "empty_frame_url",
        "eval_exception",
        "empty_doc_href",
    ] {
        let (cmd_tx, cmd_rx) = mpsc::channel::<PumpCmd>();
        let case_owned = case.to_owned();
        let pump = thread::spawn(move || {
            for cmd in cmd_rx {
                match cmd {
                    PumpCmd::Request {
                        id,
                        session,
                        payload,
                        reply,
                    } => {
                        let bytes = payload.strip_suffix(&[0]).unwrap_or(&payload);
                        let req: Value = serde_json::from_slice(bytes).unwrap_or_default();
                        match req["method"].as_str().unwrap_or_default() {
                            "Page.getFrameTree" => {
                                let frame = match case_owned.as_str() {
                                    "missing_frame_url" => json!({"id": "frame-top"}),
                                    "empty_frame_url" => json!({"id": "frame-top", "url": ""}),
                                    _ => json!({"id": "frame-top", "url": "about:blank"}),
                                };
                                let _ = reply.send(Ok(json!({
                                    "id": id,
                                    "sessionId": session,
                                    "result": {"frameTree": {"frame": frame}}
                                })));
                            }
                            "Runtime.evaluate" => {
                                let result = match case_owned.as_str() {
                                    "eval_exception" => json!({
                                        "result": {"value": "about:blank"},
                                        "exceptionDetails": {"text": "SecurityError"}
                                    }),
                                    "empty_doc_href" => json!({
                                        "result": {"value": ""}
                                    }),
                                    _ => json!({"result": {"value": "about:blank"}}),
                                };
                                let _ = reply.send(Ok(json!({
                                    "id": id,
                                    "sessionId": session,
                                    "result": result
                                })));
                            }
                            _ => {
                                let _ = reply.send(Ok(json!({
                                    "id": id,
                                    "sessionId": session,
                                    "result": {}
                                })));
                            }
                        }
                    }
                    PumpCmd::Shutdown => break,
                    PumpCmd::InjectEvent(_) => {}
                }
            }
        });
        let mut browser = Browser::new_synthetic_for_test(cmd_tx, None);
        browser.scope.clear();
        browser.current_url = None;
        browser.pause();
        let cancel = AtomicBool::new(false);
        let res = browser.resume(&cancel);
        assert!(
            res.is_err(),
            "blank-page resume case `{case}` MUST fail closed without positive about:blank proof (`R4-P1-07`)"
        );
        assert_eq!(
            browser.control_state(),
            BrowserControlState::HumanControlled,
            "failed blank-page verification `{case}` MUST keep HumanControlled"
        );
        drop(browser);
        pump.join().unwrap();
    }
}
