//! Actual HTTP/TLS, tool proposals, callbacks and final answers over disposable
//! loopback peers. No external model, access token or browser commands are used.
use super::*;
use Provider::{Anthropic, Gemini, OpenAi, Responses};

const REMOTE: [Provider; 4] = [OpenAi, Responses, Anthropic, Gemini];

fn path(provider: Provider) -> &'static str {
    match provider {
        Responses => "POST /v1/responses",
        Anthropic => "POST /v1/messages",
        Gemini => "POST /v1beta/models/demo-4:generateContent",
        OpenAi => "POST /v1/chat/completions",
        _ => unreachable!(),
    }
}

fn definitions() -> Vec<Value> {
    ["list_tabs","get_visible_page_structure","get_page_text","get_interactive_snapshot","get_element_info"]
        .into_iter().map(|name|{
            let schema=if name=="list_tabs" {json!({"type":"object","properties":{},"additionalProperties":false})}
                else {json!({"type":"object","properties":{"tabId":{"type":"integer"}},"required":["tabId"],"additionalProperties":false})};
            json!({"type":"function","function":{"name":name,"description":"Read after approval","parameters":schema}})
        }).collect()
}

fn sequence(
    provider: Provider,
    count: usize,
    mut respond: impl FnMut(usize, Value) -> Value + Send + 'static,
) -> (Endpoint, thread::JoinHandle<()>) {
    let mut ep = Endpoint::confirm_remote(provider, "https://provider.test", KEY).unwrap();
    let Route::Remote(remote) = &mut ep.route else {
        unreachable!()
    };
    let (peer, server) = fixture::tls_sequence(HOSTNAME, count, move |i, mut socket| {
        let body = read_request(&mut socket, provider, HOSTNAME, path(provider));
        let request = serde_json::from_slice(&body).unwrap();
        send(&mut socket, &respond(i, request).to_string());
    });
    remote.target.fixture = Some(peer);
    (ep.for_chat(768), server)
}

// Round zero contains two parallel proposals. Round one must retain the exact
// signed context and the ordered results, then allow a fresh, reviewed request.
fn response(p: Provider, round: usize) -> Value {
    let mut blocks = Vec::new();
    let calls: &[(&str, &str)] = match round {
        0 => &[("a", "list_tabs"), ("b", "get_visible_page_structure")],
        1 => &[("c", "get_page_text")],
        _ => &[],
    };
    for (id, name) in calls {
        let args = if *name == "list_tabs" {
            json!({})
        } else {
            json!({"tabId":7})
        };
        blocks.push(match p {
            OpenAi=>json!({"id":id,"type":"function","function":{"name":name,"arguments":args.to_string()}}),
            Responses=>json!({"type":"function_call","id":"ignored","call_id":id,"name":name,"arguments":args.to_string()}),
            Anthropic=>json!({"type":"tool_use","id":id,"name":name,"input":args}),
            Gemini if *id=="a"=>json!({"functionCall":{"id":id,"name":name},"thoughtSignature":"signed"}),
            Gemini=>json!({"functionCall":{"name":name,"args":args}}),
            _=>unreachable!(),
        });
    }
    let done = calls.is_empty();
    match p {
        OpenAi => json!({"choices":[{"index":0,"finish_reason":if done{"stop"}else{"tool_calls"},
            "message":{"role":"assistant","content":done.then_some("done"),"tool_calls":blocks}}],
            "usage":{"prompt_tokens":10,"prompt_tokens_details":{"cached_tokens":3}}}),
        Responses => {
            if done {
                blocks.push(json!({"type":"message","role":"assistant","content":[{"type":"output_text","text":"done"}]}))
            } else {
                blocks.insert(
                    0,
                    json!({"type":"reasoning","encrypted_content":"opaque","summary":[]}),
                )
            }
            json!({"status":"completed","output":blocks,"usage":{"input_tokens":10,"input_tokens_details":{"cached_tokens":3}}})
        }
        Anthropic => {
            if done {
                blocks.push(json!({"type":"text","text":"done"}))
            } else {
                blocks.insert(
                    0,
                    json!({"type":"thinking","thinking":"private","signature":"signed"}),
                )
            }
            json!({"type":"message","role":"assistant","stop_reason":if done{"end_turn"}else{"tool_use"},
                "content":blocks,"usage":{"input_tokens":5,"cache_creation_input_tokens":2,"cache_read_input_tokens":3}})
        }
        Gemini => {
            if done {
                blocks.push(json!({"text":"done"}))
            } else {
                blocks.insert(0, json!({"thought":true,"text":"private"}))
            }
            json!({"candidates":[{"index":0,"finishReason":"STOP","content":{"role":"model","parts":blocks}}],
                "usageMetadata":{"promptTokenCount":10,"cachedContentTokenCount":3}})
        }
        _ => unreachable!(),
    }
}

fn check_result(p: Provider, body: &Value, denied: bool) {
    let (a, b) = match p {
        OpenAi => {
            let items = &body["messages"];
            assert_eq!(items[5]["tool_call_id"], "a");
            assert_eq!(items[6]["tool_call_id"], "b");
            (&items[5]["content"], &items[6]["content"])
        }
        Responses => {
            let items = &body["input"];
            assert_eq!(items[4]["encrypted_content"], "opaque");
            assert_eq!(items[7]["type"], "function_call_output");
            assert_eq!(items[7]["call_id"], "a");
            assert_eq!(items[8]["call_id"], "b");
            assert!(!body.to_string().contains("ignored"));
            (&items[7]["output"], &items[8]["output"])
        }
        Anthropic => {
            let items = &body["messages"];
            assert_eq!(items[3]["content"][0]["signature"], "signed");
            assert_eq!(items[4]["role"], "user");
            let blocks = &items[4]["content"];
            assert_eq!(blocks[0]["tool_use_id"], "a");
            assert_eq!(blocks[1]["tool_use_id"], "b");
            assert_eq!(blocks[1]["is_error"], denied);
            (&blocks[0]["content"], &blocks[1]["content"])
        }
        Gemini => {
            let items = &body["contents"];
            assert_eq!(items[3]["parts"][1]["thoughtSignature"], "signed");
            let parts = &items[4]["parts"];
            assert_eq!(parts[0]["functionResponse"]["id"], "a");
            assert_eq!(
                parts[1]["functionResponse"]["name"],
                "get_visible_page_structure"
            );
            assert!(parts[1]["functionResponse"].get("id").is_none());
            (
                &parts[0]["functionResponse"]["response"],
                &parts[1]["functionResponse"]["response"],
            )
        }
        _ => unreachable!(),
    };
    for (i, data) in [a, b].iter().enumerate() {
        let result: Value = if let Some(text) = data.as_str() {
            serde_json::from_str(text).unwrap()
        } else {
            (*data).clone()
        };
        assert_eq!(result["success"], !denied);
        if denied {
            assert_eq!(
                result["error_code"],
                if i == 0 {
                    "user_denied"
                } else {
                    "skipped_after_denial"
                }
            )
        }
    }
}

#[test]
fn remote_tools_round_trip_with_provider_specific_declarations_signatures_and_usage() {
    for provider in REMOTE {
        let (ep, server) = sequence(provider, 3, move |round, body| {
            if provider != Gemini {
                assert_eq!(body["stream"], false)
            }
            let tool = &body["tools"][0];
            match provider {
                OpenAi => {
                    assert_eq!(body["tools"], json!(definitions()));
                    assert_eq!(body["max_tokens"], 768);
                }
                Responses => {
                    assert_eq!(body["store"], false);
                    assert_eq!(body["max_output_tokens"], 768);
                    assert_eq!(tool["name"], "list_tabs");
                    assert_eq!(tool["strict"], false);
                    assert_eq!(body["include"], json!(["reasoning.encrypted_content"]));
                }
                Anthropic => {
                    assert_eq!(body["system"], "指示");
                    assert_eq!(body["max_tokens"], 768);
                    assert_eq!(tool["input_schema"]["type"], "object");
                }
                Gemini => {
                    assert_eq!(body["systemInstruction"]["parts"][0]["text"], "指示");
                    assert_eq!(body["generationConfig"]["maxOutputTokens"], 768);
                    assert_eq!(
                        tool["functionDeclarations"][0]["parametersJsonSchema"]["type"],
                        "object"
                    );
                    assert!(body.get("stream").is_none());
                }
                _ => unreachable!(),
            }
            if round > 0 {
                check_result(provider, &body, false)
            }
            response(provider, round)
        });
        let mut names = Vec::new();
        let mut answer = String::new();
        let result = ep.with_tools(
            MODEL,
            turns(),
            Arc::default(),
            definitions(),
            |name, args| {
                assert_eq!(
                    args,
                    if name == "list_tabs" {
                        json!({})
                    } else {
                        json!({"tabId":7})
                    }
                );
                names.push(name.to_owned());
                Ok(json!({"success":true}))
            },
            |s| answer += &s,
        );
        server.join().unwrap();
        assert_eq!(
            result.unwrap(),
            Some(CacheRead {
                input: 30,
                cached: 9
            })
        );
        assert_eq!(
            names,
            ["list_tabs", "get_visible_page_structure", "get_page_text"]
        );
        assert_eq!(answer, "done");
    }
}

#[test]
fn denial_skips_remaining_calls_and_the_final_response_cannot_rearm_tools() {
    for provider in REMOTE {
        let (ep, server) = sequence(provider, 2, move |round, body| {
            if round == 1 {
                assert!(body.get("tools").is_none());
                check_result(provider, &body, true);
            }
            response(provider, round)
        });
        let mut called = 0;
        let result = ep.with_tools(
            MODEL,
            turns(),
            Arc::default(),
            definitions(),
            |_, _| {
                called += 1;
                Ok(json!({"success":false,"error_code":"user_denied"}))
            },
            |_| panic!(),
        );
        server.join().unwrap();
        assert_eq!(called, 1);
        assert!(result.unwrap_err().contains("未获许可"));
    }
}

#[test]
fn malformed_or_mixed_authority_proposals_fail_atomically_before_callbacks() {
    for provider in REMOTE {
        // Hard protocol corruption still fails immediately on round 1 with 0 callbacks.
        for invalid in ["truncated", "duplicate"] {
            let mut proposal = response(provider, 0);
            let (second, finish) = match provider {
                OpenAi => (
                    &mut proposal["choices"][0]["message"]["tool_calls"][1],
                    "finish_reason",
                ),
                Responses => (&mut proposal["output"][2], "status"),
                Anthropic => (&mut proposal["content"][2], "stop_reason"),
                Gemini => (
                    &mut proposal["candidates"][0]["content"]["parts"][2],
                    "finishReason",
                ),
                _ => unreachable!(),
            };
            match invalid {
                "duplicate" => match provider {
                    Gemini => second["functionCall"]["id"] = json!("a"),
                    Responses => second["call_id"] = json!("a"),
                    _ => second["id"] = json!("a"),
                },
                "truncated" => match provider {
                    Gemini => proposal["candidates"][0][finish] = json!("MAX_TOKENS"),
                    OpenAi => proposal["choices"][0][finish] = json!("length"),
                    _ => proposal[finish] = json!("incomplete"),
                },
                _ => unreachable!(),
            }
            let (ep, server) = sequence(provider, 1, move |_, _| proposal.clone());
            let result = ep.with_tools(
                MODEL,
                turns(),
                Arc::default(),
                definitions(),
                |_, _| panic!(),
                |_| panic!(),
            );
            server.join().unwrap();
            assert!(!result.unwrap_err().contains("private"));
        }

        // Recoverable errors ("unauthorized" unknown tool & "nonobject" args) in
        // a mixed batch execute ZERO callbacks on the invalid batch, pair 1:1
        // structured recovery errors across ALL 4 remote providers (including
        // Gemini with omitted call_id on item 2), and recover cleanly on round 2.
        for recoverable in ["unauthorized", "nonobject"] {
            let mut bad = response(provider, 0);
            let second = match provider {
                OpenAi => &mut bad["choices"][0]["message"]["tool_calls"][1],
                Responses => &mut bad["output"][2],
                Anthropic => &mut bad["content"][2],
                Gemini => &mut bad["candidates"][0]["content"]["parts"][2],
                _ => unreachable!(),
            };
            let expected_code = match recoverable {
                "nonobject" => {
                    match provider {
                        Gemini => second["functionCall"]["args"] = json!([]),
                        Anthropic => second["input"] = json!([]),
                        Responses => second["arguments"] = json!("[]"),
                        _ => second["function"]["arguments"] = json!("[]"),
                    }
                    "invalid_arguments"
                }
                _ => {
                    match provider {
                        Gemini => second["functionCall"]["name"] = json!("private_unauthorized"),
                        OpenAi => second["function"]["name"] = json!("private_unauthorized"),
                        _ => second["name"] = json!("private_unauthorized"),
                    }
                    "unknown_tool"
                }
            };
            let bad_clone = bad.clone();
            let (ep, server) = sequence(provider, 3, move |round, body| {
                if round == 0 {
                    return bad_clone.clone();
                }
                if round == 1 {
                    let (r1_raw, r2_raw) = match provider {
                        OpenAi => (
                            &body["messages"][5]["content"],
                            &body["messages"][6]["content"],
                        ),
                        Responses => (&body["input"][7]["output"], &body["input"][8]["output"]),
                        Anthropic => (
                            &body["messages"][4]["content"][0]["content"],
                            &body["messages"][4]["content"][1]["content"],
                        ),
                        Gemini => {
                            let parts = &body["contents"][4]["parts"];
                            assert_eq!(parts[0]["functionResponse"]["id"], "a");
                            assert!(parts[1]["functionResponse"].get("id").is_none());
                            (
                                &parts[0]["functionResponse"]["response"],
                                &parts[1]["functionResponse"]["response"],
                            )
                        }
                        _ => unreachable!(),
                    };
                    let parse_v = |v: &Value| -> Value {
                        if let Some(s) = v.as_str() {
                            serde_json::from_str(s).unwrap()
                        } else {
                            v.clone()
                        }
                    };
                    let r1 = parse_v(r1_raw);
                    let r2 = parse_v(r2_raw);
                    assert_eq!(r1["error_code"], "batch_rejected_retry");
                    assert_eq!(r2["error_code"], expected_code);
                    assert_eq!(r2["retryable"], true);
                    return response(provider, 1);
                }
                response(provider, 2)
            });
            let mut names = Vec::new();
            let mut answer = String::new();
            ep.with_tools(
                MODEL,
                turns(),
                Arc::default(),
                definitions(),
                |name, _| {
                    names.push(name.to_owned());
                    Ok(json!({"success": true}))
                },
                |s| answer += &s,
            )
            .unwrap();
            server.join().unwrap();
            assert_eq!(names, ["get_page_text"]);
            assert_eq!(answer, "done");
        }
    }
}

#[test]
fn revocation_cancels_the_batch_and_rate_limiting_never_leaks_provider_details() {
    for provider in REMOTE {
        let (ep, server) = sequence(provider, 1, move |_, _| response(provider, 0));
        let mut called = 0;
        let result = ep.with_tools(
            MODEL,
            turns(),
            Arc::default(),
            definitions(),
            |_, _| {
                called += 1;
                ep.revoke();
                Ok(json!({"success":true}))
            },
            |_| panic!(),
        );
        server.join().unwrap();
        assert_eq!(called, 1);
        assert_eq!(result.unwrap_err(), CANCELLED);
        let (ep, server) = serve(provider, path(provider), |socket, _| {
            write!(
                socket,
                "HTTP/1.1 429 Too Many Requests\r\nContent-Length: 6\r\n\r\nsecret"
            )
            .unwrap();
            socket.flush().unwrap();
        });
        let result = ep.with_tools(
            MODEL,
            turns(),
            Arc::default(),
            definitions(),
            |_, _| panic!(),
            |_| panic!(),
        );
        server.join().unwrap();
        let error = result.unwrap_err();
        assert!(error.contains("限流") && !error.contains("secret"));
    }
}
