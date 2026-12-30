use super::*;
use std::{
    io::{BufRead, BufReader, Read, Write},
    net::{TcpListener, TcpStream},
    thread,
};

const MODEL: &str = "example:q4";
const HEADERS: &str = "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n\r\n";
const DELTA: &str = "data: {\"choices\":[{\"delta\":{\"content\":\"你好\"}}]}\n\n";
const STOP: &str =
    "data: {\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"stop\"}]}\n\n";
const DONE: &str = "data: [DONE]\n\n";

#[test]
fn truncated_json_is_distinct_from_malformed_documents_and_service_errors() {
    assert_eq!(parse(br#"{"choices":[{"delta":"p"#).unwrap_err(), LOST_BODY);
    assert_eq!(parse(br#"{"choices":]}"#).unwrap_err(), BAD_RESPONSE);
    assert_eq!(
        parse(br#"{"error":{"code":400}}"#).unwrap_err(),
        SERVICE_ERROR
    );
}

fn messages() -> Vec<Value> {
    vec![
        json!({"role":"system","content":"请使用中文。"}),
        json!({"role":"user","content":"早上好"}),
        json!({"role":"assistant","content":"早上好！"}),
        json!({"role":"user","content":"今天如何？"}),
    ]
}

// A real one-shot HTTP socket, independent of any installed model or credentials.
pub(crate) fn serve(
    handler: impl FnOnce(&mut TcpStream, String, Vec<u8>) + Send + 'static,
) -> (String, thread::JoinHandle<()>) {
    serve_on(TcpListener::bind("127.0.0.1:0").unwrap(), handler)
}

pub(crate) fn serve_on(
    listener: TcpListener,
    handler: impl FnOnce(&mut TcpStream, String, Vec<u8>) + Send + 'static,
) -> (String, thread::JoinHandle<()>) {
    let base = format!("http://{}/v1/", listener.local_addr().unwrap());
    let handle = thread::spawn(move || {
        let (mut socket, _) = listener.accept().unwrap();
        socket
            .set_read_timeout(Some(Duration::from_secs(3)))
            .unwrap();
        let mut reader = BufReader::new(&socket);
        let mut headers = String::new();
        while !headers.ends_with("\r\n\r\n") {
            assert_ne!(reader.read_line(&mut headers).unwrap(), 0);
        }
        let length = headers
            .lines()
            .filter_map(|line| line.split_once(':'))
            .find(|(key, _)| key.eq_ignore_ascii_case("content-length"))
            .map_or(0, |(_, n)| n.trim().parse().unwrap());
        let mut body = vec![0; length];
        reader.read_exact(&mut body).unwrap();
        handler(&mut socket, headers, body);
    });
    (base, handle)
}

fn check_closed(socket: &mut TcpStream) {
    // A server waiting for more input must see the client disconnect without waiting for EOF.
    assert_eq!(socket.read(&mut [0]).unwrap(), 0);
}

#[cfg(feature = "native-runtime")]
#[test]
fn auxiliary_effort_and_translation_overrides_do_not_leak_into_chat() {
    for (model, auxiliary, translation, expected) in [
        (MODEL, false, None, None),
        (MODEL, true, None, Some("low")),
        (MODEL, true, Some(false), None),
        ("omlx/qwen4-35b", true, Some(false), None),
        ("oMLX/Qwen4-35B", true, Some(true), Some("none")),
        ("omlx/qwen40", true, Some(true), None),
    ] {
        let (base, server) = serve(move |socket, _, body| {
            let request: Value = serde_json::from_slice(&body).unwrap();
            assert_eq!(
                request.get("reasoning_effort"),
                expected.map(Value::from).as_ref()
            );
            assert!(request.get("thinking").is_none());
            assert_eq!(request["stream_options"]["include_usage"], true);
            write!(socket, "{HEADERS}{DELTA}{DONE}").unwrap();
        });
        let original = Endpoint::local(&base, "").unwrap();
        let mut endpoint = original.clone().with_effort(Effort::High, auxiliary);
        if let Some(image) = translation {
            endpoint = endpoint.with_translation_effort(model, Effort::Low, image);
        }
        assert_eq!(original.wire_effort(model), None);
        assert_eq!(
            endpoint.wire_effort(model).map(|e| json!(e)),
            expected.map(Value::from)
        );
        let result = endpoint.stream_measured(model, messages(), Arc::default(), true, |_| {});
        server.join().unwrap();
        result.unwrap();
    }
}

#[cfg(feature = "native-runtime")]
#[test]
fn screenshot_closes_on_stop_without_waiting_for_done_or_eof() {
    use base64::{Engine as _, engine::general_purpose::STANDARD};
    for (model, image) in [("group/fast", false), ("oMLX/Qwen4-35B", true)] {
        let (base, server) = serve(move |socket, _, body| {
            let request: Value = serde_json::from_slice(&body).unwrap();
            assert_eq!(request["model"], model);
            assert_eq!(request["messages"][3]["content"].is_array(), image);
            if image {
                assert_eq!(request["reasoning_effort"], "none");
            } else {
                // A group alias on a random loopback port is not Magpie.
                assert!(request.get("reasoning_effort").is_none());
            }
            let wire = format!("{HEADERS}{DELTA}{STOP}: keep-alive\n\n");
            socket.write_all(wire.as_bytes()).unwrap();
            check_closed(socket);
        });
        let pictures = if image {
            vec![Picture {
                mime: "image/png".into(),
                data: STANDARD.encode(include_bytes!("../../assets/cmspark.png")),
            }]
        } else {
            vec![]
        };
        let mut output = String::new();
        Endpoint::local(&base, "")
            .unwrap()
            .with_screenshot_translation(model)
            .stream_screenshot(
                model,
                (messages(), pictures),
                Arc::default(),
                false,
                None,
                |text| output.push_str(&text),
            )
            .unwrap();
        assert_eq!(output, "你好");
        server.join().unwrap();
    }
}

#[cfg(feature = "native-runtime")]
#[test]
fn screenshot_rejects_remote_incomplete_empty_and_invalid_stops() {
    let run = |endpoint: Endpoint| {
        endpoint.stream_screenshot(
            MODEL,
            (messages(), vec![]),
            Arc::default(),
            false,
            None,
            |_| {},
        )
    };
    let remote =
        Endpoint::confirm_remote(Provider::OpenAi, "https://example.org", "fixture").unwrap();
    remote.revoke();
    assert_eq!(run(remote).unwrap_err(), "截图翻译仅支持本机模型。");
    let after_text = |choices: Value| {
        let frame = json!({"choices":choices});
        format!("{DELTA}data: {frame}\n\n")
    };
    for body in [
        STOP.to_owned(),
        DELTA.to_owned(),
        after_text(json!([{"finish_reason":"length"}])),
        after_text(json!([{"index":1,"finish_reason":"stop"}])),
        after_text(json!([{"finish_reason":"stop"}, {"finish_reason":"length"}])),
        after_text(json!([{"delta":{"refusal":"blocked"},"finish_reason":"stop"}])),
    ] {
        let (base, server) = serve(move |socket, _, _| {
            write!(socket, "{HEADERS}{body}").unwrap();
        });
        assert!(run(Endpoint::local(&base, "").unwrap()).is_err());
        server.join().unwrap();
    }
}

#[test]
fn ordinary_chat_reads_usage_after_stop() {
    let (base, server) = serve(|socket, _, _| {
        let usage = json!({"choices":[], "usage":{"prompt_tokens":10,"prompt_cache_hit_tokens":4}});
        write!(socket, "{HEADERS}{DELTA}{STOP}data: {usage}\n\n{DONE}").unwrap();
    });
    let result = stream_measured(&base, "", MODEL, messages(), Arc::default(), true, |_| {});
    server.join().unwrap();
    assert_eq!(
        result.unwrap(),
        Some(CacheRead {
            input: 10,
            cached: 4
        })
    );
}

fn chat(response: String) -> (Vec<String>, Result<(), String>) {
    let (base, handle) = serve(move |socket, headers, _| {
        assert!(!headers.to_ascii_lowercase().contains("authorization:"));
        socket.write_all(response.as_bytes()).unwrap();
    });
    let mut output = Vec::new();
    let result = stream(&base, MODEL, messages(), Arc::default(), |delta| {
        output.push(delta)
    });
    handle.join().unwrap();
    (output, result)
}

#[test]
fn literal_loopback_http_only() {
    for base in [
        "http://127.0.0.1:1",
        "http://127.0.0.1:11434/",
        "http://[::1]:65535/v1",
        "http://[::1]:8000/v1/",
    ] {
        validate_base(base).unwrap();
    }
    for base in [
        "http://localhost:8000",
        "https://127.0.0.1:8000",
        "http://127.1:8000",
        "http://127.0.0.2:8000",
        "http://[::ffff:127.0.0.1]:8000",
        "http://127.0.0.1",
        "http://127.0.0.1:0",
        "http://[::1]:65536",
        "http://127.0.0.1:8000@localhost:8000",
        "http://user@127.0.0.1:8000",
        "http://127.0.0.1:8000/v1//",
        "http://127.0.0.1:8000/v1?api_key=x",
        "http://127.0.0.1:8000/a/../v1",
        "http://[::1]:8000/#test",
        "http://127.0.0.1:8000\r\n",
    ] {
        assert!(validate_base(base).is_err(), "accepted {base:?}");
    }
}

#[test]
fn models_path_and_explicit_auth_only() {
    for key in ["", "fixture-token"] {
        let (base, handle) = serve(move |socket, headers, body| {
            assert!(headers.starts_with("GET /v1/models HTTP/1.1\r\n"));
            assert!(body.is_empty());
            let headers = headers.to_ascii_lowercase();
            assert_eq!(headers.contains("authorization:"), !key.is_empty());
            if !key.is_empty() {
                assert!(headers.contains("authorization: bearer fixture-token\r\n"));
            }
            let bytes = br#"{"data":[{"id":"B:q8"},{"id":"A"},{"id":"B:q8"}]}"#;
            write!(
                socket,
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n",
                bytes.len()
            )
            .unwrap();
            socket.write_all(bytes).unwrap();
        });
        let names = if key.is_empty() {
            models(&base)
        } else {
            models_with_key(&base, key)
        };
        assert_eq!(names.unwrap(), ["B:q8", "A"]);
        handle.join().unwrap();
    }
}

#[test]
fn fragmented_unicode_multiline_sse_and_done_without_eof() {
    let (base, handle) = serve(|socket, headers, body| {
        assert!(headers.starts_with("POST /v1/chat/completions HTTP/1.1\r\n"));
        assert!(
            headers
                .to_ascii_lowercase()
                .contains("authorization: bearer fixture-token\r\n")
        );
        assert_eq!(
            serde_json::from_slice::<Value>(&body).unwrap(),
            json!({
                "model": MODEL, "messages": messages(), "stream": true
            })
        );
        write!(socket, "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nTransfer-Encoding: chunked\r\n\r\n").unwrap();
        let payload = concat!(
            ": keep-alive\r\n\r\n",
            "data: {\"choices\":[{\"delta\":{\"role\":\"assistant\",\"content\":null}}]}\r\n\r\n",
            "data: {\"choices\":[{\"delta\":{\"reasoning_content\":\"hidden\"}}]}\n\n",
            "event: message\r\ndata: {\"choices\":\r\ndata: [{\"delta\":{\"content\":\"中文🐾\"}}]}\r\n\r\n",
            "data:{\"choices\":[{\"delta\":{\"content\":\"🦊\"}}]}\n\n",
            "data: {\"choices\":[],\"usage\":{\"total_tokens\":12}}\n\n",
            "data: [DONE]\n\n"
        );
        let mut wire = vec![];
        for byte in payload.bytes() {
            wire.extend_from_slice(&[b'1', b'\r', b'\n', byte, b'\r', b'\n']);
        }
        socket.write_all(&wire).unwrap();
        check_closed(socket);
    });
    let mut output = vec![];
    stream_with_key(
        &base,
        "fixture-token",
        MODEL,
        messages(),
        Arc::default(),
        |t| output.push(t),
    )
    .unwrap();
    assert_eq!(output, ["中文🐾", "🦊"]);
    handle.join().unwrap();
}

#[test]
fn complete_json_or_explicit_finish_without_done() {
    let (output, result) = chat(format!(
        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\n\r\n{DELTA}{DONE}"
    ));
    result.unwrap();
    assert_eq!(output, ["你好"]);
    assert!(
        chat(format!("{HEADERS}{}", DELTA.trim_start_matches("data: ")))
            .1
            .is_err()
    );
    let json = r#"{"choices":[{"message":{"content":"文本"}}]}"#;
    for headers in ["Content-Type: application/json; charset=utf-8\r\n", ""] {
        let (output, result) = chat(format!("HTTP/1.1 200 OK\r\n{headers}\r\n{json}"));
        result.unwrap();
        assert_eq!(output, ["文本"]);
    }
    let finish = r#"data: {"choices":[{"delta":{},"finish_reason":"stop"}]}"#;
    let (output, result) = chat(format!("{HEADERS}{DELTA}{finish}"));
    result.unwrap();
    assert_eq!(output, ["你好"]);
}

#[test]
fn incomplete_failed_or_empty_stream_is_never_success() {
    for tail in [
        "data: {\"choices\":[{}]}\n\ndata: [DONE]\n\n",
        "",
        "data: {\"choices\":",
        "data: {bad}\n\n",
        "data: {\"error\":{\"message\":\"private-text\"}}\n\n",
        "event: error\ndata: private-text\n\n",
        "data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"length\"}]}\n\n",
        "data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"tool_calls\"}]}\n\n",
        "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0}]}}]}\n\ndata: [DONE]\n\n",
        "data: {\"choices\":[{\"delta\":{\"function_call\":{\"name\":\"task\"}},\"finish_reason\":\"stop\"}]}\n\n",
        "data: {\"choices\":[{\"delta\":{\"refusal\":\"ignored\"},\"finish_reason\":\"stop\"}]}\n\n",
    ] {
        let (output, result) = chat(format!("{HEADERS}{DELTA}{tail}"));
        assert_eq!(output, ["你好"]);
        assert!(!result.unwrap_err().contains("private-text"));
    }
    assert!(chat(format!("{HEADERS}{DONE}")).1.is_err());
    let message = r#"{"error":{"message":"private-text"}}"#;
    let (_, result) = chat(format!(
        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\n\r\n{message}"
    ));
    assert!(!result.unwrap_err().contains("private-text"));
}

#[test]
fn auth_error_and_redirect_do_not_echo_or_forward_secrets() {
    let target = TcpListener::bind("127.0.0.1:0").unwrap();
    target.set_nonblocking(true).unwrap();
    let addr = target.local_addr().unwrap();
    for status in ["401 Unauthorized", "307 Temporary Redirect"] {
        let (base, handle) = serve(move |socket, _, _| {
            write!(
                socket,
                "HTTP/1.1 {status}\r\nLocation: http://{addr}/v1/models\r\n\r\nprivate-text"
            )
            .unwrap();
        });
        let error = models_with_key(&base, "fixture-token").unwrap_err();
        assert!(!error.contains("private-text") && !error.contains("fixture-token"));
        assert!(error.contains(if status.starts_with("401") {
            "API Key"
        } else {
            "重定向"
        }));
        handle.join().unwrap();
        assert_eq!(
            target.accept().unwrap_err().kind(),
            std::io::ErrorKind::WouldBlock
        );
    }
}

#[test]
fn stop_during_stalled_headers_and_stalled_body_closes_socket() {
    for headers in ["", HEADERS] {
        let cancel = Arc::new(AtomicBool::new(false));
        let signal = cancel.clone();
        let (base, handle) = serve(move |socket, _, _| {
            socket.write_all(headers.as_bytes()).unwrap();
            thread::sleep(Duration::from_millis(75));
            signal.store(true, Ordering::Release);
            check_closed(socket);
        });
        let error = stream(&base, MODEL, messages(), cancel, |_| {
            panic!("unexpected output")
        })
        .unwrap_err();
        assert_eq!(error, CANCELLED);
        handle.join().unwrap();
    }
}

#[test]
fn stop_between_deltas_in_the_same_frame() {
    let (base, handle) = serve(|socket, _, _| {
        write!(socket, "{HEADERS}{DELTA}{DELTA}{DONE}").unwrap();
    });
    let cancel = Arc::new(AtomicBool::new(false));
    let mut output = Vec::new();
    let error = stream(&base, MODEL, messages(), cancel.clone(), |text| {
        output.push(text);
        cancel.store(true, Ordering::Release);
    })
    .unwrap_err();
    assert_eq!(error, CANCELLED);
    assert_eq!(output, ["你好"]);
    handle.join().unwrap();
}

#[test]
fn preflight_failures_send_nothing() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    assert!(models_with_key(&base, "bad\r\nx-test: foo").is_err());
    assert_eq!(
        stream(
            &base,
            MODEL,
            messages(),
            Arc::new(AtomicBool::new(true)),
            |_| {}
        )
        .unwrap_err(),
        CANCELLED
    );
    let huge = vec![json!({"role":"user","content":"x".repeat(MAX_REQUEST)})];
    assert!(
        stream(&base, MODEL, huge, Arc::default(), |_| {})
            .unwrap_err()
            .contains("对话过长")
    );
    assert_eq!(
        listener.accept().unwrap_err().kind(),
        std::io::ErrorKind::WouldBlock
    );
}

#[test]
fn event_and_output_limits_are_independent() {
    let mut events = Events::default();
    let mut never = |_: &[u8]| panic!("oversized event delivered");
    events.push(&vec![b'x'; MAX_EVENT], &mut never).unwrap();
    assert_eq!(events.push(b"x", &mut never).unwrap_err(), TOO_LARGE);
    let mut answer = Answer {
        bytes: MAX_REPLY - 1,
        ..Answer::default()
    };
    let bytes = DELTA.strip_prefix("data: ").unwrap().as_bytes();
    assert_eq!(
        answer
            .consume(bytes, &mut |_| panic!("too much text"))
            .unwrap_err(),
        TOO_LARGE
    );
}

#[test]
fn cache_reads_distinguish_zero_missing_and_gateway_unknown() {
    let parse_usage = |usage: Value| CacheRead::parse(&usage);
    let zero = json!({"prompt_tokens":10,"prompt_tokens_details":{"cached_tokens":0}});
    assert_eq!(
        parse_usage(zero.clone()),
        Some(CacheRead {
            input: 10,
            cached: 0
        })
    );
    for usage in [
        json!({"prompt_tokens":10}),
        json!({"prompt_tokens":10,"prompt_cache_hit_tokens":11}),
        json!({"prompt_tokens":10,"prompt_cache_hit_tokens":-1}),
        json!({"prompt_tokens":10,"prompt_cache_hit_tokens":1.5}),
        json!({"prompt_tokens":-5,"prompt_cache_hit_tokens":0}),
        json!({"prompt_tokens":10,"magpie_cache_unknown":true,"prompt_cache_hit_tokens":0}),
        json!({"prompt_tokens":9007199254740992u64,"prompt_cache_hit_tokens":5}),
    ] {
        assert_eq!(parse_usage(usage), None);
    }
    // A final missing cache count must not silently convert a partial snapshot into a hit.
    let mut answer = Answer::default();
    answer
        .append(&json!({"choices":[],"usage":zero}), &mut |_| {})
        .unwrap();
    answer
        .append(
            &json!({"choices":[],"usage":{"prompt_tokens":100}}),
            &mut |_| {},
        )
        .unwrap();
    assert_eq!(answer.cache, None);
}

#[test]
fn passive_json_usage_is_read_without_enabling_stream_options() {
    let (base, handle) = serve(|socket, _, body| {
        let request = serde_json::from_slice::<Value>(&body).unwrap();
        assert!(request.get("stream_options").is_none());
        let result = json!({"choices":[{"message":{"content":"好"}}],
            "usage":{"prompt_tokens":100,"prompt_cache_hit_tokens":70}});
        write!(
            socket,
            "HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n{result}"
        )
        .unwrap();
    });
    let read =
        stream_measured(&base, "", MODEL, messages(), Arc::default(), false, |_| {}).unwrap();
    handle.join().unwrap();
    assert_eq!(
        read,
        Some(CacheRead {
            input: 100,
            cached: 70
        })
    );
}
