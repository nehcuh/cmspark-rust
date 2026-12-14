//! Real TLS and HTTP over a disposable loopback socket, with no internet, OS
//! trust changes, user keys, production redirects, or certificate exemptions.
use super::*;
use crate::inference::{CANCELLED, CacheRead, protocol};
use crate::transport::{
    TLS,
    fixture::{self, Server},
};
use serde_json::{Value, json};
use std::{
    io::{BufRead, BufReader, Read, Write},
    net::TcpListener,
    sync::atomic::Ordering,
    thread,
};
#[cfg(feature = "native-runtime")]
mod tool_calls;

const KEY: &str = "test-only-fake-key";
const MODEL: &str = "demo-4";
const HOSTNAME: &str = "provider.test";

fn turns() -> Vec<Value> {
    vec![
        json!({"role":"system","content":"指示"}),
        json!({"role":"user","content":"甲"}),
        json!({"role":"assistant","content":"乙"}),
        json!({"role":"user","content":"丙"}),
    ]
}

fn tls(
    provider: Provider,
    hostname: &str,
    cert_name: &str,
    respond: impl FnOnce(Server) + Send + 'static,
) -> (Endpoint, thread::JoinHandle<()>) {
    let mut endpoint =
        Endpoint::confirm_remote(provider, &format!("https://{hostname}/"), KEY).unwrap();
    let Route::Remote(remote) = &mut endpoint.route else {
        unreachable!()
    };
    let (peer, server) = fixture::tls(cert_name, respond);
    remote.target.fixture = Some(peer);
    (endpoint, server)
}

fn serve(
    provider: Provider,
    path: &'static str,
    respond: impl FnOnce(&mut Server, Vec<u8>) + Send + 'static,
) -> (Endpoint, thread::JoinHandle<()>) {
    serve_at(provider, HOSTNAME, path, respond)
}

fn serve_at(
    provider: Provider,
    host: &'static str,
    path: &'static str,
    respond: impl FnOnce(&mut Server, Vec<u8>) + Send + 'static,
) -> (Endpoint, thread::JoinHandle<()>) {
    tls(provider, host, host, move |mut socket| {
        let body = read_request(&mut socket, provider, host, path);
        respond(&mut socket, body);
    })
}

fn read_request(socket: &mut Server, provider: Provider, host: &str, path: &str) -> Vec<u8> {
    let mut reader = BufReader::new(&mut *socket);
    let mut headers = String::new();
    while !headers.ends_with("\r\n\r\n") {
        assert_ne!(reader.read_line(&mut headers).unwrap(), 0);
    }
    assert!(headers.starts_with(&format!("{path} HTTP/1.1\r\n")));
    let headers = headers.to_ascii_lowercase();
    assert!(headers.contains(&format!("host: {host}\r\n")));
    assert_eq!(headers.matches(KEY).count(), 1);
    match provider {
        Provider::Anthropic => {
            assert!(headers.contains("x-api-key: test-only-fake-key\r\n"));
            assert!(headers.contains("anthropic-version: 2023-06-01\r\n"));
        }
        Provider::Gemini => assert!(headers.contains("x-goog-api-key: test-only-fake-key\r\n")),
        _ => assert!(headers.contains("authorization: bearer test-only-fake-key\r\n")),
    }
    let len = headers
        .lines()
        .find_map(|s| s.strip_prefix("content-length: "))
        .map_or(0, |len| len.parse().unwrap());
    let mut body = vec![0; len];
    reader.read_exact(&mut body).unwrap();
    assert!(!String::from_utf8_lossy(&body).contains(KEY));
    assert_eq!(socket.conn.server_name(), Some(host));
    body
}

fn send(socket: &mut Server, content: &str) {
    write!(
        socket,
        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{content}",
        content.len()
    )
    .unwrap();
    socket.flush().unwrap();
}

#[cfg(feature = "native-runtime")]
#[test]
fn reasoning_matches_the_approved_provider_and_preserves_the_output_limit() {
    for (provider, host, path, model, keys, response) in [
        (
            Provider::OpenAi,
            "api.openai.com",
            "POST /v1/chat/completions",
            "gpt-5.4",
            json!({"reasoning_effort":"xhigh","max_completion_tokens":1024}),
            json!({"choices":[{"message":{"role":"assistant","content":"ok"},"finish_reason":"stop"}]}),
        ),
        (
            Provider::Responses,
            "api.openai.com",
            "POST /v1/responses",
            "gpt-6.2-sol",
            json!({"reasoning":{"effort":"max"},"max_output_tokens":1024}),
            json!({"status":"completed","output":[{"type":"message","content":[{"type":"output_text","text":"ok"}]}]}),
        ),
        (
            Provider::Anthropic,
            "api.anthropic.com",
            "POST /v1/messages",
            "claude-opus-4-6",
            json!({"thinking":{"type":"adaptive"},"output_config":{"effort":"max"},"max_tokens":1024}),
            json!({"stop_reason":"end_turn","content":[{"type":"text","text":"ok"}]}),
        ),
        (
            Provider::OpenAi,
            HOSTNAME,
            "POST /v1/chat/completions",
            "gpt-5.4",
            json!({"max_tokens":1024}),
            json!({"choices":[{"message":{"role":"assistant","content":"ok"},"finish_reason":"stop"}]}),
        ),
    ] {
        let (endpoint, server) = serve_at(provider, host, path, move |socket, body| {
            let request: Value = serde_json::from_slice(&body).unwrap();
            for key in [
                "reasoning_effort",
                "reasoning",
                "thinking",
                "output_config",
                "max_tokens",
                "max_output_tokens",
                "max_completion_tokens",
            ] {
                assert_eq!(request.get(key), keys.get(key), "{model} {key}");
            }
            send(socket, &response.to_string());
        });
        let result = endpoint
            .with_effort(Effort::Max, false)
            .for_chat(1024)
            .stream_measured(model, turns(), Arc::default(), false, |_| {});
        server.join().unwrap();
        result.unwrap();
    }
}

#[test]
fn only_ephemeral_explicit_approved_endpoints_can_send_remote_requests() {
    assert_eq!(Provider::default(), Provider::Local);
    for provider in Provider::ALL {
        let base = provider.default_base();
        validate_endpoint(provider, base).unwrap();
        if provider == Provider::Local {
            assert!(Endpoint::confirm_remote(provider, "https://provider.test", KEY).is_err());
            continue;
        }
        assert!(Endpoint::local(base, KEY).is_err());
        assert!(super::super::models_with_key(base, KEY).is_err());
        let ep = Endpoint::confirm_remote(provider, base, KEY).unwrap();
        assert_eq!(ep.provider(), provider);
        assert_eq!(ep.base(), base);
        for bad_key in [
            "",
            " ",
            " leading",
            "line\r\nX-Other: value",
            &"x".repeat(4097),
        ] {
            assert!(Endpoint::confirm_remote(provider, base, bad_key).is_err());
        }
        assert_eq!(
            ep.models(Arc::new(AtomicBool::new(true))).unwrap_err(),
            CANCELLED
        );
    }
    for base in [
        "https://localhost:443/",
        "http://provider.test/v1",
        "https://127.0.0.1/v1",
        "https://[::1]/",
        "https://provider.test:0/",
        "https://provider.test:65536/",
        "https://key@provider.test/v1",
        "https://provider.test@other.test/",
        "https://provider.test/path?k=secret",
        "https://provider.test/path#secret",
        "https://provider.test/path\\other",
        "https://provider.test/../messages",
        "https://provider.test/%2fsecret",
        "https://provider.test//",
        "https://x.local/",
        "https://provider.test\r\nX-Test: T",
        "https://provider.test./",
    ] {
        assert!(
            validate_endpoint(Provider::OpenAi, base).is_err(),
            "{base:?}"
        );
    }
}

#[test]
fn versions_prefixes_and_model_ids_cannot_override_recipient_or_query() {
    for (provider, base, path) in [
        (
            Provider::Anthropic,
            "https://provider.test/proxy/v1/messages",
            "/proxy/v1/messages",
        ),
        (
            Provider::Anthropic,
            "https://provider.test/anthropic/",
            "/anthropic/v1/messages",
        ),
        (
            Provider::Anthropic,
            "https://provider.test/proxy/V1/",
            "/proxy/V1/messages",
        ),
        (
            Provider::OpenAi,
            "https://api.deepseek.com/v1/",
            "/v1/chat/completions",
        ),
        (
            Provider::OpenAi,
            "https://gateway.test:8443/router/v2",
            "/router/v2/chat/completions",
        ),
        (
            Provider::Responses,
            "https://provider.test/v1",
            "/v1/responses",
        ),
        (
            Provider::Gemini,
            "https://provider.test/v1beta/",
            "/v1beta/models/demo-4:streamGenerateContent?alt=sse",
        ),
    ] {
        let endpoint = Endpoint::confirm_remote(provider, base, KEY).unwrap();
        let req = endpoint.build_request(Some((MODEL, vec![])), true).unwrap();
        assert_eq!(req.uri().to_string(), path);
        assert_eq!(endpoint.base(), base);
        let sensitive: Vec<_> = req
            .headers()
            .iter()
            .filter(|(_, v)| v.is_sensitive())
            .collect();
        assert_eq!(sensitive.len(), 1);
        assert!(!format!("{:?}", req.headers()).contains(KEY));
    }
    for bad in [
        "../escape",
        "//attacker.test",
        "key?secret",
        "models/../evil",
        "models/a/b",
        "%2f",
        ":generateContent",
    ] {
        assert!(protocol::gemini_id(bad).is_err());
    }
}

#[test]
fn model_lists_use_provider_auth_filter_and_deduplicate() {
    for (provider, path) in [
        (Provider::OpenAi, "GET /v1/models"),
        (Provider::Responses, "GET /v1/models"),
        (Provider::Anthropic, "GET /v1/models?limit=1000"),
        (Provider::Gemini, "GET /v1beta/models?pageSize=1000"),
    ] {
        let (ep, server) = serve(provider, path, move |socket, body| {
            assert!(body.is_empty());
            if provider == Provider::Gemini {
                send(
                    socket,
                    r#"{"models":[{"name":"models/demo-4","supportedGenerationMethods":["generateContent"]},{"name":"models/emb","supportedGenerationMethods":["embedContent"]}]}"#,
                );
            } else {
                send(socket, r#"{"data":[{"id":"demo-4"},{"id":"demo-4"}]}"#);
            }
        });
        let names = ep.models(Arc::default());
        server.join().unwrap();
        assert_eq!(names.unwrap(), [MODEL]);
    }
}

#[test]
fn tls_streams_read_only_visible_deltas_and_normalize_cache_denominators() {
    for (provider, path, events) in [
        (
            Provider::OpenAi,
            "POST /v1/chat/completions",
            vec![
                json!({"choices":[{"delta":{"reasoning_content":"hidden"}}]}),
                json!({"choices":[{"delta":{"content":"你好"},"finish_reason":"stop"}]}),
                json!({"choices":[],"usage":{"prompt_tokens":100,"prompt_cache_hit_tokens":70,"prompt_cache_miss_tokens":30}}),
            ],
        ),
        (
            Provider::Responses,
            "POST /v1/responses",
            vec![
                json!({"type":"response.reasoning_summary_text.delta","delta":"hidden"}),
                json!({"type":"response.output_text.delta","delta":"你好"}),
                json!({"type":"response.output_text.done","text":"你好"}),
                json!({"type":"response.completed","response":{"status":"completed","usage":{"input_tokens":100,"input_tokens_details":{"cached_tokens":70}},
            "output":[{"type":"message","content":[{"type":"output_text","text":"你好"}]}]}}),
            ],
        ),
        (
            Provider::Anthropic,
            "POST /v1/messages",
            vec![
                json!({"type":"message_start","message":{"usage":{"input_tokens":23,"cache_read_input_tokens":70,"cache_creation_input_tokens":7}}}),
                json!({"type":"ping"}),
                json!({"type":"content_block_start","index":0,"content_block":{"type":"thinking","thinking":"hidden"}}),
                json!({"type":"content_block_delta","index":0,"delta":{"type":"thinking_delta","thinking":"hidden"}}),
                json!({"type":"content_block_stop","index":0}),
                json!({"type":"content_block_start","index":1,"content_block":{"type":"text","text":""}}),
                json!({"type":"content_block_delta","index":1,"delta":{"type":"text_delta","text":"你好"}}),
                json!({"type":"content_block_stop","index":1}),
                json!({"type":"message_delta","delta":{"stop_reason":"end_turn"},"usage":{"output_tokens":2}}),
                json!({"type":"message_stop"}),
            ],
        ),
        (
            Provider::Gemini,
            "POST /v1beta/models/demo-4:streamGenerateContent?alt=sse",
            vec![
                json!({"candidates":[{"content":{"parts":[{"text":"hidden","thought":true},{"text":"你好"}]}}]}),
                json!({"candidates":[{"finishReason":"STOP"}],"usageMetadata":{"promptTokenCount":100,"cachedContentTokenCount":70}}),
                json!({"candidates":[{"content":{"parts":[{"thoughtSignature":"private"}]}}],"usageMetadata":{"candidatesTokenCount":1}}),
            ],
        ),
    ] {
        let (ep, server) = serve(provider, path, move |socket, body| {
            let request: Value = serde_json::from_slice(&body).unwrap();
            match provider {
                Provider::OpenAi => {
                    assert_eq!(request["messages"], Value::Array(turns()));
                    assert_eq!(request["stream_options"]["include_usage"], true);
                }
                Provider::Responses => {
                    assert_eq!(request["input"], Value::Array(turns()));
                    assert_eq!(request["store"], false);
                }
                Provider::Anthropic => {
                    assert_eq!(request["system"], "指示");
                    assert_eq!(request["messages"], Value::Array(turns()[1..].to_vec()));
                    assert_eq!(request["max_tokens"], 4096);
                    assert!(request.get("cache_control").is_none());
                }
                Provider::Gemini => {
                    assert_eq!(request["systemInstruction"]["parts"][0]["text"], "指示");
                    assert_eq!(request["contents"][1]["role"], "model");
                    assert_eq!(request["contents"][2]["parts"][0]["text"], "丙");
                    assert!(request.get("model").is_none());
                }
                Provider::Local => unreachable!(),
            }
            if provider != Provider::OpenAi {
                assert!(request.get("stream_options").is_none());
            }
            let mut data = events
                .into_iter()
                .map(|e| format!("data: {e}\r\n\r\n"))
                .collect::<String>();
            if provider == Provider::OpenAi {
                data.push_str("data: [DONE]\n\n");
            }
            send(socket, &data);
        });
        let mut text = Vec::new();
        let result = ep.stream_measured(MODEL, turns(), Arc::default(), true, |s| text.push(s));
        server.join().unwrap();
        assert_eq!(
            result.unwrap(),
            Some(CacheRead {
                input: 100,
                cached: 70
            })
        );
        assert_eq!(text, ["你好"]);
    }
}

#[test]
fn tls_mismatched_identity_never_receives_credentials() {
    let (ep, server) = tls(Provider::OpenAi, HOSTNAME, "wrong.test", |mut socket| {
        let mut byte = [0u8; 1];
        assert!(socket.read(&mut byte).is_err());
    });
    assert_eq!(ep.models(Arc::default()).unwrap_err(), TLS);
    server.join().unwrap();
}

#[test]
fn remote_redirect_cannot_forward_a_key_and_server_errors_cannot_echo_it() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let address = listener.local_addr().unwrap();
    for status in ["307 Moved", "401 Unauthorized", "429 Too Many Requests"] {
        let (ep, server) = serve(
            Provider::Anthropic,
            "GET /v1/models?limit=1000",
            move |socket, _| {
                write!(socket,"HTTP/1.1 {status}\r\nLocation: http://{address}/stolen\r\n\r\nprivate-prompt {KEY}").unwrap();
            },
        );
        let err = ep.models(Arc::default()).unwrap_err();
        server.join().unwrap();
        assert!(!err.contains(KEY) && !err.contains("private-prompt"));
        if status.starts_with("307") {
            assert!(err.contains("重定向"));
        }
        assert_eq!(
            listener.accept().unwrap_err().kind(),
            std::io::ErrorKind::WouldBlock
        );
    }
}

#[test]
fn remote_stop_interrupts_waiting_headers_and_closes_tls_socket() {
    let cancel = Arc::new(AtomicBool::new(false));
    let signal = cancel.clone();
    let (ep, server) = serve(Provider::Responses, "GET /v1/models", move |socket, _| {
        signal.store(true, Ordering::Release);
        // Transport must be torn down even before an HTTP response begins.
        assert_eq!(socket.sock.read(&mut [0u8; 1]).unwrap(), 0);
    });
    let result = ep.models(cancel);
    server.join().unwrap();
    assert_eq!(result.unwrap_err(), CANCELLED);
}

#[test]
fn cancel_between_parts_in_one_native_provider_event() {
    let cancel = Arc::new(AtomicBool::new(false));
    let (ep, server) = serve(
        Provider::Gemini,
        "POST /v1beta/models/demo-4:streamGenerateContent?alt=sse",
        |socket, _| {
            let payload = json!({"candidates":[{"content":{"parts":[{"text":"第一"},{"text":"第二"}]},"finishReason":"STOP"}]});
            send(socket, &format!("data: {payload}\n\n"));
        },
    );
    let mut output = Vec::new();
    let result = ep.stream_measured(MODEL, turns(), cancel.clone(), false, |text| {
        output.push(text);
        cancel.store(true, Ordering::Release);
    });
    server.join().unwrap();
    assert_eq!(result.unwrap_err(), CANCELLED);
    assert_eq!(output, ["第一"]);
}

#[test]
fn untrusted_message_fields_and_nontext_tools_cannot_escape_to_remote_protocols() {
    for provider in [
        Provider::OpenAi,
        Provider::Responses,
        Provider::Anthropic,
        Provider::Gemini,
    ] {
        let ep = Endpoint::confirm_remote(provider, "https://provider.test", KEY).unwrap();
        for bad in [
            vec![json!({"role":"assistant","content":"start"})],
            vec![json!({"role":"user","content":[{"type":"input_file","file_url":"file:///x"}]})],
            vec![json!({"role":"user","content":"x","tools":[]})],
            vec![
                json!({"role":"user","content":"a"}),
                json!({"role":"system","content":"b"}),
                json!({"role":"user","content":"c"}),
            ],
            vec![
                json!({"role":"tool","content":"x"}),
                json!({"role":"user","content":"y"}),
            ],
        ] {
            assert!(ep.payload(MODEL, bad, false).is_err());
        }
    }
}

#[test]
fn incomplete_native_streams_do_not_promote_partial_text() {
    for (provider, path, events) in [
        (
            Provider::Responses,
            "POST /v1/responses",
            vec![
                json!({"type":"response.output_text.delta","delta":"partial"}),
                json!({"type":"response.incomplete","response":{"status":"incomplete"}}),
            ],
        ),
        (
            Provider::Responses,
            "POST /v1/responses",
            vec![
                json!({"type":"response.output_text.delta","delta":"partial"}),
                json!({"type":"response.completed","response":{"status":"failed","error":{"message":KEY}}}),
            ],
        ),
        (
            Provider::Anthropic,
            "POST /v1/messages",
            vec![
                json!({"type":"message_start"}),
                json!({"type":"content_block_start","index":0,"content_block":{"type":"text","text":"partial"}}),
                json!({"type":"content_block_stop","index":0}),
                json!({"type":"message_delta","delta":{"stop_reason":"end_turn"}}),
                // Missing message_stop, even though a stop reason was sent.
            ],
        ),
        (
            Provider::Gemini,
            "POST /v1beta/models/demo-4:streamGenerateContent?alt=sse",
            vec![json!({"candidates":[{"content":{"parts":[{"text":"partial"}]}}]})],
        ),
        (
            Provider::Gemini,
            "POST /v1beta/models/demo-4:streamGenerateContent?alt=sse",
            vec![
                json!({"candidates":[{"finishReason":"MAX_TOKENS","content":{"parts":[{"thoughtSignature":"private"},{"text":"partial"}]}}]}),
            ],
        ),
        (
            Provider::Gemini,
            "POST /v1beta/models/demo-4:streamGenerateContent?alt=sse",
            vec![
                json!({"candidates":[{"finishReason":"STOP","content":{"parts":[{"text":"partial"},{"thoughtSignature":"private","functionCall":{"name":"unsupported"}}]}}]}),
            ],
        ),
        (
            Provider::Gemini,
            "POST /v1beta/models/demo-4:streamGenerateContent?alt=sse",
            vec![
                json!({"candidates":[{"content":{"parts":[{"text":"partial"}]}}]}),
                json!({"candidates":[{"finishReason":"SAFETY"}]}),
            ],
        ),
    ] {
        let (ep, server) = serve(provider, path, move |socket, _| {
            let data = events
                .into_iter()
                .map(|e| format!("data: {e}\n\n"))
                .collect::<String>();
            send(socket, &data);
        });
        let mut output = String::new();
        let result = ep.stream_measured(MODEL, turns(), Arc::default(), false, |text| {
            output.push_str(&text)
        });
        server.join().unwrap();
        assert!(!result.unwrap_err().contains(KEY));
        assert_eq!(output, "partial");
    }
}

#[test]
fn revoking_approval_interrupts_streams_and_prevents_reuse_by_clones() {
    let (ep, server) = serve(Provider::Responses, "POST /v1/responses", |socket, _| {
        let first = json!({"type":"response.output_text.delta","delta":"first"});
        let second = json!({"type":"response.output_text.delta","delta":"second"});
        send(socket, &format!("data: {first}\n\ndata: {second}\n\n"));
    });
    let worker = ep.clone();
    let mut output = Vec::new();
    let result = worker.stream_measured(MODEL, turns(), Arc::default(), false, |text| {
        output.push(text);
        ep.revoke();
    });
    server.join().unwrap();
    assert_eq!(result.unwrap_err(), CANCELLED);
    assert_eq!(output, ["first"]);
    assert_eq!(worker.models(Arc::default()).unwrap_err(), CANCELLED);
    assert_eq!(ep.models(Arc::default()).unwrap_err(), CANCELLED);
}

#[test]
fn complete_json_fallback_obeys_protocol_status_and_unknown_cache_counts() {
    for (provider, path, document) in [
        (
            Provider::Anthropic,
            "POST /v1/messages",
            json!({
                "stop_reason":"end_turn","content":[{"type":"thinking","thinking":"hidden"},{"type":"text","text":"reply"}],
                "usage":{"input_tokens":50,"cache_read_input_tokens":0,"magpie_cache_unknown":true}
            }),
        ),
        (
            Provider::Responses,
            "POST /v1/responses",
            json!({
                "status":"completed","output":[{"type":"message","content":[{"type":"output_text","text":"reply"}]}],
                "usage":{"input_tokens":5,"input_tokens_details":{"cached_tokens":6}}
            }),
        ),
        (
            Provider::Gemini,
            "POST /v1beta/models/demo-4:streamGenerateContent?alt=sse",
            json!({
                "candidates":[{"content":{"parts":[{"text":"reply"}]},"finishReason":"STOP"}],
                "usageMetadata":{"promptTokenCount":50}
            }),
        ),
    ] {
        let (ep, server) = serve(provider, path, move |socket, _| {
            send(socket, &document.to_string())
        });
        let mut text = String::new();
        let result =
            ep.stream_measured(MODEL, turns(), Arc::default(), false, |s| text.push_str(&s));
        server.join().unwrap();
        assert_eq!(text, "reply");
        assert_eq!(result.unwrap(), None);
    }
}

#[test]
fn remote_done_marker_alone_cannot_commit_a_truncated_reply() {
    for finish in [None, Some(1), Some(0)] {
        let (endpoint, worker) = serve(
            Provider::OpenAi,
            "POST /v1/chat/completions",
            move |socket, _| {
                let text = json!({"choices":[{"index":0,"delta":{"content":"部分"}}]});
                let mut body = format!("data: {text}\n\n");
                if let Some(index) = finish {
                    let stop =
                        json!({"choices":[{"index":index,"delta":{},"finish_reason":"stop"}]});
                    body.push_str(&format!("data: {stop}\n\n"));
                }
                let usage =
                    json!({"choices":[],"usage":{"prompt_tokens":20,"prompt_cache_hit_tokens":10}});
                body.push_str(&format!("data: {usage}\n\ndata: [DONE]\n\n"));
                send(socket, &body);
            },
        );
        let mut output = String::new();
        let result = endpoint.stream_measured(MODEL, turns(), Arc::default(), true, |piece| {
            output.push_str(&piece)
        });
        worker.join().unwrap();
        assert_eq!(output, "部分");
        if finish == Some(0) {
            assert_eq!(
                result.unwrap(),
                Some(CacheRead {
                    input: 20,
                    cached: 10
                })
            );
        } else {
            assert!(result.is_err());
        }
    }
}
