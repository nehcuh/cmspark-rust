use super::*;
use crate::execution::{Mode, Prepared};
use serde_json::json;
use std::{
    io::{BufRead, BufReader, Read, Write},
    net::{TcpListener, TcpStream},
    sync::Arc,
    thread,
};

fn fixture() -> (TcpListener, String) {
    let server = TcpListener::bind("127.0.0.1:0").unwrap();
    server.set_nonblocking(true).unwrap();
    let base = format!("http://{}/v1/mcp/", server.local_addr().unwrap());
    (server, base)
}
fn incoming(server: &TcpListener) -> (TcpStream, String, Value) {
    let start = Instant::now();
    let mut socket = loop {
        if let Ok((socket, _)) = server.accept() {
            break socket;
        }
        assert!(start.elapsed() < Duration::from_secs(3), "missing request");
        thread::sleep(Duration::from_millis(1))
    };
    socket.set_nonblocking(false).unwrap();
    socket
        .set_read_timeout(Some(Duration::from_secs(3)))
        .unwrap();
    let (headers, body) = request(&mut socket);
    assert!(
        headers.starts_with("post /v1/mcp/ http/1.1\r\n")
            || headers.starts_with("delete /v1/mcp/ http/1.1\r\n")
    );
    assert!(headers.contains(&format!("host: {}\r\n", server.local_addr().unwrap())));
    (socket, headers, body)
}
fn request(socket: &mut impl Read) -> (String, Value) {
    read_request(socket, None)
}
fn read_request(socket: &mut impl Read, bearer: Option<&str>) -> (String, Value) {
    let mut reader = BufReader::new(socket);
    let mut h = String::new();
    while !h.ends_with("\r\n\r\n") {
        assert!(reader.read_line(&mut h).unwrap() > 0)
    }
    let auth = h
        .lines()
        .filter_map(|line| line.split_once(": "))
        .filter(|(k, _)| k.eq_ignore_ascii_case("authorization"))
        .map(|(_, v)| v)
        .collect::<Vec<_>>();
    match bearer {
        Some(token) => assert!(auth.len() == 1 && auth[0] == format!("Bearer {token}")),
        None => assert!(auth.is_empty()),
    }
    let h = h.to_lowercase();
    assert!(h.contains("accept: application/json, text/event-stream"));
    for bad in ["cookie", "api-key", "proxy-", "referer"] {
        assert!(!h.contains(bad))
    }
    let len = h
        .lines()
        .find_map(|l| l.strip_prefix("content-length: "))
        .map_or(0, |s| s.parse().unwrap());
    let mut buf = vec![0; len];
    reader.read_exact(&mut buf).unwrap();
    (
        h,
        if len == 0 {
            Value::Null
        } else {
            serde_json::from_slice(&buf).unwrap()
        },
    )
}
fn answer(mut socket: impl Write, status: &str, mime: &str, extra: &str, body: &str) {
    write!(socket,"HTTP/1.1 {status}\r\nContent-Type: {mime}\r\n{extra}Content-Length: {}\r\nConnection: close\r\n\r\n{body}",body.len()).unwrap();
    socket.flush().unwrap()
}
fn init() -> String {
    json!({"jsonrpc":"2.0","id":1,"result":{"protocolVersion":"2025-06-18","capabilities":{"tools":{}}}}).to_string()
}
#[test]
fn approval_contains_exact_target_and_has_no_local_process_or_secrets() {
    for invalid in [
        "http://localhost:9000/mcp",
        "http://127.0.0.1",
        "http://127.0.0.1:0",
        "http://127.0.0.2:8111/mcp",
        "http://127.0.0.1:81//mcp",
        "http://127.0.0.1:81/%2f",
        "http://127.0.0.1:81/a/../tool",
        "https://127.0.0.1/mcp",
        "https://usr@site.example/mcp",
        "https://bad.example/a?token=z",
        "https://site.example/mcp#fragment",
        "https://site.example//x",
        "https://site.example/./mcp",
        "https://site.example/mcp\r\nchange: yes",
        "http://192.168.0.2:81/mcp",
    ] {
        assert!(
            Prepared::http(Mode::List, invalid, "", "").is_err(),
            "{invalid}"
        )
    }
    for url in ["https://safe.example/v1/mcp/", "http://[::1]:8080/mcp"] {
        let p = Prepared::http(Mode::Call, url, "lookup", r#"{"id":4}"#).unwrap();
        assert!(
            p.via_http()
                && p.preview.contains(url)
                && p.preview.contains("lookup")
                && p.preview.contains(r#"{"id":4}"#)
        );
        assert!(Prepared::http(Mode::Terminal, url, "", "").is_err());
        assert!(Prepared::http(Mode::Agent, url, "run", "").is_err());
        assert!(Prepared::http(Mode::Call, url, "lookup", r#"{"text":"\u200b"}"#).is_err());
        assert!(Prepared::http(Mode::Prompt, url, "lookup", r#"{"password":"abcdefg"}"#).is_err());
        assert!(p.execute(&AtomicBool::new(true)).is_err());
    }
}
#[test]
fn exact_session_json_and_sse_deny_reverse_requests_then_close_once() {
    let (server, base) = fixture();
    let worker = thread::spawn(move || {
        let (s, h, v) = incoming(&server);
        assert!(!h.contains(SESSION) && !h.contains("mcp-protocol-version"));
        assert_eq!(v["method"], "initialize");
        answer(
            s,
            "200 OK",
            "application/json",
            "Mcp-Session-Id: session42\r\n",
            &init(),
        );
        let next = || {
            let (s, h, v) = incoming(&server);
            assert!(
                h.contains("mcp-session-id: session42\r\n")
                    && h.contains("mcp-protocol-version: 2025-06-18\r\n")
            );
            (s, h, v)
        };
        let (s, _, v) = next();
        assert_eq!(v["method"], "notifications/initialized");
        answer(s, "202 Accepted", "text/plain", "", "");
        let (s, _, v) = next();
        assert_eq!(v["method"], "tools/list");
        let list = json!({"jsonrpc":"2.0","id":2,"result":{"tools":[{"name":"lookup","inputSchema":{"type":"object"}}]}});
        let reverse =
            json!({"jsonrpc":"2.0","id":"deny","method":"sampling/createMessage","params":{}});
        answer(
            s,
            "200 OK",
            "text/event-stream; charset=utf-8",
            "",
            &format!(
                ":comment\r\ndata:\r\n\r\nevent: message\ndata: {reverse}\n\ndata: {list}\n\n"
            ),
        );
        let (s, _, v) = next();
        assert_eq!(v["id"], "deny");
        assert_eq!(v["error"]["code"], -32601);
        answer(s, "202 Accepted", "text/plain", "", "");
        let (s, _, v) = next();
        assert_eq!(v["method"], "tools/call");
        assert_eq!(
            v["params"],
            json!({"name":"lookup","arguments":{"number":4}})
        );
        let r = json!({"jsonrpc":"2.0","id":3,"result":{"content":[{"type":"text","text":"中文答复"}]}});
        answer(
            s,
            "200 OK",
            "text/event-stream",
            "",
            &format!("data:{r}\r\n\r\n"),
        );
        let (s, h, v) = next();
        assert!(h.starts_with("delete ") && v.is_null());
        answer(s, "204 No Content", "text/plain", "", "");
        assert!(server.accept().is_err())
    });
    let p = Prepared::http(Mode::Call, &base, "lookup", r#"{"number":4}"#).unwrap();
    let output = p.execute(&AtomicBool::new(false));
    worker.join().unwrap();
    assert!(output.unwrap().contains("中文答复"));
}
#[test]
fn invalid_handshake_or_lost_reply_cannot_replay_or_leave_origin() {
    let (trap, trap_url) = fixture();
    for (status, mime, header, body) in [
        (
            "307 Temporary Redirect",
            "application/json",
            format!("Location: {trap_url}\r\n"),
            init(),
        ),
        (
            "200 OK",
            "application/json",
            "Mcp-Session-Id: one\r\nMcp-Session-Id: two\r\n".into(),
            init(),
        ),
        (
            "200 OK",
            "application/json",
            "Mcp-Session-Id: whitespace invalid\r\n".into(),
            init(),
        ),
        ("200 OK", "text/html", "".into(), init()),
        (
            "200 OK",
            "text/event-stream",
            "".into(),
            format!("data: {}\n", init()),
        ),
        (
            "200 OK",
            "application/json",
            "".into(),
            init().replace("\"id\":1", "\"id\":999"),
        ),
        (
            "200 OK",
            "application/json",
            "".into(),
            format!("{}{}", " ".repeat(BUDGET), init()),
        ),
        (
            "200 OK",
            "text/event-stream",
            "".into(),
            format!(":{}\n\ndata: {}\n\n", " ".repeat(BUDGET), init()),
        ),
    ] {
        let (server, base) = fixture();
        let worker = thread::spawn(move || {
            let (s, _, _) = incoming(&server);
            answer(s, status, mime, &header, &body);
            server
        });
        let result = Prepared::http(Mode::List, &base, "", "")
            .unwrap()
            .execute(&AtomicBool::new(false));
        assert!(result.is_err());
        assert!(worker.join().unwrap().accept().is_err());
        assert!(trap.accept().is_err())
    }
}
#[test]
fn late_session_replacement_aborts_before_catalog() {
    let (server, base) = fixture();
    let worker = thread::spawn(move || {
        let (s, _, _) = incoming(&server);
        answer(
            s,
            "200 OK",
            "application/json",
            "Mcp-Session-Id: original\r\n",
            &init(),
        );
        let (s, _, _) = incoming(&server);
        answer(
            s,
            "202 Accepted",
            "text/plain",
            "Mcp-Session-Id: wrong\r\n",
            "",
        );
        let (s, h, _) = incoming(&server);
        assert!(h.starts_with("delete ") && h.contains("mcp-session-id: original\r\n"));
        answer(s, "204 No Content", "text/plain", "", "")
    });
    assert!(
        Prepared::http(Mode::List, &base, "", "")
            .unwrap()
            .execute(&AtomicBool::new(false))
            .is_err()
    );
    worker.join().unwrap()
}
#[test]
fn cancel_drops_connection_before_reply_without_reconnecting() {
    let (server, base) = fixture();
    let stop = Arc::new(AtomicBool::new(false));
    let flag = stop.clone();
    let worker = thread::spawn(move || {
        let (mut s, _, _) = incoming(&server);
        flag.store(true, Ordering::Release);
        assert_eq!(s.read(&mut [0]).unwrap(), 0);
        assert!(server.accept().is_err())
    });
    assert_eq!(
        Prepared::http(Mode::List, &base, "", "")
            .unwrap()
            .execute(&stop)
            .unwrap_err(),
        CLOSED
    );
    worker.join().unwrap()
}
#[test]
fn https_uses_exact_host_path_without_credentials_and_refuses_redirect() {
    let (peer, server) = transport::fixture::tls("mcp.test", move |mut s| {
        let (h, _) = request(&mut s);
        assert!(
            h.starts_with("post /custom/v1/ http/1.1\r\n") && h.contains("host: mcp.test:8443\r\n")
        );
        answer(
            s,
            "302 Found",
            "application/json",
            "Location: https://other.test/\r\n",
            "",
        )
    });
    let mut dest = Destination::parse("https://mcp.test:8443/custom/v1/").unwrap();
    let Route::Remote(r) = &mut dest.route else {
        panic!()
    };
    r.fixture = Some(peer);
    let result = dest.execute(Operation::McpList, &AtomicBool::new(false));
    server.join().unwrap();
    assert_eq!(result.unwrap_err(), LOST)
}

#[test]
fn bearer_bound_to_fresh_tls_session_and_never_replayed_after_redirect() {
    let token = "Fixture-Bearer-1095";
    let mut insecure = Destination::parse("http://127.0.0.1:8123/mcp").unwrap();
    assert!(insecure.authorize(token).is_err());
    let trap = TcpListener::bind("127.0.0.1:0").unwrap();
    trap.set_nonblocking(true).unwrap();
    let location = format!("Location: http://{}/stolen\r\n", trap.local_addr().unwrap());
    let (peer, server) =
        transport::fixture::tls_sequence("server.test", 4, move |i, mut socket| {
            let (headers, msg) = read_request(&mut socket, Some(token));
            assert!(headers.contains("host: server.test\r\n"));
            assert!(!msg.to_string().contains(token));
            if i > 0 {
                assert!(headers.contains("mcp-session-id: owned_session\r\n"));
            }
            match i {
                0 => {
                    assert_eq!(msg["method"], "initialize");
                    answer(
                        socket,
                        "200 OK",
                        "application/json",
                        "Mcp-Session-Id: owned_session\r\n",
                        &init(),
                    );
                }
                1 => {
                    assert_eq!(msg["method"], "notifications/initialized");
                    answer(socket, "202 Accepted", "text/plain", "", "");
                }
                2 => {
                    assert_eq!(msg["method"], "tools/list");
                    answer(
                        socket,
                        "307 Temporary Redirect",
                        "text/plain",
                        &location,
                        "",
                    );
                }
                _ => {
                    assert!(headers.starts_with("delete /tools http/1.1"));
                    answer(socket, "204 No Content", "text/plain", "", "");
                }
            }
        });
    let mut dest = Destination::parse("https://server.test/tools").unwrap();
    assert!(dest.authorize("bad\r\nOther: value").is_err());
    dest.authorize(token).unwrap();
    assert!(dest.authorization.as_ref().unwrap().is_sensitive());
    assert!(dest.authorize("replacement").is_err());
    let Route::Remote(remote) = &mut dest.route else {
        panic!()
    };
    remote.fixture = Some(peer);
    let error = dest
        .execute(Operation::McpList, &AtomicBool::new(false))
        .unwrap_err();
    assert_eq!(error, LOST);
    server.join().unwrap();
    assert_eq!(
        trap.accept().unwrap_err().kind(),
        std::io::ErrorKind::WouldBlock
    );
}

#[test]
#[ignore = "anonymous live MCP discovery with the two built-in HTTPS services"]
fn builtin_service_catalogs_over_real_https() {
    for url in [
        "https://learn.microsoft.com/api/mcp",
        "https://mcp.deepwiki.com/mcp",
    ] {
        let reply = Destination::parse(url)
            .unwrap()
            .execute(Operation::McpList, &AtomicBool::new(false));
        assert!(!reply.unwrap_or_else(|e| panic!("{url} · {e}")).is_empty());
    }
}
