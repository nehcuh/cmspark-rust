use crate::{Store, mini::chat::open, store::host_threads::Turn};
use gpui_kit::{AppContext, TestAppContext, test::TestWindowExt};
use serde_json::{Value, json};

fn plain(db: &mut Store, text: &str) -> Turn {
    let (task, turn) = db.begin_quick("", text).unwrap();
    db.delta(task.ticket, "已核对");
    db.finish(task.ticket, Ok(())).unwrap();
    turn
}

#[gpui_kit::test]
fn public_id_badges_copy_without_navigation_in_sidebar_and_quick_history(cx: &mut TestAppContext) {
    let (main, app) = crate::tests::fixture(cx, false);
    let id = cx
        .update_window(main, |_, w, cx| {
            app.update(cx, |s, cx| {
                let db = s.local.as_mut().unwrap();
                let item = plain(db, &"同名标题".repeat(40));
                db.select(0).unwrap();
                s.set_input("工作区草稿".into(), w, cx);
                s.refresh(cx);
                cx.notify();
                item.thread
            })
        })
        .unwrap();
    let badge = gpui_kit::SharedString::from(format!("thread-id-{id}"));
    cx.update_window(main, |_, w, cx| {
        w.render_frame(cx);
        // Phase 3A (`DESIGN.md:63`): sidebar history rows stay clean without noisy `#id` badges,
        // while `Panel::More` (`current-thread-id`) retains Copy ID cleanly!
        assert!(w.find("thread-1").visible());
        assert!(w.try_find(badge.clone()).is_none());
        assert!(!app.read(cx).active());
        assert_eq!(app.read(cx).input.read(cx).value().as_ref(), "工作区草稿");
        w.click("thread-1", cx);
        w.render_frame(cx);
        w.click("more", cx);
        w.render_frame(cx);
        assert!(w.find("current-thread-id").visible());
        w.click("new", cx);
        w.render_frame(cx);
        app.update(cx, open);
    })
    .unwrap();
    cx.run_until_parked();
    let quick = app.read_with(cx, |s, _| s.studio.quick.window.unwrap());
    cx.update_window(quick, |_, w, cx| {
        w.render_frame(cx);
        w.click("quick-recent", cx);
        w.render_frame(cx);
        let row = w.find("quick-history-0").bounds();
        let button = w.find(badge.clone()).bounds();
        assert!(
            button.left() > row.center().x && button.right() <= row.right(),
            "{button:?} {row:?}"
        );
        cx.write_to_clipboard(gpui_kit::ClipboardItem::new_string("test".into()));
        w.click(badge, cx);
        assert_eq!(cx.read_from_clipboard().unwrap().text().unwrap(), id);
        assert!(app.read(cx).studio.quick.thread.is_empty());
        assert!(!app.read(cx).active());
    })
    .unwrap();
}

#[gpui_kit::test]
fn a_result_moving_under_a_held_pointer_does_not_open_another_thread(cx: &mut TestAppContext) {
    use gpui_kit::{MouseButton, VisualTestContext};
    let (_, app) = crate::tests::fixture(cx, false);
    cx.update(|cx| {
        app.update(cx, |s, cx| {
            plain(s.local.as_mut().unwrap(), "原先的第一行");
            open(s, cx);
        })
    });
    cx.run_until_parked();
    let window = app.read_with(cx, |s, _| s.studio.quick.window.unwrap());
    {
        let mut v = VisualTestContext::from_window(window, cx);
        let pos = v.update(|w, cx| {
            w.render_frame(cx);
            w.click("quick-recent", cx);
            w.render_frame(cx);
            w.find("quick-history-0").bounds().center()
        });
        v.simulate_mouse_down(pos, MouseButton::Left, Default::default());
        v.update(|w, cx| {
            app.update(cx, |s, cx| {
                plain(s.local.as_mut().unwrap(), "替换第一行");
                cx.notify();
            });
            w.render_frame(cx);
        });
        v.simulate_mouse_up(pos, MouseButton::Left, Default::default());
    }
    cx.run_until_parked();
    assert!(app.read_with(cx, |s, _| s.studio.quick.thread.is_empty()));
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
        db.quick_recent("", 0)
            .unwrap()
            .0
            .iter()
            .map(|r| r.title.as_str())
            .collect::<Vec<_>>(),
        ["对话 5", "对话 4", "对话 3", "对话 2", "对话 1"]
    );
    for item in [archived, trashed] {
        assert!(db.quick_tail(&item.thread).is_err());
    }
    let (last, more) = db.quick_recent("", 1).unwrap();
    assert!(!more);
    assert_eq!(last.len(), 1);
    assert_eq!(last[0].thread, oldest.thread);
    assert!(db.quick_recent("", usize::MAX).is_err());
}

#[test]
fn history_search_is_literal_metadata_only_and_includes_project_and_tags() {
    let mut db = Store::memory();
    let item = plain(&mut db, "旧文案");
    db.host_update(item.row,&json!({"updates":{"alias":"Plan_A 100%","topic_folder":"年度汇报","user_tags":["未开始","待复核"]}})).unwrap();
    let project=db.project_request(&json!({"type":"project.create","name":"合作项目","expected_revision":0,"user_gesture":true,"operation_id":uuid::Uuid::new_v4().to_string()}), |_|false);
    let reply=db.project_request(&json!({"type":"thread.project.set","thread_id":item.thread,"project_id":project["project"]["id"],"expected_revision":1,"operation_id":uuid::Uuid::new_v4().to_string(),"user_gesture":true}), |_|false);
    assert_eq!(reply["revision"], 2);
    for i in 0..8 {
        plain(&mut db, &format!("Plan {i}"));
    }
    for search in [" pLan_a ", "%", "_", "待复核", "年度汇报", "合作项目"] {
        let (list, more) = db.quick_recent(search, 0).unwrap();
        assert!(!more && list.len() == 1, "{search}");
        assert_eq!(list[0].thread, item.thread);
        assert_eq!(list[0].project.as_deref(), Some("合作项目"));
    }
    assert_eq!(
        db.quick_recent("待复核", 0).unwrap().0[0].tag.as_deref(),
        Some("待复核")
    );
    assert!(db.quick_recent("已核对", 0).unwrap().0.is_empty());
    assert!(db.quick_recent("旧文案", 0).unwrap().0.is_empty());
    assert!(db.quick_recent("pLaN", 0).unwrap().1);
    assert_eq!(db.quick_recent("plan", 1).unwrap().0.len(), 4);
    assert!(db.quick_recent("abc\0", 0).is_err());
    assert!(db.quick_recent(&"词".repeat(513), 0).is_err());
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
        w.render_frame(cx);
        assert!(app.read(cx).studio.quick.draft.is_empty());
        assert!(app.read(cx).studio.quick.parked(""));
        w.click("quick-new", cx);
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
fn search_pages_in_the_compact_window_and_resumes_a_result_beyond_the_first_five(
    cx: &mut TestAppContext,
) {
    let (_, app) = crate::tests::fixture(cx, true);
    let older = cx.update(|cx| {
        app.update(cx, |s, cx| {
            let db = s.local.as_mut().unwrap();
            let old = plain(db, "早期方案");
            for i in 0..6 {
                plain(db, &format!("新方案 {i}"));
            }
            open(s, cx);
            old
        })
    });
    cx.run_until_parked();
    let window = app.read_with(cx, |s, _| s.studio.quick.window.unwrap());
    cx.update_window(window, |_, w, cx| {
        w.render_frame(cx);
        w.click("quick-recent", cx);
        w.render_frame(cx);
        assert!(w.find("quick-history-4").visible());
        w.click("quick-next", cx);
        w.render_frame(cx);
        assert!(w.find("quick-history-1").visible());
        w.click("quick-prev", cx);
        w.render_frame(cx);
        assert!(w.find("quick-history-4").visible());
        w.click("quick-next", cx);
        w.render_frame(cx);
        w.click("quick-filter", cx);
        w.input("早期方案", cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(window, |_, w, cx| {
        w.render_frame(cx);
        w.click("quick-history-0", cx);
        w.render_frame(cx);
        assert!(w.find("quick-new").visible());
    })
    .unwrap();
    cx.run_until_parked();
    app.read_with(cx, |s, _| {
        assert_eq!(s.studio.quick.thread, older.thread);
        assert!(s.studio.quick.draft.is_empty());
        assert!(!s.busy());
    });
}

#[gpui_kit::test]
fn bound_row_opens_only_on_explicit_click_and_stashes_the_main_draft(cx: &mut TestAppContext) {
    let (main, app) = crate::tests::fixture(cx, false);
    let (previous, bound) = cx
        .update_window(main, |_, w, cx| {
            app.update(cx, |s, cx| {
                let db = s.local.as_mut().unwrap();
                let previous = plain(db, "原对话");
                let bound = plain(db, "有关联的会话");
                db.host_update(
                    bound.row,
                    &json!({"updates":{"active_skill_ids":["private"]}}),
                )
                .unwrap();
                db.select(bound.row).unwrap();
                db.save_draft("目标原有草稿").unwrap();
                db.select(previous.row).unwrap();
                s.page = crate::Page::Tasks;
                s.set_input("旧草稿待恢复".into(), w, cx);
                open(s, cx);
                (previous, bound)
            })
        })
        .unwrap();
    cx.run_until_parked();
    let window = app.read_with(cx, |s, _| s.studio.quick.window.unwrap());
    cx.update_window(window, |_, w, cx| {
        w.render_frame(cx);
        w.click("quick-recent", cx);
        w.render_frame(cx);
        w.click("quick-open-0", cx);
        w.render_frame(cx);
        assert!(app.read(cx).page == crate::Page::Tasks);
        assert_eq!(app.read(cx).local.as_ref().unwrap().selected, previous.row);
        app.update(cx, |s, cx| {
            s.page = crate::Page::Chat;
            cx.notify()
        });
        w.render_frame(cx);
        w.click("quick-open-0", cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(main, |_, w, cx| {
        app.update(cx, |s, cx| {
            assert!(s.studio.quick.thread.is_empty());
            assert!(s.studio.quick.window.is_none());
            let db = s.local.as_ref().unwrap();
            assert_eq!(db.selected, bound.row);
            assert_eq!(
                db.host_row(bound.row).unwrap()["active_skill_ids"],
                json!(["private"])
            );
            assert_eq!(s.input.read(cx).value().as_str(), "目标原有草稿");
            s.choose(&previous.row.to_string(), w, cx);
            assert_eq!(s.input.read(cx).value().as_str(), "旧草稿待恢复");
            assert!(!s.busy());
        })
    })
    .unwrap();
}

#[gpui_kit::test]
fn an_old_result_no_longer_matches_after_a_reorder_edit_or_binding_change(cx: &mut TestAppContext) {
    let (_, app) = crate::tests::fixture(cx, false);
    cx.update(|cx| {
        app.update(cx, |s, cx| {
            let a = plain(s.local.as_mut().unwrap(), "先前");
            let choice = |s: &crate::Workspace| {
                let row = s
                    .local
                    .as_ref()
                    .unwrap()
                    .quick_recent("", 0)
                    .unwrap()
                    .0
                    .remove(0);
                let target = s.quick_target(&row.thread, cx).unwrap();
                super::Choice {
                    page: 0,
                    query: String::new(),
                    index: 0,
                    row,
                    target,
                }
            };
            let stale = choice(s);
            assert!(stale.current(s, cx));
            let b = plain(s.local.as_mut().unwrap(), "新会话");
            assert!(!stale.current(s, cx));
            assert_eq!(stale.row.thread, a.thread);
            let stale = choice(s);
            s.local
                .as_ref()
                .unwrap()
                .host_update(b.row, &json!({"updates":{"alias":"新名称"}}))
                .unwrap();
            assert!(!stale.current(s, cx));
            let stale = choice(s);
            s.local
                .as_ref()
                .unwrap()
                .host_update(b.row, &json!({"updates":{"tool_whitelist":["list_tabs"]}}))
                .unwrap();
            assert!(!stale.current(s, cx));
            let stale = choice(s);
            s.local
                .as_ref()
                .unwrap()
                .host_update(
                    b.row,
                    &json!({"updates":{"tool_whitelist":["get_page_text"]}}),
                )
                .unwrap();
            assert!(!stale.current(s, cx));
            let stale = choice(s);
            s.host.browser.take_overlay(&b.thread).unwrap();
            assert!(!stale.current(s, cx));
        })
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
        assert_eq!(req["messages"][0]["role"], "system");
        assert!(
            req["messages"][0]["content"]
                .as_str()
                .unwrap()
                .starts_with("设备本地日期")
        );
        assert_eq!(
            json!(&req["messages"].as_array().unwrap()[1..]),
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

#[gpui_kit::test]
fn quick_expanded_history_sits_beside_chat_and_collapses_without_losing_draft(
    cx: &mut TestAppContext,
) {
    use gpui_kit::{px, size};
    let (_, app) = crate::tests::fixture(cx, false);
    let thread = cx.update(|cx| {
        app.update(cx, |s, cx| {
            let db = s.local.as_mut().unwrap();
            plain(db, "其他会话");
            let turn = plain(db, "继续讨论");
            open(s, cx);
            turn.thread
        })
    });
    cx.run_until_parked();
    let h = app.read_with(cx, |s, _| s.studio.quick.window.unwrap());
    cx.update_window(h, |_, w, cx| {
        w.render_frame(cx);
        w.click("quick-recent", cx);
    })
    .unwrap();
    cx.simulate_window_resize(h, size(px(816.), px(586.)));
    cx.run_until_parked();
    cx.update_window(h, |_, w, cx| {
        w.render_frame(cx);
        let left = w.find("quick-recent-list").bounds();
        let right = w.find("overlay-body").bounds();
        assert!(left.right() <= right.left());
        w.click("quick-history-0", cx);
        w.render_frame(cx);
        assert!(w.find("quick-back").visible() && w.find("quick-new").visible());
        w.click("overlay-input", cx);
        w.input("独立的草稿", cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(h, |_, w, cx| {
        w.render_frame(cx);
        w.click("quick-history-1", cx);
        w.render_frame(cx);
        assert!(app.read(cx).studio.quick.draft.is_empty());
        assert!(app.read(cx).studio.quick.parked(&thread));
        w.click("quick-history-0", cx);
        w.render_frame(cx);
        w.click("quick-back", cx);
    })
    .unwrap();
    cx.simulate_window_resize(h, size(px(345.), px(332.)));
    cx.run_until_parked();
    cx.update_window(h, |_, w, cx| {
        w.render_frame(cx);
        for id in [
            "quick-recent",
            "quick-attach",
            "quick-voice",
            "quick-project",
            "overlay-send",
        ] {
            assert!(w.find(id).visible());
            assert!(w.find(id).bounds().right() <= w.viewport_size().width);
        }
    })
    .unwrap();
    app.read_with(cx, |s, _| {
        assert_eq!(s.studio.quick.thread, thread);
        assert_eq!(s.studio.quick.draft, "独立的草稿");
    });
}
