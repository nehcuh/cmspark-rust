use super::*;
mod negative;
use crate::store::private_test_dir;
use ring::digest::{SHA256, digest};
use std::{
    io::{Read, Write},
    net::{Ipv4Addr, TcpListener},
    time::Instant,
};

fn client(dir: &std::path::Path) -> Arc<Client> {
    Arc::new(Client {
        dir: dir.to_owned(),
        grant: Zeroizing::new(format!("cmg_{}", "a3".repeat(32))),
        session: Uuid::new_v4(),
    })
}
fn queued(rx: &async_channel::Receiver<Event>) -> Box<Request> {
    let until = Instant::now() + Duration::from_secs(6);
    loop {
        if let Ok(Event::Outbound(req)) = rx.try_recv() {
            return req;
        }
        assert!(Instant::now() < until, "missing GPUI request");
        thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn lines_are_bounded_and_incomplete_actions_are_never_executed() {
    let mut input = &b"{\"id\":1}\r\nnope\n{\"id\":2}"[..];
    assert_eq!(
        read_line(&mut input).unwrap().unwrap().unwrap(),
        json!({"id":1})
    );
    assert!(read_line(&mut input).unwrap().unwrap().is_err());
    assert!(read_line(&mut input).unwrap().is_none());
    assert!(read_line(&mut vec![b' '; MAX_LINE + 1].as_slice()).is_err());
    for bad in [
        "".into(),
        format!("cmg_{}", "F".repeat(64)),
        format!("cmg_{}", "a".repeat(63)),
        format!("cmspark-rust-v1.{}", "a".repeat(64)),
    ] {
        assert!(!valid_grant(&bad));
    }
    assert!(valid_grant(&format!("cmg_{}", "01".repeat(32))));
    for args in [
        json!(null),
        json!({}),
        json!({"name":"click","arguments":{}}),
        json!({"name":"cmspark__click","arguments":{},"thread_id":"real"}),
        json!({"name":"cmspark__click","arguments":[]}),
    ] {
        assert!(!protocol::valid_params("tools/call", &args));
    }
}

#[test]
fn stale_endpoint_cannot_collect_credentials_or_a_browser_request() {
    let dir = private_test_dir();
    let client = client(dir.path());
    let mock = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let mut record = mock.local_addr().unwrap().port().to_be_bytes().to_vec();
    record.extend_from_slice(&[22; 32]);
    crate::host::wire::key::save_named(
        dir.path(),
        "native-outbound-v1",
        Zeroizing::new(record),
        false,
    )
    .unwrap();
    let worker = thread::spawn(move || {
        let (mut incoming, _) = mock.accept().unwrap();
        incoming
            .set_read_timeout(Some(Duration::from_secs(3)))
            .unwrap();
        let mut nonce = [0u8; 32];
        incoming.read_exact(&mut nonce).unwrap();
        incoming.write_all(&[0u8; 64]).unwrap();
        let mut extra = vec![];
        let _ = incoming.read_to_end(&mut extra);
        assert!(extra.is_empty());
    });
    assert!(client.simple("status").is_err());
    worker.join().unwrap();
}

#[test]
fn instance_shutdown_and_bad_commands_fail_closed_without_replaying() {
    let dir = private_test_dir();
    let client = client(dir.path());
    let (tx, rx) = async_channel::bounded(4);
    let first = Server::start(dir.path(), tx.clone()).unwrap();
    assert!(client.simple("stop").is_err());
    assert!(rx.is_empty());
    let invoke = client.clone();
    let first_call = thread::spawn(move || invoke.simple("status"));
    let status = queued(&rx);
    assert_eq!(
        status.grant_hash,
        hex::encode(digest(&SHA256, client.grant.as_bytes()))
    );
    assert_eq!(status.session, client.session);
    assert!(Uuid::parse_str(&status.id).is_ok());
    assert_eq!(status.method, "status");
    assert_eq!(status.params, json!({}));
    status.reply.send(Err("REVOKED".into())).unwrap();
    assert_eq!(first_call.join().unwrap().unwrap_err(), "REVOKED");
    let second = Server::start(dir.path(), tx).unwrap();
    drop(first);
    let invoke = client.clone();
    let second_call = thread::spawn(move || {
        invoke.request(
            "tools/call",
            json!({"name":"cmspark__click","arguments":{"tabId":1,"text":"Click"}}),
            &AtomicBool::new(false),
        )
    });
    let pending = queued(&rx);
    drop(second);
    assert!(pending.cancel.load(Ordering::Acquire));
    assert_eq!(second_call.join().unwrap().unwrap_err(), UNKNOWN);
    assert!(rx.is_empty());
    assert!(client.simple("status").is_err());
    assert!(!dir.path().join("native-outbound-v1").exists());
}

fn request(id: u64, method: &str, params: Value) -> Value {
    json!({"jsonrpc":"2.0","id":id,"method":method,"params":params})
}
struct Fixture {
    input: SyncSender<Input>,
    output: mpsc::Receiver<Value>,
    events: async_channel::Receiver<Event>,
    worker: thread::JoinHandle<()>,
    _server: Server,
    _directory: tempfile::TempDir,
}
impl Fixture {
    fn start() -> Self {
        let dir = private_test_dir();
        let client = client(dir.path());
        let (tx, events) = async_channel::bounded(16);
        let server = Server::start(dir.path(), tx).unwrap();
        let (input, rx) = mpsc::sync_channel(8);
        let send = input.clone();
        let (emit, output) = mpsc::channel();
        let worker = thread::spawn(move || {
            let mut rpc = protocol::Rpc::default();
            rpc.process(&client, send, rx, |v| {
                emit.send(v.clone()).unwrap();
                Ok(())
            })
            .unwrap();
            rpc.shutdown(&client);
        });
        Self {
            input,
            output,
            events,
            worker,
            _server: server,
            _directory: dir,
        }
    }
    fn send(&self, frame: Value) {
        self.input.send(Input::Frame(Ok(frame))).unwrap()
    }
    fn receive(&self, id: u64) -> Value {
        let value = self.output.recv_timeout(Duration::from_secs(6)).unwrap();
        assert_eq!(value["id"], id);
        value
    }
    fn initialize(&self, version: &str, expected: &str) -> Uuid {
        self.send(request(
            1,
            "initialize",
            json!({"protocolVersion":version,"clientInfo":{"name":"untrusted"},"capabilities":{}}),
        ));
        let status = queued(&self.events);
        assert_eq!(status.method, "status");
        assert_eq!(status.params, json!({}));
        status.reply.send(Ok(json!({"connected":false}))).unwrap();
        let ack = self.receive(1);
        assert_eq!(ack["result"]["protocolVersion"], expected);
        assert_eq!(
            ack["result"]["capabilities"],
            json!({"tools":{"listChanged":false}})
        );
        self.send(json!({"jsonrpc":"2.0","method":"notifications/initialized"}));
        status.session
    }
    fn finish(self, id: Uuid) {
        self.input.send(Input::End).unwrap();
        let close = queued(&self.events);
        assert_eq!(close.method, "close");
        assert_eq!(close.session, id);
        close.reply.send(Ok(json!({}))).unwrap();
        self.worker.join().unwrap();
    }
}

#[test]
fn negotiation_uses_only_authenticated_status_and_fetches_the_current_catalog() {
    for (offered, expected) in [
        ("2025-11-25", "2025-11-25"),
        ("2025-06-18", "2025-06-18"),
        ("2025-03-26", "2025-03-26"),
        ("2024-11-05", "2024-11-05"),
        ("2030-01-01", "2025-11-25"),
    ] {
        let f = Fixture::start();
        f.send(request(0, "tools/list", json!({})));
        assert_eq!(f.receive(0)["error"]["code"], -32002);
        assert!(f.events.is_empty());
        let session = f.initialize(offered, expected);
        for id in [2, 3] {
            f.send(request(
                id,
                "tools/list",
                json!({"_meta":{"progressToken":"drop-me"}}),
            ));
            let req = queued(&f.events);
            assert_eq!(req.method, "tools/list");
            assert_eq!(req.session, session);
            assert_eq!(req.params, json!({}));
            let tools = if id == 2 {
                json!({"tools":[{"name":"cmspark__list_tabs"}]})
            } else {
                json!({"tools":[]})
            };
            req.reply.send(Ok(tools.clone())).unwrap();
            assert_eq!(f.receive(id)["result"], tools)
        }
        f.finish(session)
    }
}

#[test]
fn denied_initializer_never_advertises_the_old_default_profile() {
    let f = Fixture::start();
    f.send(request(
        1,
        "initialize",
        json!({"protocolVersion":"2025-11-25"}),
    ));
    let status = queued(&f.events);
    status.reply.send(Err("REVOKED".into())).unwrap();
    let denied = f.receive(1);
    assert_eq!(denied["error"]["message"], "REVOKED");
    assert!(denied.get("result").is_none());
    f.send(json!({"jsonrpc":"2.0","method":"notifications/initialized"}));
    f.send(request(2, "tools/list", json!({})));
    assert_eq!(f.receive(2)["error"]["code"], -32002);
    assert!(f.events.is_empty());
    f.input.send(Input::End).unwrap();
    f.worker.join().unwrap();
}

#[test]
fn cancellation_reaches_the_desktop_and_neither_repeats_nor_returns_the_call() {
    let f = Fixture::start();
    let session = f.initialize("2025-11-25", "2025-11-25");
    let params = json!({"name":"cmspark__get_page_text","arguments":{"tabId":5}});
    f.send(request(2, "tools/call", params.clone()));
    let call = queued(&f.events);
    assert_eq!(call.session, session);
    assert_eq!(call.params, params);
    f.send(request(3, "ping", json!({})));
    assert_eq!(f.receive(3)["result"], json!({}));
    f.send(request(2, "tools/call", params.clone()));
    assert_eq!(f.receive(2)["error"]["code"], -32600);
    f.send(request(4, "tools/call", params));
    assert_eq!(f.receive(4)["error"]["code"], -32003);
    f.send(json!({"jsonrpc":"2.0","method":"notifications/cancelled","params":{"requestId":2}}));
    let until = Instant::now() + Duration::from_secs(3);
    while !call.cancel.load(Ordering::Acquire) {
        assert!(Instant::now() < until);
        thread::sleep(Duration::from_millis(10));
    }
    let _ = call.reply.try_send(Ok(json!({"secret":"late result"})));
    f.send(request(5, "ping", json!({})));
    assert_eq!(f.receive(5)["result"], json!({}));
    f.finish(session);
}

#[test]
fn tool_receipts_keep_their_original_id_and_no_client_selected_identity() {
    let f = Fixture::start();
    let session = f.initialize("2025-11-25", "2025-11-25");
    f.send(request(
        2,
        "tools/call",
        json!({"name":"cmspark__list_tabs","session":"x"}),
    ));
    assert_eq!(f.receive(2)["error"]["code"], -32602);
    f.send(request(
        3,
        "tools/call",
        json!({"name":"cmspark__list_tabs","_meta":{"session":"x"}}),
    ));
    let call = queued(&f.events);
    assert_eq!(
        call.params,
        json!({"name":"cmspark__list_tabs","arguments":{}})
    );
    assert_eq!(call.session, session);
    call.reply
        .send(Ok(json!({"content":[{"type":"text","text":"ok"}]})))
        .unwrap();
    assert_eq!(f.receive(3)["result"]["content"][0]["text"], "ok");
    f.send(request(
        4,
        "tools/call",
        json!({"name":"cmspark__list_tabs"}),
    ));
    queued(&f.events).reply.send(Err("DENIED".into())).unwrap();
    let answer = f.receive(4);
    assert_eq!(answer["result"]["isError"], true);
    assert_eq!(answer["result"]["content"][0]["text"], "DENIED");
    f.finish(session)
}

#[test]
fn large_reply_is_complete_or_unknown_never_partial_or_replayed() {
    let f = Fixture::start();
    let session = f.initialize("2025-11-25", "2025-11-25");
    for (id, n) in [(2, 450_000usize), (3, 715_000)] {
        let params = json!({"name":"cmspark__get_page_text","arguments":{"tabId":7}});
        f.send(request(id, "tools/call", params));
        let call = queued(&f.events);
        let text = "页".repeat(n);
        thread::sleep(Duration::from_millis(110));
        call.reply
            .send(Ok(json!({"content":[{"type":"text","text":text}]})))
            .unwrap();
        let result = f.receive(id);
        let answer = &result["result"]["content"][0]["text"];
        if id == 2 {
            assert!(answer.as_str() == Some(&text))
        } else {
            assert_eq!(answer, UNKNOWN);
            assert_eq!(result["result"]["isError"], true);
        }
        assert!(f.events.is_empty());
    }
    f.finish(session)
}

#[test]
fn shutting_stdio_cancels_pending_approval_and_leaves_no_client_result() {
    let f = Fixture::start();
    let session = f.initialize("2025-11-25", "2025-11-25");
    f.send(request(
        2,
        "tools/call",
        json!({"name":"cmspark__list_tabs"}),
    ));
    let pending = queued(&f.events);
    f.finish(session);
    let until = Instant::now() + Duration::from_secs(3);
    while !pending.cancel.load(Ordering::Acquire) {
        assert!(Instant::now() < until);
        thread::sleep(Duration::from_millis(10));
    }
}
