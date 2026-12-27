use crate::{
    Page, Store,
    store::{jobs::Kind, private_test_dir, speakers::synthetic_file},
    tests::fixture_with_store,
};
use gpui_kit::{AppContext, TestAppContext, test::TestWindowExt};

fn recording(db: &Store) -> u64 {
    let audio = db.start_job(Kind::Import, None, "wav").unwrap();
    let file = audio.path(&db.meeting_dir().unwrap()).unwrap();
    synthetic_file(file, b"fixture");
    db.finish_job(audio.id, "done", "synthetic").unwrap();
    audio.id
}

#[gpui_kit::test]
fn download_cancel_and_bad_local_model_leave_the_exact_recording_ready_to_retry(
    cx: &mut TestAppContext,
) {
    let dir = private_test_dir();
    let db = Store::open(dir.path()).unwrap();
    let first = recording(&db);
    let second = recording(&db);
    let bad = dir.path().join("ggml-small.bin");
    std::fs::write(&bad, b"not a model").unwrap();
    let (window, app) = fixture_with_store(cx, db, false);
    cx.update_window(window, |_, w, cx| {
        app.update(cx, |s, cx| {
            s.page(Page::Meetings, w, cx);
            s.reload_jobs(cx);
        });
        w.render_frame(cx);
        app.read(cx).studio.meeting_scroll.scroll_to_bottom();
        w.render_frame(cx);
        w.click(("transcribe", first as usize), cx);
        w.render_frame(cx);
        assert!(app.read(cx).preparing_recording(first));
        assert!(!app.read(cx).preparing_recording(second));
        assert!(w.find("recording-existing").visible());
        w.click("recording-download", cx);
        w.render_frame(cx);
        let voice = &app.read(cx).studio.voice;
        assert_eq!(voice.proposal.as_ref().unwrap().model.id, "small");
        assert!(voice.transfer.is_none());
        assert_eq!(w.find_all("voice-install-confirm").len(), 1);
        w.click("voice-install-cancel", cx);
        w.render_frame(cx);
        assert!(app.read(cx).studio.voice.proposal.is_none());
        assert!(app.read(cx).preparing_recording(first));
        w.click("recording-existing", cx);
    })
    .unwrap();
    cx.simulate_path_prompt_response(|_| None);
    cx.run_until_parked();
    cx.update_window(window, |_, w, cx| {
        w.render_frame(cx);
        assert!(app.read(cx).preparing_recording(first));
        w.click("recording-existing", cx);
    })
    .unwrap();
    cx.simulate_path_prompt_response(|_| Some(vec![bad]));
    cx.run_until_parked();
    cx.update_window(window, |_, w, cx| {
        w.render_frame(cx);
        let setup = app.read(cx).studio.recording_setup.as_ref().unwrap();
        assert_eq!(setup.source.id, first);
        assert!(setup.issue.is_some() && setup.model.is_none() && !setup.checking);
        assert!(w.find_all("recording-continue").is_empty());
        w.click("recording-later", cx);
        let s = app.read(cx);
        assert!(s.studio.recording_setup.is_none());
        assert!(s.studio.speech_model().is_none());
        assert!(s.studio.runtime.running().is_empty());
        assert_eq!(s.local.as_ref().unwrap().jobs(true, 10).unwrap().len(), 2);
    })
    .unwrap();
}

#[gpui_kit::test]
fn checked_model_waits_for_click_and_cannot_follow_another_row_or_a_missing_file(
    cx: &mut TestAppContext,
) {
    let dir = private_test_dir();
    let db = Store::open(dir.path()).unwrap();
    let first = db.job(recording(&db)).unwrap();
    let second = db.job(recording(&db)).unwrap();
    let path = second.path(&db.meeting_dir().unwrap()).unwrap();
    let model = dir.path().join("ggml-medium.bin");
    std::fs::write(&model, b"fixture").unwrap();
    let (tx, rx) = async_channel::bounded(8);
    let (window, app) = fixture_with_store(cx, db, false);
    let ui_tx = cx
        .update_window(window, |_, w, cx| {
            app.update(cx, |s, cx| {
                s.page(Page::Meetings, w, cx);
                s.reload_jobs(cx);
                s.transcribe_recording(&first, cx);
                let stale = s.studio.recording_setup.as_ref().unwrap().token;
                s.transcribe_recording(&second, cx);
                s.recording_model_checked(stale, model.clone(), Ok(()), false, cx);
                let current = s.studio.recording_setup.as_ref().unwrap();
                assert_eq!(current.source.id, second.id);
                assert!(current.model.is_none());
                let token = current.token;
                s.recording_model_checked(token, model.clone(), Ok(()), false, cx);
                assert!(s.studio.speech_model().is_none());
                assert!(s.studio.runtime.running().is_empty());
            });
            w.render_frame(cx);
            app.read(cx).studio.meeting_scroll.scroll_to_bottom();
            w.render_frame(cx);
            std::fs::remove_file(path).unwrap();
            w.click("recording-continue", cx);
            assert!(app.read(cx).notice.contains("原录音"));
            assert!(app.read(cx).studio.recording_setup.is_none());
            assert!(app.read(cx).studio.runtime.running().is_empty());
            app.update(cx, |s, cx| {
                s.transcribe_recording(&first, cx);
                let token = s.studio.recording_setup.as_ref().unwrap().token;
                s.recording_model_checked(token, model, Ok(()), false, cx);
                assert!(s.studio.runtime.running().is_empty());
            });
            w.render_frame(cx);
            app.read(cx).studio.meeting_scroll.scroll_to_bottom();
            w.render_frame(cx);
            let ui_tx = app.update(cx, |s, _| std::mem::replace(&mut s.tx, tx));
            w.click("recording-continue", cx);
            let s = app.read(cx);
            let jobs = s.local.as_ref().unwrap().jobs(true, 10).unwrap();
            assert_eq!(jobs.len(), 3);
            assert_eq!(jobs[0].kind, Kind::Transcribe);
            assert_eq!(jobs[0].parent, Some(first.id));
            assert!(s.studio.speech_model().is_none());
            assert!(s.studio.recording_setup.is_none());
            ui_tx
        })
        .unwrap();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while app.read_with(cx, |s, _| !s.studio.runtime.running().is_empty()) {
        while let Ok(event) = rx.try_recv() {
            ui_tx.try_send(event).unwrap();
        }
        cx.run_until_parked();
        assert!(std::time::Instant::now() < deadline);
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    app.update(cx, |s, _| s.tx = ui_tx);
}

#[gpui_kit::test]
fn leaving_recordings_drops_local_download_confirmation_and_late_picker_response(
    cx: &mut TestAppContext,
) {
    let dir = private_test_dir();
    let db = Store::open(dir.path()).unwrap();
    let audio = db.job(recording(&db)).unwrap();
    let (window, app) = fixture_with_store(cx, db, false);
    cx.update_window(window, |_, w, cx| {
        app.update(cx, |s, cx| {
            s.page(Page::Meetings, w, cx);
            s.reload_jobs(cx);
            s.transcribe_recording(&audio, cx);
            let token = s.studio.recording_setup.as_ref().unwrap().token;
            s.download_for_recording(token, cx);
            assert!(s.recording_install_visible());
            s.show_meeting_archive(cx);
            assert!(s.studio.recording_setup.is_none());
            assert!(s.studio.voice.proposal.is_none());
            s.show_meeting_archive(cx);
            s.transcribe_recording(&audio, cx);
            let active = s.studio.recording_setup.as_ref().unwrap().token;
            assert_ne!(active, token);
            s.choose_recording_file(active, cx);
            s.page(Page::Chat, w, cx);
            s.page(Page::Meetings, w, cx);
            s.transcribe_recording(&audio, cx);
        });
    })
    .unwrap();
    cx.simulate_path_prompt_response(|_| Some(vec![dir.path().join("fake.bin")]));
    cx.run_until_parked();
    app.read_with(cx, |s, _| {
        let r = s.studio.recording_setup.as_ref().unwrap();
        assert_eq!(r.source, audio);
        assert!(r.issue.is_none() && r.model.is_none());
        assert!(s.studio.speech_model().is_none());
        assert!(!s.studio.voice.busy());
        assert!(s.studio.runtime.running().is_empty());
    });
}
