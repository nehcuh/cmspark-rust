use super::*;
use crate::transport::fixture;
use std::io::{Read, Write};

const ORIGIN: &str = "fixture.invalid";
const ENDPOINT: &str = "https://fixture.invalid/v1/audio/transcriptions";

fn recv(s: &mut fixture::Server) -> Vec<u8> {
    let mut seen = Vec::new();
    let mut chunk = [0; 8192];
    loop {
        let n = s.read(&mut chunk).unwrap();
        assert!(n > 0 && seen.len() <= LIMIT + 8192);
        seen.extend_from_slice(&chunk[..n]);
        let Some(end) = seen.windows(4).position(|w| w == b"\r\n\r\n") else {
            continue;
        };
        let headers = String::from_utf8_lossy(&seen[..end]).to_ascii_lowercase();
        let length: usize = headers
            .lines()
            .find_map(|s| s.strip_prefix("content-length: "))
            .unwrap()
            .parse()
            .unwrap();
        if seen.len() < end + 4 + length {
            continue;
        }
        assert!(headers.starts_with("post /v1/audio/transcriptions http/1.1\r\n"));
        assert!(headers.contains("authorization: bearer fixture-synthetic-key"));
        assert!(headers.contains("host: fixture.invalid"));
        assert!(headers.contains("multipart/form-data"));
        return seen.split_off(end + 4);
    }
}
fn answer(mut s: fixture::Server) {
    let body = recv(&mut s);
    let text = String::from_utf8_lossy(&body);
    assert!(text.contains("name=\"file\"; filename=\"audio.wav\""));
    assert!(text.contains("audio/wav\r\n\r\nRIFF"));
    assert!(text.contains("name=\"model\"\r\n\r\nfixture-transcribe"));
    assert!(text.contains("name=\"language\"\r\n\r\nzh"));
    assert!(!text.contains("fixture-synthetic-key"));
    let reply = r#"{"text":"Synthetic transcript"}"#;
    write!(s,"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",reply.len(),reply).unwrap();
    s.flush().unwrap()
}
impl Workspace {
    pub(in crate::host) fn approve_external_fixture(&mut self, cx: &mut Context<Self>) {
        let live = match std::env::var("CMSPARK_TEST_EXTERNAL_ASR").as_deref() {
            Ok("live") => true,
            Ok("1") => false,
            _ => panic!("missing isolated fixture mode"),
        };
        let external = &mut self.host.meetings.external;
        let offer = external.offer.as_mut().unwrap();
        assert_eq!(offer.target.url, ENDPOINT);
        let (listener, _thread) = fixture::tls(ORIGIN, answer);
        Arc::get_mut(&mut offer.target).unwrap().tls.fixture = Some(listener);
        let identity = external.identity.clone();
        if live {
            self.approve_external_live(&identity, cx)
        } else {
            self.approve_external(&identity, cx)
        }
    }
}
fn selected() -> External {
    let mut state = External::default();
    state.select(17,&json!({"type":"meeting.asr.set","expected_identity":state.identity,"source":"settings","mode":"external",
        "external":{"style":"openai","baseUrl":"https://fixture.invalid/v1","model":"fixture-transcribe","apiKey":"fixture-synthetic-key"}})).unwrap();
    assert_eq!(state.offer.as_ref().unwrap().target.url, ENDPOINT);
    state
}
fn wav() -> Vec<u8> {
    let mut data = crate::transcription::pcm_header_at(128, 16_000).to_vec();
    data.extend([0; 128]);
    data
}
fn authorize(state: &External, wav: &[u8]) -> Value {
    json!({"type":"meeting.asr.authorize","privacy_ack_v1":true,"privacy_ack_meeting_asr_v1":true,
        "lang":"zh-Hans","config_identity":state.identity,"segments":[{"bytes":wav.len(),"sha256":hex::encode(digest(&SHA256,wav))}]})
}
fn segment(state: &mut External) -> Value {
    state.offer.as_mut().unwrap().approved = true;
    let data = wav();
    let ticket = state
        .process(17, &authorize(state, &data), "meeting")
        .unwrap()
        .unwrap();
    json!({"type":"meeting.asr.segment","id":"work","token":ticket["token"],"index":0,"data":STANDARD.encode(data)})
}
fn finish(state: &mut External) -> Value {
    let started = Instant::now();
    loop {
        if let Some((peer, id, v)) = state.finish(Some("meeting")) {
            assert_eq!((peer, id.as_str()), (17, "work"));
            return v;
        }
        assert!(started.elapsed() < Duration::from_secs(4));
        std::thread::sleep(Duration::from_millis(4))
    }
}
#[test]
fn only_the_chosen_recipient_and_exact_ordered_file_can_be_sent() {
    let mut state = selected();
    let msg = state.state(17, json!({}));
    assert!(!msg.to_string().contains("fixture-synthetic-key"));
    assert!(!state.state(30, json!({})).to_string().contains(ORIGIN));
    let mut begin = authorize(&state, &wav());
    assert_eq!(state.process(17, &begin, "meeting"), Err(REQUIRED));
    state.offer.as_mut().unwrap().approved = true;
    begin["privacy_ack_meeting_asr_v1"] = json!(false);
    assert_eq!(state.process(17, &begin, "meeting"), Err(REQUIRED));
    begin["privacy_ack_meeting_asr_v1"] = json!(true);
    begin["config_identity"] = json!("stale");
    assert_eq!(state.process(17, &begin, "meeting"), Err(CHANGED));
    let mut corrupt = wav();
    corrupt[4] ^= 1;
    let malformed = Job::new(&authorize(&state, &corrupt), "meeting").unwrap();
    assert!(
        malformed
            .audio(&json!({"index":0,"data":STANDARD.encode(corrupt)}))
            .is_err()
    );
    let msg = segment(&mut state);
    assert_eq!(state.process(17, &msg, "other"), Err(REQUIRED));
    assert_eq!(state.process(19, &msg, "meeting"), Err(REQUIRED));
    let mut wrong = msg.clone();
    wrong["index"] = json!(1);
    assert_eq!(
        state.process(17, &wrong, "meeting"),
        Err("external_segment_order")
    );
    wrong["index"] = json!(0);
    let mut other = wav();
    other[46] ^= 7;
    wrong["data"] = json!(STANDARD.encode(other));
    assert_eq!(state.process(17, &wrong, "meeting"), Err(MISMATCH));
    assert!(!state.busy());
    state.offer.as_mut().unwrap().until = Instant::now();
    assert_eq!(state.process(17, &msg, "meeting"), Err(REQUIRED));
    state.disconnect(17);
    assert!(state.offer.is_none());
    assert_eq!(state.process(17, &msg, "meeting"), Err(REQUIRED))
}
#[test]
fn reject_ambiguous_credential_routes_and_reuse() {
    let mut state = selected();
    let mut change = json!({"type":"meeting.asr.set","mode":"external","source":"settings","expected_identity":state.identity,
        "external":{"style":"openai","model":"fixture","baseUrl":"https://other.invalid/v1"}});
    assert_eq!(
        state.select(17, &change),
        Err("external_key_required_for_endpoint")
    );
    change["external"]["apiKey"] = json!("synthetic");
    for bad in [
        "",
        "http://public.invalid",
        "https://127.0.0.1",
        "https://local.local",
        "https://x@public.invalid",
        "https://public.invalid?token=bad",
        "https://public.invalid/%2e",
        "https://public.invalid//x",
    ] {
        change["external"]["baseUrl"] = json!(bad);
        assert!(state.select(17, &change).is_err())
    }
    assert_eq!(state.offer.as_ref().unwrap().target.url, ENDPOINT);
    change["external"]["baseUrl"] = json!("https://other.invalid");
    change["expected_identity"] = json!("wrong");
    assert_eq!(state.select(17, &change), Err(CHANGED));
    change["external"]["style"] = json!("deepseek");
    change["external"].as_object_mut().unwrap().remove("model");
    let t = Target::parse(&change["external"]).unwrap();
    assert_eq!(t.url, "https://other.invalid/v1/tools/asr");
}
#[test]
fn single_request_tls_and_actual_inflight_cancellation() {
    for cancel in [false, true] {
        let (sent, rx) = std::sync::mpsc::channel();
        let (address, server) = fixture::tls(ORIGIN, move |mut s| {
            if !cancel {
                return answer(s);
            }
            recv(&mut s);
            sent.send(()).unwrap();
            let mut b = [0];
            match s.read(&mut b) {
                Ok(0) => {}
                Err(e)
                    if !matches!(
                        e.kind(),
                        std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock
                    ) => {}
                _ => panic!("cancel did not close connection"),
            }
        });
        let mut state = selected();
        Arc::get_mut(&mut state.offer.as_mut().unwrap().target)
            .unwrap()
            .tls
            .fixture = Some(address);
        let msg = segment(&mut state);
        assert!(state.process(17, &msg, "meeting").unwrap().is_none());
        assert_eq!(state.process(17, &msg, "meeting"), Err(BUSY));
        if cancel {
            rx.recv_timeout(Duration::from_secs(3)).unwrap();
            let result = state
                .process(
                    17,
                    &json!({"type":"meeting.asr.cancel","token":msg["token"]}),
                    "meeting",
                )
                .unwrap()
                .unwrap();
            assert_eq!(result["delivery"], "unknown");
            let error = finish(&mut state);
            assert_eq!(error["code"], "aborted");
            assert!(error.get("text").is_none());
        } else {
            let result = finish(&mut state);
            assert_eq!(result["delivery"], "sent");
            assert_eq!(result["text"], "Synthetic transcript");
        }
        server.join().unwrap();
        assert!(state.offer.is_none());
        assert_eq!(state.process(17, &msg, "meeting"), Err(REQUIRED))
    }
}

#[test]
fn live_access_requires_matching_identity_both_confirmations_and_no_retention() {
    let db = Store::memory();
    let mut state = Meetings {
        external: selected(),
        grant: Some(Permit {
            peer: 17,
            model: Some(ID.into()),
            local_edits: false,
            upload: None,
            grouping: None,
            dictation: None,
            ready: true,
            deadline: Instant::now() + Duration::from_secs(30),
            worker: None,
            meeting: None,
        }),
        ..Default::default()
    };
    let create = json!({"type":"meeting.create","v":1,"title":"isolated"});
    let opened = state.request(17, &create, &db).unwrap();
    let session = &opened["meeting"]["id"];
    let start = json!({"type":"meeting.start","v":1,"id":"begin","meeting_id":session,"queue_contract":1,"expected_capture_epoch":0,
        "capture_id":Uuid::new_v4().to_string(),"privacy_ack_v1":true,"privacy_ack_meeting_asr_v1":true,
        "live_asr":state.external.identity,"audio_retained":false});
    assert!(state.request(17, &start, &db).is_err());
    let offer = state.external.offer.as_mut().unwrap();
    offer.approved = true;
    offer.live = Some(Arc::new(Live::new(offer.target.clone())));
    assert!(!state.can_approve_recording() && !state.can_approve_grouping());
    assert!(state.request(18, &start, &db).is_err());
    for (field, value) in [
        ("live_asr", json!("local")),
        ("live_asr", json!("a".repeat(64))),
        ("privacy_ack_v1", json!(false)),
        ("privacy_ack_meeting_asr_v1", json!(false)),
        ("privacy_ack_v2", json!(true)),
        ("save_recording", json!(true)),
        ("audio_retained", json!(true)),
    ] {
        let mut invalid = start.clone();
        invalid[field] = value;
        assert!(state.request(17, &invalid, &db).is_err());
    }
    assert_eq!(
        state.request(17, &start, &db).unwrap()["type"],
        "meeting.started"
    );
    assert!(state.request(17, &start, &db).is_err());
    state.disconnect(17);
    assert!(state.external.offer.is_none() && state.grant.is_none());
}

#[test]
fn live_revoke_interrupts_active_http_and_blocks_late_audio() {
    let (sent, rx) = std::sync::mpsc::channel();
    let (address, server) = fixture::tls(ORIGIN, move |mut s| {
        recv(&mut s);
        sent.send(()).unwrap();
        let mut data = [0; 1];
        match s.read(&mut data) {
            Ok(0) => {}
            Err(e)
                if !matches!(
                    e.kind(),
                    std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock
                ) => {}
            _ => panic!("revoke did not close the live connection"),
        }
    });
    let mut state = selected();
    let offer = state.offer.as_mut().unwrap();
    Arc::get_mut(&mut offer.target).unwrap().tls.fixture = Some(address);
    let live = Arc::new(Live::new(offer.target.clone()));
    offer.live = Some(live.clone());
    offer.approved = true;
    std::thread::scope(|scope| {
        let task = scope.spawn(|| live.recognize(&[0.4; 320], Some("zh"), &AtomicBool::default()));
        rx.recv_timeout(Duration::from_secs(3)).unwrap();
        state.clear();
        assert_eq!(task.join().unwrap(), Err("aborted"));
        assert_eq!(
            live.recognize(&[0.4; 320], Some("zh"), &AtomicBool::default()),
            Err("aborted")
        );
    });
    server.join().unwrap();
}
