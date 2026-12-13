use crate::{Store, mini::chat::open, store::host_threads::Turn};
use gpui_kit::{AppContext, TestAppContext, test::TestWindowExt};
use serde_json::{Value, json};

fn plain(db: &mut Store, text: &str) -> Turn {
    let (task, turn) = db.begin_quick("", text).unwrap();
    db.delta(task.ticket, "已核对");
    db.finish(task.ticket, Ok(())).unwrap();
    turn
}

#[test]
fn recent_activity_order_ignores_pins_and_excludes_archives_trash_and_empty_threads() {
    let mut db = Store::memory();
    let oldest = plain(&mut db, "较早置顶");
    db.select(oldest.row).unwrap();
    db.pin().unwrap();
    for n in 1..=5 {
        plain(&mut db, &format!("对话 {n}"));
    }
    let archived = plain(&mut db, "归档");
    db.select(archived.row).unwrap();
    db.archive(true).unwrap();
    let trashed = plain(&mut db, "回收站");
    db.host_remove(&trashed.thread, "trash", false).unwrap();
    db.host_create(&json!({"alias":"空白对话"})).unwrap();
    assert_eq!(
        db.quick_recent()
            .unwrap()
            .iter()
            .map(|r| r.title.as_str())
            .collect::<Vec<_>>(),
        ["对话 5", "对话 4", "对话 3", "对话 2", "对话 1"]
    );
    for item in [archived, trashed] {
        assert!(db.quick_tail(&item.thread).is_err());
    }
}

#[test]
fn bound_materials_tools_files_and_pending_turns_cannot_enter_quick_chat() {
    let mut db = Store::memory();
    for patch in [
        json!({"knowledge_selection_mode":"all"}),
        json!({"active_knowledge_ids":["doc"]}),
        json!({"active_skill_ids":["skill"]}),
        json!({"active_mcp_server_ids":["tools"]}),
        json!({"pinned_tabs":[13]}),
        json!({"tool_whitelist":["list_tabs"]}),
    ] {
        let turn = plain(&mut db, "原对话");
        assert_eq!(db.quick_tail(&turn.thread).unwrap(), turn.reply);
        db.host_update(turn.row, &json!({"updates":patch})).unwrap();
        assert!(db.quick_tail(&turn.thread).is_err(), "{patch}");
    }
    let file = plain(&mut db, "有附件");
    let req = db
        .host_begin(file.row, "文档", Some("file"), Some("fixture"))
        .unwrap();
    db.delta(req.ticket, "附件说明");
    db.finish(req.ticket, Ok(())).unwrap();
    assert!(db.quick_tail(&file.thread).is_err());
    let row = plain(&mut db, "有草稿");
    db.select(row.row).unwrap();
    db.save_draft("未发送").unwrap();
    assert!(db.quick_tail(&row.thread).is_err());
    let (_, active) = db.begin_quick("", "还在进行").unwrap();
    assert!(db.quick_tail(&active.thread).is_err());
}

#[gpui_kit::test]
fn recent_respects_template_model_queue_overlay_and_other_journal_writers(cx: &mut TestAppContext) {
    let (_, app) = crate::tests::fixture(cx, false);
    cx.update(|cx|app.update(cx,|s,cx|{
        s.chosen = "fixture".into();
        let db = s.local.as_mut().unwrap();
        let template = plain(db, "专家工作");
        db.select(template.row).unwrap();
        let packs = db.packs().unwrap();
        db.choose_pack(packs.iter().find(|p|p["id"]=="expert-architect")).unwrap();
        assert!(db.quick_tail(&template.thread).is_err());
        let profile = plain(db, "独立模型");
        let rev = db.host_config(&json!({"type":"config.get"})).response["config_revision"].clone();
        let create = db.host_config(&json!({"type":"model.center.save","id":"model-center-1","config_revision":rev,
            "action":{"kind":"create","name":"A","provider":{"protocol":"openai","base_url":"http://127.0.0.1:8999/v1","model_name":"local"}}}));
        let id = &create.response["model_center"]["profiles"][0]["id"];
        assert!(id.is_string());
        db.host_update(profile.row,&json!({"updates":{"config_override":{"profile_id":id}}})).unwrap();
        assert!(db.quick_tail(&profile.thread).is_err());
        let turn = plain(db,"普通对话");
        s.studio.quick.resume(turn.thread.clone(),turn.reply);
        assert!(s.quick_scope(cx).is_ok());
        s.host.queued.entry(turn.thread.clone()).or_default().push_back((5,json!({})));
        assert!(s.quick_scope(cx).is_err());
        s.host.queued.remove(&turn.thread);
        s.host.browser.take_overlay(&turn.thread).unwrap();
        assert!(s.quick_scope(cx).is_err());
        s.host.browser.disconnect(0);
        assert!(s.quick_scope(cx).is_ok());
        let db = s.local.as_mut().unwrap();
        let later = db.host_begin(turn.row,"主窗口已续聊",None,None).unwrap();
        db.delta(later.ticket,"新回复");
        db.finish(later.ticket,Ok(())).unwrap();
        assert!(s.quick_scope(cx).is_err());
    }));
}

#[gpui_kit::test]
fn browsing_with_a_draft_cannot_retarget_or_submit_it(cx: &mut TestAppContext) {
    let (_, app) = crate::tests::fixture(cx, false);
    cx.update(|cx| {
        app.update(cx, |s, cx| {
            plain(s.local.as_mut().unwrap(), "可继续");
            open(s, cx);
        })
    });
    cx.run_until_parked();
    let window = app.read_with(cx, |s, _| s.studio.quick.window.unwrap());
    cx.update_window(window, |_, w, cx| {
        w.render_frame(cx);
        w.click("overlay-input", cx);
        w.input("只属于当前窗口", cx);
        w.click("quick-recent", cx);
        w.render_frame(cx);
        assert!(w.find("quick-recent-list").visible());
        w.click("quick-idle-5", cx);
        assert_eq!(app.read(cx).local.as_ref().unwrap().quick_idle(), 5);
        w.click("quick-history-0", cx);
        w.press("enter", cx);
        w.render_frame(cx);
        assert!(w.find("quick-back").visible());
        w.press("escape", cx);
        w.render_frame(cx);
        assert!(w.find("quick-welcome").visible());
    })
    .unwrap();
    cx.run_until_parked();
    app.read_with(cx, |s, _| {
        assert!(s.studio.quick.thread.is_empty());
        assert_eq!(s.studio.quick.draft, "只属于当前窗口");
        assert!(!s.busy());
    });
}

#[gpui_kit::test]
fn recent_plain_chat_resumes_only_the_chosen_turn_and_rechecks_before_sending(
    cx: &mut TestAppContext,
) {
    use std::{
        io::Write,
        time::{Duration, Instant},
    };
    let (main, app) = crate::tests::fixture(cx, false);
    let (base, server) = crate::inference::tests::serve(|socket, _, bytes| {
        let req: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(
            req["messages"],
            json!([
                {"role":"user","content":"核对行程"},
                {"role":"assistant","content":"已核对"},
                {"role":"user","content":"继续整理"}
            ])
        );
        socket.write_all("HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\ndata: {\"choices\":[{\"delta\":{\"content\":\"已整理\"}}]}\n\ndata: [DONE]\n\n".as_bytes()).unwrap();
    });
    let (tx, rx) = async_channel::bounded(16);
    let (turn, original, main_tx) = cx
        .update_window(main, |_, w, cx| {
            app.update(cx, |s, cx| {
                s.base.update(cx, |i, cx| i.set_value(base, w, cx));
                s.model.update(cx, |i, cx| i.set_value("local-test", w, cx));
                s.settings(true, w, cx);
                let db = s.local.as_mut().unwrap();
                let original = plain(db, "主窗口内容");
                db.select(original.row).unwrap();
                let turn = plain(db, "核对行程");
                let other = plain(db, "其他资料");
                db.host_update(
                    other.row,
                    &json!({"updates":{"active_skill_ids":["private"]}}),
                )
                .unwrap();
                s.set_input("主窗口草稿".into(), w, cx);
                let main_tx = std::mem::replace(&mut s.tx, tx);
                open(s, cx);
                (turn, original, main_tx)
            })
        })
        .unwrap();
    cx.run_until_parked();
    let window = app.read_with(cx, |s, _| s.studio.quick.window.unwrap());
    cx.update_window(window, |_, w, cx| {
        w.render_frame(cx);
        w.click("quick-recent", cx);
        w.render_frame(cx);
        w.click("quick-history-0", cx);
        w.render_frame(cx);
        assert!(w.find("quick-recent-list").visible());
        w.click("quick-history-1", cx);
        w.render_frame(cx);
        assert!(w.find("quick-new").visible());
        w.click("overlay-input", cx);
        w.input("继续整理", cx);
        w.click("overlay-send", cx);
    })
    .unwrap();
    cx.run_until_parked();
    assert!(app.read_with(cx, |s, _| s.busy()));
    let deadline = Instant::now() + Duration::from_secs(5);
    while app.read_with(cx, |s, _| s.busy()) {
        while let Ok(event) = rx.try_recv() {
            main_tx.try_send(event).unwrap();
        }
        cx.run_until_parked();
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(2));
    }
    server.join().unwrap();
    cx.update(|cx| {
        app.update(cx, |s, cx| {
            assert_eq!(s.studio.quick.thread, turn.thread);
            assert_eq!(s.input.read(cx).value().as_str(), "主窗口草稿");
            let db = s.local.as_ref().unwrap();
            assert_eq!(db.selected, original.row);
            assert_eq!(
                db.host_history(turn.row).unwrap()["messages"][3]["content"],
                "已整理"
            );
            assert!(s.quick_scope(cx).is_ok());
            db.host_update(
                turn.row,
                &json!({"updates":{"knowledge_selection_mode":"all"}}),
            )
            .unwrap();
            assert!(s.quick_scope(cx).is_err());
        })
    });
}
