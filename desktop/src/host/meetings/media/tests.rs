use super::*;

fn owner() -> Permit {
    Permit {
        peer: 1,
        model: Some("medium".into()),
        local_edits: false,
        upload: None,
        grouping: None,
        dictation: None,
        ready: true,
        deadline: Instant::now() + Duration::from_secs(60),
        worker: None,
        meeting: Some(Meeting {
            retained: false,
            notes: Default::default(),
            id: Uuid::new_v4().to_string(),
            started: String::new(),
            ended: None,
            title: "Synthetic".into(),
            capture: Some(Capture::new(Uuid::new_v4().to_string(), None)),
        }),
    }
}

fn request(owner: &Permit, action: &str) -> Value {
    json!({"type":format!("meeting.video.{action}"),"v":1,"id":owner.meeting.as_ref().unwrap().id,
        "capture_id":owner.active().unwrap().id})
}

fn finish_pending(media: &mut Media, owner: Option<&Permit>, db: &Store) -> Option<Value> {
    let deadline = Instant::now() + Duration::from_secs(5);
    while media.pending.iter().any(|t| !t.task.is_finished()) {
        assert!(Instant::now() < deadline);
        std::thread::yield_now();
    }
    media.poll(owner, Some(db)).map(|r| r.2)
}

fn start(media: &mut Media, p: &Permit, db: &Store) {
    media.allowed = true;
    assert!(
        media
            .request(p, &request(p, "open"), db, false)
            .unwrap()
            .is_none()
    );
    let ack = finish_pending(media, Some(p), db).unwrap();
    assert_eq!(ack["verification_contract"], 1);
    let mut append = request(p, "append");
    let mut bytes = [0u8; 123];
    bytes[..4].copy_from_slice(b"\x1a\x45\xdf\xa3");
    append["offset"] = json!(0);
    append["data"] = json!(STANDARD.encode(bytes));
    assert!(media.request(p, &append, db, false).unwrap().is_none());
    assert_eq!(finish_pending(media, Some(p), db).unwrap()["offset"], 123);
}

#[test]
fn finish_is_idempotent_but_cannot_relabel_partial_or_corrupt_bytes() {
    for partial in [false, true] {
        let tmp = crate::store::private_test_dir();
        let db = Store::open(tmp.path()).unwrap();
        let p = owner();
        let mut media = Media::default();
        assert!(media.request(&p, &request(&p, "open"), &db, false).is_err());
        start(&mut media, &p, &db);
        let mut finish = request(&p, "finish");
        finish["offset"] = json!(123);
        finish["partial"] = json!(partial);
        finish["elapsed_ms"] = json!(5000);
        finish["verification_contract"] = json!(1);
        if partial {
            assert!(media.request(&p, &finish, &db, false).is_err());
            finish
                .as_object_mut()
                .unwrap()
                .remove("verification_contract");
            assert!(media.request(&p, &finish, &db, false).unwrap().is_none());
            let ack = finish_pending(&mut media, Some(&p), &db).unwrap();
            assert_eq!(ack["partial"], true);
            assert!(media.saved.as_ref().unwrap().partial);
            let row = db.jobs(true, 1).unwrap().remove(0);
            assert!(
                row.archive_only()
                    && row.detail != crate::store::jobs::extension::media::seal::WAITING
            );
            finish["partial"] = json!(false);
            assert!(media.request(&p, &finish, &db, false).is_err());
        } else {
            let progress = media.request(&p, &finish, &db, false).unwrap().unwrap();
            assert_eq!(progress["type"], "meeting.video.verifying");
            assert_eq!(
                media.request(&p, &finish, &db, false).unwrap().unwrap(),
                progress
            );
            assert_eq!(media.pending.len(), 1);
            let mut other = finish.clone();
            other["offset"] = json!(122);
            assert!(media.request(&p, &other, &db, false).is_err());
            assert!(finish_pending(&mut media, Some(&p), &db).is_none());
            let ack = media.request(&p, &finish, &db, false).unwrap().unwrap();
            assert_eq!(ack["type"], "meeting.error");
            assert!(media.list().as_array().unwrap().is_empty());
            assert!(db.jobs(true, 1).unwrap()[0].archive_only());
        }
    }
}

#[test]
fn revoking_between_submission_and_poll_never_promotes_late_results() {
    let tmp = crate::store::private_test_dir();
    let db = Store::open(tmp.path()).unwrap();
    let p = owner();
    let mut media = Media::default();
    start(&mut media, &p, &db);
    let mut finish = request(&p, "finish");
    finish["offset"] = json!(123);
    finish["partial"] = json!(false);
    finish["elapsed_ms"] = json!(20);
    finish["verification_contract"] = json!(1);
    media.request(&p, &finish, &db, false).unwrap();
    media.begin_exit();
    assert!(media.pending[0].deadline <= Instant::now() + Duration::from_secs(5));
    media.revoke();
    assert!(finish_pending(&mut media, None, &db).is_none());
    assert!(!media.busy() && media.saved.is_none() && media.progress.is_none());
    assert!(db.jobs(true, 1).unwrap()[0].archive_only());
    assert!(media.request(&p, &finish, &db, false).is_err());
}

#[gpui_kit::test]
fn desktop_recheck_requires_an_explicit_click_and_honors_cancel(cx: &mut gpui_kit::TestAppContext) {
    use gpui_kit::{AppContext, test::TestWindowExt};
    let dir = crate::store::private_test_dir();
    let db = Store::open(dir.path()).unwrap();
    let media = db.meeting_dir().unwrap();
    let mut file = Recording::new(&media).unwrap();
    let mut bytes = [0; 120];
    bytes[..4].copy_from_slice(b"\x1a\x45\xdf\xa3");
    file.append(0, &bytes).unwrap();
    file.journal(&db, false).unwrap();
    file.checkpoint(&db).unwrap();
    let id = db.jobs(true, 1).unwrap()[0].id;
    drop(file);
    drop(db);
    let db = Store::open(dir.path()).unwrap();
    let (window, app) = crate::tests::fixture(cx, false);
    cx.update_window(window, |_, w, cx| {
        app.update(cx, |s, cx| {
            s.studio.refresh(&db).unwrap();
            s.local = Some(db);
            s.page(crate::Page::Meetings, w, cx);
        });
        w.render_frame(cx);
        assert!(app.read(cx).host.server.is_none());
        assert!(!app.read(cx).host.meetings.busy());
        assert!(w.find(("recheck-recording", id as usize)).visible());
        w.click(("recheck-recording", id as usize), cx);
        assert!(app.read(cx).host.meetings.checking_recording(id));
        w.render_frame(cx);
        w.click(("recheck-recording", id as usize), cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(window, |_, _, cx| {
        let s = app.read(cx);
        assert!(!s.host.meetings.busy());
        assert!(s.local.as_ref().unwrap().job(id).unwrap().archive_only());
        assert!(s.notice.contains("已取消"));
    })
    .unwrap();
}
