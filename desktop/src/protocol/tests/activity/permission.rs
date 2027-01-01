//! Provider-shaped ACP traffic. No helper process, account or model needed.
use super::*;

fn kimi(file: &str) -> (Value, Value) {
    let event = update(json!({
        "sessionUpdate":"tool_call","toolCallId":"turn:one","title":"Read",
        "kind":"read","status":"pending","content":[
            {"type":"content","content":{"type":"text","text":""}}
        ]
    }));
    let request = json!({
        "jsonrpc":"2.0","method":"session/request_permission","id":0,"params":{
            "sessionId":"owned","toolCall":{
                "toolCallId":"turn:one","title":"Read","locations":[{"path":file}],
                "content":[{"type":"content","content":{
                    "type":"text","text":"Requesting approval to Reading export.py"
                }}]
            },"options":[
                {"optionId":"approve_once","name":"Approve once","kind":"allow_once"},
                {"optionId":"approve_always","name":"Approve for this session","kind":"allow_always"},
                {"optionId":"reject","name":"Reject","kind":"reject_once"}
            ]
        }
    });
    (event, request)
}

fn opencode(file: &str) -> (Value, Value) {
    let event = update(json!({
        "sessionUpdate":"tool_call_update","toolCallId":"turn:one","title":"read",
        "kind":"read","status":"in_progress","locations":[{"path":file}],
        "rawInput":{"filePath":file,"offset":1,"limit":60}
    }));
    let request = json!({
        "jsonrpc":"2.0","method":"session/request_permission","id":7,"params":{
            "sessionId":"owned","toolCall":{
                "toolCallId":"turn:one","title":"read","kind":"read","status":"pending",
                "locations":[],"rawInput":{}
            },"options":[
                {"optionId":"once","name":"Allow once","kind":"allow_once"},
                {"optionId":"always","name":"Always allow","kind":"allow_always"},
                {"optionId":"reject","name":"Reject","kind":"reject_once"}
            ]
        }
    });
    (event, request)
}

#[test]
fn acp_kimi_and_opencode_single_read_must_be_approved_each_time() {
    let dir = fixture_project();
    let root = dir.path().canonicalize().unwrap();
    let cwd = root.to_str().unwrap();
    let target = root.join("export.py");
    std::fs::write(&target, "sample").unwrap();
    let path = target.to_str().unwrap();
    for ((event, request), option) in [(kimi(path), "approve_once"), (opencode(path), "once")] {
        let stop = Arc::new(AtomicBool::new(false));
        // Refusing terminates the current turn, ignoring even a later success.
        // A fresh explicit launch with the same file gets its own ticket.
        for allow in [false, true] {
            let activity = Activity::new(1, "desktop".into(), "project".into(), stop.clone());
            let mut m = start();
            m.incoming.extend([event.clone(), request.clone()]);
            if option == "approve_once" {
                m.incoming.push_back(update(json!({
                    "sessionUpdate":"tool_call_update","toolCallId":"turn:one",
                    "kind":"read","status":"in_progress","locations":[{"path":path}],
                    "rawInput":{"path":"export.py","line_offset":1,"n_lines":5,"max_chars":2000}
                })));
            }
            m.incoming.push_back(update(json!({
                "sessionUpdate":"tool_call_update","toolCallId":"turn:one","status":"completed"
            })));
            finish(&mut m, 3);
            let worker = answer(&activity, allow);
            let result = Context::default().run_observed(
                prompt(cwd),
                &mut m,
                Some(monitor(&activity, &stop)),
            );
            worker.join().unwrap();
            assert_eq!(m.sent.len(), 4);
            assert_eq!(m.sent[3]["id"], request["id"]);
            let outcome = &m.sent[3]["result"]["outcome"];
            if allow {
                assert_eq!(result.unwrap(), "answer");
                assert_eq!(outcome, &json!({"outcome":"selected","optionId":option}));
                assert!(activity.desktop_snapshot().lines[0].contains("export.py"));
            } else {
                assert!(result.unwrap_err().contains("未批准本次读取"));
                assert_eq!(outcome, &json!({"outcome":"cancelled"}));
                assert!(!m.incoming.is_empty());
            }
            assert_eq!(activity.denied(), !allow);
            assert!(activity.snapshot().pending.is_none());
            assert!(!activity.snapshot().lines.join(" ").contains("export.py"));
        }
    }
}

#[test]
fn acp_provider_permission_cannot_guess_a_missing_target_or_expand_it() {
    let dir = fixture_project();
    let root = dir.path().canonicalize().unwrap();
    let cwd = root.to_str().unwrap();
    let target = root.join("export.py");
    std::fs::write(&target, "sample").unwrap();
    std::fs::write(root.join("other.py"), "different").unwrap();
    let path = target.to_str().unwrap();
    let stop = Arc::new(AtomicBool::new(false));
    let mut cases = Vec::new();
    for (event, request) in [kimi(path), opencode(path)] {
        cases.push((None, request.clone()));
        let mut changed = request.clone();
        changed["params"]["toolCall"]["toolCallId"] = json!("turn:unknown");
        cases.push((Some(event.clone()), changed));
        let mut wider = request.clone();
        wider["params"]["options"][0]["scope"] = json!("session");
        cases.push((Some(event.clone()), wider));
        let mut altered = event.clone();
        altered["params"]["update"]["rawInput"] = json!({"filePath":path,"limit":"all"});
        cases.push((Some(altered), request.clone()));
        let mut different = event;
        different["params"]["update"]["rawInput"] = json!({"filePath":"other.py"});
        cases.push((Some(different), request));
    }
    for (key, value) in [
        ("title", json!("Glob")),
        ("locations", json!([])),
        (
            "content",
            json!([{"type":"content","content":{"type":"text","text":
            "Requesting approval to Reading other.py"}}]),
        ),
        (
            "content",
            json!([{"type":"content","content":{"type":"text","text":
            "Requesting approval to Reading export.py","command":"unexpected"}}]),
        ),
        (
            "content",
            json!([{"type":"content","content":{"type":"text","text":
            "Requesting approval to Reading export.py"}},{"type":"terminal","terminalId":"t"}]),
        ),
    ] {
        let (event, mut request) = kimi(path);
        request["params"]["toolCall"][key] = value;
        cases.push((Some(event), request));
    }
    let (mut event, request) = opencode(path);
    event["params"]["update"]["rawInput"] = json!({});
    cases.push((Some(event), request));
    for (event, request) in cases {
        let a = Activity::new(1, "desktop".into(), "project".into(), stop.clone());
        let mut m = start();
        m.incoming.extend(event);
        m.incoming.push_back(request);
        let mut observer = monitor(&a, &stop);
        observer.until = Instant::now() + Duration::from_millis(150);
        let err = Context::default()
            .run_observed(prompt(cwd), &mut m, Some(observer))
            .unwrap_err();
        assert!(err.contains("一次性许可不符") && a.denied());
        assert_eq!(
            m.sent[3]["result"]["outcome"],
            json!({"outcome":"cancelled"})
        );
    }
}
