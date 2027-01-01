use crate::{
    Page,
    planner::Plan,
    store::{
        jobs::Kind,
        schedules::{Appointment, Cadence},
    },
    tests::fixture,
};
use gpui_kit::{AppContext, TestAppContext, px, size, test::TestWindowExt};

#[gpui_kit::test]
fn proof_checkpoint_retries_a_writer_and_never_stores_ime_preedit(cx: &mut TestAppContext) {
    use gpui_kit::{ElementInputHandler, test::TestInput};
    use std::time::Duration;
    let dir = crate::store::private_test_dir();
    let db = crate::Store::open(dir.path()).unwrap();
    let id = db.start_job(Kind::Plan, None, "").unwrap().id;
    db.publish_plan(id, &Plan::new("复核", r#"{"steps":["交付日期"]}"#).unwrap())
        .unwrap();
    let (win, app) = crate::tests::fixture_with_store(cx, db, false);
    cx.simulate_window_resize(win, size(px(1100.), px(1800.)));
    cx.update_window(win, |_, w, cx| {
        app.update(cx, |s, cx| {
            s.page(Page::Tasks, w, cx);
            s.open_plan(id, w, cx);
        });
        w.render_frame(cx);
        w.click(("edit-proof", 0usize), cx);
        w.render_frame(cx);
        let field = app.read(cx).studio.plans.evidence.clone();
        let handler = ElementInputHandler::new(w.find("proof-input").bounds(), field);
        TestInput::new(handler, w).commit_text("确认", cx);
    })
    .unwrap();
    cx.run_until_parked();
    let lock = rusqlite::Connection::open(dir.path().join("conversations.sqlite3")).unwrap();
    lock.execute_batch("BEGIN IMMEDIATE").unwrap();
    cx.update_window(win, |_, w, cx| {
        let field = app.read(cx).studio.plans.evidence.clone();
        let handler = ElementInputHandler::new(w.find("proof-input").bounds(), field.clone());
        TestInput::new(handler, w).compose_text(Some(2..2), "zhou yi", Some(7..7), cx);
        assert!(field.read(cx).is_composing());
        app.update(cx, |s, cx| assert!(s.flush_proof_on_exit(cx).is_err()));
    })
    .unwrap();
    cx.executor().advance_clock(Duration::from_millis(500));
    cx.run_until_parked();
    lock.execute_batch("ROLLBACK").unwrap();
    app.read_with(cx, |s, _| {
        assert!(
            s.local
                .as_ref()
                .unwrap()
                .proof_drafts(id)
                .unwrap()
                .is_empty()
        )
    });
    cx.executor().advance_clock(Duration::from_millis(500));
    cx.run_until_parked();
    cx.update_window(win, |_, w, cx| {
        let field = app.read(cx).studio.plans.evidence.clone();
        let db = app.read(cx).local.as_ref().unwrap();
        assert_eq!(db.proof_drafts(id).unwrap()[&0].body, "确认");
        let handler = ElementInputHandler::new(w.find("proof-input").bounds(), field);
        TestInput::new(handler, w).commit_text("周一", cx);
        app.update(cx, |s, cx| s.flush_proof_on_exit(cx).unwrap());
        let db = app.read(cx).local.as_ref().unwrap();
        assert_eq!(db.proof_drafts(id).unwrap()[&0].body, "确认周一");
        assert_eq!(db.plan(Some(id)).unwrap().unwrap().revision, 0);
    })
    .unwrap();
}

#[gpui_kit::test]
fn reopened_proofs_keep_cancelled_and_open_edits_separate_until_save_or_discard(
    cx: &mut TestAppContext,
) {
    let (win, app) = fixture(cx, false);
    cx.simulate_window_resize(win, size(px(1150.), px(1800.)));
    let (id, first, second) = cx
        .update_window(win, |_, w, cx| {
            let id = app.update(cx, |s, cx| {
                s.page(Page::Tasks, w, cx);
                let db = s.local.as_ref().unwrap();
                let id = db.start_job(Kind::Plan, None, "").unwrap().id;
                let mut p = Plan::new("核对发货", r#"{"steps":["单号","日期"]}"#).unwrap();
                p.record(0, "原单号").unwrap();
                p.record(1, "周一").unwrap();
                p.finish().unwrap();
                db.publish_plan(id, &p).unwrap();
                s.open_plan(id, w, cx);
                id
            });
            let value = |cx: &gpui_kit::App| {
                app.read(cx)
                    .studio
                    .plans
                    .evidence
                    .read(cx)
                    .value()
                    .to_string()
            };
            w.render_frame(cx);
            w.click(("edit-proof", 0usize), cx);
            w.render_frame(cx);
            w.input("核对货单", cx);
            let first = value(cx);
            w.click(("cancel-proof", 0usize), cx);
            w.render_frame(cx);
            w.click(("edit-proof", 1usize), cx);
            w.render_frame(cx);
            w.input("星期二", cx);
            let second = value(cx);
            (id, first, second)
        })
        .unwrap();
    cx.run_until_parked();
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(450));
    cx.run_until_parked();
    cx.update_window(win, |_, w, cx| {
        app.update(cx, |s, cx| {
            let db = s.local.as_ref().unwrap();
            let edits = db.proof_drafts(id).unwrap();
            assert_eq!(edits[&0].body, first);
            assert_eq!(edits[&1].body, second);
            assert!(db.plan(Some(id)).unwrap().unwrap().plan.finished());
            s.studio.plans = super::Goals::new(Some(db), w, cx);
            assert_eq!(s.studio.plans.active.as_ref().unwrap().id, id);
        });
        let value = |cx: &gpui_kit::App| {
            app.read(cx)
                .studio
                .plans
                .evidence
                .read(cx)
                .value()
                .to_string()
        };
        w.render_frame(cx);
        w.click(("edit-proof", 1usize), cx);
        assert_eq!(value(cx), second);
        w.render_frame(cx);
        w.click(("save-proof", 1usize), cx);
        let db = app.read(cx).local.as_ref().unwrap();
        let saved = db.plan(Some(id)).unwrap().unwrap();
        assert_eq!(saved.revision, 1);
        assert_eq!(saved.plan.steps()[1].1.as_ref(), Some(&second));
        assert_eq!(db.proof_drafts(id).unwrap().len(), 1);
        w.render_frame(cx);
        w.click(("edit-proof", 0usize), cx);
        assert_eq!(value(cx), first);
        w.render_frame(cx);
        w.input("尚未落盘", cx);
        w.click(("discard-proof", 0usize), cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(500));
    cx.run_until_parked();
    app.read_with(cx, |s, _| {
        let db = s.local.as_ref().unwrap();
        let saved = db.plan(Some(id)).unwrap().unwrap();
        assert_eq!(saved.revision, 1);
        assert_eq!(saved.plan.steps()[0].1.as_deref(), Some("原单号"));
        assert_eq!(saved.plan.steps()[1].1.as_ref(), Some(&second));
        assert!(db.proof_drafts(id).unwrap().is_empty());
    });
}

#[gpui_kit::test]
fn review_keeps_evidence_and_separate_drafts_until_save(cx: &mut TestAppContext) {
    let (win, app) = fixture(cx, false);
    cx.simulate_window_resize(win, size(px(1100.), px(1600.)));
    cx.update_window(win, |_, w, cx| {
        let id = app.update(cx, |s, cx| {
            s.page(Page::Tasks, w, cx);
            let db = s.local.as_ref().unwrap();
            let id = db.start_job(Kind::Plan, None, "").unwrap().id;
            let mut plan = Plan::new("核对还款", r#"{"steps":["日期","金额"]}"#).unwrap();
            plan.record(0, "原日期").unwrap();
            plan.record(1, "原金额").unwrap();
            plan.finish().unwrap();
            db.publish_plan(id, &plan).unwrap();
            s.open_plan(id, w, cx);
            id
        });
        let value = |cx: &gpui_kit::App| {
            app.read(cx)
                .studio
                .plans
                .evidence
                .read(cx)
                .value()
                .to_string()
        };
        let stored = |cx: &gpui_kit::App| {
            app.read(cx)
                .local
                .as_ref()
                .unwrap()
                .plan(Some(id))
                .unwrap()
                .unwrap()
        };
        w.render_frame(cx);
        w.click(("edit-proof", 0usize), cx);
        assert!(stored(cx).plan.finished());
        assert_eq!(value(cx), "原日期");
        w.render_frame(cx);
        w.input("周一", cx);
        let first = value(cx);
        assert!(first.contains("周一"));
        w.click(("edit-proof", 1usize), cx);
        assert_eq!(value(cx), "原金额");
        w.render_frame(cx);
        w.input("一百", cx);
        let second = value(cx);
        w.click(("edit-proof", 0usize), cx);
        assert_eq!(value(cx), first);
        w.render_frame(cx);
        w.click(("cancel-proof", 0usize), cx);
        app.update(cx, |s, cx| s.open_plan(id, w, cx));
        assert_eq!(stored(cx).revision, 0);
        assert!(stored(cx).plan.finished());
        assert_eq!(stored(cx).plan.steps()[0].1.as_deref(), Some("原日期"));
        w.render_frame(cx);
        w.click(("edit-proof", 1usize), cx);
        assert_eq!(value(cx), second);
        w.render_frame(cx);
        w.click(("save-proof", 1usize), cx);
        let after = stored(cx);
        assert_eq!(after.revision, 1);
        assert!(!after.plan.finished());
        assert_eq!(after.plan.steps()[1].1.as_ref(), Some(&second));
    })
    .unwrap();
}

#[gpui_kit::test]
fn proof_conflict_keeps_edits_and_undo_requires_a_fresh_confirmation(cx: &mut TestAppContext) {
    let (win, app) = fixture(cx, false);
    cx.simulate_window_resize(win, size(px(1100.), px(1600.)));
    let id = cx
        .update_window(win, |_, w, cx| {
            let id = app.update(cx, |s, cx| {
                s.page(Page::Tasks, w, cx);
                let db = s.local.as_ref().unwrap();
                let id = db.start_job(Kind::Plan, None, "").unwrap().id;
                let mut plan = Plan::new("核对会议时间", r#"{"steps":["日期"]}"#).unwrap();
                plan.record(0, "周一").unwrap();
                db.publish_plan(id, &plan).unwrap();
                s.open_plan(id, w, cx);
                id
            });
            w.render_frame(cx);
            w.click(("edit-proof", 0usize), cx);
            w.render_frame(cx);
            w.input("下午", cx);
            let db = app.read(cx).local.as_ref().unwrap();
            let mut other = db.plan(Some(id)).unwrap().unwrap().plan;
            other.reopen(0).unwrap();
            other.record(0, "周二").unwrap();
            db.update_plan(id, 0, &other).unwrap();
            w.click(("save-proof", 0usize), cx);
            w.render_frame(cx);
            w.click("reload-plan", cx);
            w.render_frame(cx);
            w.click(("edit-proof", 0usize), cx);
            let g = &app.read(cx).studio.plans;
            assert!(g.evidence.read(cx).value().contains("下午"));
            assert_eq!(
                g.active.as_ref().unwrap().plan.steps()[0].1.as_deref(),
                Some("周二")
            );
            id
        })
        .unwrap();
    for action in ["保留", "撤销核对"] {
        cx.update_window(win, |_, w, cx| {
            w.render_frame(cx);
            w.click(("undo-proof", 0usize), cx)
        })
        .unwrap();
        cx.run_until_parked();
        cx.simulate_prompt_answer(action);
        cx.run_until_parked();
        app.read_with(cx, |s, _| {
            let saved = s.local.as_ref().unwrap().plan(Some(id)).unwrap().unwrap();
            assert_eq!(saved.revision, if action == "保留" { 1 } else { 2 });
            assert_eq!(
                saved.plan.steps()[0].1.as_deref(),
                (action == "保留").then_some("周二")
            );
        });
    }
}

#[gpui_kit::test]
fn cleanup_history_rechecks_the_appointment_and_keeps_the_assistant(cx: &mut TestAppContext) {
    let (win, app) = fixture(cx, false);
    cx.simulate_window_resize(win, size(px(1100.), px(1800.)));
    let (id, run) = cx
        .update_window(win, |_, w, cx| {
            app.update(cx, |s, cx| {
                s.page(Page::Tasks, w, cx);
                let db = s.local.as_ref().unwrap();
                let id = db
                    .save_method("项目简报", "核对进度", &[], false, &[])
                    .unwrap();
                let run = db.start_job(Kind::Draft, Some(id), "").unwrap().id;
                db.finish_job(run, "done", "已完成").unwrap();
                let batch = db.plan(Some(id)).unwrap().unwrap().draft_batch().unwrap();
                db.book(
                    id,
                    0,
                    &batch,
                    Appointment {
                        due: 4102444800,
                        now: 1,
                        prior: None,
                        cadence: Cadence::Once,
                        trial: None,
                    },
                )
                .unwrap();
                s.reload_jobs(cx);
                s.open_plan(id, w, cx);
                (id, run)
            })
        })
        .unwrap();
    for action in ["保留", "改期", "确认清理"] {
        cx.update_window(win, |_, w, cx| {
            w.render_frame(cx);
            w.click("clear-plan-history", cx);
        })
        .unwrap();
        cx.run_until_parked();
        let (title, detail) = cx.pending_prompt().unwrap();
        assert!(title.contains("项目简报") && title.contains(&format!("助手 #{id}")));
        assert!(
            detail.contains("1 条运行记录") && detail.contains("保留") && detail.contains("预约")
        );
        if action == "改期" {
            app.read_with(cx, |s, _| {
                let db = s.local.as_ref().unwrap();
                let row = db.schedules().unwrap().remove(0);
                let batch = db.plan(Some(id)).unwrap().unwrap().draft_batch().unwrap();
                db.book(
                    id,
                    0,
                    &batch,
                    Appointment {
                        due: 4102444900,
                        now: 1,
                        prior: Some(&row),
                        cadence: Cadence::Once,
                        trial: None,
                    },
                )
                .unwrap();
            });
        }
        cx.simulate_prompt_answer(if action == "保留" {
            "保留"
        } else {
            "确认清理"
        });
        cx.run_until_parked();
        app.read_with(cx, |s, _| {
            let db = s.local.as_ref().unwrap();
            let kept = action != "确认清理";
            assert_eq!(db.job(run).is_ok(), kept);
            assert_eq!(db.methods().unwrap(), vec![(id, "项目简报".to_owned())]);
            let due = if action == "保留" {
                4102444800
            } else {
                4102444900
            };
            assert_eq!(db.schedules().unwrap()[0].due, due);
            assert_eq!(s.studio.plans.active.as_ref().unwrap().id, id);
            assert_eq!(s.studio.history.iter().any(|j| j.id == run), kept);
            if !kept {
                assert!(s.notice.contains("已清理") && s.notice.contains(&format!("助手 #{id}")));
            }
        });
    }
}

#[gpui_kit::test]
fn deleting_assistant_shows_and_rechecks_the_exact_appointment(cx: &mut TestAppContext) {
    let (win, app) = fixture(cx, false);
    cx.simulate_window_resize(win, size(px(1100.), px(1700.)));
    let id = cx
        .update_window(win, |_, w, cx| {
            app.update(cx, |s, cx| {
                s.page(Page::Tasks, w, cx);
                let db = s.local.as_ref().unwrap();
                let id = db
                    .save_method("财务周报", "核对依据", &[], false, &[])
                    .unwrap();
                let run = db.start_job(Kind::Draft, Some(id), "").unwrap();
                db.finish_job(run.id, "done", "本次完成").unwrap();
                let batch = db.plan(Some(id)).unwrap().unwrap().draft_batch().unwrap();
                db.book(
                    id,
                    0,
                    &batch,
                    Appointment {
                        due: 4102444800,
                        now: 1,
                        prior: None,
                        cadence: Cadence::Once,
                        trial: None,
                    },
                )
                .unwrap();
                s.notice = format!("已保存助手 #{id}");
                s.studio.runtime.plan_status = "本次完成".into();
                s.open_plan(id, w, cx);
                id
            })
        })
        .unwrap();
    for action in ["保留", "改期", "确认删除"] {
        cx.update_window(win, |_, w, cx| {
            w.render_frame(cx);
            w.click("erase-plan", cx)
        })
        .unwrap();
        cx.run_until_parked();
        let (title, detail) = cx.pending_prompt().unwrap();
        assert!(title.contains(&format!("助手 #{id}")) && title.contains("财务周报"));
        assert!(detail.contains("1 条运行记录") && detail.contains("1 个预约"));
        if action == "改期" {
            app.read_with(cx, |s, _| {
                let db = s.local.as_ref().unwrap();
                let batch = db.plan(Some(id)).unwrap().unwrap().draft_batch().unwrap();
                let old = db.schedules().unwrap().remove(0);
                db.book(
                    id,
                    0,
                    &batch,
                    Appointment {
                        due: 4102444900,
                        now: 1,
                        prior: Some(&old),
                        cadence: Cadence::Once,
                        trial: None,
                    },
                )
                .unwrap();
            })
        }
        cx.simulate_prompt_answer(if action == "保留" {
            "保留"
        } else {
            "确认删除"
        });
        cx.run_until_parked();
        app.read_with(cx, |s, _| {
            let db = s.local.as_ref().unwrap();
            let expected = usize::from(action != "确认删除");
            assert_eq!(db.methods().unwrap().len(), expected);
            assert_eq!(db.schedules().unwrap().len(), expected);
            assert_eq!(db.plan(Some(id)).unwrap().is_some(), expected == 1);
            if expected == 0 {
                assert!(s.notice.contains(&format!("已删除助手 #{id}")));
                assert!(s.notice.contains("已取消") && s.notice.contains("预约"));
                assert!(s.studio.runtime.plan_status.is_empty());
            }
        });
    }
}
