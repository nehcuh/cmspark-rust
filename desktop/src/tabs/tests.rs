use super::*;
use ring::hmac;
use serde_json::{Value, json};
use std::net::TcpStream;
use tungstenite::{
    Message, WebSocket,
    client::{IntoClientRequest, client},
};

const ID: &str = "abcdefghijklmnopabcdefghijklmnop";
type Socket = WebSocket<TcpStream>;

fn packet(ws: &mut Socket) -> Value {
    serde_json::from_str(ws.read().unwrap().to_text().unwrap()).unwrap()
}
fn send(ws: &mut Socket, v: Value) {
    ws.send(Message::text(v.to_string())).unwrap();
}
fn next(events: &Receiver<Update>) -> Update {
    let start = Instant::now();
    loop {
        if let Ok(event) = events.try_recv() {
            return event;
        }
        assert!(start.elapsed() < Duration::from_secs(3));
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn request(port: u16, origin: &str, path: &str) -> Option<Socket> {
    let raw = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).unwrap();
    upgrade(raw, port, origin, path)
}
fn upgrade(raw: TcpStream, port: u16, origin: &str, path: &str) -> Option<Socket> {
    raw.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
    let mut request = format!("ws://127.0.0.1:{port}/{path}")
        .into_client_request()
        .unwrap();
    request
        .headers_mut()
        .insert("origin", origin.parse().unwrap());
    client(request, raw).ok().map(|(s, _)| s)
}
fn credentials(state: &State) -> (u16, String) {
    let (port, key) = state
        .code()
        .unwrap()
        .strip_prefix("CM1-")
        .unwrap()
        .split_once('-')
        .unwrap();
    (port.parse().unwrap(), key.into())
}
fn authenticated() -> (State, Uuid, Receiver<Update>, Socket) {
    let mut s = State::default();
    let (owner, updates) = s.start(None).unwrap();
    let (port, key) = credentials(&s);
    let mut socket = request(port, &format!("chrome-extension://{ID}"), "cmspark/tab/v1").unwrap();
    let hello = packet(&mut socket);
    let server = hello["nonce"].as_str().unwrap();
    let nonce = "1234567890abcdef1234567890abcdef";
    let mac = hmac::Key::new(hmac::HMAC_SHA256, key.as_bytes());
    let proof = |role: &str| {
        hex::encode(hmac::sign(
            &mac,
            format!("CMspark/tab/v1|{role}|{port}|{ID}|{server}|{nonce}").as_bytes(),
        ))
    };
    send(
        &mut socket,
        json!({"op":"auth","nonce":nonce,"proof":proof("extension")}),
    );
    assert_eq!(
        packet(&mut socket),
        json!({"op":"ready","proof":proof("desktop")})
    );
    s.apply(owner, next(&updates));
    assert!(s.code().is_none() && s.page.is_none());
    assert!(TcpStream::connect((Ipv4Addr::LOCALHOST, port)).is_err());
    (s, owner, updates, socket)
}

fn share() -> Value {
    json!({"op":"share","page":{
        "origin":"https://example.org","title":"示例","text":"仅在内存中","truncated":false,"links":["下一页"]
    }})
}

#[test]
fn accepted_connection_waits_for_the_first_http_bytes() {
    let mut s = State::default();
    let (_, _updates) = s.start(Some(ID)).unwrap();
    let (port, _) = credentials(&s);
    let raw = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).unwrap();
    // Simulate a peer that has connected but hasn't been scheduled for the
    // HTTP upgrade yet. Longer than an accept poll, within the read timeout.
    std::thread::sleep(Duration::from_millis(120));
    let mut socket = upgrade(
        raw,
        port,
        &format!("chrome-extension://{ID}"),
        "cmspark/tab/v1",
    )
    .expect("connected peer must have time to send the HTTP upgrade");
    assert_eq!(packet(&mut socket)["op"], "challenge");
}

#[test]
fn both_peers_confirm_exactly_one_index() {
    let (mut s, owner, updates, mut socket) = authenticated();
    send(&mut socket, share());
    s.apply(owner, next(&updates));
    assert_eq!(s.page.as_ref().unwrap().text, "仅在内存中");
    s.request(Uuid::new_v4(), 0);
    s.request(owner, 1);
    assert!(!s.requested);
    s.request(owner, 0);
    s.request(owner, 0);
    assert_eq!(packet(&mut socket), json!({"op":"propose","index":0}));
    send(&mut socket, json!({"op":"accept","index":0}));
    assert_eq!(packet(&mut socket), json!({"op":"release","index":0}));
    send(&mut socket, json!({"op":"issued","index":0}));
    s.apply(owner, next(&updates));
    assert!(s.notice.contains("导航请求") && s.page.is_none() && s.owner().is_none());
}

#[test]
fn pin_origin_and_reject_unauthenticated_or_wrong_path() {
    for (origin, path) in [
        ("https://example.org", "cmspark/tab/v1"),
        (
            "chrome-extension://pppppppppppppppppppppppppppppppp",
            "cmspark/tab/v1",
        ),
        (
            "chrome-extension://abcdefghijklmnopabcdefghijklmnop",
            "cmspark/tab/v1?extra=true",
        ),
    ] {
        let mut s = State::default();
        let (_, updates) = s.start(Some(ID)).unwrap();
        assert!(request(credentials(&s).0, origin, path).is_none());
        assert!(matches!(next(&updates), Update::End(_)));
    }
    for origin in ["https://example.org", "chrome-extension://invalid", "null"] {
        let mut s = State::default();
        let (_, updates) = s.start(None).unwrap();
        assert!(request(credentials(&s).0, origin, "cmspark/tab/v1").is_none());
        assert!(matches!(next(&updates), Update::End(_)));
    }
    for frame in [
        share(),
        json!({"op":"auth","nonce":"1".repeat(32),"proof":"2".repeat(64)}),
    ] {
        let mut s = State::default();
        let (_, updates) = s.start(None).unwrap();
        let mut ws = request(
            credentials(&s).0,
            &format!("chrome-extension://{ID}"),
            "cmspark/tab/v1",
        )
        .unwrap();
        assert_eq!(packet(&mut ws)["op"], "challenge");
        send(&mut ws, frame);
        assert!(matches!(next(&updates), Update::End(_)));
    }
}

#[test]
fn read_only_and_control_injection_fail_closed() {
    let (mut s, owner, updates, mut ws) = authenticated();
    let mut page = share();
    page["page"]["links"] = json!([]);
    send(&mut ws, page);
    s.apply(owner, next(&updates));
    s.request(owner, 0);
    assert!(!s.requested);
    send(&mut ws, json!({"op":"accept","index":0}));
    s.apply(owner, next(&updates));
    assert!(s.owner().is_none() && s.page.is_none());
    for frame in [
        share(),
        json!({"op":"issued","index":0}),
        json!({"op":"accept","index":1}),
        json!({"op":"accept","index":0,"href":"https://example.org/"}),
        json!({"op":"execute","code":"anything"}),
    ] {
        let (mut s, owner, updates, mut ws) = authenticated();
        send(&mut ws, share());
        s.apply(owner, next(&updates));
        s.request(owner, 0);
        assert_eq!(packet(&mut ws)["op"], "propose");
        send(&mut ws, frame);
        s.apply(owner, next(&updates));
        assert!(s.owner().is_none() && s.page.is_none() && !s.notice.contains("导航请求"));
    }
}

#[test]
fn exact_wire_limit_includes_json_escaping() {
    let (mut s, owner, updates, mut ws) = authenticated();
    let mut payload = share();
    payload["page"]["text"] = json!("");
    let remaining = 32 * 1024 - payload.to_string().len();
    let text = "\"".repeat(remaining / 2) + &"a".repeat(remaining % 2);
    payload["page"]["text"] = json!(text);
    assert_eq!(payload.to_string().len(), 32 * 1024);
    send(&mut ws, payload);
    s.apply(owner, next(&updates));
    assert_eq!(s.page.unwrap().text, text);
}

#[test]
fn oversize_report_and_overlong_wire_message_cannot_publish_content() {
    let mut large = share();
    large["page"]["text"] = json!("中".repeat(11_000));
    assert!(large.to_string().len() > 32 * 1024);
    for message in [json!({"op":"too_large"}), large] {
        let (mut s, owner, updates, mut ws) = authenticated();
        send(&mut ws, message);
        s.apply(owner, next(&updates));
        assert!(s.owner().is_none() && s.page.is_none() && !s.requested);
        assert!(s.notice.contains("32 KiB"));
        assert!(!s.notice.contains("中中"));
    }
}

#[test]
fn reject_invalid_origin_or_private_extra_fields() {
    let mut s = State::default();
    for bad in [
        "",
        "example.org",
        "chrome-extension://abcdefghijklmnopabcdefghijklmnop",
        "zzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzz",
    ] {
        assert!(s.start(Some(bad)).is_err() && s.code().is_none())
    }
    for (k, v) in [
        ("origin", json!("https://user:password@site.org")),
        ("origin", json!("https://site.org/?q=private")),
        ("origin", json!("file:///tmp")),
        ("html", json!("unexpected")),
        ("title", json!("\u{202e}spoof")),
        ("text", json!("x".repeat(16385))),
        ("links", json!(vec!["link"; 13])),
    ] {
        let mut page = share()["page"].clone();
        page[k] = v;
        assert!(
            !serde_json::from_value::<Page>(page).is_ok_and(|p| p.valid()),
            "{k}"
        );
    }
}

#[test]
fn cancellation_and_stale_connection_cannot_grant_or_restore_data() {
    let (mut s, owner, updates, mut ws) = authenticated();
    send(&mut ws, share());
    s.apply(owner, next(&updates));
    s.request(owner, 0);
    assert_eq!(packet(&mut ws)["op"], "propose");
    s.clear();
    assert!(updates.is_closed());
    let _ = ws.send(Message::text(r#"{"op":"accept","index":0}"#));
    assert!(ws.read().is_err());
    let (new, rx) = s.start(Some(ID)).unwrap();
    s.apply(owner, Update::End(CLOSED));
    s.request(owner, 0);
    assert_eq!(s.owner(), Some(new));
    assert!(!s.requested && s.page.is_none());
    s.clear();
    assert!(rx.is_closed());
}

#[test]
fn expired_listener_never_accepts() {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let (events, _rx) = async_channel::bounded(3);
    let (_tx, commands) = async_channel::bounded(1);
    let stop = AtomicBool::new(false);
    assert_eq!(
        transport::serve(
            listener,
            Some(ID),
            "test",
            Instant::now(),
            &stop,
            &events,
            &commands
        ),
        Err(EXPIRED)
    );
}
