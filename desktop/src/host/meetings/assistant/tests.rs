use super::*;

fn receiver(name: &str, port: u16, key: &str) -> Arc<Model> {
    Arc::new(Model {
        endpoint: crate::inference::Endpoint::local(&format!("http://127.0.0.1:{port}/v1"), key)
            .unwrap(),
        name: name.into(),
        usage: false,
    })
}

#[test]
fn token_scope_expiry_replay_and_cross_lane_rejection() {
    let mut a = Assistant::default();
    let original = json!(a.prepare(MINUTES, "draft".into(), 60).unwrap());
    assert_eq!(a.verify(MINUTES, &original, "wrong", true), Err(STALE));
    assert_eq!(a.verify(EDIT, &original, "draft", true), Err(STALE));
    assert_eq!(a.verify(MINUTES, &original, "draft", true), Ok(0));
    assert_eq!(a.verify(MINUTES, &original, "draft", true), Err(STALE));
    let expired = json!(a.prepare(MINUTES, "draft".into(), 0).unwrap());
    assert_eq!(a.verify(MINUTES, &expired, "draft", true), Err(STALE));
    let key = json!(a.prepare(LIVE, "current".into(), 30).unwrap());
    assert!(a.verify(LIVE, &key, "current", false).is_ok());
    a.cancel(LIVE, &original);
    assert!(a.verify(LIVE, &key, "current", false).is_ok());
    a.cancel(LIVE, &key);
    assert_eq!(a.verify(LIVE, &key, "current", false), Err(STALE));
    a.visual = Some(receiver("frames", 32001, ""));
    a.review.evidence.push(json!({"frameId":"one"}));
    a.revoke();
    assert!(a.visual.is_none() && a.review.evidence.is_empty() && a.tickets.is_empty());
}

fn imported_meeting(db: &Store, source: &str) -> Meeting {
    let mut meeting = Meeting {
        id: uid(),
        title: "fixture".into(),
        started: "now".into(),
        ended: None,
        retained: true,
        notes: Notes::default(),
        capture: None,
    };
    let archive = stage(&db.meeting_dir().unwrap(), Kind::Transcribe, source).unwrap();
    meeting.notes.imported(archive, json!({"text":source}));
    meeting
}

#[test]
fn recovering_an_interrupted_batch_requires_exact_frames_and_new_consent() {
    let root = crate::store::private_test_dir();
    let db = Store::open(root.path()).unwrap();
    let sink = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    sink.set_nonblocking(true).unwrap();
    let local = receiver("test", sink.local_addr().unwrap().port(), "");
    let mut a = Assistant::default();
    a.model = Some(local.clone());
    a.visual = Some(local);
    let mut meeting = imported_meeting(&db, "测试转写");
    let mut capture = crate::host::meetings::capture::Capture::new(uid(), None);
    capture.request_stop();
    let meta = json!({"frameId":"frame","meetingId":meeting.id,"recordingId":capture.id,
        "timeMs":0,"width":1,"height":1,"mime":"image/png","byteLength":1,"sha256":"0".repeat(64)});
    meeting.capture = Some(capture);
    let list = json!({"type":"meeting.visual.list","id":"list","v":1,
        "meeting_id":meeting.id,"owner_id":"panel"});
    let mut prepare = list.clone();
    prepare["type"] = json!("meeting.visual.prepare");
    prepare["frames"] = json!([meta]);
    let first = a.visual(&mut meeting, &prepare, &db).unwrap().unwrap();
    let mut execute = list.clone();
    execute["type"] = json!(vision::LANE);
    execute["consent_token"] = first["consent_token"].clone();
    // Deliberate digest mismatch. No valid pixel can reach a receiver.
    execute["frames"] = json!([{"frameId":"frame","base64":"AQ=="}]);
    assert!(a.visual(&mut meeting, &execute, &db).unwrap().is_none());
    let deadline = Instant::now() + Duration::from_secs(3);
    let error = loop {
        if let Some((_, reply)) = a.poll(Some(&mut meeting), Some(&db)) {
            break reply;
        }
        assert!(Instant::now() < deadline);
        std::thread::yield_now();
    };
    assert_eq!(error["code"], STALE);
    assert!(a.visual(&mut meeting, &execute, &db).is_err());
    let listed = a.visual(&mut meeting, &list, &db).unwrap().unwrap();
    assert_eq!(listed["retry"]["frames"][0]["frameId"], "frame");
    for secret in ["base64", "nearbyTranscript", "consent_token"] {
        assert!(!listed["retry"].to_string().contains(secret));
    }
    let mut retry = prepare;
    retry["type"] = json!("meeting.visual.recover");
    retry["acknowledge"] = json!(true);
    retry["retry_id"] = listed["retry"]["retry_id"].clone();
    retry["owner_id"] = json!("new_page");
    assert!(handles(&retry));
    for (key, value) in [
        ("acknowledge", json!(false)),
        ("retry_id", json!("stale")),
        ("corrupt_sha256", json!("0".repeat(64))),
        ("base64", json!("AQ==")),
    ] {
        let mut bad = retry.clone();
        bad[key] = value;
        assert!(a.visual(&mut meeting, &bad, &db).is_err(), "{key}");
    }
    let mut changed = retry.clone();
    changed["frames"][0]["timeMs"] = json!(1);
    assert_eq!(a.visual(&mut meeting, &changed, &db).unwrap_err(), STALE);
    let second = a.visual(&mut meeting, &retry, &db).unwrap().unwrap();
    assert_eq!(second["type"], "meeting.visual.prepared");
    assert_ne!(first["consent_token"], second["consent_token"]);
    assert_ne!(listed["retry"]["retry_id"], second["retry"]["retry_id"]);
    assert_eq!(a.visual(&mut meeting, &retry, &db).unwrap_err(), STALE);
    execute["consent_token"] = second["consent_token"].clone();
    assert_eq!(a.visual(&mut meeting, &execute, &db).unwrap_err(), STALE);
    assert!(!a.busy());
    a.revoke();
    assert_eq!(a.review.pending_count(), 0);
    assert_eq!(
        a.visual(&mut meeting, &retry, &db).unwrap_err(),
        "vision_not_approved"
    );
    assert_eq!(
        sink.accept().unwrap_err().kind(),
        std::io::ErrorKind::WouldBlock
    );
}

#[test]
fn minutes_and_visual_previews_match_their_workers_without_redirecting_other_calls() {
    let root = crate::store::private_test_dir();
    let db = Store::open(root.path()).unwrap();
    let mut assistant = Assistant::default();
    assistant.model = Some(receiver("chat", 32000, "chat-key"));
    assert_eq!(assistant.lane_model(MINUTES).unwrap().name, "chat");
    assert!(assistant.lane_model(vision::LANE).is_none());
    assistant.minutes = Some(receiver("notes", 32001, ""));
    let mut meeting = imported_meeting(&db, "合成转写");
    let prepare = json!({"type":"meeting.prepare_minutes","id":"prepare","v":1,
        "meeting_id":meeting.id,"text":"合成转写","reference_name":"","reference_notes":""});
    let preview = assistant
        .route(
            &mut meeting,
            1,
            &prepare,
            "meeting.prepare_minutes",
            &db,
            false,
        )
        .unwrap()
        .unwrap();
    assert_eq!(preview["target"]["model_name"], "notes");
    assert_eq!(preview["target"]["base_url"], "http://127.0.0.1:32001/v1");
    let mut capture = crate::host::meetings::capture::Capture::new(uid(), None);
    capture.request_stop();
    let visual = json!({"type":"meeting.visual.prepare","id":"review","v":1,
    "owner_id":"fixture","meeting_id":meeting.id,"frames":[{
        "frameId":"one","meetingId":meeting.id,"recordingId":capture.id,"timeMs":0,
        "width":1,"height":1,"mime":"image/png","byteLength":1,"sha256":"0".repeat(64)
    }]});
    meeting.capture = Some(capture);
    assert_eq!(
        assistant.visual(&mut meeting, &visual, &db).unwrap_err(),
        "vision_not_approved"
    );
    assistant.visual = Some(receiver("frames", 32002, ""));
    let images = assistant
        .visual(&mut meeting, &visual, &db)
        .unwrap()
        .unwrap();
    assert_eq!(images["model"], "frames");
    assert_eq!(images["endpoint"], "http://127.0.0.1:32002/v1");
    for (lane, shown, endpoint) in [
        (
            MINUTES,
            &preview["target"]["model_name"],
            &preview["target"]["base_url"],
        ),
        (vision::LANE, &images["model"], &images["endpoint"]),
    ] {
        assistant
            .launch(
                lane,
                &meeting.id,
                &json!({"id":"send"}),
                &db,
                |model, _, _| {
                    assert!(!model.endpoint.mentions_credential("chat-key"));
                    Ok(Outcome::Reply(json!([model.name, model.endpoint.base()])))
                },
            )
            .unwrap();
        let reply = assistant
            .pending
            .pop()
            .unwrap()
            .task
            .join()
            .unwrap()
            .unwrap();
        assert!(matches!(reply, Outcome::Reply(v) if v == json!([shown,endpoint])));
    }
    for lane in [EDIT, LIVE, TRANSLATE, refine::LANE] {
        assert_eq!(assistant.lane_model(lane).unwrap().name, "chat");
    }
    assistant.revoke();
    assert!(
        assistant.lane_model(MINUTES).is_none() && assistant.lane_model(vision::LANE).is_none()
    );
    assert!(!assistant.tickets.contains_key(MINUTES));
}

#[test]
fn minutes_template_matches_the_browser_utf16_budget_before_consent() {
    let root = crate::store::private_test_dir();
    let db = Store::open(root.path()).unwrap();
    let mut meeting = imported_meeting(&db, "合成转写");
    let mut assistant = Assistant::default();
    assistant.model = Some(receiver("chat", 32000, ""));
    let prepare = |assistant: &mut Assistant, meeting: &mut Meeting, template: &str| {
        let request = json!({"type":"meeting.prepare_minutes","id":"prepare","v":1,
            "meeting_id":meeting.id,"text":"合成转写","reference_name":"","reference_notes":"","template_md":template});
        assistant.route(meeting, 1, &request, "meeting.prepare_minutes", &db, false)
    };
    let limit = "📒".repeat(8192);
    assert_eq!(
        prepare(&mut assistant, &mut meeting, &format!("{limit}字")),
        Err("too_long")
    );
    assert!(assistant.tickets.is_empty());
    let preview = prepare(&mut assistant, &mut meeting, &limit)
        .unwrap()
        .unwrap();
    assert_eq!(preview["material"]["template_chars"], 16384);
    assert!(assistant.pending.is_empty());
}

#[test]
fn panel_minutes_follow_template_order_and_only_quote_the_transcript() {
    use std::io::Write;
    const SOURCE: &str = "周三验收，王明跟进";
    const TEMPLATE: &str = "## 决议\n## 分工";
    let generate = |quote: &'static str| -> Api<Value> {
        let root = crate::store::private_test_dir();
        let db = Store::open(root.path()).unwrap();
        let mut meeting = imported_meeting(&db, SOURCE);
        meeting
            .notes
            .add("skill", "写作方法", "标明负责人")
            .unwrap();
        meeting
            .notes
            .add("knowledge", "项目背景", "旧计划周五验收")
            .unwrap();
        let (base, server) = crate::inference::tests::serve(move |socket, _, bytes| {
            let req: Value = serde_json::from_slice(&bytes).unwrap();
            let prompt = req["messages"][0]["content"].as_str().unwrap();
            assert!(prompt.contains("section"));
            assert!(!prompt.contains("旧计划周五验收"));
            let body: Value =
                serde_json::from_str(req["messages"][1]["content"].as_str().unwrap()).unwrap();
            assert_eq!(body["template"], TEMPLATE);
            assert_eq!(body["selected"][0]["text"], "标明负责人");
            assert_eq!(body["selected"][1]["text"], "旧计划周五验收");
            let result = json!({"items":[
                {"line":1,"section":2,"point":"负责人","quote":"王明跟进"},
                {"line":1,"section":1,"point":"验收日期","quote":quote}
            ],"corrections":[]});
            let frame = json!({"choices":[{"delta":{"content":result.to_string()}}]});
            write!(socket,"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\ndata: {frame}\n\ndata: [DONE]\n\n").unwrap();
        });
        let mut assistant = Assistant::default();
        assistant.model = Some(Arc::new(Model {
            name: "fixture".into(),
            endpoint: crate::inference::Endpoint::local(&base, "").unwrap(),
            usage: false,
        }));
        let mut request = json!({"type":"meeting.prepare_minutes","id":"prepare","v":1,
            "meeting_id":meeting.id,"text":SOURCE,"reference_name":"","reference_notes":"","template_md":TEMPLATE});
        let preview = assistant
            .route(
                &mut meeting,
                1,
                &request,
                "meeting.prepare_minutes",
                &db,
                false,
            )?
            .unwrap();
        assert_eq!(preview["material"]["selected"].as_array().unwrap().len(), 2);
        request["type"] = json!(MINUTES);
        request["selected_confirmed"] = json!(2);
        request["consent_token"] = preview["consent_token"].clone();
        let mut changed = request.clone();
        changed["template_md"] = json!("## 另一份模板");
        assert_eq!(
            assistant.route(&mut meeting, 1, &changed, MINUTES, &db, false),
            Err("minutes_consent_changed")
        );
        assert!(assistant.pending.is_empty());
        assert!(
            assistant
                .route(&mut meeting, 1, &request, MINUTES, &db, false)?
                .is_none()
        );
        let result = assistant.pending.pop().unwrap().task.join().unwrap();
        server.join().unwrap();
        let Outcome::Minutes { minutes, .. } = result? else {
            panic!("expected generated minutes")
        };
        Ok(minutes)
    };
    let minutes = generate("周三验收").unwrap();
    assert_eq!(minutes["template_sha256"], hash(TEMPLATE));
    let markdown = minutes["raw_md"].as_str().unwrap();
    let (decisions, owners) = markdown.split_once("## 分工").unwrap();
    assert!(decisions.contains("## 决议") && decisions.contains("「周三验收」"));
    assert!(owners.contains("「王明跟进」"));
    assert_eq!(markdown.matches("[原文第 1 行]").count(), 2);
    for quote in ["旧计划周五验收", "标明负责人", "分工"] {
        assert_eq!(generate(quote), Err(FAILED));
    }
}

#[gpui_kit::test]
fn independent_bindings_only_invalidate_granted_receivers(cx: &mut gpui_kit::TestAppContext) {
    let (_, app) = crate::tests::fixture(cx, false);
    cx.update(|cx| app.update(cx, |s, _| {
        s.chosen = "chat".into();
        let db = s.local.as_ref().unwrap();
        let submit = |action: Value| {
            let reply = db.host_config(&json!({"type":"model.center.save","id":"model-center-test",
                "action":action,"config_revision":db.host_config_revision().unwrap()}));
            assert_eq!(reply.response["type"], "model.center.state");
            reply.response
        };
        let created = submit(json!({"kind":"create","name":"Fixture",
            "provider":{"protocol":"openai","base_url":"http://127.0.0.1:32109/v1","model_name":"fixture"}}));
        let id = &created["model_center"]["profiles"][0]["id"];
        assert!(id.is_string());
        let mut assistant = Assistant::default();
        assistant.model = Some(Arc::new(s.text_target(false).unwrap()));
        assert!(assistant.bindings_current(s));
        submit(json!({"kind":"bind","scope":"meeting_minutes","profile_id":id}));
        assert!(!assistant.bindings_current(s));
        assistant.minutes = s.pinned_minutes().unwrap().map(Arc::new);
        assert!(assistant.bindings_current(s));
        submit(json!({"kind":"bind","scope":"meeting_visual","profile_id":id}));
        assert!(assistant.bindings_current(s), "no frame review approved yet");
        assistant.visual = s.meeting_local_target(ModelTask::Visual).map(Arc::new);
        assistant.visual_bound = true;
        assert_eq!(assistant.visual.as_ref().unwrap().name, "fixture");
        assert!(assistant.bindings_current(s));
        submit(json!({"kind":"bind","scope":"meeting_visual","profile_id":null}));
        assert!(!assistant.bindings_current(s));
        assert_eq!(assistant.lane_model(vision::LANE).unwrap().name, "fixture");
        assistant.revoke();
        assert!(assistant.lane_model(vision::LANE).is_none());
    }));
}

#[test]
fn exact_quotations_only_and_ambiguous_offsets_are_not_invented() {
    let row = json!({"text":"水源保护计划","t0":12.5});
    let request = json!({"transcript":[row],"minutes":"讨论预算"});
    let ask = |source: &str, quote: &str, rows: &[Value]| {
        generation::grounded(
            &json!({"claims":[{"text":"内容","source":source,"quote":quote}]}),
            &request,
            rows,
        )
    };
    let cited = ask("transcript", "保护", std::slice::from_ref(&row)).unwrap();
    assert_eq!(cited["citations"][0]["turn_index"], 0);
    assert_eq!(cited["citations"][0]["time_seconds"], 12.5);
    let ambiguous = ask("transcript", "保护", &[row.clone(), row]).unwrap();
    assert!(ambiguous["citations"][0]["turn_index"].is_null());
    assert!(ask("minutes", "保护", &[]).is_err());
    assert!(ask("transcript", "预算", &[]).is_err());
    assert!(ask("transcript", "保", &[]).is_err());
    assert!(ask("system", "预算", &[]).is_err());
}

#[test]
fn edits_bind_a_single_literal_utf16_range_and_cannot_inject_links() {
    let edit = |before: &str, after: &str| {
        generation::edit(
            &json!({"edits":[{"before":before,"after":after}]}),
            "📒结论 投入 100，投入合理",
            &json!("revision"),
        )
    };
    let proposal = edit("100", "125").unwrap();
    assert_eq!(proposal["matches"][0]["start"], 8);
    assert_eq!(proposal["expected_revision"], "revision");
    assert!(edit("投入", "缩减").is_err());
    assert!(edit("100", "[url](https://example.invalid)").is_err());
    assert!(edit("100", "line\nbreak").is_err());
}

#[test]
fn material_budget_deduplication_and_sensitive_content() {
    let mut notes = Notes::default();
    for _ in 0..2 {
        notes.add("skill", "format", "一次核对").unwrap();
    }
    assert_eq!(notes.labels().len(), 1);
    assert_eq!(notes.add("skill", "a.md", "x\u{202e}y"), Err(BAD));
    assert!(
        notes
            .add("knowledge", "a.md", &"a".repeat(100_001))
            .is_err()
    );
    assert!(
        notes
            .add("skill", "a.md", "-----BEGIN PRIVATE KEY-----")
            .is_err()
    );
    for i in 1..16 {
        notes.add("skill", &format!("{i}.md"), "普通资料").unwrap();
    }
    assert!(notes.add("skill", "a.md", "another").is_err());
    assert_eq!(notes.labels().len(), 16);
}
