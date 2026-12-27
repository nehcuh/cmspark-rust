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
fn closing_after_local_correction_saves_only_this_meetings_reference_without_a_model() {
    let root = crate::store::private_test_dir();
    let db = Store::open(root.path()).unwrap();
    let mut meeting = imported_meeting(&db, "小王核对车刺");
    let source = meeting.source().unwrap();
    source.commit(&db, false).unwrap();
    source.commit(&db, true).unwrap();
    let mut a = Assistant::default();
    let note = json!({"v":1,"type":SET_REFERENCE,"id":"close","meeting_id":meeting.id,
        "reference_name":"","reference_notes":"术语为车次"});
    assert_eq!(
        a.route(&mut meeting, 1, &note, SET_REFERENCE, &db, false),
        Err(DENY)
    );
    let mut other = note.clone();
    other["meeting_id"] = json!(uid());
    assert_eq!(
        a.route(&mut meeting, 1, &other, SET_REFERENCE, &db, true),
        Err(DENY)
    );
    for kind in ["meeting.import_reference", "meeting.prepare_minutes", EDIT] {
        let mut request = note.clone();
        request["type"] = json!(kind);
        assert_eq!(
            a.route(&mut meeting, 1, &request, kind, &db, true),
            Err(DENY)
        );
    }
    let correction = json!({"v":1,"type":"meeting.set_transcript","id":"edit","meeting_id":meeting.id,
        "text":"小王核对车次","source":"user_edit","silence_cut":false});
    let mut reply = Value::Null;
    for request in [&correction, &note] {
        let kind = request["type"].as_str().unwrap();
        assert!(
            a.route(&mut meeting, 1, request, kind, &db, true)
                .unwrap()
                .is_none()
        );
        let deadline = Instant::now() + Duration::from_secs(5);
        reply = loop {
            if let Some((id, receipt)) = a.poll(Some(&mut meeting), Some(&db)) {
                assert_eq!(request["id"], id);
                break receipt;
            }
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(1));
        };
        assert_eq!(reply["type"], "meeting.updated");
        assert_eq!(reply["meeting"]["id"], meeting.id);
        assert_eq!(
            reply["meeting"]["original_transcript"][0]["text"],
            "小王核对车刺"
        );
        assert_eq!(reply["meeting"]["transcript"][0]["text"], "小王核对车次");
    }
    assert_eq!(reply["meeting"]["reference_notes"], note["reference_notes"]);
    assert_eq!(reply["meeting"]["reference_name"], "");
    assert_eq!(
        a.route(&mut meeting, 1, &note, SET_REFERENCE, &db, true),
        Ok(Some(reply))
    );
    assert!(a.model.is_none() && !a.busy());
    let jobs = db.jobs(true, 4).unwrap();
    assert_eq!(jobs.len(), 3);
    assert_eq!(jobs[0].parent, Some(jobs[1].id));
    let path = jobs[0].existing(&db.meeting_dir().unwrap()).unwrap();
    assert!(
        std::fs::read_to_string(path)
            .unwrap()
            .contains("术语为车次")
    );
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

#[test]
fn r8_p0_02_extension_meeting_minutes_assist_export_and_visual_provenance() {
    use crate::store::taints::{DataCategory, Receiver, TaintClass, TaintSet};
    use std::io::{Read, Write};

    let root = crate::store::private_test_dir();
    let db = Store::open(root.path()).unwrap();

    // Missing job_taints row conservatively resolves to PrivateLocal | UnknownLegacy (R7-P0-02).
    let legacy = db.job_taints(999_999).unwrap();
    assert!(legacy.contains(TaintClass::PrivateLocal));
    assert!(legacy.contains(TaintClass::UnknownLegacy));

    // Loopback mock LLM replying with a valid meeting minutes markdown body.
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let llm_server = std::thread::spawn(move || {
        if let Ok((mut sock, _)) = listener.accept() {
            let _ = sock.set_nonblocking(false);
            let mut buf = Vec::new();
            let mut tmp = [0u8; 4096];
            let mut content_len = 0usize;
            let mut header_end = None;
            loop {
                let n = sock.read(&mut tmp).unwrap_or(0);
                if n == 0 {
                    break;
                }
                buf.extend_from_slice(&tmp[..n]);
                if header_end.is_none()
                    && let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n")
                {
                    header_end = Some(pos + 4);
                    let headers = String::from_utf8_lossy(&buf[..pos]);
                    for line in headers.lines() {
                        if let Some((k, v)) = line.split_once(':')
                            && k.trim().eq_ignore_ascii_case("content-length")
                        {
                            content_len = v.trim().parse().unwrap_or(0);
                        }
                    }
                }
                if let Some(end) = header_end
                    && buf.len() >= end + content_len
                {
                    break;
                }
            }
            let content = json!({
                "items": [{
                    "line": 1,
                    "point": "核对第三季度经营数据与交付计划",
                    "quote": "经营数据与交付计划"
                }],
                "corrections": []
            })
            .to_string();
            let chunk = json!({
                "choices": [{
                    "delta": { "content": content }
                }]
            })
            .to_string();
            let sse = format!("data: {chunk}\n\ndata: [DONE]\n\n");
            let _ = write!(
                sock,
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                sse.len(),
                sse
            );
            let _ = sock.flush();
        }
    });

    let model = receiver("r8-meeting-m", port, "");
    let recv = Receiver::from_endpoint(&model.endpoint, &model.name);
    let mut a = Assistant::default();
    a.model = Some(model.clone());
    let mut meeting = imported_meeting(&db, "今天核对第三季度经营数据与交付计划。");
    // Publish the staged transcript archive to `native_jobs` so `publish_with_taints(Kind::Minutes, s.source(), ...)`
    // runs against a real saved parent transcript job!
    let source_archive = meeting.notes.archive.as_ref().unwrap().clone();
    source_archive
        .publish(&db, Kind::Transcribe, None, "导入转写")
        .unwrap();
    let mid = meeting.id.clone();
    let raw_text = meeting.plaintext();

    // 1. Visual-only disclosure gate MUST fire even with NO Chrome skill attached (R7-P0-02).
    a.review
        .evidence
        .push(json!({"frameId": "vf-1", "summary": "白板截图：核心预算表"}));
    let prep_vis = a
        .route(
            &mut meeting,
            1,
            &json!({
                "type": "meeting.prepare_minutes",
                "id": "prep-vis",
                "v": 1,
                "meeting_id": mid,
                "text": raw_text,
                "reference_notes": "",
                "reference_name": "",
                "include_visual": true,
                "expected_revision": Value::Null
            }),
            "meeting.prepare_minutes",
            &db,
            false,
        )
        .unwrap()
        .unwrap();
    // Receiver has LocalFilesDisclosure ONLY (no VisualFrames grant) -> MUST deny!
    db.grant_receiver_category(&recv, DataCategory::LocalFilesDisclosure)
        .unwrap();
    let vis_denied = a.route(
        &mut meeting,
        1,
        &json!({
            "type": MINUTES,
            "id": "gen-vis-denied",
            "v": 1,
            "meeting_id": mid,
            "text": raw_text,
            "reference_notes": "",
            "reference_name": "",
            "include_visual": true,
            "expected_revision": Value::Null,
            "consent_token": prep_vis["consent_token"],
            "visual_frames_confirmed": 1
        }),
        MINUTES,
        &db,
        false,
    );
    assert_eq!(
        vis_denied.unwrap_err(),
        DISCLOSURE_DENY,
        "R7-P0-02: visual-only minutes MUST enforce VisualFrames disclosure grant even without Chrome references"
    );

    // 2. Generate minutes with a LoggedInChrome skill attached + VisualFrames cleared.
    a.review.evidence.clear();
    let chrome_taints = TaintSet::singleton(TaintClass::LoggedInChrome);
    meeting
        .notes
        .add_with_taints(
            "skill",
            "chrome-skill.md",
            "按内网口径逐项复核。",
            Some(chrome_taints.clone()),
        )
        .unwrap();
    let prep_chrome = a
        .route(
            &mut meeting,
            1,
            &json!({
                "type": "meeting.prepare_minutes",
                "id": "prep-chrome",
                "v": 1,
                "meeting_id": mid,
                "text": raw_text,
                "reference_notes": "",
                "reference_name": "",
                "include_visual": false,
                "expected_revision": Value::Null
            }),
            "meeting.prepare_minutes",
            &db,
            false,
        )
        .unwrap()
        .unwrap();
    // Without LoggedInChromeRead grant -> MUST deny.
    let chrome_denied = a.route(
        &mut meeting,
        1,
        &json!({
            "type": MINUTES,
            "id": "gen-chrome-denied",
            "v": 1,
            "meeting_id": mid,
            "text": raw_text,
            "reference_notes": "",
            "reference_name": "",
            "include_visual": false,
            "expected_revision": Value::Null,
            "consent_token": prep_chrome["consent_token"],
            "selected_confirmed": 1
        }),
        MINUTES,
        &db,
        false,
    );
    assert_eq!(chrome_denied.unwrap_err(), DISCLOSURE_DENY);

    // Grant LoggedInChromeRead, re-prepare, and generate real minutes!
    db.grant_receiver_category(&recv, DataCategory::LoggedInChromeRead)
        .unwrap();
    let prep_ok = a
        .route(
            &mut meeting,
            1,
            &json!({
                "type": "meeting.prepare_minutes",
                "id": "prep-ok",
                "v": 1,
                "meeting_id": mid,
                "text": raw_text,
                "reference_notes": "",
                "reference_name": "",
                "include_visual": false,
                "expected_revision": Value::Null
            }),
            "meeting.prepare_minutes",
            &db,
            false,
        )
        .unwrap()
        .unwrap();
    assert!(
        a.route(
            &mut meeting,
            1,
            &json!({
                "type": MINUTES,
                "id": "gen-ok",
                "v": 1,
                "meeting_id": mid,
                "text": raw_text,
                "reference_notes": "",
                "reference_name": "",
                "include_visual": false,
                "expected_revision": Value::Null,
                "consent_token": prep_ok["consent_token"],
                "selected_confirmed": 1
            }),
            MINUTES,
            &db,
            false,
        )
        .unwrap()
        .is_none()
    );
    let deadline = Instant::now() + Duration::from_secs(5);
    let generated = loop {
        if let Some((_, reply)) = a.poll(Some(&mut meeting), Some(&db)) {
            break reply;
        }
        assert!(Instant::now() < deadline, "minutes generation timed out");
        std::thread::yield_now();
    };
    llm_server.join().unwrap();
    assert_eq!(
        generated["type"], "meeting.minutes_result",
        "unexpected meeting minutes reply: {generated}"
    );
    let minutes_mask = meeting.notes.minutes["source_taints"].as_i64().unwrap();
    assert!(
        TaintSet::from_db(Some(minutes_mask)).contains(TaintClass::LoggedInChrome),
        "R7-P0-02: generated minutes JSON MUST carry LoggedInChrome source_taints"
    );
    assert!(
        meeting
            .notes
            .minutes_taints
            .contains(TaintClass::LoggedInChrome),
        "R7-P0-02: Notes.minutes_taints MUST preserve LoggedInChrome"
    );
    // Extension Archive::publish_with_taints persisted job_taints atomically in SQLite!
    let job_id: i64 = db.query_i64_for_test(
        "SELECT id FROM native_jobs WHERE kind='Minutes' ORDER BY id DESC LIMIT 1",
    );
    let persisted_job_taints = db.job_taints(job_id as u64).unwrap();
    assert!(
        persisted_job_taints.contains(TaintClass::LoggedInChrome),
        "R7-P0-02: extension Archive::publish_with_taints MUST persist LoggedInChrome in job_taints"
    );

    // 3. Manually edit minutes via meeting.save_minutes -> taint MUST survive monotonically!
    let rev1 = meeting.notes.minutes["revision"]
        .as_str()
        .unwrap()
        .to_owned();
    assert!(
        a.route(
            &mut meeting,
            1,
            &json!({
                "type": "meeting.save_minutes",
                "id": "save-ed",
                "v": 1,
                "meeting_id": mid,
                "expected_revision": rev1,
                "markdown": "# 季度复盘纪要（人工修订）\n\n- 补充结论。"
            }),
            "meeting.save_minutes",
            &db,
            false,
        )
        .unwrap()
        .is_none()
    );
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        if let Some((_, reply)) = a.poll(Some(&mut meeting), Some(&db)) {
            assert_eq!(reply["type"], "meeting.updated");
            break;
        }
        assert!(Instant::now() < deadline);
        std::thread::yield_now();
    }
    assert!(
        meeting
            .notes
            .minutes_taints
            .contains(TaintClass::LoggedInChrome)
    );

    // 4. Export FRESH minutes via `meeting.export_knowledge` FIRST (while minutes are not stale),
    //    and also verify duplicate knowledge export monotonically upgrades an existing weaker doc (R8-P0-02)!
    let body_for_dup = format!(
        "# 会议纪要\n\n{}\n\n## 转写\n\n{}",
        meeting.notes.minutes["raw_md"].as_str().unwrap(),
        meeting.plaintext()
    );
    let weak_first = db
        .host_resources(&json!({
            "type": "knowledge.import",
            "title": "先导入的弱分类版本",
            "content": body_for_dup,
            "user_gesture": true
        }))
        .unwrap()
        .response;
    let weak_doc_id = weak_first["imported"]["id"].as_str().unwrap().to_owned();
    let (_, before_dup_taints) = db
        .minutes_material_with_taints(&crate::store::host_resources::MinutesEntry {
            kind: "knowledge".into(),
            id: weak_doc_id.clone(),
            name: "先导入的弱分类版本".into(),
        })
        .unwrap();
    assert!(
        !before_dup_taints.contains(TaintClass::LoggedInChrome),
        "positive control: pre-existing doc initially lacks LoggedInChrome"
    );
    let prep_exp = a
        .route(
            &mut meeting,
            1,
            &json!({
                "type": "meeting.prepare_knowledge_export",
                "id": "prep-exp",
                "v": 1,
                "meeting_id": mid
            }),
            "meeting.prepare_knowledge_export",
            &db,
            false,
        )
        .unwrap()
        .unwrap();
    let exported = a
        .route(
            &mut meeting,
            1,
            &json!({
                "type": EXPORT,
                "id": "run-exp",
                "v": 1,
                "meeting_id": mid,
                "consent_token": prep_exp["consent_token"]
            }),
            EXPORT,
            &db,
            false,
        )
        .unwrap()
        .unwrap();
    assert_eq!(exported["type"], "meeting.knowledge_exported");
    assert_eq!(exported["duplicate"], true);
    let doc_id = exported["doc_id"].as_str().unwrap();
    assert_eq!(doc_id, weak_doc_id);
    let doc_name = exported["doc_name"].as_str().unwrap();
    let (_, stored_taints) = db
        .minutes_material_with_taints(&crate::store::host_resources::MinutesEntry {
            kind: "knowledge".into(),
            id: doc_id.into(),
            name: doc_name.into(),
        })
        .unwrap();
    assert!(
        stored_taints.contains(TaintClass::LoggedInChrome),
        "R8-P0-02: duplicate meeting.export_knowledge MUST monotonically union LoggedInChrome onto existing knowledge doc"
    );

    // 5. Remove the Chrome skill through the REAL `meeting.material` (`action: "remove"`) route,
    //    verify minutes become stale, revoke LoggedInChromeRead, and confirm follow-up `meeting.assist`
    //    against existing minutes is STILL blocked (§4 tightening)!
    let remove_key = meeting.notes.selected[0]["key"]
        .as_str()
        .unwrap()
        .to_owned();
    let removed = a
        .route(
            &mut meeting,
            1,
            &json!({
                "type": MATERIAL,
                "id": "rm-chrome-skill",
                "v": 1,
                "meeting_id": mid,
                "action": "remove",
                "key": remove_key
            }),
            MATERIAL,
            &db,
            false,
        )
        .unwrap()
        .unwrap();
    assert_eq!(removed["type"], "meeting.material.result");
    assert_eq!(meeting.notes.minutes["stale"], true);
    assert!(meeting.notes.selected.is_empty());
    db.revoke_receiver_category(&recv, DataCategory::LoggedInChromeRead)
        .unwrap();
    let prep_assist = a
        .route(
            &mut meeting,
            1,
            &json!({
                "type": "meeting.prepare_assist",
                "id": "prep-assist",
                "v": 1,
                "meeting_id": mid,
                "mode": "ask",
                "prompt": "总结这份纪要的行动项"
            }),
            "meeting.prepare_assist",
            &db,
            false,
        )
        .unwrap()
        .unwrap();
    let assist_denied = a.route(
        &mut meeting,
        1,
        &json!({
            "type": EDIT,
            "id": "run-assist-denied",
            "v": 1,
            "meeting_id": mid,
            "mode": "ask",
            "prompt": "总结这份纪要的行动项",
            "consent_token": prep_assist["consent_token"]
        }),
        EDIT,
        &db,
        false,
    );
    assert_eq!(
        assist_denied.unwrap_err(),
        DISCLOSURE_DENY,
        "R7-P0-02: meeting.assist against Chrome-tainted minutes MUST remain blocked even after real material removal"
    );

    // 6. R8-P0-02: Meeting file material (`Outcome::Add`) recovers known provenance (or conservatively
    //    UnknownLegacy for unknown files) AND duplicate material selection unions stronger incoming taints!
    let chrome_skill_body = "从已登录内网导出的专用技能正文。";
    let mut chrome_only = TaintSet::singleton(TaintClass::PrivateLocal);
    chrome_only.insert(TaintClass::LoggedInChrome);
    db.record_crafted_skill_taints(chrome_skill_body, &chrome_only)
        .unwrap();
    a.accept(
        &mut meeting,
        &db,
        Outcome::Add(
            "skill".into(),
            "reimported-chrome.md".into(),
            chrome_skill_body.into(),
        ),
    )
    .unwrap();
    assert!(
        meeting
            .notes
            .selected_taints()
            .contains(TaintClass::LoggedInChrome),
        "R8-P0-02: Outcome::Add importing a known Chrome-derived skill file MUST recover LoggedInChrome"
    );
    meeting.notes.selected.clear();
    a.accept(
        &mut meeting,
        &db,
        Outcome::Add(
            "skill".into(),
            "unknown-external.md".into(),
            "来源不明的外部技能文件正文。".into(),
        ),
    )
    .unwrap();
    assert!(
        meeting
            .notes
            .selected_taints()
            .contains(TaintClass::UnknownLegacy),
        "R8-P0-02: Outcome::Add importing an unknown file material MUST conservatively mark UnknownLegacy"
    );
    // Duplicate material selection with stronger incoming classification MUST union onto existing entry!
    meeting.notes.selected.clear();
    meeting
        .notes
        .add_with_taints(
            "skill",
            "dup.md",
            "同一份资料内容",
            Some(TaintSet::singleton(TaintClass::PrivateLocal)),
        )
        .unwrap();
    assert!(
        !meeting
            .notes
            .selected_taints()
            .contains(TaintClass::LoggedInChrome)
    );
    meeting
        .notes
        .add_with_taints(
            "skill",
            "dup.md",
            "同一份资料内容",
            Some(chrome_only.clone()),
        )
        .unwrap();
    assert!(
        meeting
            .notes
            .selected_taints()
            .contains(TaintClass::LoggedInChrome),
        "R8-P0-02: duplicate material selection MUST union stronger incoming taints"
    );

    // 7. R8-P0-03: Inverse fault test — suppressing `native_jobs` INSERT via `RAISE(IGNORE)` MUST fail
    //    `Archive::publish_with_taints` AND leave the earlier Chrome-classified job's `job_taints` untouched!
    db.exec_sql_for_test(
        "CREATE TRIGGER r9_ignore_native_jobs_ins BEFORE INSERT ON native_jobs BEGIN SELECT RAISE(IGNORE); END;",
    )
    .unwrap();
    let suppressed_archive =
        stage(&db.meeting_dir().unwrap(), Kind::Minutes, "# 被拦截的纪要").unwrap();
    let suppressed_res = suppressed_archive.publish_with_taints(
        &db,
        Kind::Minutes,
        meeting.source(),
        "被拦截的纪要",
        &TaintSet::singleton(TaintClass::PrivateLocal),
    );
    assert!(
        suppressed_res.is_err(),
        "R8-P0-03: suppressed native_jobs INSERT MUST fail Archive::publish_with_taints"
    );
    db.exec_sql_for_test("DROP TRIGGER r9_ignore_native_jobs_ins;")
        .unwrap();
    assert!(
        db.job_taints(job_id as u64)
            .unwrap()
            .contains(TaintClass::LoggedInChrome),
        "R8-P0-03: suppressed INSERT must NEVER overwrite earlier job #{job_id}'s LoggedInChrome taint"
    );

    // 8. R8-P0-02: Native saved-minutes `publish_knowledge` carries `job_taints` onto the published
    //    knowledge document, verified after reopening `Store` and selecting it in a new conversation!
    let fresh_minutes_archive = stage(
        &db.meeting_dir().unwrap(),
        Kind::Minutes,
        "# 独立复盘纪要（含内网数据）\n- 行动项：核对内网季度营收",
    )
    .unwrap();
    fresh_minutes_archive
        .publish_with_taints(
            &db,
            Kind::Minutes,
            meeting.source(),
            "独立复盘纪要",
            &chrome_only,
        )
        .unwrap();
    drop(fresh_minutes_archive);
    let fresh_minutes_job_id = db.query_i64_for_test("SELECT MAX(id) FROM native_jobs") as u64;
    let archive = db.archive_handle().unwrap();
    let stop_pub = std::sync::atomic::AtomicBool::new(false);
    let saved_minutes_doc = Arc::new(archive.load(fresh_minutes_job_id, &stop_pub).unwrap());
    let native_pub = archive
        .preview_knowledge(saved_minutes_doc, &stop_pub)
        .unwrap();
    archive.publish_knowledge(native_pub, &stop_pub).unwrap();
    let published_docs: Vec<String> = db
        .host_resources(&json!({"type": "knowledge.list"}))
        .unwrap()
        .response["docs"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|d| d["id"].as_str().map(str::to_owned))
        .collect();
    let native_pub_id = published_docs
        .iter()
        .find(|id| id.as_str() != weak_doc_id)
        .expect("native publish_knowledge must create a distinct knowledge doc")
        .clone();
    drop(archive);
    drop(db);
    let reopened = Store::open(root.path()).unwrap();
    reopened
        .host_create(&json!({"id": "reopened-k-t"}))
        .unwrap();
    let reopened_taints = reopened.document_taints(false, &native_pub_id).unwrap();
    assert!(
        reopened_taints.contains(TaintClass::LoggedInChrome),
        "R8-P0-02: native publish_knowledge MUST preserve job_taints (LoggedInChrome) after Store reopen"
    );
    let reopened_tid = reopened.host_id("reopened-k-t", false).unwrap();
    let reopened_row = reopened.host_row(reopened_tid).unwrap();
    let (ctx_msg, ctx_taints) = reopened
        .host_context_with_taints(
            &reopened_row,
            &json!({
                "thread_id": "reopened-k-t",
                "chat_context": {
                    "knowledge_ids": [native_pub_id],
                    "automatic_knowledge": false
                }
            }),
        )
        .unwrap();
    assert!(
        ctx_msg.is_some(),
        "R8-P0-02: reopened native-published meeting knowledge MUST resolve into host context"
    );
    assert!(
        ctx_taints.contains(TaintClass::LoggedInChrome),
        "R8-P0-02: selecting reopened native-published meeting knowledge in a new conversation MUST carry LoggedInChrome taint"
    );

    // 9. R9-P0-02: Meeting reference import (`meeting.import_reference` -> `meeting.set_reference`)
    //    MUST preserve known Chrome-derived provenance AND conservatively classify unknown imported files,
    //    enforcing disclosure on live summary + minutes, tagging saved reference/minutes artifacts,
    //    and carrying provenance into knowledge export!
    let ref_root = crate::store::private_test_dir();
    let ref_db = Store::open(ref_root.path()).unwrap();
    let ref_model = receiver("r9-ref-m", 1, "");
    let ref_recv = Receiver::from_endpoint(&ref_model.endpoint, &ref_model.name);
    // Receiver has LocalFilesDisclosure ONLY (NO LoggedInChromeRead, NO UnknownLegacy).
    ref_db
        .grant_receiver_category(&ref_recv, DataCategory::LocalFilesDisclosure)
        .unwrap();
    let mut ref_chrome = TaintSet::singleton(TaintClass::PrivateLocal);
    ref_chrome.insert(TaintClass::LoggedInChrome);
    let chrome_ref_text = "内网仪表盘导出的季度指标参考文档。";
    ref_db
        .record_crafted_skill_taints(chrome_ref_text, &ref_chrome)
        .unwrap();

    let mut ref_meeting = imported_meeting(&ref_db, "张三：今天确认季度预算与内网指标对齐。");
    ref_meeting
        .notes
        .archive
        .as_ref()
        .unwrap()
        .publish(&ref_db, Kind::Transcribe, None, "导入转写")
        .unwrap();
    let mut ref_a = Assistant::default();
    ref_a.model = Some(ref_model.clone());
    ref_a.minutes = Some(ref_model);

    // (a) Known Chrome-derived reference imported via Outcome::ImportedReference + Outcome::Reference:
    let imp_reply = ref_a
        .accept(
            &mut ref_meeting,
            &ref_db,
            Outcome::ImportedReference("chrome-ref.md".into(), chrome_ref_text.into()),
        )
        .unwrap();
    assert_eq!(imp_reply["type"], "meeting.reference_imported");
    let ref_archive = stage(
        &ref_db.meeting_dir().unwrap(),
        Kind::Transcribe,
        &format!("参考笔记 · chrome-ref.md\n\n{chrome_ref_text}"),
    )
    .unwrap();
    ref_a
        .accept(
            &mut ref_meeting,
            &ref_db,
            Outcome::Reference("chrome-ref.md".into(), chrome_ref_text.into(), ref_archive),
        )
        .unwrap();
    let saved_ref_job_id = ref_db.query_i64_for_test("SELECT MAX(id) FROM native_jobs") as u64;
    assert!(
        ref_db
            .job_taints(saved_ref_job_id)
            .unwrap()
            .contains(TaintClass::LoggedInChrome),
        "R9-P0-02: saved reference archive job MUST persist LoggedInChrome job_taints"
    );
    assert!(
        ref_meeting
            .notes
            .selected_taints()
            .contains(TaintClass::LoggedInChrome),
        "R9-P0-02: Notes::selected_taints MUST include reference_taints"
    );
    // Live summary MUST be denied on receiver lacking LoggedInChromeRead!
    ref_meeting.capture = Some(crate::host::meetings::Capture::new(uid(), None));
    let live_tok = uid();
    ref_a.tickets.insert(
        LIVE,
        Token {
            id: live_tok.clone(),
            scope: service::scope(&ref_meeting),
            until: Instant::now() + Duration::from_secs(60),
            cursor: 0,
            runs: Default::default(),
        },
    );
    let ref_mid = ref_meeting.id.clone();
    let live_denied = ref_a.route(
        &mut ref_meeting,
        1,
        &json!({
            "type": LIVE,
            "id": "r9-live-ref-deny",
            "v": 1,
            "meeting_id": ref_mid,
            "action": "run",
            "token": live_tok,
            "run": uid()
        }),
        LIVE,
        &ref_db,
        false,
    );
    ref_meeting.capture = None;
    assert_eq!(
        live_denied.unwrap_err(),
        DISCLOSURE_DENY,
        "R9-P0-02 / R11-P1-02: meeting.live MUST report disclosure refusal separately from assistant approval"
    );
    // Minutes generation MUST ALSO be denied on receiver lacking LoggedInChromeRead!
    let ref_raw = ref_meeting.plaintext();
    let prep_ref_min = ref_a
        .route(
            &mut ref_meeting,
            1,
            &json!({
                "type": "meeting.prepare_minutes",
                "id": "r9-prep-ref-min",
                "v": 1,
                "meeting_id": ref_mid,
                "text": ref_raw,
                "reference_notes": chrome_ref_text,
                "reference_name": "chrome-ref.md",
                "include_visual": false,
                "expected_revision": Value::Null
            }),
            "meeting.prepare_minutes",
            &ref_db,
            false,
        )
        .unwrap()
        .unwrap();
    let ref_min_denied = ref_a.route(
        &mut ref_meeting,
        1,
        &json!({
            "type": MINUTES,
            "id": "r9-run-ref-min",
            "v": 1,
            "meeting_id": ref_mid,
            "text": ref_raw,
            "reference_notes": chrome_ref_text,
            "reference_name": "chrome-ref.md",
            "include_visual": false,
            "expected_revision": Value::Null,
            "consent_token": prep_ref_min["consent_token"]
        }),
        MINUTES,
        &ref_db,
        false,
    );
    assert_eq!(
        ref_min_denied.unwrap_err(),
        DISCLOSURE_DENY,
        "R9-P0-02 / R11-P1-02: meeting.generate_minutes MUST report disclosure refusal separately from assistant approval"
    );

    // (b) Unknown imported reference file MUST conservatively mark UnknownLegacy!
    let mut unk_meeting = imported_meeting(&ref_db, "李四：同步外部参考文件。");
    unk_meeting
        .notes
        .archive
        .as_ref()
        .unwrap()
        .publish(&ref_db, Kind::Transcribe, None, "导入转写2")
        .unwrap();
    let unk_text = "来源不明的外部会议参考笔记正文。";
    ref_a
        .accept(
            &mut unk_meeting,
            &ref_db,
            Outcome::ImportedReference("ext-ref.md".into(), unk_text.into()),
        )
        .unwrap();
    let unk_archive = stage(
        &ref_db.meeting_dir().unwrap(),
        Kind::Transcribe,
        &format!("参考笔记 · ext-ref.md\n\n{unk_text}"),
    )
    .unwrap();
    ref_a
        .accept(
            &mut unk_meeting,
            &ref_db,
            Outcome::Reference("ext-ref.md".into(), unk_text.into(), unk_archive),
        )
        .unwrap();
    assert!(
        unk_meeting
            .notes
            .selected_taints()
            .contains(TaintClass::UnknownLegacy),
        "R9-P0-02: unknown imported reference file MUST conservatively mark UnknownLegacy"
    );
    let unk_job_id = ref_db.query_i64_for_test("SELECT MAX(id) FROM native_jobs") as u64;
    assert!(
        ref_db
            .job_taints(unk_job_id)
            .unwrap()
            .contains(TaintClass::UnknownLegacy),
        "R9-P0-02: unknown imported reference saved archive MUST persist UnknownLegacy job_taints"
    );

    // 10. R10-P0-01: Assistant revoke + reapproval MUST NOT erase imported reference provenance
    //     (for EITHER an unknown imported file saved after reapproval OR a previously saved
    //     Chrome-derived reference edited to non-empty text after reapproval)!
    let mut reauth_meeting = imported_meeting(&ref_db, "王五：复核撤销重授权后的参考笔记。");
    reauth_meeting
        .notes
        .archive
        .as_ref()
        .unwrap()
        .publish(&ref_db, Kind::Transcribe, None, "导入转写3")
        .unwrap();
    let reauth_unk = "重授权前导入的未知外部参考笔记。";
    ref_a
        .accept(
            &mut reauth_meeting,
            &ref_db,
            Outcome::ImportedReference("before-reauth.md".into(), reauth_unk.into()),
        )
        .unwrap();
    // Revoke and reapprove the meeting assistant BEFORE saving the imported reference!
    ref_a.revoke();
    let reauth_model = receiver("r9-ref-m", 1, "");
    ref_a.model = Some(reauth_model.clone());
    ref_a.minutes = Some(reauth_model.clone());
    let reauth_archive = stage(
        &ref_db.meeting_dir().unwrap(),
        Kind::Transcribe,
        &format!("参考笔记 · before-reauth.md\n\n{reauth_unk}"),
    )
    .unwrap();
    ref_a
        .accept(
            &mut reauth_meeting,
            &ref_db,
            Outcome::Reference("before-reauth.md".into(), reauth_unk.into(), reauth_archive),
        )
        .unwrap();
    assert!(
        reauth_meeting
            .notes
            .selected_taints()
            .contains(TaintClass::UnknownLegacy),
        "R10-P0-01: unknown reference imported before revoke+reapprove MUST keep UnknownLegacy when saved"
    );
    let reauth_job_id = ref_db.query_i64_for_test("SELECT MAX(id) FROM native_jobs") as u64;
    assert!(
        ref_db
            .job_taints(reauth_job_id)
            .unwrap()
            .contains(TaintClass::UnknownLegacy),
        "R10-P0-01: saved archive after revoke+reapprove MUST preserve UnknownLegacy"
    );
    // Also revoke+reapprove and edit `ref_meeting`'s previously saved Chrome-derived reference
    // to a modified non-empty string -> MUST preserve LoggedInChrome!
    ref_a.revoke();
    ref_a.model = Some(reauth_model.clone());
    ref_a.minutes = Some(reauth_model);
    let edited_chrome_text = "在原内网参考基础上微调后的非空文本。";
    let edited_archive = stage(
        &ref_db.meeting_dir().unwrap(),
        Kind::Transcribe,
        &format!("参考笔记 · chrome-ref.md\n\n{edited_chrome_text}"),
    )
    .unwrap();
    ref_a
        .accept(
            &mut ref_meeting,
            &ref_db,
            Outcome::Reference(
                "chrome-ref.md".into(),
                edited_chrome_text.into(),
                edited_archive,
            ),
        )
        .unwrap();
    assert!(
        ref_meeting
            .notes
            .selected_taints()
            .contains(TaintClass::LoggedInChrome),
        "R10-P0-01: editing a saved Chrome-derived reference after reauthorization MUST preserve LoggedInChrome"
    );
    let edited_job_id = ref_db.query_i64_for_test("SELECT MAX(id) FROM native_jobs") as u64;
    assert!(
        ref_db
            .job_taints(edited_job_id)
            .unwrap()
            .contains(TaintClass::LoggedInChrome),
        "R10-P0-01: edited Chrome-derived reference archive MUST preserve LoggedInChrome job_taints"
    );

    // 11. R11-P0-01: A failed empty-reference clear MUST NOT destroy pending imported provenance!
    //     Import an unknown reference into a meeting with no prior saved reference, attempt to clear
    //     with an archive that fails publication (`Err(SAVE)`), then save an edited non-empty body
    //     -> BOTH `selected_taints()` and persisted `job_taints` MUST still contain `UnknownLegacy`!
    let mut clear_fail_meeting = imported_meeting(&ref_db, "赵六：测试清空失败保留导入来源。");
    clear_fail_meeting
        .notes
        .archive
        .as_ref()
        .unwrap()
        .publish(&ref_db, Kind::Transcribe, None, "导入转写4")
        .unwrap();
    let orig_import = "首次导入的外部机密术语表原文。";
    ref_a
        .accept(
            &mut clear_fail_meeting,
            &ref_db,
            Outcome::ImportedReference("glossary.md".into(), orig_import.into()),
        )
        .unwrap();
    // Stage an archive in an unrelated database directory so `publish_with_taints` deterministically fails!
    let wrong_dir = crate::store::private_test_dir();
    let wrong_db = Store::open(wrong_dir.path()).unwrap();
    let bad_clear_archive = stage(
        &wrong_db.meeting_dir().unwrap(),
        Kind::Transcribe,
        "参考笔记 · glossary.md\n\n",
    )
    .unwrap();
    let clear_err = ref_a.accept(
        &mut clear_fail_meeting,
        &ref_db,
        Outcome::Reference("glossary.md".into(), String::new(), bad_clear_archive),
    );
    assert_eq!(
        clear_err.unwrap_err(),
        SAVE,
        "R11-P0-01: mismatched-directory archive publication must fail with SAVE"
    );
    // Now retry saving an EDITED non-empty version whose digest differs from `orig_import`!
    let edited_import = "修改后重新提交的外部机密术语表内容。";
    let retry_archive = stage(
        &ref_db.meeting_dir().unwrap(),
        Kind::Transcribe,
        &format!("参考笔记 · glossary.md\n\n{edited_import}"),
    )
    .unwrap();
    ref_a
        .accept(
            &mut clear_fail_meeting,
            &ref_db,
            Outcome::Reference("glossary.md".into(), edited_import.into(), retry_archive),
        )
        .unwrap();
    assert!(
        clear_fail_meeting
            .notes
            .selected_taints()
            .contains(TaintClass::UnknownLegacy),
        "R11-P0-01: failed empty-reference save MUST preserve pending UnknownLegacy on edited retry"
    );
    let retry_job_id = ref_db.query_i64_for_test("SELECT MAX(id) FROM native_jobs") as u64;
    assert!(
        ref_db
            .job_taints(retry_job_id)
            .unwrap()
            .contains(TaintClass::UnknownLegacy),
        "R11-P0-01: edited retry after failed clear MUST persist UnknownLegacy in job_taints"
    );

    // 12. R11-P1-02: Independently pinned minutes receiver B vs chat receiver A:
    //     Granting disclosure on A leaves pinned minutes receiver B unauthorized and
    //     `meeting.prepare_minutes` reports B's missing disclosure categories cleanly!
    let model_a = receiver("chat-model-a", 1, "");
    let model_b = receiver("minutes-model-b", 2, "");
    let rec_a = crate::store::taints::Receiver::from_endpoint(&model_a.endpoint, &model_a.name);
    let rec_b = crate::store::taints::Receiver::from_endpoint(&model_b.endpoint, &model_b.name);
    let mut ab_assistant = Assistant::default();
    ab_assistant.model = Some(model_a);
    ab_assistant.minutes = Some(model_b);
    for cat in [
        crate::store::taints::DataCategory::LocalFilesDisclosure,
        crate::store::taints::DataCategory::LoggedInChromeRead,
        crate::store::taints::DataCategory::TabMetadataDisclosure,
        crate::store::taints::DataCategory::VisualFrames,
    ] {
        ref_db.grant_receiver_category(&rec_a, cat).unwrap();
    }
    let ab_raw = clear_fail_meeting.plaintext();
    let ab_mid = clear_fail_meeting.id.clone();
    let ab_prep = ab_assistant
        .route(
            &mut clear_fail_meeting,
            1,
            &json!({
                "type": "meeting.prepare_minutes",
                "id": "r11-ab-prep",
                "v": 1,
                "meeting_id": ab_mid,
                "text": ab_raw,
                "reference_notes": edited_import,
                "reference_name": "glossary.md",
                "include_visual": false,
                "expected_revision": Value::Null
            }),
            "meeting.prepare_minutes",
            &ref_db,
            false,
        )
        .unwrap()
        .unwrap();
    assert_eq!(ab_prep["target"]["model_name"], "minutes-model-b");
    assert_eq!(
        ab_prep["disclosure_required"], true,
        "R11-P1-02: prepare_minutes must surface missing disclosure on pinned minutes receiver B: {ab_prep}"
    );
    assert!(
        ab_prep["missing_disclosure_categories"]
            .as_array()
            .is_some_and(|a| !a.is_empty()),
        "R11-P1-02: missing_disclosure_categories must list missing grants on receiver B: {ab_prep}"
    );
    let ab_denied = ab_assistant.route(
        &mut clear_fail_meeting,
        1,
        &json!({
            "type": MINUTES,
            "id": "r11-ab-run-deny",
            "v": 1,
            "meeting_id": ab_mid,
            "text": ab_raw,
            "reference_notes": edited_import,
            "reference_name": "glossary.md",
            "include_visual": false,
            "expected_revision": Value::Null,
            "consent_token": ab_prep["consent_token"]
        }),
        MINUTES,
        &ref_db,
        false,
    );
    assert_eq!(
        ab_denied.unwrap_err(),
        DISCLOSURE_DENY,
        "R11-P1-02: minutes on pinned receiver B without B's grant must fail with DISCLOSURE_DENY"
    );
    // Now explicitly grant disclosure on pinned minutes receiver B -> prepare_minutes reports no missing grants!
    for cat in [
        crate::store::taints::DataCategory::LocalFilesDisclosure,
        crate::store::taints::DataCategory::LoggedInChromeRead,
        crate::store::taints::DataCategory::TabMetadataDisclosure,
        crate::store::taints::DataCategory::VisualFrames,
    ] {
        ref_db.grant_receiver_category(&rec_b, cat).unwrap();
    }
    let ab_prep_ok = ab_assistant
        .route(
            &mut clear_fail_meeting,
            1,
            &json!({
                "type": "meeting.prepare_minutes",
                "id": "r11-ab-prep-ok",
                "v": 1,
                "meeting_id": ab_mid,
                "text": ab_raw,
                "reference_notes": edited_import,
                "reference_name": "glossary.md",
                "include_visual": false,
                "expected_revision": Value::Null
            }),
            "meeting.prepare_minutes",
            &ref_db,
            false,
        )
        .unwrap()
        .unwrap();
    assert!(
        ab_prep_ok.get("disclosure_required").is_none(),
        "R11-P1-02: once pinned receiver B is granted, prepare_minutes must report no missing disclosure: {ab_prep_ok}"
    );
}
