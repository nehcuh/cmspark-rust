use super::*;
use crate::host::wire::key;

#[test]
fn interrupted_input_continues_the_same_line() {
    struct Signal(usize);
    impl Read for Signal {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            self.0 += 1;
            match self.0 {
                1 => b"{\"id\":".as_slice().read(buf),
                2 => Err(io::ErrorKind::Interrupted.into()),
                3 => b"5}\n".as_slice().read(buf),
                _ => Ok(0),
            }
        }
    }
    let mut stream = io::BufReader::new(Signal(0));
    assert_eq!(read_line(&mut stream).unwrap(), Some(Ok(json!({"id":5}))));
    assert_eq!(read_line(&mut stream).unwrap(), None);
}

#[test]
fn repeated_ids_rejected_without_eviction_at_the_session_limit() {
    let f = Fixture::start();
    let session = f.initialize("2025-11-25", "2025-11-25");
    let args = json!({"name":"cmspark__list_tabs"});
    f.send(request(1, "tools/call", args.clone()));
    assert_eq!(f.receive(1)["error"]["code"], -32600);
    let max = protocol::MAX_IDS as u64;
    for id in 2..=max {
        f.send(request(id, "ping", json!({})));
    }
    for id in 2..=max {
        assert_eq!(f.receive(id)["result"], json!({}));
    }
    for id in [max + 1, 2] {
        f.send(request(id, "tools/call", args.clone()));
        assert_eq!(f.receive(id)["error"]["code"], -32002);
    }
    assert!(f.events.is_empty());
    f.finish(session);
}

#[test]
fn unknown_tools_metadata_and_extra_arguments_cannot_change_identity() {
    let f = Fixture::start();
    let session = f.initialize("2025-11-25", "2025-11-25");
    for (id, args) in [
        (2, json!({"name":"cmspark__shell_exec","arguments":{}})),
        (
            3,
            json!({"name":"cmspark__click","arguments":{"text":"Click","tabId":2,"approved":true}}),
        ),
        (4, json!({"name":"cmspark__list_tabs","grant_hash":"fake"})),
        (5, json!({"name":"cmspark__list_tabs","_meta":"fake"})),
        (
            6,
            json!({"name":"cmspark__get_page_text","arguments":{"tabId":0}}),
        ),
    ] {
        f.send(request(id, "tools/call", args));
        assert_eq!(f.receive(id)["error"]["code"], -32602);
    }
    for (id, method) in [(7, "close"), (8, "status"), (9, "shutdown")] {
        f.send(request(id, method, json!({})));
        assert_eq!(f.receive(id)["error"]["code"], -32601);
    }
    assert!(f.events.is_empty());
    f.finish(session);
}

#[test]
fn application_keys_are_independent_rotate_and_disappear_on_stop() {
    let temp = private_test_dir();
    let dir = temp.path();
    let pairing = Zeroizing::new(format!(
        "{}cmspark-rust-v1.{}",
        "a".repeat(32),
        "5a".repeat(32)
    ));
    key::save_named(
        dir,
        "extension-pairing-v1",
        Zeroizing::new(pairing.as_bytes().to_vec()),
        false,
    )
    .unwrap();
    let (tx, _rx) = async_channel::bounded(1);
    let load = || key::read_named(dir, "native-outbound-v1").unwrap();
    let mut previous = Zeroizing::new(Vec::new());
    for _ in 0..2 {
        assert!(load().is_none());
        let service = Server::start(dir, tx.clone()).unwrap();
        let record = load().unwrap();
        assert_eq!(record.len(), 34);
        assert!(record[2..] != previous[..]);
        assert!(hex::encode(&record[2..]) != "5a".repeat(32));
        previous = record;
        previous.drain(..2);
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            let meta = dir.join("native-outbound-v1").symlink_metadata().unwrap();
            assert!(meta.is_file());
            assert_eq!(meta.mode() & 0o7777, 0o600);
            assert_eq!(meta.nlink(), 1);
        }
        drop(service);
        assert!(load().is_none());
        assert!(key::remembered(dir).unwrap().is_some());
        assert!(
            key::read_named(dir, "extension-pairing-v1")
                .unwrap()
                .unwrap()
                .as_slice()
                == pairing.as_bytes()
        );
    }
}

#[cfg(unix)]
#[test]
fn insecure_endpoint_files_are_neither_used_nor_overwritten() {
    use std::{
        fs,
        os::unix::fs::{PermissionsExt, symlink},
    };
    let temp = private_test_dir();
    let dir = temp.path();
    let path = dir.join("native-outbound-v1");
    let other = dir.join("untouched");
    let (tx, rx) = async_channel::bounded(1);
    let denied = || {
        assert!(Server::start(dir, tx.clone()).is_err());
        assert!(client(dir).simple("status").is_err());
        assert!(rx.is_empty());
    };
    fs::write(&path, [1; 34]).unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
    denied();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
    fs::hard_link(&path, &other).unwrap();
    denied();
    fs::remove_file(&path).unwrap();
    symlink(&other, &path).unwrap();
    denied();
    assert!(path.is_symlink());
    assert!(fs::read(other).unwrap() == [1; 34]);
}

fn call(client: &Client) -> Result<Value> {
    client.request(
        "tools/call",
        json!({"name":"cmspark__list_tabs","arguments":{}}),
        &AtomicBool::new(false),
    )
}

#[test]
fn queue_refusal_is_distinct_from_a_lost_receipt() {
    let dir = private_test_dir();
    let (tx, rx) = async_channel::bounded(1);
    let _service = Server::start(dir.path(), tx).unwrap();
    let first = client(dir.path());
    let pending = thread::spawn(move || call(&first));
    let until = Instant::now() + Duration::from_secs(6);
    while rx.is_empty() {
        assert!(Instant::now() < until);
        thread::sleep(Duration::from_millis(5));
    }
    let next = client(dir.path());
    assert_eq!(call(&next).unwrap_err(), ipc::BUSY);
    drop(queued(&rx));
    assert_eq!(pending.join().unwrap().unwrap_err(), UNKNOWN);
    assert!(rx.is_empty());
    rx.close();
    assert_eq!(call(&next).unwrap_err(), OFFLINE);
}

#[test]
fn separate_clients_have_independent_sessions_and_close_only_their_own() {
    let dir = private_test_dir();
    let (tx, rx) = async_channel::bounded(4);
    let _service = Server::start(dir.path(), tx).unwrap();
    let first = client(dir.path());
    let owner = first.session;
    let pending = thread::spawn(move || call(&first));
    let request = queued(&rx);
    assert_eq!(request.session, owner);
    for same_grant in [true, false] {
        let mut peer = client(dir.path());
        if !same_grant {
            Arc::get_mut(&mut peer).unwrap().grant =
                Zeroizing::new(format!("cmg_{}", "f0".repeat(32)));
        }
        let session = peer.session;
        let close = thread::spawn(move || peer.simple("close"));
        let message = queued(&rx);
        assert_eq!(message.method, "close");
        assert_eq!(message.session, session);
        assert_ne!(message.session, request.session);
        assert_eq!(message.grant_hash == request.grant_hash, same_grant);
        message.reply.send(Ok(json!({}))).unwrap();
        close.join().unwrap().unwrap();
        assert!(!request.cancel.load(Ordering::Acquire));
    }
    request.reply.send(Ok(json!({"ok":true}))).unwrap();
    assert!(pending.join().unwrap().is_ok());
    assert!(rx.is_empty());
}

#[test]
fn expired_response_deadline_marks_the_queued_request_cancelled() {
    let dir = private_test_dir();
    let (tx, rx) = async_channel::bounded(1);
    let _service = Server::start(dir.path(), tx).unwrap();
    let peer = client(dir.path());
    let timed = thread::spawn(move || peer.simple("close"));
    let request = queued(&rx);
    assert_eq!(timed.join().unwrap().unwrap_err(), OFFLINE);
    let until = Instant::now() + Duration::from_secs(3);
    while !request.cancel.load(Ordering::Acquire) {
        assert!(Instant::now() < until);
        thread::sleep(Duration::from_millis(10));
    }
    assert!(rx.is_empty());
}

fn share(f: &Fixture) -> Uuid {
    let session = f.initialize("2025-11-25", "2025-11-25");
    f.send(request(
        2,
        "tools/call",
        json!({"name":"cmspark__list_tabs"}),
    ));
    let call = queued(&f.events);
    assert_eq!(call.method, "tools/call");
    call.reply
        .send(Ok(json!({"isError":false,"content":[]})))
        .unwrap();
    assert_eq!(f.receive(2)["result"]["isError"], false);
    session
}

#[test]
fn no_heartbeat_without_a_successful_page_selection() {
    let f = Fixture::start();
    let session = f.initialize("2025-11-25", "2025-11-25");
    f.send(request(
        2,
        "tools/call",
        json!({"name":"cmspark__list_tabs"}),
    ));
    queued(&f.events)
        .reply
        .send(Err("USER_DENIED".into()))
        .unwrap();
    assert_eq!(f.receive(2)["result"]["isError"], true);
    thread::sleep(Duration::from_millis(2350));
    assert!(f.events.is_empty());
    f.finish(session);
}

#[test]
fn authenticated_idle_heartbeat_pauses_during_calls_and_stops_after_release() {
    let f = Fixture::start();
    let session = share(&f);
    let active = queued(&f.events);
    assert_eq!(active.method, "status");
    assert_eq!(active.session, session);
    assert_eq!(active.params, json!({}));
    active.reply.send(Ok(json!({"task_active":true}))).unwrap();
    f.send(request(
        3,
        "tools/call",
        json!({"name":"cmspark__wait_for","arguments":{"tabId":1}}),
    ));
    let call = queued(&f.events);
    assert_eq!(call.method, "tools/call");
    thread::sleep(Duration::from_millis(2350));
    assert!(f.events.is_empty());
    call.reply
        .send(Ok(json!({"isError":false,"content":[]})))
        .unwrap();
    assert_eq!(f.receive(3)["result"]["isError"], false);
    let ended = queued(&f.events);
    assert_eq!(ended.method, "status");
    assert_eq!(ended.session, session);
    ended.reply.send(Ok(json!({"task_active":false}))).unwrap();
    thread::sleep(Duration::from_millis(2350));
    assert!(f.events.is_empty());
    assert!(f.output.try_recv().is_err());
    f.finish(session);
}

#[test]
fn unresponsive_presence_does_not_block_ping_or_close() {
    let f = Fixture::start();
    let session = share(&f);
    let heartbeat = queued(&f.events);
    assert_eq!(heartbeat.method, "status");
    f.send(request(3, "ping", json!({})));
    assert_eq!(f.receive(3)["result"], json!({}));
    f.finish(session);
    let until = Instant::now() + Duration::from_secs(3);
    while !heartbeat.cancel.load(Ordering::Acquire) {
        assert!(Instant::now() < until);
        thread::sleep(Duration::from_millis(10));
    }
}
