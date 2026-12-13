use super::*;
use crate::{Page, tests::fixture};
use gpui_kit::{
    AppContext, InputEvent, MouseButton, MouseDownEvent, MouseUpEvent, TestAppContext,
    test::TestWindowExt,
};

#[test]
fn meeting_dialog_needs_a_matching_live_receipt_and_retains_local_renames() {
    let mut f = Fixture::new();
    f.confirm(f.plan().unwrap(), false).unwrap();
    let job = f.db.jobs(true, 1).unwrap().remove(0);
    let id = f.db.list("", false).unwrap()[0].id;
    f.db.select(id).unwrap();
    f.db.rename("自定义标题").unwrap();
    let dir = f.db.directory().unwrap().to_path_buf();
    drop(f.db);
    f.db = Store::open(&dir).unwrap();
    assert_eq!(f.db.meeting_dialog(&job), Some(id));
    for sql in [
        "UPDATE host_threads SET created=created+1",
        "UPDATE host_threads SET trashed=1",
        "UPDATE archive_imports SET source_thread=NULL WHERE source_thread IS NOT NULL",
        "UPDATE archive_imports SET revision='changed' WHERE thread IS NOT NULL",
        "UPDATE archive_imports SET revision='changed' WHERE source_thread IS NOT NULL",
        "UPDATE archive_assets SET receipt=NULL",
        "DELETE FROM archive_meeting_dialogs",
        "DROP TABLE archive_meeting_dialogs",
        "UPDATE native_jobs SET state='archived'",
    ] {
        f.db.db.execute_batch("BEGIN").unwrap();
        f.db.db.execute_batch(sql).unwrap();
        assert_eq!(f.db.meeting_dialog(&job), None, "{sql}");
        f.db.db.execute_batch("ROLLBACK").unwrap();
        assert_eq!(f.db.meeting_dialog(&job), Some(id));
    }
    f.db.select(id).unwrap();
    f.db.archive(true).unwrap();
    assert!(f.db.meeting_dialog(&job).is_none());
    f.db.select(id).unwrap();
    f.db.archive(false).unwrap();
    assert_eq!(f.db.meeting_dialog(&job), Some(id));
    f.db.select(id).unwrap();
    f.db.delete().unwrap();
    assert!(f.db.meeting_dialog(&job).is_none());
    assert!(
        job.existing(&f.db.meeting_dir().unwrap())
            .unwrap()
            .is_file()
    );
}

#[test]
fn meeting_dialog_never_falls_back_to_a_title_or_reused_thread_id() {
    for case in [
        "missing",
        "later",
        "wrong_creation",
        "different_id",
        "changed",
        "duplicate",
    ] {
        let f = Fixture::new();
        // Import only the chat first. A later meetings-only selection must
        // not automatically link to this chat just because its id matches.
        let meetings = f.source.join("meetings");
        let saved = f.source.join("offline");
        fs::rename(&meetings, &saved).unwrap();
        f.confirm(f.plan().unwrap(), false).unwrap();
        fs::rename(&saved, &meetings).unwrap();
        let id = f.db.list("", false).unwrap()[0].id;
        let meta = f.source.join(MEETING).join("meta.json");
        let mut value: Value = serde_json::from_slice(&fs::read(&meta).unwrap()).unwrap();
        match case {
            "missing" => fs::rename(f.source.join("threads"), f.source.join("other")).unwrap(),
            "later" => value["started_at"] = json!("2026-12-12T12:29:26.976Z"),
            "wrong_creation" => value["thread_created_at"] = json!("2026-12-12T12:29:26.976Z"),
            "different_id" => value["thread_id"] = json!("another_thread"),
            "changed" => write(
                f.source.join("threads/fixture_thread.json"),
                messages("已复用编号"),
            ),
            _ => {}
        }
        value["title"] = json!("发布计划");
        write(meta, value);
        f.confirm(f.plan().unwrap(), false).unwrap();
        let job = f.db.jobs(true, 1).unwrap().remove(0);
        assert_eq!(
            f.db.meeting_dialog(&job),
            (case == "duplicate").then_some(id),
            "{case}"
        );
    }
}

#[gpui_kit::test]
fn review_button_rechecks_revocation_before_opening_the_exact_original_chat(
    cx: &mut TestAppContext,
) {
    let f = Fixture::new();
    f.confirm(f.plan().unwrap(), false).unwrap();
    let original = f.db.list("", false).unwrap()[0].id;
    f.db.db
        .execute(
            "INSERT INTO threads(title,updated) VALUES('发布计划',1)",
            [],
        )
        .unwrap();
    let other = f.db.db.last_insert_rowid();
    let job =
        f.db.jobs(true, 10)
            .unwrap()
            .into_iter()
            .find(|j| j.kind == Kind::Transcribe)
            .unwrap();
    let (window, app) = fixture(cx, false);
    cx.update_window(window, |_, w, cx| {
        app.update(cx, |s, cx| {
            s.local = Some(f.db);
            s.local.as_mut().unwrap().select(other).unwrap();
            s.page(Page::Meetings, w, cx);
            s.reload_jobs(cx);
        });
        w.render_frame(cx);
        w.click(("review", job.id as usize), cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(window, |_, w, cx| {
        w.render_frame(cx);
        assert!(w.find("review-dialog").visible());
        // Retire the target after rendering, before dispatching the old action.
        let trash = |cx: &gpui_kit::App, value: Option<i64>| {
            app.read(cx)
                .local
                .as_ref()
                .unwrap()
                .db
                .execute(
                    "UPDATE host_threads SET trashed=? WHERE thread=?",
                    params![value, original],
                )
                .unwrap();
        };
        w.hover("review-dialog", cx);
        let position = w.find("review-dialog").bounds().center();
        w.dispatch_event(
            MouseDownEvent {
                position,
                button: MouseButton::Left,
                click_count: 1,
                modifiers: w.modifiers(),
                first_mouse: false,
            }
            .to_platform_input(),
            cx,
        );
        w.render_frame(cx);
        trash(cx, Some(1));
        w.dispatch_event(
            MouseUpEvent {
                position,
                button: MouseButton::Left,
                click_count: 1,
                modifiers: w.modifiers(),
            }
            .to_platform_input(),
            cx,
        );
        assert!(app.read(cx).page == Page::Meetings);
        assert!(app.read(cx).notice.contains("原对话已不可用"));
        assert_eq!(app.read(cx).local.as_ref().unwrap().selected, other);
        w.render_frame(cx);
        assert!(w.try_find("review-dialog").is_none());
        trash(cx, None);
        app.update(cx, |_, cx| cx.notify());
        w.render_frame(cx);
        w.click("review-dialog", cx);
        let s = app.read(cx);
        assert!(s.page == Page::Chat);
        let db = s.local.as_ref().unwrap();
        assert_eq!(db.selected, original);
        assert_eq!(db.lines[0].body, "什么时候发布？");
        assert!(!db.busy());
    })
    .unwrap();
}
