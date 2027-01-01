use crate::{Event, host::wire};
use ring::hmac;
use serde_json::{Value, json};
use std::{net::TcpStream, time::Duration};
use tungstenite::{Message, WebSocket, client::IntoClientRequest};

pub(crate) fn credit_for_test() -> wire::Credit {
    wire::Credit::for_test()
}

#[test]
fn reads_queued_reply_after_heartbeat() {
    use std::net::TcpListener;
    use tungstenite::protocol::Role;

    let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let client = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
    let (server, _) = listener.accept().unwrap();
    for stream in [&client, &server] {
        stream
            .set_read_timeout(Some(Duration::from_secs(3)))
            .unwrap();
    }
    let mut client = WebSocket::from_raw_socket(client, Role::Client, None);
    let mut server = WebSocket::from_raw_socket(server, Role::Server, None);
    server.send(Message::Ping(Default::default())).unwrap();
    server
        .send(Message::text(r#"{"type":"chat.aborted"}"#))
        .unwrap();
    assert_eq!(read(&mut client)["type"], "chat.aborted");
    assert_eq!(server.read().unwrap(), Message::Pong(Default::default()));
}

pub(crate) fn read(socket: &mut WebSocket<TcpStream>) -> Value {
    // A slow fixture can span the server's heartbeat. The next read flushes
    // tungstenite's automatic pong. Only the application reply is JSON.
    let frame = match socket.read().unwrap() {
        Message::Ping(_) => socket.read().unwrap(),
        frame => frame,
    };
    let Message::Text(text) = frame else {
        panic!("expected a JSON text reply");
    };
    serde_json::from_str(&text).unwrap()
}

// Authenticate with our private, ephemeral listener only. No startup app,
// saved extension, system profiles, Keychain records or remote services.
pub(crate) fn paired(
    dir: &std::path::Path,
    saturated: bool,
) -> (
    wire::Server,
    WebSocket<TcpStream>,
    u64,
    async_channel::Receiver<Event>,
) {
    let extension = "abcdefghijklmnopabcdefghijklmnop";
    let (tx, rx) = async_channel::bounded(16);
    if saturated {
        for i in 0..16 {
            tx.try_send(Event::Host(wire::Update::Disconnect(i)))
                .unwrap();
        }
    }
    let server = wire::Server::start(dir, 0, extension, tx).unwrap();
    let (socket, peer) = connect(&server, &rx, saturated);
    (server, socket, peer, rx)
}

pub(in crate::host) fn connect(
    server: &wire::Server,
    rx: &async_channel::Receiver<Event>,
    saturated: bool,
) -> (WebSocket<TcpStream>, u64) {
    let extension = server.extension_id().unwrap();
    let port = server.port();
    let tcp = TcpStream::connect(("127.0.0.1", port)).unwrap();
    tcp.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
    let mut request = format!("ws://127.0.0.1:{port}/")
        .into_client_request()
        .unwrap();
    request.headers_mut().insert(
        "origin",
        format!("chrome-extension://{extension}").parse().unwrap(),
    );
    let (mut socket, _) = tungstenite::client(request, tcp).unwrap();
    let nonce = read(&mut socket)["nonce"].as_str().unwrap().to_owned();
    let client_nonce = "1234567890abcdef".repeat(2);
    let body = format!("CMspark/ws/v1|extension|{port}|{extension}|{nonce}|{client_nonce}");
    let mac = hmac::Key::new(hmac::HMAC_SHA256, server.pairing_key().as_bytes());
    let frame = json!({"type":"auth.handshake","native_auth":1,"protocol_version":1,"client_nonce":client_nonce,
        "proof":hex::encode(hmac::sign(&mac,body.as_bytes()))});
    socket.send(Message::text(frame.to_string())).unwrap();
    assert_eq!(read(&mut socket)["type"], "auth.ok");
    if saturated {
        socket
            .send(Message::text(
                json!({"type":"system.ping","id":"waiting"}).to_string(),
            ))
            .unwrap();
        assert_eq!(read(&mut socket)["id"], "waiting");
        for _ in 0..16 {
            assert!(matches!(
                rx.recv_blocking(),
                Ok(Event::Host(wire::Update::Disconnect(_)))
            ));
        }
    }
    let Event::Host(wire::Update::Connect { peer, .. }) = rx.recv_blocking().unwrap() else {
        panic!()
    };
    (socket, peer)
}
