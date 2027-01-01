//! Desktop approvals and material isolation.
use crate::{
    Page, Store, runtime::MinutesSource, store::jobs::Kind, studio::MinutesPhase, tests::fixture,
};
use gpui_kit::{AppContext, TestAppContext, px, size, test::TestWindowExt};
use serde_json::json;

fn meeting(db: &Store) -> u64 {
    let audio = db.start_job(Kind::Import, None, "wav").unwrap();
    db.finish_job(audio.id, "done", "").unwrap();
    let transcript = db
        .start_job(Kind::Transcribe, Some(audio.id), "txt")
        .unwrap();
    let directory = db.meeting_dir().unwrap();
    let path = transcript.path(&directory).unwrap();
    // Use the runtime's private publisher, including its explicit Windows owner and ACL.
    crate::store::speakers::synthetic_file(&path, "[00:00:00.000–00:00:01.000] 周五交付");
    assert!(db.finish_job(transcript.id, "done", "").unwrap());
    let saved = db.job(transcript.id).unwrap();
    assert_eq!(saved.existing(&directory).unwrap(), path);
    assert_eq!(MinutesSource::read(&path).unwrap().count, 1);
    transcript.id
}

#[gpui_kit::test]
fn meeting_setup_reveals_the_editor_from_the_bottom_of_a_short_window(cx: &mut TestAppContext) {
    let folder = crate::store::private_test_dir();
    let db = Store::open(folder.path()).unwrap();
    let first = meeting(&db);
    for _ in 0..4 {
        meeting(&db);
    }
    let (window, app) = fixture(cx, false);
    cx.simulate_window_resize(window, size(px(1113.), px(761.)));
    cx.update_window(window, |_, w, cx| {
        app.update(cx, |s, cx| {
            s.local = Some(db);
            s.page(Page::Meetings, w, cx);
            s.reload_jobs(cx);
        });
        w.render_frame(cx);
        app.read(cx).studio.meeting_scroll.scroll_to_bottom();
        w.render_frame(cx);
        w.click(("minutes-edit", first as usize), cx);
        w.render_frame(cx);
        assert!(w.find("minutes-save").visible());
        w.click("minutes-cancel", cx);
        w.render_frame(cx);
        app.read(cx).studio.meeting_scroll.scroll_to_bottom();
        w.render_frame(cx);
        w.click("minutes-prepare", cx);
        w.render_frame(cx);
        assert!(w.find("minutes-keep").visible());
        assert_eq!(app.read(cx).studio.meeting_scroll.offset().y, px(0.));
    })
    .unwrap();
}

#[gpui_kit::test]
fn minutes_picker_carries_only_explicitly_attached_material_to_consent(cx: &mut TestAppContext) {
    let folder = crate::store::private_test_dir();
    let db = Store::open(folder.path()).unwrap();
    let first = meeting(&db);
    let other = meeting(&db);
    db.host_resources(&json!({"type":"skill.import","content":"---\nname: minutes-check\ntitle: 核对决策\ndescription: LOCAL-ONLY\n---\n整理行动项。"})).unwrap();
    db.host_resources(&json!({"type":"knowledge.import","title":"项目背景","content":"专用术语","user_gesture":true})).unwrap();
    let (window, app) = fixture(cx, false);
    cx.simulate_window_resize(window, size(px(1120.), px(2190.)));
    cx.update_window(window, |_, w, cx| {
        w.activate_window();
        app.update(cx, |s, cx| {
            s.local = Some(db);
            s.chosen = "demo".into();
            s.page(Page::Meetings, w, cx);
            s.reload_jobs(cx);
        });
        w.render_frame(cx);
        w.click("minutes-prepare", cx);
        w.render_frame(cx);
        w.click(("minutes-outline", 1usize), cx);
        w.render_frame(cx);
        w.click(("minutes-tab", 1usize), cx);
        w.render_frame(cx);
        app.update(cx, |s, cx| {
            s.studio
                .minutes_setup
                .editor
                .as_ref()
                .unwrap()
                .reference
                .update(cx, |v, cx| v.set_value("参考用语", w, cx))
        });
        w.render_frame(cx);
        for (tab, index) in [(2usize, 1usize), (3, 0)] {
            w.click(("minutes-tab", tab), cx);
            w.render_frame(cx);
            w.click(("minutes-add", index), cx);
            w.render_frame(cx);
            assert!(
                w.find(("minutes-preview", if tab == 2 { 0usize } else { 1usize }))
                    .visible()
            );
        }
        w.click("minutes-save", cx);
        w.render_frame(cx);
        assert!(app.read(cx).studio.minutes_setup.prepared.is_none());
        assert!(app.read(cx).studio.minutes_setup.editing());
        w.click("minutes-keep", cx);
        let s = app.read(cx);
        assert!(s.studio.minutes_setup.prepared.is_some(), "{}", s.notice);
        let untouched = s.local.as_ref().unwrap().minutes_context(first).unwrap();
        assert!(untouched.template.contains("进展"));
        assert!(untouched.selected.is_empty() && untouched.reference.is_empty());
        w.render_frame(cx);
        w.click(("minutes-edit", first as usize), cx);
        w.render_frame(cx);
        app.update(cx, |s, cx| {
            s.studio
                .minutes_setup
                .editor
                .as_ref()
                .unwrap()
                .reference
                .update(cx, |v, cx| v.set_value("既有笔记", w, cx));
            s.show_meeting_archive(cx);
            assert!(!s.studio.archived_meetings);
            assert!(s.studio.minutes_setup.editing());
            let db = s.local.as_ref().unwrap();
            s.studio.minutes_setup.refresh(db, &[]).unwrap();
            assert!(s.studio.minutes_setup.editing());
        });
        w.click("minutes-apply", cx);
        w.render_frame(cx);
        w.click("minutes-save-run", cx);
        let s = app.read(cx);
        let db = s.local.as_ref().unwrap();
        assert!(s.studio.minutes_setup.prepared.is_none());
        let saved = db.minutes_context(first).unwrap();
        assert_eq!(saved.reference, "既有笔记\n\n参考用语");
        assert_eq!(saved.selected.len(), 2);
        assert!(db.minutes_context(other).unwrap().selected.is_empty());
    })
    .unwrap();
    cx.run_until_parked();
    app.read_with(cx, |s, _| {
        assert_eq!(
            s.studio.minutes_phase(first),
            Some(MinutesPhase::Confirm),
            "{}",
            s.notice
        );
    });
    let detail = cx.pending_prompt().expect("missing minutes consent").1;
    for label in [
        "自定义模板",
        "参考笔记",
        "知识库",
        "项目背景",
        "技能",
        "demo",
    ] {
        assert!(detail.contains(label), "{detail}");
    }
    for body in [
        "周五交付",
        "专用术语",
        "整理行动项",
        "参考用语",
        "LOCAL-ONLY",
    ] {
        assert!(!detail.contains(body));
    }
    app.update(cx, |s, _| {
        s.local
            .as_ref()
            .unwrap()
            .save_minutes_context(first, None)
            .unwrap()
    });
    cx.simulate_prompt_answer("仅本次发送");
    cx.run_until_parked();
    app.read_with(cx, |s, _| {
        assert!(s.notice.contains("资料已变化"), "{}", s.notice);
        assert!(s.studio.runtime.running().is_empty());
        assert_eq!(s.local.as_ref().unwrap().jobs(true, 20).unwrap().len(), 4);
    });
}

#[gpui_kit::test]
fn minutes_refuse_credentials_before_persisting_and_cancellation_preserves_preparation(
    cx: &mut TestAppContext,
) {
    let folder = crate::store::private_test_dir();
    let db = Store::open(folder.path()).unwrap();
    let id = meeting(&db);
    let (window, app) = fixture(cx, false);
    cx.update_window(window, |_, w, cx| {
        app.update(cx, |s, cx| {
            s.local = Some(db);
            s.page(Page::Meetings, w, cx);
            s.reload_jobs(cx);
            s.secret = zeroize::Zeroizing::new("fixture-connection-value".to_owned());
            s.edit_minutes(None, w, cx);
            let e = s.studio.minutes_setup.editor.as_ref().unwrap();
            e.template.update(cx, |v, cx| {
                v.set_value("## fixture-connection-value", w, cx)
            });
            s.save_preparation(false, cx);
            assert_eq!(
                s.local
                    .as_ref()
                    .unwrap()
                    .minutes_default()
                    .unwrap()
                    .template,
                ""
            );
            let e = s.studio.minutes_setup.editor.as_ref().unwrap();
            assert!(e.error.contains("凭证"));
            e.template.update(cx, |v, cx| v.set_value("## 结论", w, cx));
            e.reference
                .update(cx, |v, cx| v.set_value("会前资料", w, cx));
            s.save_preparation(true, cx);
            assert_eq!(
                s.local
                    .as_ref()
                    .unwrap()
                    .minutes_default()
                    .unwrap()
                    .template,
                ""
            );
            assert!(s.studio.minutes_setup.editing());
            s.save_preparation(false, cx);
            s.edit_minutes(Some(id), w, cx);
            s.apply_prepared(w, cx);
            s.studio
                .minutes_setup
                .editor
                .as_ref()
                .unwrap()
                .reference
                .update(cx, |v, cx| v.set_value("fixture-connection-value", w, cx));
            s.save_minutes_setup(false, false, w, cx);
            let e = s.studio.minutes_setup.editor.as_ref().unwrap();
            assert!(e.error.contains("凭证"));
            assert!(
                s.local
                    .as_ref()
                    .unwrap()
                    .minutes_context(id)
                    .unwrap()
                    .reference
                    .is_empty()
            );
        });
        w.render_frame(cx);
        assert_eq!(w.find("meeting-archive-list").disabled(), Some(true));
        app.update(cx, |s, cx| {
            s.studio.minutes_setup.editor = None;
            s.edit_minutes(Some(id), w, cx);
            assert!(s.studio.minutes_setup.prepared.is_some());
            assert!(
                s.studio
                    .minutes_setup
                    .editor
                    .as_ref()
                    .unwrap()
                    .snapshot(cx)
                    .reference
                    .is_empty()
            );
        });
    })
    .unwrap();
}
