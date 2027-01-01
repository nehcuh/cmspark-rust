use super::*;
use crate::store::jobs::extension::Writer;
use base64::{Engine, engine::general_purpose::STANDARD};
use std::sync::mpsc::sync_channel;

fn armed() -> Meetings {
    Meetings {
        grant: Some(Permit {
            peer: 1,
            model: Some("medium".into()),
            local_edits: false,
            upload: None,
            grouping: None,
            dictation: None,
            ready: true,
            deadline: Instant::now() + Duration::from_secs(60),
            worker: None,
            meeting: None,
        }),
        ..Default::default()
    }
}
#[test]
fn one_grant_one_peer_one_capture_and_never_existing_data() {
    let db = Store::memory();
    let mut state = Meetings::default();
    let create = json!({"type":"meeting.create","v":1,"title":"synthetic"});
    assert_eq!(state.request(1, &create, &db), Err(DENIED));
    state = armed();
    let opened = state.request(1, &create, &db).unwrap();
    let id = &opened["meeting"]["id"];
    let read = json!({"type":"meeting.get","v":1,"meeting_id":id});
    assert!(state.request(1, &create, &db).is_err());
    assert_eq!(state.request(2, &read, &db), Err(DENIED));
    assert_eq!(
        state
            .request(2, &json!({"type":"meeting.list","v":1}), &db)
            .unwrap()["meetings"],
        json!([])
    );
    state.disconnect(2);
    assert!(state.request(1, &read, &db).is_ok());
    let start = json!({"type":"meeting.start","v":1,"id":"begin","meeting_id":id,"queue_contract":1,"expected_capture_epoch":0,
        "capture_id":Uuid::new_v4().to_string(),"privacy_ack_v1":true,"privacy_ack_v2":true,"live_asr":"local","audio_retained":false});
    for (key, value) in [
        ("privacy_ack_v1", json!(false)),
        ("privacy_ack_v2", json!(false)),
        ("expected_capture_epoch", json!(1)),
        ("meeting_id", json!("previous")),
        ("save_recording", json!(true)),
        ("audio_retained", json!(true)),
        ("live_asr", json!("a".repeat(64))),
        ("capture_id", json!("fake")),
        ("unrecognized", json!(true)),
        ("queue_contract", json!(0)),
    ] {
        let mut bad = start.clone();
        bad[key] = value;
        assert!(state.request(1, &bad, &db).is_err(), "{key}");
    }
    assert_eq!(state.request(2, &start, &db), Err(DENIED));
    assert_eq!(
        state.request(1, &start, &db).unwrap()["type"],
        "meeting.started"
    );
    assert!(state.request(1, &start, &db).is_err());
    assert!(
        state
            .request(1, &json!({"type":"meeting.end","v":1,"meeting_id":id}), &db)
            .is_err()
    );
    state.disconnect(1);
    assert_eq!(state.request(1, &read, &db), Err(DENIED));
    let mut replacement = armed();
    replacement.grant.as_mut().unwrap().deadline = Instant::now();
    assert_eq!(replacement.request(1, &create, &db), Err(DENIED));
}

#[cfg(not(target_os = "macos"))]
#[test]
fn desktop_requires_a_selected_model_and_never_falls_back_to_system_speech() {
    let dir = crate::store::private_test_dir();
    let db = Store::open(dir.path()).unwrap();
    let mut state = Meetings::default();
    assert!(state.arm(1, None, &db).is_err());
    assert!(
        state
            .arm(1, Some(Path::new("ggml-unknown.bin")), &db)
            .is_err()
    );
    assert!(!state.busy() && !state.granted());
    let status = state
        .request(1, &json!({"type":"voice.system.state"}), &db)
        .unwrap();
    assert_eq!(status["systemSpeech"]["available"], false);
    assert_eq!(status["meetingOnDevice"], false);
    assert_eq!(
        state.request(1, &json!({"type":"meeting.create","v":1}), &db),
        Err(DENIED)
    );
    let status = state
        .request(1, &json!({"type":"voice.model.get_state"}), &db)
        .unwrap();
    assert_eq!(status["models"]["medium"]["status"], "absent");
}

fn voice(kind: &str) -> Value {
    let mut data = json!({"type":format!("voice.stt.{kind}"),"sessionId":"fixture","capture_epoch":1,"queue_contract":1,"v":1});
    if kind == "start" {
        data["format"] = json!("pcm_s16le");
        data["sampleRate"] = json!(16000);
        data["channels"] = json!(1);
        data["privacy_ack_v2"] = json!(true);
        data["modelId"] = json!("medium");
    }
    data
}

fn chunk(n: usize, size: usize) -> Value {
    let mut frame = voice("chunk");
    frame["credit_id"] = json!(n);
    frame["sample_offset"] = json!((n - 1) * 640);
    frame["frame_count"] = json!(size);
    frame["data"] = json!(STANDARD.encode(vec![0; size * 2]));
    frame
}
fn end(size: usize) -> Value {
    let mut frame = voice("end");
    frame["stop_reason"] = json!("user_stop");
    frame["last_credit_id"] = json!(size.div_ceil(640));
    frame["final_sample_end"] = json!(size);
    frame
}
#[test]
fn strict_credit_offsets_retry_and_end_require_exact_contiguous_bytes() {
    let db = Store::memory();
    let (tx, rx) = sync_channel(8);
    let mut c = Capture::new("fixture".into(), None);
    let call = |c: &mut Capture, m: &Value| c.voice("meeting", m, "medium", &tx, &db);
    for (key, value) in [
        ("sessionId", json!("stale")),
        ("modelId", json!("small")),
        ("engine", json!("system")),
        ("privacy_ack_v2", json!(false)),
        ("channels", json!(2)),
        ("sampleRate", json!(44100)),
    ] {
        let mut bad = voice("start");
        bad[key] = value;
        assert!(call(&mut c, &bad).is_err());
    }
    let ack = call(&mut c, &voice("start")).unwrap();
    assert_eq!(ack["credits"].as_array().unwrap().len(), 8);
    for bad in [chunk(2, 640), chunk(1, 641), chunk(1, 0)] {
        assert!(call(&mut c, &bad).is_err());
    }
    let first = chunk(1, 640);
    let mut bad = first.clone();
    bad["data"] = json!("?".repeat(1708));
    assert!(call(&mut c, &bad).is_err());
    assert_eq!(c.received, 0);
    let saved = call(&mut c, &first).unwrap();
    assert_eq!(saved["accepted_through"], 640);
    assert_eq!(saved["committed_end"], 0);
    assert_eq!(call(&mut c, &first).unwrap(), saved);
    bad["data"] = json!(STANDARD.encode(vec![1; 1280]));
    assert!(call(&mut c, &bad).is_err());
    c.request_stop();
    assert_eq!(c.status("meeting")["input_open"], false);
    assert_eq!(call(&mut c, &chunk(2, 97)).unwrap()["credits"], json!([]));
    assert!(call(&mut c, &chunk(3, 1)).is_err());
    assert!(call(&mut c, &end(640)).is_err());
    let draining = call(&mut c, &end(737)).unwrap();
    assert_eq!(draining["phase"], "draining");
    assert_eq!(draining["committed_end"], 0);
    assert_eq!(rx.try_recv().unwrap().samples.len(), 737);
    c.accept(
        &db,
        worker::Commit {
            wave: None,
            start: 0,
            end: 737,
            text: String::new(),
            archive: None,
        },
    )
    .unwrap();
    assert_eq!(c.status("meeting")["completion"]["outcome"], "complete");
}

#[test]
fn credit_limit_and_cancellation_block_late_delivery() {
    let db = Store::memory();
    let (tx, _rx) = sync_channel(8);
    let mut c = Capture::new("fixture".into(), None);
    c.voice("m", &voice("start"), "medium", &tx, &db).unwrap();
    let mut data = chunk(1, 640);
    for n in 0..CAPACITY / 640 {
        data["credit_id"] = json!(n + 1);
        data["sample_offset"] = json!(n * 640);
        c.voice("m", &data, "medium", &tx, &db).unwrap();
    }
    assert_eq!(c.status("m")["credits"], json!([]));
    assert!(
        c.voice("m", &chunk(CAPACITY / 640 + 1, 640), "medium", &tx, &db)
            .is_err()
    );
    assert_eq!(
        c.voice("m", &voice("abort"), "medium", &tx, &db).unwrap()["completion"]["outcome"],
        "cancelled"
    );
    assert!(
        c.accept(
            &db,
            worker::Commit {
                wave: None,
                start: 0,
                end: SEGMENT,
                text: "late".into(),
                archive: None
            }
        )
        .is_err()
    );
    assert_eq!(c.status("m")["committed_end"], 0);
}

#[test]
fn saved_prefix_survives_disconnect_and_cannot_follow_a_replaced_path() {
    let tmp = crate::store::private_test_dir();
    let db = Store::open(tmp.path()).unwrap();
    let dir = db.meeting_dir().unwrap();
    let mut file = Writer::new(&dir).unwrap();
    let text = "[00:00:00.000–00:00:01.000] synthetic\n";
    let archive = file.append(text).unwrap();
    let mut c = Capture::new("fixture".into(), None);
    c.received = SEGMENT;
    c.accept(
        &db,
        worker::Commit {
            wave: None,
            start: 0,
            end: SEGMENT,
            text: "synthetic".into(),
            archive: Some(archive),
        },
    )
    .unwrap();
    assert_eq!(c.status("m")["saved_text_segments"], 1);
    let job = db.jobs(true, 5).unwrap().remove(0);
    assert!(job.saved() && job.archive_only());
    let path = job.existing(&dir).unwrap();
    #[cfg(unix)]
    {
        let old = dir.join("old");
        std::fs::rename(&path, &old).unwrap();
        std::fs::write(&path, "replacement").unwrap();
        assert!(file.append("refused").is_err());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "replacement");
        std::fs::remove_file(&path).unwrap();
        std::fs::rename(&old, &path).unwrap();
        let link = dir.join("link");
        std::fs::hard_link(&path, &link).unwrap();
        assert!(file.append("refused").is_err());
        std::fs::remove_file(link).unwrap();
    }
    #[cfg(windows)]
    {
        // The writer and the archive exclusively pin this file until
        // their last readback/commit. No replacement can enter the flow.
        assert!(std::fs::rename(&path, dir.join("old")).is_err());
        assert!(std::fs::write(&path, "replacement").is_err());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), text);
    }
    drop(file);
    drop(c);
    drop(db);
    let db = Store::open(tmp.path()).unwrap();
    let recovered = db.jobs(true, 5).unwrap().remove(0);
    assert!(recovered.archive_only());
    assert_eq!(
        std::fs::read_to_string(recovered.existing(&dir).unwrap()).unwrap(),
        text
    );
}

#[gpui_kit::test]
fn approved_connection_can_be_revoked_from_the_main_window(cx: &mut gpui_kit::TestAppContext) {
    use gpui_kit::{AppContext, test::TestWindowExt};
    let (win, app) = crate::tests::fixture(cx, false);
    cx.update_window(win, |_, w, cx| {
        app.update(cx, |s, cx| {
            s.host.meetings = armed();
            cx.notify();
        });
        w.render_frame(cx);
        assert!(w.find("revoke-panel-indicator").visible());
        w.click("revoke-panel-indicator", cx);
        assert!(!app.read(cx).host.meetings.granted());
        w.click("meetings", cx);
        assert!(w.find("import").visible());
        #[cfg(not(target_os = "macos"))]
        assert!(w.find("select-whisper").visible());
    })
    .unwrap();
}

#[test]
fn a_text_grant_cannot_start_a_capture_or_rebind_to_another_connection() {
    let db = Store::memory();
    let mut state = armed();
    state.grant.as_mut().unwrap().model = None;
    assert!(state.granted());
    assert!(!state.busy());
    assert!(!state.can_approve_recording());
    let cmd = json!({"type":"meeting.create","v":1,"id":"create"});
    let id = state.request(1, &cmd, &db).unwrap()["meeting"]["id"].clone();
    let begin = json!({"type":"meeting.start","v":1,"id":"start","meeting_id":id,
        "queue_contract":1,"expected_capture_epoch":0,"capture_id":Uuid::new_v4().to_string(),
        "privacy_ack_v1":true,"privacy_ack_v2":true,"live_asr":"local","audio_retained":false});
    assert_eq!(state.request(1, &begin, &db), Err(DENIED));
    assert!(state.grant.as_ref().unwrap().active().is_none());
    let inspect = json!({"type":"meeting.get","v":1,"id":"get","meeting_id":id});
    assert_eq!(state.request(2, &inspect, &db), Err(DENIED));
    assert!(state.request(1, &inspect, &db).is_ok());
    state.grant.as_mut().unwrap().deadline = Instant::now();
    assert_eq!(state.request(1, &inspect, &db), Err(DENIED));
    state.disconnect(1);
    assert!(!state.granted());
}

#[gpui_kit::test]
fn preparation_navigation_never_grants_capture_and_status_is_scoped(
    cx: &mut gpui_kit::TestAppContext,
) {
    use crate::{host::wire::fixture::paired, store::private_test_dir};
    use gpui_kit::AppContext;
    let dir = private_test_dir();
    let (server, _socket, peer, _rx) = paired(dir.path(), false);
    let (window, app) = crate::tests::fixture(cx, false);
    cx.update_window(window, |_, w, cx| {
        app.update(cx, |s, cx| {
            s.host.server = Some(server);
            s.host.peers.insert(peer);
            s.host.browser.connect(peer, "panel", "test");
            let open =
                json!({"type":"meeting.preparation.open","id":"prep","v":1,"user_gesture":true});
            for (field, value) in [
                ("user_gesture", json!(false)),
                ("save_recording", json!(true)),
                ("grouping", json!(true)),
            ] {
                let mut bad = open.clone();
                bad[field] = value;
                assert!(s.host_route(peer, &bad, w, cx).is_err());
                assert!(s.page == crate::Page::Chat);
            }
            s.host_route(peer, &open, w, cx).unwrap();
            assert!(s.page == crate::Page::Meetings);
            assert!(!s.host.meetings.granted());
            assert_eq!(s.meeting_preparation(peer)["stage"], "missing");
            let mut state = armed();
            state.grant.as_mut().unwrap().peer = peer;
            let session = state
                .request(
                    peer,
                    &json!({"v":1,"type":"meeting.create","title":"private title"}),
                    s.local.as_ref().unwrap(),
                )
                .unwrap();
            s.host.meetings = state;
            let ready = s.meeting_preparation(peer);
            assert_eq!(ready["stage"], "live");
            assert_eq!(ready["media"], "none");
            assert_eq!(ready["grouping"], "off");
            assert_eq!(ready["edits"], "after");
            assert_eq!(ready["meeting_id"], session["meeting"]["id"]);
            assert!(!ready.to_string().contains("private title"));
            assert_eq!(s.meeting_preparation(peer + 1), json!({"stage":"busy"}));
            s.approve_meeting_wave(cx);
            let audio = s.meeting_preparation(peer);
            assert_eq!(audio["media"], "wave");
            assert_eq!(audio["grouping"], "off");
            assert_eq!(audio["edits"], "after");
            s.revoke_meeting(cx);
            assert_eq!(s.meeting_preparation(peer)["stage"], "missing");
        })
    })
    .unwrap();
}
