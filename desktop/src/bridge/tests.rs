use super::protocol::*;
use serde_json::{Value, json};

fn fixture() -> Value {
    json!({
        "capability_id":"a".repeat(32),
        "secret":"ab".repeat(32),
        "protocol_version":1,
        "issued_method_set_version":10,
        "url":"ws://127.0.0.1:1234/desktop"
    })
}

fn grant() -> Grant {
    Grant::parse(fixture().to_string().as_bytes()).unwrap()
}

fn challenge() -> Value {
    json!({"type":"desktop.challenge","capability_id":"a".repeat(32),
        "connection_id":"b".repeat(32),"protocol_version":1,"nonce":"c".repeat(64)})
}

#[test]
fn bootstrap_is_flat_versioned_bounded_and_loopback_only() {
    assert_eq!(grant().port, 1234);
    for patch in [
        json!({"protocol_version":true}),
        json!({"issued_method_set_version":9}),
        json!({"parent_handle":"1"}),
        json!({"secret":"AB".repeat(32)}),
        json!({"secret":"00".repeat(31)}),
        json!({"capability_id":"a".repeat(33)}),
        json!({"url":"ws://127.0.0.1:0/desktop"}),
        json!({"url":"ws://127.0.0.1:65536/desktop"}),
        json!({"url":"ws://localhost:12/desktop"}),
        json!({"url":"ws://127.0.0.1:12/desktop?x"}),
        json!({"url":"ws://127.0.0.1:12@invalid:7/desktop"}),
        json!({"url":"ws://127.0.0.1:12/"}),
    ] {
        let mut raw = fixture();
        raw.as_object_mut()
            .unwrap()
            .extend(patch.as_object().unwrap().clone());
        assert!(Grant::parse(raw.to_string().as_bytes()).is_none());
    }
    let duplicate = fixture()
        .to_string()
        .replacen('{', r#"{"protocol_vers\u0069on":1,"#, 1);
    assert!(Grant::parse(duplicate.as_bytes()).is_none());
    let mut padded = fixture().to_string().into_bytes();
    padded.resize(BOOT_MAX, b' ');
    assert!(Grant::parse(&padded).is_some());
    padded.push(b' ');
    assert!(Grant::parse(&padded).is_none());
}

#[test]
fn challenge_matches_node_create_hmac_and_rejects_other_principals() {
    assert_eq!(
        grant()
            .hello(&json!({"type":"desktop.challenge.request"}))
            .unwrap(),
        json!({"type":"desktop.hello","capability_id":"a".repeat(32),"protocol_version":1})
    );
    assert!(
        grant()
            .hello(&json!({"type":"desktop.challenge.request","id":"x"}))
            .is_none()
    );
    // Independent Node crypto.createHmac("sha256", rawKey).update(JSON.stringify(...)).
    assert_eq!(
        grant().prove(&challenge()).unwrap(),
        json!({"type":"desktop.authenticate","capability_id":"a".repeat(32),"protocol_version":1,
            "proof":"540d9aef60092569892311275248f8d967990f12c9edd0ec97f1112547b7c681"})
    );
    for (field, bad) in [
        ("nonce", json!("a".repeat(63))),
        ("capability_id", json!("d".repeat(32))),
        ("connection_id", json!("F".repeat(32))),
        ("other", json!(1)),
        ("protocol_version", json!(true)),
    ] {
        let mut ch = challenge();
        ch[field] = bad;
        assert!(grant().prove(&ch).is_none());
    }
    let valid =
        json!({"type":"desktop.ready","protocol_version":1,"conversation_font_size":"small"});
    assert_eq!(ready(&valid), Some(valid));
    assert!(ready(&challenge()).is_none());
    assert!(ready(&json!({"type":"desktop.ready","protocol_version":1,"conversation_font_size":"small","secret":"x"})).is_none());
}

#[test]
fn duplicate_decoded_keys_cannot_disguise_a_control_frame() {
    for raw in [
        r#"{"type":"desktop.close","t\u0079pe":"thread.list"}"#,
        r#"{"type":"desktop.close"} {}"#,
        r#"{"type":null}"#,
        r#"[]"#,
    ] {
        assert!(decode(raw).is_none());
    }
    assert!(decode(r#"{"type":"thread.list","threads":[{"title":"合成数据"}]}"#).is_some());
}

fn one(session: &mut Session, frame: Value) -> Value {
    let [out]: [Value; 1] = session.submit(frame).unwrap().try_into().unwrap();
    out
}

fn catalog(s: &mut Session, kind: &str) {
    let action = format!("{kind}.list");
    let field = if kind == "skill" { "skills" } else { "docs" };
    let req = one(s, json!({"type":action,"id":"catalog"}));
    s.receive(json!({"type":action,"id":req["id"],"truncated":false,
        (field):[{"id":"chosen","name":"sample","title":"示例","description":"合成数据"}]}))
        .unwrap();
}

fn bind(s: &mut Session) {
    let req = one(
        s,
        json!({"type":"desktop.workspace.state","id":"state","thread_id":"fixture"}),
    );
    s.receive(json!({"type":"desktop.workspace.state.result","thread_id":"fixture","id":req["id"],"ok":true,
        "state":{"module":"enabled","activity":"idle","bound":true,"display_name":"test","revision":"a".repeat(64)}})).unwrap();
}

fn listing(s: &mut Session, path: &str, entries: Value) {
    let mut req = json!({"type":"desktop.workspace.list","id":"list","thread_id":"fixture","revision":"a".repeat(64)});
    if path != "." {
        req["path"] = json!(path);
    }
    let wire = one(s, req);
    s.receive(json!({"type":"desktop.workspace.list.result","id":wire["id"],"thread_id":"fixture","ok":true,
        "path":path,"entries":entries,"revision":"a".repeat(64),"truncated":false})).unwrap();
}

#[test]
fn supported_requests_are_a_subset_of_the_issued_renderer_methods() {
    // The fixture expands the issuer's read methods into the renderer set.
    // It is test data only. Session::submit still enforces its own narrower policy.
    let contract: Value = serde_json::from_str(include_str!(
        "../../tests/fixtures/desktop-capabilities.json"
    ))
    .unwrap();
    assert_eq!(contract["method_set_version"], METHOD_VERSION);
    let issued = contract["renderer_methods"].as_array().unwrap();
    let renderer: std::collections::HashSet<_> = issued
        .iter()
        .map(|method| method.as_str().unwrap())
        .collect();
    assert_eq!(renderer.len(), issued.len(), "duplicate renderer method");
    assert_eq!(renderer.len(), 41);
    let native_only = [
        "desktop.confirmation.decision",
        "desktop.workspace.picker.result",
        "desktop.browser.retire",
    ];
    assert_eq!(contract["native_only_methods"], json!(native_only));
    for method in native_only {
        assert!(!renderer.contains(method), "{method} is controller-only");
        assert!(
            Session::default()
                .submit(json!({"type":method,"id":"view"}))
                .is_none(),
            "renderer submitted {method}"
        );
    }
    let thread = json!({"thread_id":"fixture"});
    let samples = [
        ("system.ping", json!({})),
        ("thread.list", json!({})),
        ("thread.search", json!({"query":"词","limit":20})),
        ("thread.peek", thread.clone()),
        ("desktop.thread.open", thread.clone()),
        ("desktop.thread.create", json!({})),
        (
            "desktop.chat.send",
            json!({"thread_id":"fixture","message":"hello"}),
        ),
        (
            "desktop.chat.stop",
            json!({"thread_id":"fixture","run_id":"send"}),
        ),
        ("mcp.list", json!({})),
        ("skill.list", json!({})),
        ("knowledge.list", json!({})),
        (
            "desktop.resource.read",
            json!({"kind":"knowledge","resource_id":"chosen"}),
        ),
        ("desktop.thread.metadata.edit", thread.clone()),
        (
            "desktop.thread.metadata.save",
            json!({"thread_id":"fixture","payload_json":"{\"alias\":\"合成\"}"}),
        ),
        ("desktop.browser.status", json!({})),
        ("desktop.browser.tasks", thread.clone()),
        ("desktop.workspace.state", thread.clone()),
        (
            "desktop.workspace.list",
            json!({"thread_id":"fixture","revision":"a".repeat(64)}),
        ),
        (
            "desktop.workspace.read",
            json!({"thread_id":"fixture","path":"sample","revision":"a".repeat(64)}),
        ),
        ("desktop.archive.list", json!({"query":"归档"})),
        ("desktop.archive.state", thread),
        (
            "desktop.archive.set",
            json!({"thread_id":"fixture","archived":false,"revision":"b".repeat(64)}),
        ),
    ];
    for (method, mut frame) in samples {
        assert!(renderer.contains(method), "unissued method {method}");
        let mut session = Session::default();
        if method == "desktop.resource.read" {
            catalog(&mut session, "knowledge");
        }
        if matches!(method, "desktop.workspace.list" | "desktop.workspace.read") {
            bind(&mut session);
        }
        if method == "desktop.workspace.read" {
            listing(
                &mut session,
                ".",
                json!([{"name":"sample","path":"sample","type":"file","readable":true}]),
            );
        }
        if method == "desktop.chat.stop" {
            one(
                &mut session,
                json!({"type":"desktop.chat.send","thread_id":"fixture","message":"test","id":"send"}),
            );
        }
        frame["type"] = json!(method);
        frame["id"] = json!("view");
        let mut extra = frame.clone();
        extra["approved"] = json!(true);
        assert!(session.submit(extra).is_none());
        let wire = one(&mut session, frame);
        assert_eq!(wire["type"], method);
        assert_ne!(wire["id"], "view");
    }
}

#[test]
fn renderer_cannot_impersonate_controller_or_send_invalid_frames() {
    let mut s = Session::default();
    for frame in [
        json!({"type":"desktop.confirmation.decision","confirmation_id":"a".repeat(32),
            "action_digest":"b".repeat(64),"thread_id":"fixture","approved":true}),
        json!({"type":"desktop.workspace.picker.result","request_id":"a","thread_id":"fixture",
            "revision":"b".repeat(64),"pick_id":"c".repeat(32),"outcome":"selected","path":"/"}),
        json!({"type":"desktop.confirmation.decision","id":"a","approved":true}),
        json!({"type":"desktop.workspace.picker.result","id":"a","path":"/"}),
        json!({"type":"desktop.browser.retire","context_request_id":"a","scope":"all"}),
        json!({"type":"desktop.authenticate","id":"a"}),
        json!({"type":"desktop.close","id":"a"}),
        json!({"type":"desktop.terminal.open","id":"a","thread_id":"fixture"}),
        json!({"type":"thread.search","id":"a","query":"🐱".repeat(61)}),
        json!({"type":"thread.search","id":"a","query":"","limit":true}),
        json!({"type":"thread.search","id":"a","query":"","limit":21}),
        json!({"type":"thread.list","id":""}),
        json!({"type":"thread.list","id":"a","secret":"x"}),
        json!({"type":"desktop.thread.open","id":"a","thread_id":"../x"}),
        json!({"type":"desktop.chat.send","id":"a","thread_id":"x","message":{"content":"nested"}}),
        json!({"type":"desktop.archive.set","id":"a","thread_id":"x","revision":"a".repeat(64),"archived":1}),
    ] {
        assert!(s.submit(frame).is_none());
    }
    let request = one(&mut s, json!({"type":"thread.list","id":"view"}));
    for ty in [
        "desktop.confirmation.request",
        "desktop.confirmation.resolved",
        "desktop.workspace.picker.request",
        "desktop.challenge",
        "desktop.ready",
        "desktop.close",
        "desktop.window",
        "desktop.error",
        "mcp.list",
    ] {
        assert!(
            s.receive(json!({"type":ty,"id":request["id"],"action_json":"private"}))
                .is_none()
        );
    }
    let result = json!({"type":"thread.list","id":request["id"],"threads":[]});
    assert_eq!(s.receive(result.clone()).unwrap()["id"], "view");
    assert!(s.receive(result).is_none());
}

#[test]
fn only_the_latest_query_and_matching_thread_reach_the_view() {
    let mut s = Session::default();
    let open = |thread: &str| json!({"type":"desktop.thread.open","id":"same","thread_id":thread});
    let old = one(&mut s, open("first"));
    let current = one(&mut s, open("next"));
    let reply = |req: &Value, thread: &str| json!({"type":"desktop.thread.open.result","thread_id":thread,"id":req["id"],"owned_run_id":"unknown"});
    assert!(s.receive(reply(&old, "first")).is_none());
    assert!(s.receive(reply(&current, "first")).is_none());
    assert_eq!(
        s.receive(reply(&current, "next")).unwrap()["owned_run_id"],
        Value::Null
    );
    assert!(
        Session::default()
            .receive(reply(&current, "next"))
            .is_none()
    );
}

#[test]
fn run_ids_are_bound_to_thread_and_retired_only_at_terminal() {
    let mut s = Session::default();
    let send = json!({"type":"desktop.chat.send","id":"draft","thread_id":"one","message":"你好"});
    let native = one(&mut s, send.clone())["id"].clone();
    let event = |kind: &str, thread: &str, run: &Value| json!({"type":"desktop.chat.event","id":native,"thread_id":thread,"run_id":run,"kind":kind});
    assert!(s.receive(event("snapshot", "two", &native)).is_none());
    assert!(
        s.receive(event("snapshot", "one", &json!("stale")))
            .is_none()
    );
    assert!(s.receive(event("controller", "one", &native)).is_none());
    assert_eq!(
        s.receive(event("snapshot", "one", &native)).unwrap()["run_id"],
        "draft"
    );
    let stop = |thread: &str, run: &Value| json!({"type":"desktop.chat.stop","id":"cancel","thread_id":thread,"run_id":run});
    assert!(s.submit(stop("two", &json!("draft"))).is_none());
    assert!(s.submit(stop("one", &native)).is_none());
    assert_eq!(one(&mut s, stop("one", &json!("draft")))["run_id"], native);
    assert_eq!(
        s.receive(event("done", "one", &native)).unwrap()["id"],
        "draft"
    );
    assert!(s.submit(send.clone()).is_none());
    assert!(s.receive(event("terminal", "one", &native)).is_some());
    assert!(s.receive(event("terminal", "one", &native)).is_none());
    assert!(s.submit(stop("one", &json!("draft"))).is_none());
    assert_ne!(one(&mut s, send)["id"], native);
}

#[test]
fn browser_retirement_is_generated_by_the_host_and_precedes_thread_switch() {
    let mut s = Session::default();
    let tasks = one(
        &mut s,
        json!({"type":"desktop.browser.tasks","id":"view","thread_id":"one"}),
    );
    let sent = s
        .submit(json!({"type":"desktop.thread.open","id":"next","thread_id":"two"}))
        .unwrap();
    assert_eq!(
        sent[0],
        json!({"type":"desktop.browser.retire","context_request_id":tasks["id"],"scope":"all"})
    );
    assert_eq!(sent[1]["type"], "desktop.thread.open");
    assert!(
        s.receive(
            json!({"type":"desktop.browser.tasks.result","id":tasks["id"],"thread_id":"one"})
        )
        .is_none()
    );
}

/// Requires a synthetic issuer that provides a private bootstrap pipe.
/// No renderer automation or diagnostic command enters the production binary.
#[cfg(target_os = "macos")]
#[test]
#[ignore = "requires an isolated desktop issuer and a private stdin pipe"]
fn companion_dialog() {
    use crate::companion::Companion;
    use std::time::Duration;
    let (tx, rx) = super::start().unwrap();
    let mut client = Companion::default();
    let dispatch = |frames: Vec<Value>| {
        for frame in frames {
            tx.send(frame).unwrap();
        }
    };
    let mut opened = 0;
    let mut samples = Vec::new();
    let mut stopped = false;
    let mut checked = false;
    loop {
        let frame = rx.recv_timeout(Duration::from_secs(10)).unwrap();
        let requests = client.receive(frame.clone());
        dispatch(requests);
        match frame["type"].as_str().unwrap() {
            "desktop.offline" if opened == 0 && !client.online => return, // wrong-capability fixture
            "desktop.ready" => assert!(client.online),
            "thread.list" if client.selected.is_none() => {
                assert_eq!(client.threads[0].id, "fixture");
                dispatch(client.open("fixture"));
            }
            "desktop.thread.open.result" => {
                assert!(client.can_send());
                opened += 1;
                match opened {
                    1 => dispatch(client.send("第一轮")),
                    2 => {
                        assert_eq!(samples, ["示", "示例"]);
                        assert_eq!(client.messages.len(), 2);
                        assert_eq!(client.messages[1].content, "示例回复");
                        dispatch(client.send("第二轮"));
                    }
                    3 => {
                        assert!(stopped);
                        assert_eq!(client.messages.len(), 3);
                        assert_eq!(client.messages[2].content, "第二轮");
                        assert!(client.messages.iter().all(|m| !m.live));
                        tx.send(json!({"type":"system.ping","id":"history-confirmed"}))
                            .unwrap();
                    }
                    _ => panic!("unexpected reopen"),
                }
            }
            "desktop.chat.event" => match frame["kind"].as_str().unwrap() {
                "user" => {
                    let (thread, draft) = client.take_persisted().unwrap();
                    assert_eq!(thread, "fixture");
                    assert_eq!(
                        draft,
                        if opened == 1 {
                            "第一轮"
                        } else {
                            "第二轮"
                        }
                    );
                }
                "snapshot" => {
                    let last = client.messages.last().unwrap();
                    assert!(last.live);
                    if opened == 1 {
                        samples.push(last.content.clone());
                    } else {
                        assert_eq!(last.content, "等待停止");
                        let stop = client.stop();
                        assert_eq!(stop.len(), 1);
                        dispatch(stop);
                        assert!(client.stop().is_empty());
                    }
                }
                "assistant" => {
                    assert_eq!(client.messages.len(), 2);
                    assert!(!client.messages.last().unwrap().live);
                }
                "done" => assert!(client.is_busy()),
                "terminal" => {
                    assert_eq!(
                        frame["state"],
                        if opened == 1 {
                            "done"
                        } else {
                            "stopped_or_failed"
                        }
                    );
                    assert!(!client.is_sending());
                    assert!(!client.can_send()); // wait for canonical history
                }
                _ => panic!("unexpected chat event"),
            },
            "desktop.chat.stop.result" => {
                assert_eq!(frame["stopped"], true);
                stopped = true;
            }
            "system.pong" => {
                assert_eq!(frame["id"], "history-confirmed");
                checked = true;
            }
            "desktop.close" => {
                assert!(checked && !client.online && client.messages.is_empty());
                return;
            }
            "desktop.error" | "desktop.offline" => panic!("unexpected desktop failure"),
            _ => {}
        }
    }
}

#[test]
fn documents_require_a_listed_row_and_never_grant_edits_or_paths() {
    for kind in ["skill", "knowledge"] {
        let mut s = Session::default();
        let request =
            json!({"type":"desktop.resource.read","kind":kind,"id":"view","resource_id":"chosen"});
        assert!(s.submit(request.clone()).is_none());
        catalog(&mut s, kind);
        for (key, value) in [
            ("kind", "mcp"),
            ("id", "invalid/id"),
            ("resource_id", "unlisted"),
            ("type", "desktop.resource.update"),
            ("type", "desktop.resource.remove"),
        ] {
            let mut bad = request.clone();
            bad[key] = json!(value);
            assert!(s.submit(bad).is_none());
        }
        let wire = one(&mut s, request.clone());
        let mut reply = json!({"type":"desktop.resource.read.result","id":wire["id"],"ok":true,
            "internal":"private","doc":{"kind":kind,"resource_id":"other","title":"合成","description":"","tags":[],
            "text":"只读正文","complete":true,"truncated":false,"redacted":false,"builtin":false,
            "writable":true,"revision":"a".repeat(64),"read_only_reason":null,"source_file":"/private"}});
        assert_eq!(
            s.receive(reply.clone()).unwrap(),
            json!({"type":"desktop.error","id":"view","error_code":"DESKTOP_READ_FAILED"})
        );
        reply["doc"]["resource_id"] = json!("chosen");
        assert!(s.receive(reply.clone()).is_none());
        reply["id"] = one(&mut s, request.clone())["id"].take();
        let projected = s.receive(reply.clone()).unwrap();
        assert_eq!(
            projected,
            json!({"type":"desktop.resource.read.result","id":"view","ok":true,
            "doc":{"kind":kind,"resource_id":"chosen","title":"合成","description":"","tags":[],
                   "text":"只读正文","complete":true,"truncated":false,"redacted":false,"builtin":false}})
        );
        reply["id"] = one(&mut s, request.clone())["id"].take();
        one(
            &mut s,
            json!({"type":format!("{kind}.list"),"id":"refresh"}),
        );
        assert!(s.receive(reply).is_none());
        assert!(s.submit(request).is_none());
    }
}

#[test]
fn file_read_requires_the_same_revision_thread_and_readable_child() {
    let mut s = Session::default();
    let read = json!({"type":"desktop.workspace.read","id":"open","thread_id":"fixture","revision":"a".repeat(64),"path":"sample.txt"});
    assert!(s.submit(read.clone()).is_none());
    bind(&mut s);
    assert!(s.submit(read.clone()).is_none());
    listing(
        &mut s,
        ".",
        json!([
            {"name":"sample.txt","path":"sample.txt","type":"file","readable":true},
            {"name":"nested","path":"nested","type":"dir","readable":true},
            {"name":"hidden","path":null,"type":"file","readable":false},
        ]),
    );
    for path in [
        "hidden",
        "nested",
        "/sample.txt",
        "../sample.txt",
        "nested/other",
    ] {
        let mut bad = read.clone();
        bad["path"] = json!(path);
        assert!(s.submit(bad).is_none());
    }
    let mut bad = read.clone();
    bad["thread_id"] = json!("other");
    assert!(s.submit(bad).is_none());
    let mut bad = read.clone();
    bad["revision"] = json!("b".repeat(64));
    assert!(s.submit(bad).is_none());
    let wire = one(&mut s, read.clone());
    let mut reply = json!({"type":"desktop.workspace.read.result","id":wire["id"],"thread_id":"fixture",
        "ok":true,"revision":"a".repeat(64),"path":"sample.txt","text":"[已隐藏]","size":14,"complete":false,"redacted":true});
    for (key, value) in [
        ("thread_id", json!("other")),
        ("path", json!("/private")),
        ("revision", json!("b".repeat(64))),
        ("size", json!(524289)),
        ("complete", json!(true)),
        ("absolute_path", json!("/private")),
    ] {
        let mut bad = reply.clone();
        bad[key] = value;
        if key == "thread_id" {
            assert!(s.receive(bad).is_none());
        } else {
            assert_eq!(
                s.receive(bad).unwrap(),
                json!({"type":"desktop.error","id":"open","error_code":"DESKTOP_READ_FAILED"})
            );
            reply["id"] = one(&mut s, read.clone())["id"].take();
        }
    }
    assert_eq!(s.receive(reply.clone()).unwrap()["id"], "open");
    reply["id"] = one(&mut s, read.clone())["id"].take();
    one(
        &mut s,
        json!({"type":"desktop.thread.open","id":"switch","thread_id":"other"}),
    );
    assert!(s.receive(reply).is_none());
    assert!(s.submit(read).is_none());
}

#[test]
fn navigation_is_limited_to_listed_directories_and_ancestors() {
    let mut s = Session::default();
    bind(&mut s);
    let nested = json!([{"name":"alpha","path":"alpha","type":"dir","readable":true}]);
    listing(&mut s, ".", nested.clone());
    let list = |path: &str| json!({"type":"desktop.workspace.list","id":"dir","thread_id":"fixture","revision":"a".repeat(64),"path":path});
    assert!(s.submit(list("alpha/beta")).is_none());
    listing(
        &mut s,
        "alpha",
        json!([{"name":"beta","path":"alpha/beta","type":"dir","readable":true}]),
    );
    listing(&mut s, "alpha/beta", json!([]));
    assert!(s.submit(list("alp")).is_none());
    assert!(s.submit(list("alpha/../")).is_none());
    listing(&mut s, "alpha", json!([]));
    listing(&mut s, ".", nested);
    let wire = one(&mut s, list("alpha"));
    let bad = json!({"type":"desktop.workspace.list.result","id":wire["id"],"thread_id":"fixture","ok":true,
        "path":"alpha","entries":[{"name":"safe","path":"../private","type":"file","readable":true}],"revision":"a".repeat(64),"truncated":false});
    assert_eq!(
        s.receive(bad).unwrap(),
        json!({"type":"desktop.error","id":"dir","error_code":"DESKTOP_READ_FAILED"})
    );
}
