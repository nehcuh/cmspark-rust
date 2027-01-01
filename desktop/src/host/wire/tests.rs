use super::*;
use serde_json::json;
use std::fs;

const ID: &str = "abcdefghijklmnopabcdefghijklmnop";
const OTHER: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";

// These tests must release and immediately reclaim the very same port.
// On Darwin a concurrent fork can retain a listener between bind and
// F_SETFD, or until exec on kernels without FD_CLOFORK. Give the original
// assertions a process with no sibling tests. Never retry a failed bind.
#[cfg(target_os = "macos")]
fn in_dedicated_process() -> bool {
    const CHILD: &str = "CMSPARK_PORT_REBIND_TEST";
    let thread = std::thread::current();
    let name = thread.name().expect("libtest test name");
    assert!(name.starts_with("host::wire::tests::"));
    if std::env::var(CHILD).as_deref() == Ok(name) {
        return true;
    }
    let run = std::process::Command::new(std::env::current_exe().unwrap())
        .env(CHILD, name)
        .args(["--exact", name, "--format=pretty", "--color=never"])
        .output()
        .unwrap();
    let log = String::from_utf8_lossy(&run.stdout);
    assert!(
        run.status.success() && log.contains("test result: ok. 1 passed; 0 failed;"),
        "{name}: {log} {}",
        String::from_utf8_lossy(&run.stderr)
    );
    false
}

fn isolated() -> tempfile::TempDir {
    let mut dir = tempfile::Builder::new();
    dir.prefix("cmspark-wire-");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        dir.permissions(fs::Permissions::from_mode(0o700));
    }
    dir.tempdir().unwrap()
}

#[test]
fn automatic_resume_never_issues_or_replaces_a_key() {
    #[cfg(target_os = "macos")]
    if !in_dedicated_process() {
        return;
    }
    let dir = isolated();
    let path = dir.path();
    let file = path.join("extension-pairing-v1");
    let (tx, _rx) = async_channel::bounded(1);
    assert!(Server::resume(path, 0, ID, tx.clone()).is_err());
    assert!(!file.exists());
    let server = Server::start(path, 0, ID, tx.clone()).unwrap();
    let port = server.port();
    let original = fs::read(&file).unwrap();
    assert!(Server::resume(path, port, ID, tx.clone()).is_err());
    drop(server);
    assert!(Server::resume(path, port, OTHER, tx.clone()).is_err());
    assert!(Server::resume(path, 0, ID, tx.clone()).is_err());
    let resumed = Server::resume(path, port, ID, tx).unwrap();
    assert_eq!(resumed.port(), port);
    assert!(resumed.pairing_key() == key::resume(path, ID, port).unwrap().as_str());
    assert!(fs::read(file).unwrap() == original);
}

#[test]
fn native_pairing_is_independent_private_and_bound_to_endpoint() {
    let dir = isolated();
    let path = dir.path();
    let legacy = path.join("ws_secret");
    fs::write(&legacy, "f".repeat(64)).unwrap();
    let first = key::load(path, ID, PORT).unwrap();
    assert!(first.starts_with("cmspark-rust-v1.") && first.len() == 80);
    assert!(!first.ends_with(&"f".repeat(64)));
    assert!(key::load(path, ID, PORT).unwrap() == first);
    let custom = key::load(path, ID, PORT + 1).unwrap();
    assert!(custom.ends_with(".23402") && !custom.starts_with(&**first));
    let other = key::load(path, OTHER, PORT + 1).unwrap();
    assert!(other != custom);
    let back = key::load(path, ID, PORT + 1).unwrap();
    assert!(back != custom && back != other);
    assert!(key::replace(path, ID, PORT + 1, &custom).is_err());
    assert!(back == key::load(path, ID, PORT + 1).unwrap());
    assert_eq!(fs::read_to_string(legacy).unwrap(), "f".repeat(64));
    let pair = path.join("extension-pairing-v1");
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        assert_eq!(pair.metadata().unwrap().mode() & 0o777, 0o600);
    }
    #[cfg(windows)]
    assert!(
        !fs::read(&pair)
            .unwrap()
            .windows(back.len())
            .any(|w| w == back.as_bytes())
    );
    fs::write(&pair, "corrupt").unwrap();
    assert!(key::load(path, ID, PORT).is_err());
    assert_eq!(fs::read_to_string(&pair).unwrap(), "corrupt");
}

#[test]
#[cfg(unix)]
fn pairing_refuses_aliases_and_shared_permissions() {
    use std::os::unix::fs::{PermissionsExt, symlink};
    let dir = isolated();
    let path = dir.path();
    let other = path.join("other");
    let pair = path.join("extension-pairing-v1");
    symlink(&other, &pair).unwrap();
    assert!(key::load(path, ID, PORT).is_err());
    assert!(!other.exists());
    fs::remove_file(&pair).unwrap();
    key::load(path, ID, PORT).unwrap();
    fs::hard_link(&pair, &other).unwrap();
    assert!(key::load(path, ID, PORT).is_err());
    fs::remove_file(other).unwrap();
    fs::set_permissions(&pair, fs::Permissions::from_mode(0o644)).unwrap();
    assert!(key::load(path, ID, PORT).is_err());
    fs::set_permissions(&pair, fs::Permissions::from_mode(0o600)).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
    assert!(key::load(path, ID, PORT).is_err());
}

#[test]
fn invalid_id_and_busy_port_cannot_change_keys_or_block_shutdown() {
    let dir = isolated();
    let (tx, _rx) = async_channel::bounded(1);
    for bad in [
        "",
        "a",
        "abcdefghijklmnopabcdefghijklmnox",
        "chrome-extension://bad",
    ] {
        assert!(Server::start(dir.path(), 0, bad, tx.clone()).is_err());
    }
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 0);
    let mut server = Server::start(dir.path(), 0, ID, tx.clone()).unwrap();
    let port = server.port();
    let addr = (Ipv4Addr::LOCALHOST, port);
    let _silent = TcpStream::connect(addr).unwrap();
    assert!(Server::start(dir.path(), port, OTHER, tx).is_err());
    assert!(key::load(dir.path(), ID, port).unwrap().as_str() == server.pairing_key());
    fs::write(dir.path().join("extension-pairing-v1"), "damaged").unwrap();
    assert!(server.rotate().is_err());
    assert!(TcpStream::connect(addr).is_err());
    server.stop();
}

#[test]
fn bounded_queue_does_not_move_frames_between_peers_or_reuse_ids() {
    let dir = isolated();
    let (tx, _rx) = async_channel::bounded(1);
    let mut server = Server::start(dir.path(), 0, ID, tx).unwrap();
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let attach = |id| {
        let client = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        let (socket, _) = listener.accept().unwrap();
        let (queue, rx) = sync_channel(1);
        server.shared.peers.lock().unwrap().insert(
            id,
            Peer {
                socket,
                authenticated: id != 2,
                ui_registered: id != 2,
                pending: Arc::new(AtomicUsize::new(0)),
                queue,
                cancels: Vec::new(),
            },
        );
        (client, rx)
    };
    let (_a, rx) = attach(1);
    let (_b, pending) = attach(2);
    let (_c, other) = attach(3);
    assert!(!server.send(2, json!("preauth")));
    assert!(server.send(1, json!(123)));
    assert!(!server.send(1, json!(456)));
    assert!(!server.active(1));
    assert_eq!(rx.recv().unwrap().frame, "123");
    assert!(server.active(3));
    assert!(other.try_recv().is_err() && pending.try_recv().is_err());
    server.disconnect(3);
    assert!(!server.send(3, json!("late")));
    server.rotate().unwrap();
    assert!(server.shared.peers.lock().unwrap().is_empty());
    assert!(server.pairing_key() == key::load(dir.path(), ID, server.port()).unwrap().as_str());
    let mut rate = Rate::per_second(2);
    assert!(rate.allow(2));
    assert!(!rate.allow(1));
    rate.since -= Duration::from_secs(1);
    assert!(rate.allow(1));
}

/// Run by desktop/tests/integration/host-wire.mjs. No production control messages, files, user
/// profiles or listening ports. The throwaway pairing code travels exclusively
/// through the runner's private pipe, never an argument, env var or test log.
#[test]
#[ignore = "requires the isolated extension client runner"]
fn extension_fixture() {
    assert_eq!(
        std::env::var("CMSPARK_WIRE_FIXTURE").as_deref(),
        Ok("isolated")
    );
    let dir = isolated();
    let (tx, rx) = async_channel::bounded(32);
    let mut server = Server::pair(dir.path(), None, tx).unwrap();
    assert!(server.extension_id().is_none());
    assert!(key::remembered(dir.path()).unwrap().is_none());
    let announce = |s: &Server| println!("WIRE {}", json!({"key":s.pairing_key(),"port":s.port()}));
    announce(&server);
    let mut uploads = crate::host::uploads::Uploads::default();
    let start = Instant::now();
    loop {
        assert!(start.elapsed() < Duration::from_secs(45));
        let Ok(Event::Host(update)) = rx.try_recv() else {
            thread::sleep(Duration::from_millis(3));
            continue;
        };
        match update {
            Update::Enrolled(id) => {
                assert_eq!(id, ID);
                assert!(
                    key::resume(dir.path(), ID, server.port()).unwrap().as_str()
                        == server.pairing_key()
                );
                println!("WIRE_ENROLLED");
            }
            Update::Connect {
                peer,
                surface,
                client_instance_id,
            } if server.active(peer) => {
                assert_eq!(surface, "panel");
                server.send(
                    peer,
                    json!({"type":"connected","peer":peer,"instance":client_instance_id}),
                );
            }
            Update::Frame(peer, mut msg, _credit) if server.active(peer) => {
                match msg["type"].as_str() {
                    Some("file.upload" | "file.upload.part") => {
                        if let Some(work) = uploads.prepare(peer, &mut msg).unwrap() {
                            assert!(msg.get("files").is_none() && msg.get("upload_id").is_none());
                            let parsed = work.parse(&AtomicBool::new(false)).unwrap();
                            assert!(parsed.text.contains("待办"));
                            assert!(server.send(
                                peer,
                                json!({"type":"file.uploaded","files":parsed.names,
                            "thread_id":msg["thread_id"]})
                            ));
                        }
                    }
                    Some("fixture.echo") => {
                        assert!(msg.get("__cmspark_surface").is_none());
                        assert!(server.send(
                            peer,
                            json!({"type":"fixture.reply","id":msg["id"],"peer":peer})
                        ));
                    }
                    Some("fixture.rotate") => {
                        server.rotate().unwrap();
                        assert!(!server.active(peer));
                        announce(&server);
                    }
                    Some("client.capabilities") => {
                        assert!(server.send(
                            peer,
                            json!({
                                "type": "error",
                                "id": msg["id"],
                                "request_type": "client.capabilities",
                                "error": "unsupported_request",
                                "data": { "error_code": "unsupported_request" }
                            })
                        ));
                    }
                    Some("fixture.finish") => break,
                    _ => panic!("unrecognized fixture frame"),
                }
            }
            _ => {}
        }
    }
    server.stop();
}

#[test]
fn full_app_queue_and_blocked_writer_preserve_legal_punctuation_and_single_delivery() {
    use tungstenite::Message;
    let dir = isolated();
    let (mut server, mut socket, id, rx) = fixture::paired(dir.path(), true);
    let pending = server
        .shared
        .peers
        .lock()
        .unwrap()
        .get(&id)
        .unwrap()
        .pending
        .clone();
    // Concurrent model traffic occupies every app slot, including when the
    // handshake completes. A large upload must not stop connection liveness.
    while !server.shared.tx.is_full() {
        server
            .shared
            .tx
            .try_send(Event::Host(Update::Disconnect(0)))
            .unwrap();
    }
    let text = ",{[\\\",".repeat(15000);
    let large = "X".repeat(700 * 1024);
    for m in [
        json!({"type":"chat.create","message":text}),
        json!({"type":"file.upload.part","data":large}),
        json!({"type":"system.ping","id":"responsive"}),
    ] {
        socket.send(Message::text(m.to_string())).unwrap();
    }
    assert_eq!(fixture::read(&mut socket)["id"], "responsive");
    // Trigger actual partial writes, not a mock of WebSocket::send.
    let history = "1234".repeat(2 * 1024 * 1024);
    assert!(server.send(id, json!({"type":"history","body":history})));
    assert!(server.send(id, json!({"type":"after"})));
    thread::sleep(Duration::from_millis(2150));
    assert!(server.active(id));
    socket
        .send(Message::text(
            r#"{"type":"system.ping","id":"during-history"}"#,
        ))
        .unwrap();
    socket
        .send(Message::Ping(b"alive".to_vec().into()))
        .unwrap();
    assert_eq!(fixture::read(&mut socket)["body"], history);
    assert_eq!(fixture::read(&mut socket)["type"], "after");
    assert_eq!(
        fixture::read(&mut socket),
        json!({"type":"system.pong","id":"during-history"})
    );
    assert_eq!(
        socket.read().unwrap(),
        Message::Pong(b"alive".to_vec().into())
    );
    for _ in 0..16 {
        assert!(matches!(
            rx.recv_blocking(),
            Ok(Event::Host(Update::Disconnect(0)))
        ));
    }
    for (field, expected) in [("message", text), ("data", large)] {
        let Event::Host(Update::Frame(peer, v, credit)) = rx.recv_blocking().unwrap() else {
            panic!()
        };
        assert_eq!(peer, id);
        assert_eq!(v[field].as_str().unwrap().len(), expected.len());
        assert!(credit.used.load(Ordering::Acquire) >= expected.len());
    }
    let deadline = Instant::now() + Duration::from_secs(1);
    while pending.load(Ordering::Acquire) != 0 {
        assert!(Instant::now() < deadline);
        thread::sleep(Duration::from_millis(1));
    }
    server.stop();
}

fn pairing_socket(port: u16, origin: &str) -> Option<tungstenite::WebSocket<TcpStream>> {
    use tungstenite::client::IntoClientRequest;
    let tcp = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).unwrap();
    tcp.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
    let mut req = format!("ws://127.0.0.1:{port}/")
        .into_client_request()
        .unwrap();
    req.headers_mut().insert("origin", origin.parse().unwrap());
    tungstenite::client(req, tcp).ok().map(|p| p.0)
}

fn stage_pairing(
    port: u16,
    id: &str,
    secret: &str,
) -> (
    tungstenite::WebSocket<TcpStream>,
    tungstenite::Message,
    tungstenite::Message,
) {
    use ring::hmac;
    use tungstenite::Message;
    let mut socket = pairing_socket(port, &format!("chrome-extension://{id}")).unwrap();
    let challenge = fixture::read(&mut socket);
    let nonce = challenge["nonce"].as_str().unwrap();
    let client_nonce = "1234567890abcdef".repeat(2);
    let mac = hmac::Key::new(hmac::HMAC_SHA256, secret.as_bytes());
    let proof = |role: &str| {
        let body = format!("CMspark/ws/v1|{role}|{port}|{id}|{nonce}|{client_nonce}");
        hex::encode(hmac::sign(&mac, body.as_bytes()))
    };
    let frame = json!({"type":"auth.handshake","native_auth":1,"protocol_version":1,
        "client_nonce":client_nonce,"proof":proof("extension")});
    let reply = json!({"type":"auth.confirm","proof":proof("confirm")});
    (
        socket,
        Message::text(frame.to_string()),
        Message::text(reply.to_string()),
    )
}

fn wait_for_enrollment(rx: &async_channel::Receiver<Event>, expected: &str) {
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        if let Ok(Event::Host(Update::Enrolled(bound))) = rx.try_recv() {
            assert_eq!(bound, expected);
            break;
        }
        assert!(Instant::now() < deadline);
        thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn replacing_extension_keeps_old_pairing_until_new_side_panel_confirms() {
    #[cfg(target_os = "macos")]
    if !in_dedicated_process() {
        return;
    }
    let dir = isolated();
    let (tx, rx) = async_channel::bounded(16);
    let old = Server::start(dir.path(), 0, ID, tx.clone()).unwrap();
    let port = old.port();
    let old_code = Zeroizing::new(old.pairing_key().to_owned());
    drop(old);
    let pending = Server::replace_extension(dir.path(), tx.clone()).unwrap();
    assert!(pending.extension_id().is_none());
    assert!(pending.pairing_key() != old_code.as_str());
    drop(pending);
    assert!(key::resume(dir.path(), ID, port).unwrap().as_str() == old_code.as_str());
    let next = Server::replace_extension(dir.path(), tx).unwrap();
    let (mut panel, proof, confirm) = stage_pairing(next.port(), OTHER, next.pairing_key());
    panel.send(proof).unwrap();
    assert_eq!(fixture::read(&mut panel)["type"], "auth.enroll");
    assert!(key::resume(dir.path(), ID, port).is_ok());
    panel.send(confirm).unwrap();
    assert_eq!(fixture::read(&mut panel)["type"], "auth.ok");
    wait_for_enrollment(&rx, OTHER);
    assert!(key::resume(dir.path(), ID, port).is_err());
    assert!(
        key::resume(dir.path(), OTHER, next.port())
            .unwrap()
            .as_str()
            == next.pairing_key()
    );
    assert_eq!(next.extension_id(), Some(OTHER));
}

#[test]
fn confirmed_pairing_can_retry_the_original_code_when_the_final_reply_is_lost() {
    #[cfg(target_os = "macos")]
    if !in_dedicated_process() {
        return;
    }
    let dir = isolated();
    let (tx, rx) = async_channel::bounded(16);
    let server = Server::pair(dir.path(), None, tx.clone()).unwrap();
    let code = Zeroizing::new(server.pairing_key().to_owned());
    let port = server.port();
    let (mut lost, proof, confirm) = stage_pairing(port, ID, &code);
    lost.send(proof).unwrap();
    assert_eq!(fixture::read(&mut lost)["type"], "auth.enroll");
    assert!(key::remembered(dir.path()).unwrap().is_none());
    lost.send(confirm).unwrap();
    // Commit is observed on the desktop channel only. Never consume auth.ok
    // or store anything on the client before losing the socket.
    wait_for_enrollment(&rx, ID);
    drop(lost);
    assert!(!server.expired() && server.expires_in().is_none());
    assert!(key::resume(dir.path(), ID, port).unwrap().as_str() == code.as_str());
    assert!(pairing_socket(port, &format!("chrome-extension://{OTHER}")).is_none());
    let retry = || {
        let (mut socket, proof, _) = stage_pairing(port, ID, &code);
        socket.send(proof).unwrap();
        assert_eq!(fixture::read(&mut socket)["type"], "auth.ok");
    };
    retry();
    drop(server);
    // A lost UI receipt leaves no database hint. The durable pin alone must
    // restore the original port and avoid asking for enrollment a second time.
    let resumed = Server::pair_on(dir.path(), None, tx, &[0, port]).unwrap();
    assert_eq!(resumed.extension_id(), Some(ID));
    assert_eq!(resumed.port(), port);
    retry();
}

#[test]
fn first_pairing_pins_only_after_proof_and_rechecks_concurrent_origins() {
    #[cfg(target_os = "macos")]
    if !in_dedicated_process() {
        return;
    }
    let dir = isolated();
    let (tx, rx) = async_channel::bounded(16);
    let server = Server::pair(dir.path(), None, tx.clone()).unwrap();
    let port = server.port();
    let connect = |origin: &str| pairing_socket(port, origin);
    assert!(connect("https://example.invalid").is_none());
    assert!(connect("chrome-extension://short").is_none());
    let file = dir.path().join("extension-pairing-v1");
    assert!(!file.exists());
    let stage = |id: &str, secret: &str| stage_pairing(port, id, secret);
    let (mut failed, invalid, _) = stage(OTHER, "not the code");
    failed.send(invalid).unwrap();
    assert!(failed.read().is_err());
    assert!(!file.exists() && server.extension_id().is_none());
    let (mut interrupted, proof, _) = stage(OTHER, server.pairing_key());
    interrupted.send(proof).unwrap();
    assert_eq!(fixture::read(&mut interrupted)["type"], "auth.enroll");
    drop(interrupted);
    let (mut first, proof, confirm) = stage(ID, server.pairing_key());
    let (mut second, other, competing) = stage(OTHER, server.pairing_key());
    first.send(proof).unwrap();
    second.send(other).unwrap();
    assert_eq!(fixture::read(&mut first)["type"], "auth.enroll");
    assert_eq!(fixture::read(&mut second)["type"], "auth.enroll");
    assert!(!file.exists() && server.extension_id().is_none());
    first.send(confirm).unwrap();
    assert_eq!(fixture::read(&mut first)["type"], "auth.ok");
    assert_eq!(server.extension_id(), Some(ID));
    wait_for_enrollment(&rx, ID);
    second.send(competing).unwrap();
    assert!(second.read().is_err());
    assert!(connect(&format!("chrome-extension://{OTHER}")).is_none());
    assert!(key::resume(dir.path(), OTHER, port).is_err());
    assert!(key::resume(dir.path(), ID, port).unwrap().as_str() == server.pairing_key());
    drop(first);
    // A failed client-side storage write must be recoverable with the
    // original code, including after a confirmed pin but before a UI event.
    let (mut retry, proof, _) = stage(ID, server.pairing_key());
    retry.send(proof).unwrap();
    assert_eq!(fixture::read(&mut retry)["type"], "auth.ok");
    drop(retry);
    drop(server);
    let resumed = Server::pair_on(dir.path(), Some(OTHER), tx, &[0, port]).unwrap();
    assert_eq!(resumed.extension_id(), Some(ID));
    assert_eq!(resumed.port(), port);
    assert!(key::resume(dir.path(), ID, port).unwrap().as_str() == resumed.pairing_key());
}

#[test]
fn expired_or_cancelled_first_pairing_leaves_no_durable_secret() {
    let dir = isolated();
    let (tx, _rx) = async_channel::bounded(16);
    let mut server =
        Server::open(dir.path(), &[0], Access::First(Duration::ZERO), tx.clone()).unwrap();
    assert!(server.expired());
    assert!(server.rotate().is_err());
    drop(server);
    assert!(key::remembered(dir.path()).unwrap().is_none());
    let first = Server::pair(dir.path(), None, tx.clone()).unwrap();
    let previous = first.key.clone();
    drop(first);
    let next = Server::pair(dir.path(), None, tx).unwrap();
    assert!(previous.as_str() != next.pairing_key());
    assert!(key::remembered(dir.path()).unwrap().is_none());
}

#[test]
fn automatic_port_fallback_preserves_origin_constraints() {
    let dir = isolated();
    let (tx, _rx) = async_channel::bounded(2);
    let blocked = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let port = blocked.local_addr().unwrap().port();
    let s = Server::pair_on(dir.path(), Some(ID), tx, &[port, 0]).unwrap();
    assert_ne!(s.port(), port);
    assert_eq!(s.extension_id(), Some(ID));
    assert!(key::resume(dir.path(), ID, s.port()).is_ok());
    assert!(key::resume(dir.path(), ID, port).is_err());
}

#[test]
fn fresh_pairing_uses_the_second_backup_only_when_both_earlier_ports_are_busy() {
    assert_eq!(PAIRING_PORTS, &[23401, 23402, 23403]);
    let dir = isolated();
    let (tx, _rx) = async_channel::bounded(2);
    let first = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let second = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let a = first.local_addr().unwrap().port();
    let b = second.local_addr().unwrap().port();
    assert!(Server::pair_on(dir.path(), None, tx.clone(), &[a, b]).is_err());
    let pending = Server::pair_on(dir.path(), None, tx.clone(), &[a, b, 0]).unwrap();
    let port = pending.port();
    assert!(![a, b].contains(&port));
    assert!(pending.pairing_key().ends_with(&format!(".{port}")));
    assert!(pending.extension_id().is_none());
    assert!(Server::pair_on(dir.path(), None, tx, &[a, b, port]).is_err());
    assert!(key::remembered(dir.path()).unwrap().is_none());
}

#[test]
fn occupied_remembered_port_cannot_silently_change_the_pairing() {
    #[cfg(target_os = "macos")]
    if !in_dedicated_process() {
        return;
    }
    let dir = isolated();
    let (tx, _rx) = async_channel::bounded(2);
    let blocked = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let port = blocked.local_addr().unwrap().port();
    let original = key::load(dir.path(), ID, port).unwrap();
    for ports in [[port, 0, 0], [0, port, 0], [0, 0, port]] {
        assert!(Server::pair_on(dir.path(), None, tx.clone(), &ports).is_err());
        assert!(key::resume(dir.path(), ID, port).unwrap() == original);
    }
    let pending = Server::replace_on(dir.path(), tx.clone(), &[port, 0]).unwrap();
    assert_ne!(pending.port(), port);
    assert!(pending.extension_id().is_none());
    assert!(
        pending
            .pairing_key()
            .ends_with(&format!(".{}", pending.port()))
    );
    drop(pending);
    assert!(key::resume(dir.path(), ID, port).unwrap() == original);
    drop(blocked);
    let preferred = Server::replace_on(dir.path(), tx.clone(), &[0, port]).unwrap();
    assert_eq!(preferred.port(), port);
    drop(preferred);
    let service = Server::pair_on(dir.path(), None, tx, &[0, 0, port]).unwrap();
    assert_eq!(service.extension_id(), Some(ID));
    assert!(service.pairing_key() == original.as_str());
}

#[test]
fn moving_a_bound_port_is_reversible_until_the_same_panel_confirms() {
    let dir = isolated();
    let (tx, rx) = async_channel::bounded(16);
    let busy = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let original = busy.local_addr().unwrap().port();
    let old = key::load(dir.path(), ID, original).unwrap();
    assert!(Server::selected_port(dir.path(), original, ID, tx.clone()).is_err());
    let attempt = Server::selected_port(dir.path(), 0, ID, tx.clone()).unwrap();
    assert!(attempt.moving_port());
    assert!(pairing_socket(attempt.port(), &format!("chrome-extension://{OTHER}")).is_none());
    drop(attempt);
    assert!(key::resume(dir.path(), ID, original).unwrap() == old);
    let next = Server::selected_port(dir.path(), 0, ID, tx).unwrap();
    let (mut panel, proof, confirm) = stage_pairing(next.port(), ID, next.pairing_key());
    panel.send(proof).unwrap();
    assert_eq!(fixture::read(&mut panel)["type"], "auth.enroll");
    assert!(key::resume(dir.path(), ID, original).unwrap() == old);
    panel.send(confirm).unwrap();
    assert_eq!(fixture::read(&mut panel)["type"], "auth.ok");
    wait_for_enrollment(&rx, ID);
    assert!(!next.moving_port());
    assert!(key::resume(dir.path(), ID, original).is_err());
    assert!(key::resume(dir.path(), ID, next.port()).unwrap().as_str() == next.pairing_key());
}

#[test]
fn explicit_first_port_without_id_cannot_overwrite_a_binding() {
    let dir = isolated();
    let (tx, _rx) = async_channel::bounded(3);
    let pending = Server::first_on_port(dir.path(), 0, None, tx.clone()).unwrap();
    assert!(pending.extension_id().is_none());
    assert!(
        pending
            .pairing_key()
            .ends_with(&format!(".{}", pending.port()))
    );
    drop(pending);
    assert!(Server::first_on_port(dir.path(), 0, Some(ID), tx.clone()).is_err());
    let saved = key::load(dir.path(), ID, PORT).unwrap();
    assert!(Server::first_on_port(dir.path(), 0, None, tx).is_err());
    assert!(key::resume(dir.path(), ID, PORT).unwrap() == saved);
}
