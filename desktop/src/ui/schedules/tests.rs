use crate::{
    Page, Workspace,
    planner::Plan,
    store::jobs::{Kind, Service},
    tests::fixture,
};
use gpui_kit::{
    App, AppContext, Context, ScrollDelta, TestAppContext, Window, point, px, test::TestWindowExt,
};
use serde_json::Value;
use std::{
    io::Write,
    time::{Duration, Instant},
};

fn configure(s: &mut Workspace, base: &str, w: &mut Window, cx: &mut Context<Workspace>) -> u64 {
    s.page(Page::Settings, w, cx);
    s.base
        .update(cx, |v, cx| v.set_value(base.to_owned(), w, cx));
    s.model
        .update(cx, |v, cx| v.set_value("scheduled-model", w, cx));
    s.settings(true, w, cx);
    assert_eq!(s.chosen, "scheduled-model");
    if let Some(recv) = s.current_receiver()
        && let Some(db) = s.local.as_ref()
    {
        db.grant_receiver_category(
            &recv,
            crate::store::taints::DataCategory::LocalFilesDisclosure,
        )
        .unwrap();
    }
    s.page(Page::Tasks, w, cx);
    let db = s.local.as_ref().unwrap();
    let id = db.start_job(Kind::Plan, None, "").unwrap().id;
    let mut plan = Plan::new("任务", r#"{"steps":["步骤一","步骤二"]}"#).unwrap();
    plan.record(0, "PRIVATE NOTES").unwrap();
    db.publish_plan(id, &plan).unwrap();
    s.open_plan(id, w, cx);
    id
}

fn prompt(w: &mut Window, cx: &mut App) {
    for id in ["schedule-later", "schedule-draft"] {
        reveal(w, cx, id);
        w.click(id, cx);
    }
}

#[gpui_kit::test]
fn approved_schedule_uses_existing_worker_once_and_cannot_check_off_evidence(
    cx: &mut TestAppContext,
) {
    let (win, app) = fixture(cx, false);
    let (base, server) = crate::inference::tests::serve(|socket, _, body| {
        let request: Value = serde_json::from_slice(&body).unwrap();
        let data: Value =
            serde_json::from_str(request["messages"][1]["content"].as_str().unwrap()).unwrap();
        assert_eq!(data["goal"], "任务");
        assert_eq!(data["step"], "步骤二");
        assert_eq!(request["model"], "scheduled-model");
        assert!(request.get("tools").is_none());
        assert!(!request.to_string().contains("PRIVATE NOTES"));
        let chunk = serde_json::json!({"choices":[{"delta":{"content":"已起草"}}]});
        write!(socket,"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n\r\ndata: {chunk}\n\ndata: [DONE]\n\n").unwrap();
    });
    let (tx, rx) = async_channel::bounded(16);
    let (id, ui_tx) = cx
        .update_window(win, |_, w, cx| {
            let info = app.update(cx, |s, cx| {
                (configure(s, &base, w, cx), std::mem::replace(&mut s.tx, tx))
            });
            prompt(w, cx);
            info
        })
        .unwrap();
    cx.run_until_parked();
    assert!(cx.has_pending_prompt());
    cx.simulate_prompt_answer("确认预约");
    cx.run_until_parked();
    let due = cx
        .update_window(win, |_, w, cx| {
            app.update(cx, |s, cx| s.page(Page::Settings, w, cx));
            w.render_frame(cx);
            w.click(("provider", 1usize), cx);
            assert!(app.read(cx).studio.schedules.armed.contains_key(&id));
            w.render_frame(cx);
            w.click("cancel", cx);
            app.update(cx, |s, cx| {
                assert!(s.studio.schedules.armed.contains_key(&id));
                let due = s.studio.schedules.rows[0].due;
                s.page(Page::Chat, w, cx);
                s.schedule_tick(due - 1, cx);
                assert!(!s.studio.runtime.busy(Service::Goals));
                s.schedule_tick(due, cx);
                assert!(s.studio.runtime.busy(Service::Goals));
                assert!(s.studio.schedules.armed.is_empty());
                assert!(s.local.as_ref().unwrap().schedules().unwrap()[0].uncertain());
                assert!(s.studio.schedules.flight.is_some());
                due
            })
        })
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        while let Ok(event) = rx.try_recv() {
            ui_tx.try_send(event).unwrap();
        }
        cx.run_until_parked();
        if !cx.update(|cx| app.read(cx).studio.runtime.busy(Service::Goals)) {
            break;
        }
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(2));
    }
    server.join().unwrap();
    cx.update(|cx| {
        app.update(cx, |s, cx| {
            s.schedule_tick(due + 2, cx);
            let db = s.local.as_ref().unwrap();
            let current = db.plan(Some(id)).unwrap().unwrap();
            assert!(s.studio.schedules.flight.is_none());
            assert!(db.schedules().unwrap().is_empty());
            assert!(
                s.studio.schedules.reviews[&id]
                    .note
                    .contains("已保存到清单")
            );
            assert_eq!(current.drafts[&1], "已起草");
            assert!(current.plan.steps()[1].1.is_none() && !current.plan.finished());
            let runs: Vec<_> = db
                .jobs(false, 100)
                .unwrap()
                .into_iter()
                .filter(|j| j.kind == Kind::Draft)
                .collect();
            assert_eq!(runs.len(), 1);
            assert!(runs[0].saved());
        })
    });
}

#[gpui_kit::test]
fn cancel_stale_prompt_late_resume_and_revocation_do_not_start_work(cx: &mut TestAppContext) {
    let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
    listener.set_nonblocking(true).unwrap();
    let base = format!("http://{}/v1", listener.local_addr().unwrap());
    let (win, app) = fixture(cx, true);
    let id = cx
        .update_window(win, |_, w, cx| {
            app.update(cx, |s, cx| configure(s, &base, w, cx))
        })
        .unwrap();
    for mode in ["cancel", "stale", "left", "remove", "late", "revoke"] {
        cx.update_window(win, |_, w, cx| {
            prompt(w, cx);
            if mode == "left" {
                app.update(cx, |s, cx| {
                    s.page(Page::Chat, w, cx);
                    s.page(Page::Tasks, w, cx)
                });
            }
            if mode == "stale" {
                app.update(cx, |s, cx| {
                    s.studio
                        .schedules
                        .at
                        .update(cx, |v, cx| v.set_value("", w, cx))
                });
            }
        })
        .unwrap();
        cx.run_until_parked();
        assert!(cx.has_pending_prompt());
        cx.simulate_prompt_answer(if mode == "cancel" {
            "取消"
        } else {
            "确认预约"
        });
        cx.run_until_parked();
        cx.update_window(win, |_, w, cx| {
            let scheduled = !matches!(mode, "cancel" | "stale" | "left");
            assert_eq!(
                app.read(cx).studio.schedules.armed.contains_key(&id),
                scheduled
            );
            let Some(row) = app.read(cx).studio.schedules.rows.first().cloned() else {
                assert!(!scheduled);
                return;
            };
            let cancel = |w: &mut Window, cx: &mut App| {
                // A previous cancellation can leave its feedback above the scroll area.
                reveal(w, cx, ("schedule-cancel", id as usize));
                w.click(("schedule-cancel", id as usize), cx);
            };
            if mode == "remove" {
                cancel(w, cx);
            }
            app.update(cx, |s, cx| {
                if mode == "revoke" {
                    s.invalidate_approval(cx);
                    assert!(s.studio.schedules.armed.is_empty());
                }
                s.schedule_tick(row.due + if mode == "late" { 301 } else { 0 }, cx);
                assert!(s.studio.schedules.armed.is_empty());
                assert!(!s.studio.runtime.busy(Service::Goals));
            });
            if mode != "remove" {
                cancel(w, cx);
            }
            assert!(
                app.read(cx)
                    .local
                    .as_ref()
                    .unwrap()
                    .schedules()
                    .unwrap()
                    .is_empty(),
                "appointment remained after {mode}"
            );
        })
        .unwrap();
    }
    assert_eq!(
        listener.accept().unwrap_err().kind(),
        std::io::ErrorKind::WouldBlock
    );
}

#[gpui_kit::test]
fn paused_appointment_reuses_a_future_time_only_after_new_consent(cx: &mut TestAppContext) {
    let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
    listener.set_nonblocking(true).unwrap();
    let base = format!("http://{}/v1", listener.local_addr().unwrap());
    let (win, app) = fixture(cx, true);
    let id = cx
        .update_window(win, |_, w, cx| {
            let id = app.update(cx, |s, cx| configure(s, &base, w, cx));
            prompt(w, cx);
            id
        })
        .unwrap();
    cx.run_until_parked();
    cx.simulate_prompt_answer("确认预约");
    cx.run_until_parked();
    let old = app.update(cx, |s, cx| {
        let old = s.studio.schedules.rows[0].clone();
        s.studio.schedules.armed.clear();
        s.schedule_tick(old.due, cx);
        assert!(!s.studio.runtime.busy(Service::Goals));
        old
    });
    for accept in [false, true] {
        cx.update_window(win, |_, w, cx| {
            w.render_frame(cx);
            w.click("schedule-same-time", cx);
            w.render_frame(cx);
            w.click("schedule-draft", cx);
        })
        .unwrap();
        cx.run_until_parked();
        assert!(cx.has_pending_prompt());
        cx.simulate_prompt_answer(if accept { "确认预约" } else { "取消" });
        cx.run_until_parked();
        app.read_with(cx, |s, _| {
            let state = &s.studio.schedules;
            assert_eq!(state.rows.len(), 1);
            assert_eq!(state.rows[0].due, old.due);
            assert_eq!(state.rows[0] != old, accept);
            assert_eq!(state.armed.contains_key(&id), accept);
        });
    }
    assert_eq!(
        listener.accept().unwrap_err().kind(),
        std::io::ErrorKind::WouldBlock
    );
}

fn add_update(s: &mut Workspace, text: &str) {
    let db = s.local.as_mut().unwrap();
    let r = db.begin("确认周报素材", false).unwrap();
    assert!(db.delta(r.ticket, text));
    assert!(db.finish(r.ticket, Ok(())).unwrap());
}

#[gpui_kit::test]
fn multiple_paused_appointments_restore_the_initial_time_only_once(cx: &mut TestAppContext) {
    use super::{Appointment, Cadence};
    use crate::store::Store;

    let dir = crate::store::private_test_dir();
    let db = Store::open(dir.path()).unwrap();
    let [first, latest] = ["2099-01-05 09:00", "2099-01-06 12:30"].map(|text| {
        let id = db.start_job(Kind::Plan, None, "").unwrap().id;
        let plan = Plan::new("检查交付", r#"{"steps":["核对记录"]}"#).unwrap();
        db.publish_plan(id, &plan).unwrap();
        let batch = db.plan(Some(id)).unwrap().unwrap().draft_batch().unwrap();
        let due = super::instant(text).unwrap();
        db.book(
            id,
            0,
            &batch,
            Appointment {
                due,
                now: due - 60,
                prior: None,
                cadence: Cadence::Once,
                trial: None,
            },
        )
        .unwrap();
        id
    });
    drop(db);

    let (win, app) = crate::tests::fixture_with_store(cx, Store::open(dir.path()).unwrap(), false);
    cx.update_window(win, |_, w, cx| {
        w.render_frame(cx);
        assert_eq!(w.find("sidebar-live-status").label(), Some("预约已暂停 2"));
        w.click("sidebar-live-status", cx);
        w.render_frame(cx);
        app.update(cx, |s, cx| {
            assert!(s.page == Page::Tasks);
            assert_eq!(s.studio.plans.active.as_ref().unwrap().id, latest);
            let at = s.studio.schedules.at.clone();
            assert_eq!(at.read(cx).value().as_ref(), "2099-01-06 12:30");
            at.update(cx, |v, cx| v.set_value("2099-01-08 15:45", w, cx));
            s.reload_jobs(cx);
            assert_eq!(at.read(cx).value().as_ref(), "2099-01-08 15:45");
            s.open_plan(first, w, cx);
            assert_eq!(at.read(cx).value().as_ref(), "2099-01-05 09:00");
            s.open_plan(latest, w, cx);
            assert_eq!(at.read(cx).value().as_ref(), "2099-01-08 15:45");
            assert!(s.studio.schedules.armed.is_empty());
        });
    })
    .unwrap();
}

fn booked_weekly(
    db: &crate::store::Store,
    base: &str,
    due: i64,
) -> (super::Schedule, super::Batch, super::Receiver) {
    use super::{Appointment, Cadence, Dispatch, Start};
    use crate::store::taints::{DataCategory, Receiver};
    let id = db.start_job(Kind::Plan, None, "").unwrap().id;
    let plan = Plan::new("每周检查", r#"{"steps":["检查交付"]}"#).unwrap();
    db.publish_plan(id, &plan).unwrap();
    let batch = db.plan(Some(id)).unwrap().unwrap().draft_batch().unwrap();
    let receiver = Receiver::new(crate::inference::Provider::Local, base, "scheduled-model");
    db.grant_receiver_category(&receiver, DataCategory::LocalFilesDisclosure)
        .unwrap();
    let run = db
        .start_dispatch(
            id,
            0,
            &Dispatch {
                batch: batch.clone(),
                scope: None,
                start: Start::Trial(batch.clone()),
            },
            &receiver,
        )
        .unwrap()
        .0
        .id;
    db.save_dispatch_step(run, id, 0, 0, "重开后仍可查阅")
        .unwrap();
    db.finish_job(run, "done", "试跑完成").unwrap();
    let row = db
        .book_in(
            id,
            0,
            &batch,
            Appointment {
                due,
                now: due - 60,
                prior: None,
                cadence: Cadence::Weekly,
                trial: Some(run),
            },
            super::Zone::default(),
            &receiver,
        )
        .unwrap();
    (row, batch, receiver)
}

#[gpui_kit::test]
fn matching_trial_can_be_reviewed_again_without_dispatch_on_restart(cx: &mut TestAppContext) {
    let root = crate::store::private_test_dir();
    let db = crate::store::Store::open(root.path()).unwrap();
    let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
    listener.set_nonblocking(true).unwrap();
    let base = format!("http://{}/v1", listener.local_addr().unwrap());
    let due = super::instant("2099-01-05 12:30").unwrap();
    let (row, _, _) = booked_weekly(&db, &base, due);
    drop(db);
    let (win, app) = crate::tests::fixture_with_store(
        cx,
        crate::store::Store::open(root.path()).unwrap(),
        false,
    );
    cx.simulate_window_resize(win, gpui_kit::size(px(1113.), px(761.)));
    cx.update_window(win, |_, w, cx| {
        app.update(cx, |s, cx| {
            configure(s, &base, w, cx);
            s.open_plan(row.plan, w, cx);
            s.schedule_tick(due + 400, cx);
            assert!(s.studio.schedules.armed.is_empty());
        });
        for key in [
            "schedule-review-previous",
            "schedule-accept",
            "schedule-picker",
        ] {
            reveal(w, cx, key);
            w.click(key, cx);
        }
        for key in [
            ("schedule-zone", 2usize),
            ("schedule-day", 6),
            ("schedule-hour", 9),
            ("schedule-shift", 3),
        ] {
            reveal(w, cx, key);
            w.click(key, cx);
        }
        let state = &app.read(cx).studio.schedules;
        assert_eq!(state.zone(row.plan).minutes(), Some(480));
        assert_eq!(state.at.read(cx).value().as_ref(), "2099-01-06 09:05");
        assert_eq!(state.accepted(row.plan), Some(row.last_run));
        assert!(state.armed.is_empty());
        reveal(w, cx, "schedule-draft");
        assert_eq!(w.find("schedule-draft").label(), Some("复核后恢复"));
        w.click("schedule-draft", cx);
    })
    .unwrap();
    cx.run_until_parked();
    assert!(cx.pending_prompt().unwrap().1.contains("UTC+08:00"));
    cx.simulate_prompt_answer("确认预约");
    cx.run_until_parked();
    app.read_with(cx, |s, _| {
        let new = &s.studio.schedules.armed[&row.plan].0;
        assert_eq!(new.last_run, row.last_run);
        assert_eq!(new.zone.minutes(), Some(480));
        assert_ne!(new.due, row.due);
    });
    assert_eq!(
        listener.accept().unwrap_err().kind(),
        std::io::ErrorKind::WouldBlock
    );
}

#[gpui_kit::test]
fn restart_reopens_the_paused_series_without_reusing_consent_or_crossing_dates(
    cx: &mut TestAppContext,
) {
    use super::Cadence;
    use crate::store::Store;
    let dir = crate::store::private_test_dir();
    let db = Store::open(dir.path()).unwrap();
    let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
    listener.set_nonblocking(true).unwrap();
    let base = format!("http://{}/v1", listener.local_addr().unwrap());
    let due = super::instant("2099-01-05 12:30").unwrap();
    let (row, _, _) = booked_weekly(&db, &base, due);
    let (id, run) = (row.plan, row.last_run);
    drop(db);

    let (win, app) = crate::tests::fixture_with_store(cx, Store::open(dir.path()).unwrap(), false);
    cx.simulate_window_resize(win, gpui_kit::size(px(1110.), px(1900.)));
    cx.update_window(win, |_, w, cx| {
        let other = app.update(cx, |s, cx| {
            let other = configure(s, &base, w, cx);
            s.page(Page::Chat, w, cx);
            s.schedule_tick(due, cx);
            assert!(!s.studio.runtime.busy(Service::Goals));
            other
        });
        w.render_frame(cx);
        assert_eq!(w.find("sidebar-live-status").label(), Some("预约已暂停 1"));
        w.click("sidebar-live-status", cx);
        w.render_frame(cx);
        let s = app.read(cx);
        assert!(s.page == Page::Tasks);
        assert_eq!(s.studio.plans.active.as_ref().unwrap().id, id);
        let state = &s.studio.schedules;
        assert_eq!(state.cadence(id), Cadence::Weekly);
        assert_eq!(state.at.read(cx).value().as_ref(), "2099-01-05 12:30");
        assert!(
            state.armed.is_empty() && state.trial(id).is_none() && state.accepted(id).is_none()
        );
        let card = ("schedule-last", id as usize);
        let title = format!("查看试跑 #{run}");
        assert_eq!(w.find(card).label(), Some(title.as_str()));
        w.click(card, cx);
        w.render_frame(cx);
        assert!(w.try_find("schedule-accept").is_none());
        let receipt = app.read(cx).studio.schedules.reviews[&id]
            .receipt
            .as_ref()
            .unwrap();
        assert!(receipt.trial && receipt.drafts[0].1 == "重开后仍可查阅");
        assert_eq!(receipt.expected, 1);
        w.click("schedule-draft", cx);
        assert!(
            app.read(cx).studio.schedules.reviews[&id]
                .note
                .contains("请先用当前模型试跑")
        );
        app.update(cx, |s, cx| {
            s.studio
                .schedules
                .at
                .update(cx, |v, cx| v.set_value("2099-02-01 10:15", w, cx));
            s.open_plan(other, w, cx);
            assert!(s.studio.schedules.at.read(cx).value().is_empty());
            assert_eq!(s.studio.schedules.cadence(other), Cadence::Once);
            s.open_plan(id, w, cx);
            assert_eq!(
                s.studio.schedules.at.read(cx).value().as_ref(),
                "2099-02-01 10:15"
            );
            assert_eq!(s.studio.schedules.cadence(id), Cadence::Weekly);
            assert!(s.studio.schedules.armed.is_empty());
        });
    })
    .unwrap();
    cx.run_until_parked();
    assert!(!cx.has_pending_prompt());
    assert_eq!(
        listener.accept().unwrap_err().kind(),
        std::io::ErrorKind::WouldBlock
    );
}

#[gpui_kit::test]
fn recovery_keeps_the_claimed_receipt_and_only_restores_an_editable_prefill(
    cx: &mut TestAppContext,
) {
    use super::{Cadence, Dispatch, Start};
    use crate::store::Store;
    let dir = crate::store::private_test_dir();
    let db = Store::open(dir.path()).unwrap();
    let due = chrono::Local::now().timestamp() - 3600;
    let (row, batch, receiver) = booked_weekly(&db, "http://127.0.0.1:17777/v1", due);
    let id = row.plan;
    let (claim, _) = db
        .start_dispatch(
            id,
            0,
            &Dispatch {
                batch,
                scope: None,
                start: Start::Scheduled(row, due),
            },
            &receiver,
        )
        .unwrap();
    drop(db);
    let db = Store::open(dir.path()).unwrap();
    let manual = db.start_job(Kind::Draft, Some(id), "").unwrap();
    db.finish_job(manual.id, "stopped", "已停止").unwrap();
    let interrupted = db.schedules().unwrap().remove(0);
    assert_eq!(interrupted.last_run, claim.id);
    assert_eq!(
        db.schedule_details().unwrap()[&id].latest,
        Some((claim.id, "定时交付"))
    );
    let time = super::local_time(due + 7 * 86400);
    db.replace_series_with_prefill(&interrupted, &time).unwrap();
    assert!(db.replace_series_with_prefill(&interrupted, &time).is_err());
    drop(db);
    let (win, app) = crate::tests::fixture_with_store(cx, Store::open(dir.path()).unwrap(), true);
    cx.update_window(win, |_, w, cx| {
        app.update(cx, |s, cx| {
            s.page(Page::Tasks, w, cx);
            let state = &s.studio.schedules;
            assert_eq!(state.at.read(cx).value().as_ref(), time);
            assert_eq!(state.cadence(id), Cadence::Weekly);
            assert!(state.armed.is_empty() && state.rows.is_empty() && state.trial(id).is_none());
        });
        reveal(w, cx, ("schedule-period", 1usize));
        w.click(("schedule-period", 1usize), cx);
        reveal(w, cx, "schedule-later");
        w.click("schedule-later", cx);
        let db = app.read(cx).local.as_ref().unwrap();
        let saved = db.schedule_prefills().unwrap();
        assert_eq!(saved[&id].cadence, Cadence::Daily);
        assert_ne!(saved[&id].time, time);
        reveal(w, cx, "discard-prefill");
        w.click("discard-prefill", cx);
        let s = app.read(cx);
        let db = s.local.as_ref().unwrap();
        assert!(db.schedule_prefills().unwrap().is_empty());
        assert!(db.schedules().unwrap().is_empty());
        assert!(s.studio.schedules.at.read(cx).value().is_empty());
        assert_eq!(s.studio.schedules.cadence(id), Cadence::Once);
        assert_eq!(db.job(claim.id).unwrap().state, "interrupted");
    })
    .unwrap();
}

#[gpui_kit::test]
fn interrupted_series_can_prefill_the_next_cycle_only_after_opening_its_receipt(
    cx: &mut TestAppContext,
) {
    use super::{Cadence, Dispatch, Start};
    use crate::store::Store;
    let dir = crate::store::private_test_dir();
    let db = Store::open(dir.path()).unwrap();
    let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
    listener.set_nonblocking(true).unwrap();
    let base = format!("http://{}/v1", listener.local_addr().unwrap());
    let today = chrono::Local::now().date_naive();
    let due = super::instant(&format!("{} 12:30", today - chrono::Days::new(8))).unwrap();
    let expected = format!("{} 12:30", today + chrono::Days::new(6));
    let (row, batch, receiver) = booked_weekly(&db, &base, due);
    let (id, trial) = (row.plan, row.last_run);
    let (job, _) = db
        .start_dispatch(
            id,
            0,
            &Dispatch {
                batch,
                scope: None,
                start: Start::Scheduled(row, due),
            },
            &receiver,
        )
        .unwrap();
    drop(db);

    let (win, app) = crate::tests::fixture_with_store(cx, Store::open(dir.path()).unwrap(), true);
    cx.update_window(win, |_, w, cx| {
        let other = app.update(cx, |s, cx| {
            let other = configure(s, &base, w, cx);
            s.open_schedule_result(id, trial, w, cx);
            other
        });
        w.render_frame(cx);
        assert!(w.try_find("schedule-reuse").is_none());
        assert!(w.try_find("schedule-trial").is_none());
        let open = ("schedule-last", id as usize);
        reveal(w, cx, open);
        w.click(open, cx);
        reveal(w, cx, "ack-receipt");
        w.click("ack-receipt", cx);
        app.update(cx, |s, cx| {
            let row = s.studio.schedules.rows[0].clone();
            // The proposed date elapsed while the old button was held.
            s.reuse_series(&row, Some(due), w, cx);
            assert!(
                s.local
                    .as_ref()
                    .unwrap()
                    .schedules()
                    .unwrap()
                    .contains(&row)
            );
            assert!(s.studio.schedules.armed.is_empty());
        });
        reveal(w, cx, "schedule-reuse");
        w.click("schedule-reuse", cx);
        app.update(cx, |s, cx| {
            let db = s.local.as_ref().unwrap();
            assert!(db.schedules().unwrap().is_empty());
            assert_eq!(db.job(job.id).unwrap().state, "interrupted");
            assert!(!s.studio.inbox.iter().any(|j| j.id == job.id));
            s.open_plan(other, w, cx);
            assert_eq!(s.studio.schedules.cadence(other), Cadence::Once);
            assert!(s.studio.schedules.at.read(cx).value().is_empty());
            s.open_plan(id, w, cx);
            let state = &s.studio.schedules;
            assert_eq!(state.cadence(id), Cadence::Weekly);
            assert_eq!(state.at.read(cx).value().as_ref(), expected);
            assert!(
                state.armed.is_empty() && state.trial(id).is_none() && state.accepted(id).is_none()
            );
            assert_eq!(state.reviews[&id].receipt.as_ref().unwrap().job.id, job.id);
        });
        reveal(w, cx, "schedule-draft");
        w.click("schedule-draft", cx);
        assert!(
            app.read(cx).studio.schedules.reviews[&id]
                .note
                .contains("请先用当前模型试跑")
        );
    })
    .unwrap();
    cx.run_until_parked();
    assert!(!cx.has_pending_prompt());
    assert_eq!(
        listener.accept().unwrap_err().kind(),
        std::io::ErrorKind::WouldBlock
    );

    listener.set_nonblocking(false).unwrap();
    let (_, server) = crate::inference::tests::serve_on(listener, |socket, _, _| {
        let chunk = serde_json::json!({"choices":[{"delta":{"content":"新的试跑结果"}}]});
        write!(socket, "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n\r\ndata: {chunk}\n\ndata: [DONE]\n\n").unwrap();
    });
    let (tx, rx) = async_channel::bounded(16);
    let ui_tx = cx
        .update_window(win, |_, w, cx| {
            let ui_tx = app.update(cx, |s, _| std::mem::replace(&mut s.tx, tx));
            reveal(w, cx, "schedule-trial");
            w.click("schedule-trial", cx);
            ui_tx
        })
        .unwrap();
    cx.run_until_parked();
    cx.simulate_prompt_answer("确认试跑");
    cx.run_until_parked();
    for _ in 0..2 {
        let event = next_event(&rx);
        cx.update_window(win, |_, w, cx| {
            app.update(cx, |s, cx| s.work_event(event, w, cx));
        })
        .unwrap();
    }
    server.join().unwrap();
    cx.update_window(win, |_, w, cx| {
        app.update(cx, |s, _| s.tx = ui_tx);
        reveal(w, cx, "schedule-accept");
        w.click("schedule-accept", cx);
        let state = &app.read(cx).studio.schedules;
        assert_eq!(state.cadence(id), Cadence::Weekly);
        assert_eq!(state.at.read(cx).value().as_ref(), expected);
        assert!(state.armed.is_empty() && state.rows.is_empty());
        reveal(w, cx, "schedule-draft");
        w.click("schedule-draft", cx);
    })
    .unwrap();
    cx.run_until_parked();
    let (_, detail) = cx.pending_prompt().unwrap();
    assert!(detail.contains(&expected) && detail.contains("每周"));
    cx.simulate_prompt_answer("确认预约");
    cx.run_until_parked();
    app.read_with(cx, |s, _| {
        let row = &s.studio.schedules.armed[&id].0;
        assert_eq!(row.due, super::instant(&expected).unwrap());
        assert_eq!(row.cadence, Cadence::Weekly);
        assert!(row.last_run > job.id);
        assert!(
            s.local
                .as_ref()
                .unwrap()
                .schedule_prefills()
                .unwrap()
                .is_empty()
        );
        assert_eq!(
            s.local.as_ref().unwrap().job(job.id).unwrap().state,
            "interrupted"
        );
    });
}

fn selected_method(s: &mut Workspace, w: &mut Window, cx: &mut Context<Workspace>) -> u64 {
    use crate::store::delivery::Origin;
    add_update(s, "第一批记录");
    let db = s.local.as_ref().unwrap();
    let public = db.public_id(db.selected).unwrap();
    let source = db.material(Origin::Conversation(public)).unwrap();
    let id = db
        .save_method("周报", "提取变化", &[source], true, &[])
        .unwrap();
    s.open_plan(id, w, cx);
    id
}

fn reveal(
    w: &mut Window,
    cx: &mut App,
    id: impl Into<gpui_kit::ElementId> + Copy + std::fmt::Debug,
) {
    w.render_frame(cx);
    // GPUI reports even a sliver as visible, but clicks the full button's center.
    let page = w.find("tasks-scroll").bounds();
    let center = w.find(id).bounds().center();
    if !w.find(id).visible() || !page.contains(&center) {
        let delta = page.center().y - center.y;
        w.scroll(
            "tasks-scroll",
            ScrollDelta::Pixels(point(px(0.), delta)),
            cx,
        );
        w.render_frame(cx);
    }
    let target = w.find(id);
    assert!(
        target.visible() && page.contains(&target.bounds().center()),
        "{id:?} {:?} in {page:?}",
        target.bounds()
    );
}

#[gpui_kit::test]
fn trial_grant_cannot_start_a_job_or_book_an_appointment(cx: &mut TestAppContext) {
    use crate::store::taints::DataCategory::LocalFilesDisclosure;
    let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
    listener.set_nonblocking(true).unwrap();
    let base = format!("http://{}/v1", listener.local_addr().unwrap());
    let (win, app) = fixture(cx, false);
    cx.update_window(win, |_, w, cx| {
        app.update(cx, |s, cx| {
            configure(s, &base, w, cx);
            let receiver = s.current_receiver().unwrap();
            s.local
                .as_ref()
                .unwrap()
                .revoke_receiver_category(&receiver, LocalFilesDisclosure)
                .unwrap();
        });
    })
    .unwrap();
    for answer in ["取消", "确认授权", "取消"] {
        cx.update_window(win, |_, w, cx| {
            reveal(w, cx, "schedule-trial");
            w.click("schedule-trial", cx);
        })
        .unwrap();
        cx.run_until_parked();
        let already_granted = app.read_with(cx, |s, _| {
            let receiver = s.current_receiver().unwrap();
            let ok = s
                .local
                .as_ref()
                .unwrap()
                .receiver_grants(&receiver)
                .unwrap()
                .permits_category(&receiver, LocalFilesDisclosure);
            assert_eq!(s.studio.schedules.confirming.is_some(), ok);
            assert_eq!(s.host.research_prompt.is_some(), !ok);
            ok
        });
        cx.simulate_prompt_answer(answer);
        cx.run_until_parked();
        app.read_with(cx, |s, _| {
            let receiver = s.current_receiver().unwrap();
            assert_eq!(
                s.local
                    .as_ref()
                    .unwrap()
                    .receiver_grants(&receiver)
                    .unwrap()
                    .permits_category(&receiver, LocalFilesDisclosure),
                already_granted || answer == "确认授权"
            );
            assert!(!s.studio.runtime.busy(Service::Goals));
            assert!(
                s.studio.schedules.armed.is_empty()
                    && s.studio
                        .schedules
                        .reviews
                        .values()
                        .all(|r| r.trial.is_none())
            );
        });
        assert_eq!(
            listener.accept().unwrap_err().kind(),
            std::io::ErrorKind::WouldBlock
        );
    }
}

#[gpui_kit::test]
fn trial_approval_rejects_a_new_snapshot_and_manual_dispatch_cannot_expand_scope(
    cx: &mut TestAppContext,
) {
    let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
    listener.set_nonblocking(true).unwrap();
    let base = format!("http://{}/v1", listener.local_addr().unwrap());
    let (win, app) = fixture(cx, false);
    cx.update_window(win, |_, w, cx| {
        app.update(cx, |s, cx| {
            configure(s, &base, w, cx);
            let id = selected_method(s, w, cx);
            s.studio
                .schedules
                .at
                .update(cx, |input, cx| input.set_value("2099-05-05 12:00", w, cx));
            s.confirm_schedule(None, false, w, cx);
            assert!(s.studio.schedules.confirming.is_none());
            assert!(s.studio.schedules.reviews[&id].note.contains("试跑"));
            let model = s.configured_model(w, cx).unwrap();
            s.run_task(crate::runtime::Request::Draft(id, 0, model), cx);
            assert!(!s.studio.runtime.busy(Service::Goals));
            s.trial_schedule(w, cx);
            add_update(s, "确认单出现后才写入");
        })
    })
    .unwrap();
    cx.run_until_parked();
    cx.simulate_prompt_answer("确认试跑");
    cx.run_until_parked();
    app.read_with(cx, |s, _| {
        assert!(!s.studio.runtime.busy(Service::Goals));
        assert!(
            s.studio
                .schedules
                .reviews
                .values()
                .all(|r| r.trial.is_none())
        );
        assert!(s.studio.schedules.armed.is_empty());
    });
    assert_eq!(
        listener.accept().unwrap_err().kind(),
        std::io::ErrorKind::WouldBlock
    );
}

#[gpui_kit::test]
fn rolling_weekly_drafts_require_trial_then_use_only_current_selected_material(
    cx: &mut TestAppContext,
) {
    run_linked_schedule(cx, true, false)
}

#[gpui_kit::test]
fn linked_once_needs_adoption_and_keeps_the_cited_receipt_on_completion(cx: &mut TestAppContext) {
    run_linked_schedule(cx, false, false)
}

#[gpui_kit::test]
fn cleanup_linked_assistant_preserves_the_source_and_blocks_the_old_timer(cx: &mut TestAppContext) {
    run_linked_schedule(cx, true, true)
}

fn run_linked_schedule(cx: &mut TestAppContext, weekly: bool, cleanup: bool) {
    let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let base = format!("http://{}/v1", listener.local_addr().unwrap());
    let serve = |updated: bool| {
        crate::inference::tests::serve_on(listener.try_clone().unwrap(),move|socket,_,body|{
        let request:Value=serde_json::from_slice(&body).unwrap();
        assert!(request.get("tools").is_none());
        assert_eq!(request["model"], "scheduled-model");
        let payload: Value = serde_json::from_str(request["messages"][1]["content"].as_str().unwrap()).unwrap();
        let goal=payload["goal"].as_str().unwrap();
        assert!(goal.contains("第一批记录"));
        assert_eq!(goal.contains("后续变化"),updated);
        let result=serde_json::json!({"items":[{"source":1,"quote":if updated{"后续变化"}else{"第一批记录"},"text":if updated{"本周草稿"}else{"试跑草稿"}}]});
        let chunk=serde_json::json!({"choices":[{"delta":{"content":result.to_string()}}]});
        write!(socket,"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n\r\ndata: {chunk}\n\ndata: [DONE]\n\n").unwrap();
    }).1
    };

    let (win, app) = fixture(cx, false);
    let (tx, rx) = async_channel::bounded(16);
    let (id, ui_tx) = cx
        .update_window(win, |_, w, cx| {
            let pair = app.update(cx, |s, cx| {
                configure(s, &base, w, cx);
                let id = selected_method(s, w, cx);
                (id, std::mem::replace(&mut s.tx, tx))
            });
            reveal(w, cx, "schedule-trial");
            if weekly {
                w.click(("schedule-period", 3usize), cx);
            }
            prompt(w, cx);
            pair
        })
        .unwrap();
    cx.run_until_parked();
    assert!(!cx.has_pending_prompt());
    assert!(app.read_with(cx, |s, _| {
        s.studio.schedules.reviews[&id].note.contains("试跑")
    }));
    let finish = |cx: &mut TestAppContext, server: std::thread::JoinHandle<()>| {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            while let Ok(event) = rx.try_recv() {
                ui_tx.try_send(event).unwrap();
            }
            cx.run_until_parked();
            if !cx.update(|cx| app.read(cx).studio.runtime.busy(Service::Goals)) {
                break;
            }
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(2));
        }
        assert!(app.read_with(cx, |s, _| {
            s.studio.schedules.reviews[&id]
                .receipt
                .as_ref()
                .is_some_and(|r| r.job.saved())
        }));
        server.join().unwrap();
    };
    let trial_server = serve(false);
    cx.update_window(win, |_, w, cx| {
        reveal(w, cx, "schedule-trial");
        w.click("schedule-trial", cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.simulate_prompt_answer("确认试跑");
    cx.run_until_parked();
    finish(cx, trial_server);
    assert!(app.read_with(cx, |s, _| s.studio.schedules.rows.is_empty()));
    let trial = app.read_with(cx, |s, _| s.studio.schedules.trial(id).unwrap().run);
    cx.update_window(win, |_, w, cx| {
        app.update(cx, |s, cx| {
            s.confirm_schedule(None, false, w, cx);
            assert!(s.studio.schedules.confirming.is_none());
            assert!(s.studio.schedules.reviews[&id].note.contains("采用"));
        });
    })
    .unwrap();
    cx.update_window(win, |_, w, cx| {
        reveal(w, cx, "schedule-accept");
        w.click("schedule-accept", cx);
        prompt(w, cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.simulate_prompt_answer("确认预约");
    cx.run_until_parked();
    if cleanup {
        let original = app.read_with(cx, |s, _| s.studio.schedules.armed[&id].0.clone());
        cx.update_window(win, |_, w, cx| {
            reveal(w, cx, "clear-plan-history");
            w.click("clear-plan-history", cx);
        })
        .unwrap();
        cx.run_until_parked();
        let (title, detail) = cx.pending_prompt().unwrap();
        assert!(title.contains("周报") && detail.contains("材料关联") && detail.contains("暂停"));
        app.update(cx, |s, cx| {
            s.schedule_tick(original.due, cx);
            assert!(!s.studio.runtime.busy(Service::Goals));
            assert!(s.studio.schedules.armed.contains_key(&id));
        });
        cx.simulate_prompt_answer("确认清理");
        cx.run_until_parked();
        app.update(cx, |s, cx| {
            s.schedule_tick(original.due, cx);
            assert!(!s.studio.runtime.busy(Service::Goals));
            let timers = &s.studio.schedules;
            assert_eq!(
                timers.at.read(cx).value().as_ref(),
                super::local_time(original.due)
            );
            assert!(
                timers.armed.is_empty()
                    && timers.reviews[&id].receipt.is_none()
                    && timers.trial(id).is_none()
                    && timers.accepted(id).is_none()
            );
            let db = s.local.as_ref().unwrap();
            let row = db.schedules().unwrap().remove(0);
            assert_eq!(
                (row.plan, row.due, row.remaining, row.cadence),
                (id, original.due, original.remaining, original.cadence)
            );
            assert!(!row.waiting());
            assert!(db.schedule_receipt(trial).unwrap().is_none());
            let method = db.delivery_method(id).unwrap().unwrap();
            let inputs = db.resolve_method(&method).unwrap();
            assert_eq!(inputs.len(), 1);
            assert!(inputs[0].text.contains("第一批记录"));
        });
        listener.set_nonblocking(true).unwrap();
        assert_eq!(
            listener.accept().unwrap_err().kind(),
            std::io::ErrorKind::WouldBlock
        );
        return;
    }
    let next_server = serve(true);
    let due = app.update(cx, |s, cx| {
        assert!(
            s.studio.schedules.trial(id).is_none() && s.studio.schedules.accepted(id).is_none()
        );
        let due = s.studio.schedules.rows[0].due;
        add_update(s, "后续变化");
        s.schedule_tick(due, cx);
        s.schedule_tick(due, cx);
        assert!(s.studio.runtime.busy(Service::Goals));
        due
    });
    finish(cx, next_server);
    app.update(cx, |s, cx| {
        let state = &s.studio.schedules;
        let run = state.reviews[&id].receipt.as_ref().unwrap().job.id;
        assert_ne!(run, trial);
        let db = s.local.as_ref().unwrap();
        assert_eq!(
            db.schedule_receipt(trial).unwrap().unwrap().drafts[0].1,
            "试跑草稿\n材料 1 · “第一批记录”"
        );
        assert_eq!(
            db.schedule_receipt(run).unwrap().unwrap().drafts[0].1,
            "本周草稿\n材料 1 · “后续变化”"
        );
        assert!(db.plan(Some(id)).unwrap().unwrap().drafts.is_empty());
        if !weekly {
            assert!(state.rows.is_empty() && state.armed.is_empty() && state.flight.is_none());
            assert!(db.schedules().unwrap().is_empty());
            return;
        }
        let row = state.rows[0].clone();
        assert_eq!(row.last_run, run);
        assert!(state.armed.contains_key(&id));
        assert_eq!(row.remaining, super::MAX_CYCLES - 1);
        assert_eq!(row.cadence, super::Cadence::Weekly);
        assert!(row.due > due);
        s.local.as_mut().unwrap().archive(true).unwrap();
        s.schedule_tick(row.due, cx);
        assert!(!s.studio.runtime.busy(Service::Goals));
        assert!(s.studio.schedules.armed.is_empty());
    });
    if !weekly {
        cx.update_window(win, |_, w, cx| {
            let run = app.update(cx, |s, _| {
                let job = &s.studio.schedules.reviews[&id]
                    .receipt
                    .as_ref()
                    .unwrap()
                    .job;
                assert!(s.studio.inbox.contains(job));
                let label = s.delivery_label(job);
                assert!(label.contains("周报") && label.contains(&job.date));
                job.id
            });
            reveal(w, cx, "ack-receipt");
            w.click("ack-receipt", cx);
            w.render_frame(cx);
            let s = app.read(cx);
            assert!(!s.studio.inbox.iter().any(|j| j.id == run));
            assert!(
                s.local
                    .as_ref()
                    .unwrap()
                    .schedule_receipt(run)
                    .unwrap()
                    .is_some()
            );
            assert_eq!(
                s.studio.schedules.reviews[&id]
                    .receipt
                    .as_ref()
                    .unwrap()
                    .job
                    .id,
                run
            );
        })
        .unwrap();
    }
    listener.set_nonblocking(true).unwrap();
    assert_eq!(
        listener.accept().unwrap_err().kind(),
        std::io::ErrorKind::WouldBlock
    );
}

fn completed_trial(
    s: &mut Workspace,
    w: &mut Window,
    cx: &mut Context<Workspace>,
    title: &str,
) -> super::Flight {
    use super::{Consent, Dispatch, Flight, Start};
    let model = s.configured_model(w, cx).unwrap();
    let db = s.local.as_ref().unwrap();
    let id = db.start_job(Kind::Plan, None, "").unwrap().id;
    let plan = Plan::new(title, r#"{"steps":["确认范围","标出缺失信息"]}"#).unwrap();
    db.publish_plan(id, &plan).unwrap();
    let batch = db.plan(Some(id)).unwrap().unwrap().draft_batch().unwrap();
    let receiver = crate::store::taints::Receiver::from_endpoint(&model.endpoint, &model.name);
    let trial = db
        .start_dispatch(
            id,
            0,
            &Dispatch {
                batch: batch.clone(),
                scope: None,
                start: Start::Trial(batch.clone()),
            },
            &receiver,
        )
        .unwrap()
        .0
        .id;
    for i in 0..2 {
        db.save_dispatch_step(trial, id, 0, i, &format!("已核对试跑 {i}"))
            .unwrap();
    }
    db.finish_job(trial, "done", "合成试跑").unwrap();
    Flight {
        run: trial,
        plan: id,
        revision: 0,
        consent: Consent {
            batch,
            model,
            scope: None,
        },
        cycle: None,
        started: Instant::now(),
    }
}

fn armed_pair(
    s: &mut Workspace,
    w: &mut Window,
    cx: &mut Context<Workspace>,
    due: i64,
) -> (u64, u64) {
    use super::{Appointment, Cadence};
    let mut prepare = |title: &str| {
        let trial = completed_trial(s, w, cx, title);
        let id = trial.plan;
        let db = s.local.as_ref().unwrap();
        let row = db
            .book_in(
                id,
                0,
                &trial.consent.batch,
                Appointment {
                    now: due - 1,
                    due,
                    cadence: Cadence::Daily,
                    trial: Some(trial.run),
                    prior: None,
                },
                super::Zone::default(),
                &trial.consent.receiver(),
            )
            .unwrap();
        s.studio.schedules.armed.insert(id, (row, trial.consent));
        id
    };
    let ids = (prepare("项目甲"), prepare("项目乙"));
    s.reload_jobs(cx);
    ids
}

#[gpui_kit::test]
fn held_cancel_does_not_remove_a_rebooked_series_or_its_peer(cx: &mut TestAppContext) {
    use super::{Appointment, Cadence};
    use gpui_kit::{MouseButton, VisualTestContext};
    let (win, app) = fixture(cx, false);
    let due = super::instant("2030-05-03 16:00").unwrap();
    let mut view = VisualTestContext::from_window(win, cx);
    let (a, b, position) = view.update(|w, cx| {
        let (a, b) = app.update(cx, |s, cx| {
            configure(s, "http://127.0.0.1:12345/v1", w, cx);
            armed_pair(s, w, cx, due)
        });
        let button = ("schedule-cancel", a as usize);
        reveal(w, cx, button);
        (a, b, w.find(button).bounds().center())
    });
    view.simulate_mouse_down(position, MouseButton::Left, Default::default());
    view.update(|w, cx| {
        app.update(cx, |s, cx| {
            let db = s.local.as_ref().unwrap();
            let (row, grant) = s.studio.schedules.armed.get_mut(&a).unwrap();
            let next = db
                .book_in(
                    a,
                    row.revision,
                    &grant.batch,
                    Appointment {
                        now: due - 1,
                        due,
                        cadence: Cadence::Daily,
                        trial: Some(row.last_run),
                        prior: Some(row),
                    },
                    row.zone,
                    &grant.receiver(),
                )
                .unwrap();
            assert!(!row.same_lease(&next));
            *row = next;
            s.reload_jobs(cx);
        });
        w.render_frame(cx);
        assert!(
            w.find(("schedule-cancel", a as usize))
                .bounds()
                .contains(&position)
        );
    });
    view.simulate_mouse_up(position, MouseButton::Left, Default::default());
    view.update(|w, cx| {
        assert_eq!(app.read(cx).studio.schedules.armed.len(), 2);
        w.render_frame(cx);
        w.click(("schedule-cancel", a as usize), cx);
        let s = app.read(cx);
        assert_eq!(s.studio.schedules.armed.len(), 1);
        assert!(s.notice.contains(&format!("已取消清单 #{a} ")));
        assert!(s.studio.schedules.armed.contains_key(&b));
        let rows = s.local.as_ref().unwrap().schedules().unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].plan, b);
    });
}

fn next_event(rx: &async_channel::Receiver<crate::Event>) -> crate::runtime::Update {
    let deadline = Instant::now() + Duration::from_secs(6);
    loop {
        if let Ok(crate::Event::Work(event)) = rx.try_recv() {
            return *event;
        }
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(3));
    }
}

#[gpui_kit::test]
fn expired_deletion_review_never_replays_an_overdue_appointment(cx: &mut TestAppContext) {
    let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let base = format!("http://{}/v1", listener.local_addr().unwrap());
    let (win, app) = fixture(cx, false);
    let due = super::instant("2030-05-03 16:00").unwrap();
    let (a, b) = cx
        .update_window(win, |_, w, cx| {
            let pair = app.update(cx, |s, cx| {
                configure(s, &base, w, cx);
                let pair = armed_pair(s, w, cx, due);
                s.open_plan(pair.0, w, cx);
                pair
            });
            reveal(w, cx, "erase-plan");
            w.click("erase-plan", cx);
            pair
        })
        .unwrap();
    cx.run_until_parked();
    assert!(cx.has_pending_prompt());
    app.update(cx, |s, cx| {
        // A's dialog spans the five-minute grace period. For B, model a
        // confirmation that expired after the due time but before that limit.
        s.studio.schedules.pause_overdue_review(b, due - 1);
        assert!(s.studio.schedules.armed.contains_key(&b));
        s.studio.schedules.pause_overdue_review(b, due + 1);
        assert!(!s.studio.schedules.armed.contains_key(&b));
        assert!(s.studio.schedules.armed.contains_key(&a));
        s.schedule_tick(due + 301, cx);
    });
    cx.simulate_prompt_answer("保留");
    cx.run_until_parked();
    app.update(cx, |s, cx| {
        s.schedule_tick(due, cx);
        assert!(!s.studio.runtime.busy(Service::Goals));
        assert!(s.studio.schedules.armed.is_empty());
        assert_eq!(s.local.as_ref().unwrap().schedules().unwrap().len(), 2);
    });
    listener.set_nonblocking(true).unwrap();
    assert_eq!(
        listener.accept().unwrap_err().kind(),
        std::io::ErrorKind::WouldBlock
    );
}

#[gpui_kit::test]
fn deletion_pending_at_due_time_holds_only_the_reviewed_plan(cx: &mut TestAppContext) {
    let (base, server) = crate::inference::tests::serve(|socket, _, body| {
        let request: Value = serde_json::from_slice(&body).unwrap();
        let data: Value =
            serde_json::from_str(request["messages"][1]["content"].as_str().unwrap()).unwrap();
        assert_eq!(data["goal"], "项目乙");
        let chunk = serde_json::json!({"choices":[{"delta":{"content":"已起草"}}]});
        write!(socket,"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n\r\ndata: {chunk}\n\ndata: [DONE]\n\n").unwrap();
    });
    let (win, app) = fixture(cx, false);
    let (tx, rx) = async_channel::bounded(16);
    let due = super::instant("2030-05-03 16:00").unwrap();
    let (a, b) = cx
        .update_window(win, |_, w, cx| {
            let pair = app.update(cx, |s, cx| {
                configure(s, &base, w, cx);
                let pair = armed_pair(s, w, cx, due);
                s.open_plan(pair.0, w, cx);
                s.tx = tx;
                pair
            });
            reveal(w, cx, "erase-plan");
            w.click("erase-plan", cx);
            pair
        })
        .unwrap();
    cx.run_until_parked();
    assert!(cx.pending_prompt().unwrap().0.contains("项目甲"));
    app.update(cx, |s, cx| {
        s.schedule_tick(due, cx);
        assert!(s.studio.schedules.armed.contains_key(&a));
        assert!(s.plan_running(b));
    });
    let step = next_event(&rx);
    server.join().unwrap();
    cx.simulate_prompt_answer("确认删除");
    cx.run_until_parked();
    cx.update_window(win, |_, w, cx| {
        app.update(cx, |s, cx| {
            assert!(s.local.as_ref().unwrap().plan(Some(a)).unwrap().is_none());
            assert!(!s.studio.schedules.armed.contains_key(&a));
            assert!(s.plan_running(b));
            let row = s.studio.schedules.rows[0].clone();
            assert_eq!(row.plan, b);
            s.unschedule(&row, cx);
            s.work_event(step, w, cx);
        })
    })
    .unwrap();
    let finished = next_event(&rx);
    cx.update_window(win, |_, w, cx| {
        app.update(cx, |s, cx| {
            s.work_event(finished, w, cx);
            assert!(!s.studio.runtime.busy(Service::Goals));
        })
    })
    .unwrap();
}

#[gpui_kit::test]
fn adopted_trials_follow_their_own_checklists_across_switches_and_edits(cx: &mut TestAppContext) {
    let (win, app) = fixture(cx, false);
    cx.simulate_window_resize(win, gpui_kit::size(px(1100.), px(2100.)));
    cx.update_window(win, |_, w, cx| {
        let (a, first) = app.update(cx, |s, cx| {
            configure(s, "http://127.0.0.1:11434/v1", w, cx);
            let trial = completed_trial(s, w, cx, "项目甲");
            let pair = (trial.plan, trial.run);
            s.open_plan(trial.plan, w, cx);
            s.studio.schedules.flight = Some(trial);
            s.reload_jobs(cx);
            pair
        });
        reveal(w, cx, "schedule-accept");
        w.click("schedule-accept", cx);
        let (b, second) = app.update(cx, |s, cx| {
            let trial = completed_trial(s, w, cx, "项目乙");
            let pair = (trial.plan, trial.run);
            // The second trial finishes in the background while A is in view.
            s.studio.schedules.flight = Some(trial);
            s.reload_jobs(cx);
            let state = &s.studio.schedules;
            assert_eq!(state.accepted(a), Some(first));
            assert_eq!(state.reviews[&a].receipt.as_ref().unwrap().job.id, first);
            assert!(state.reviews[&a].note.contains("已采用"));
            assert_eq!(state.accepted(pair.0), None);
            s.open_plan(pair.0, w, cx);
            pair
        });
        reveal(w, cx, "schedule-accept");
        w.click("schedule-accept", cx);
        app.update(cx, |s, cx| {
            assert_eq!(s.studio.schedules.accepted(b), Some(second));
            s.open_plan(a, w, cx);
            let db = s.local.as_ref().unwrap();
            let mut revised = db.plan(Some(b)).unwrap().unwrap();
            revised.plan.record(0, "已核实").unwrap();
            db.update_plan(b, revised.revision, &revised.plan).unwrap();
            s.reload_jobs(cx);
            let state = &s.studio.schedules;
            assert_eq!(state.accepted(a), Some(first));
            assert!(state.trial(b).is_none() && state.accepted(b).is_none());
        });
        w.render_frame(cx);
        assert_eq!(w.find("schedule-accept").label(), Some("已采用，待预约"));
    })
    .unwrap();
}

#[gpui_kit::test]
fn idle_material_revocation_pauses_only_matching_consents_even_after_regrant(
    cx: &mut TestAppContext,
) {
    use crate::host::research::ReceiverTarget;
    use crate::store::taints::DataCategory::LocalFilesDisclosure;
    let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
    listener.set_nonblocking(true).unwrap();
    let base = format!("http://{}/v1", listener.local_addr().unwrap());
    let (win, app) = fixture(cx, false);
    cx.simulate_window_resize(win, gpui_kit::size(px(1100.), px(2100.)));
    let due = 4102444800;
    let plan = cx
        .update_window(win, |_, w, cx| {
            let plan = app.update(cx, |s, cx| {
                configure(s, &base, w, cx);
                armed_pair(s, w, cx, due);
                let trial = completed_trial(s, w, cx, "待预约");
                let id = trial.plan;
                s.open_plan(id, w, cx);
                s.studio.schedules.flight = Some(trial);
                s.reload_jobs(cx);
                id
            });
            reveal(w, cx, "schedule-accept");
            w.click("schedule-accept", cx);
            app.update(cx, |s, cx| {
                assert!(!s.has_active_model_work());
                let receiver = s.current_receiver().unwrap();
                let mut other = receiver.clone();
                other.model.push_str("-other");
                s.studio.schedules.revoke_local_materials(&[other]);
                assert_eq!(s.studio.schedules.armed.len(), 2);
                assert!(s.studio.schedules.accepted(plan).is_some());
                s.set_receiver_grant_for(
                    ReceiverTarget::Current,
                    LocalFilesDisclosure,
                    false,
                    Some(receiver.clone()),
                    w,
                    cx,
                );
                let state = &s.studio.schedules;
                assert!(state.armed.is_empty());
                assert_eq!(state.paused().count(), 2);
                assert!(state.trial(plan).is_none() && state.accepted(plan).is_none());
                assert!(state.reviews[&plan].receipt.is_some());
                s.set_receiver_grant_for(
                    ReceiverTarget::Current,
                    LocalFilesDisclosure,
                    true,
                    Some(receiver),
                    w,
                    cx,
                );
            });
            plan
        })
        .unwrap();
    cx.run_until_parked();
    cx.simulate_prompt_answer("确认授权");
    cx.run_until_parked();
    app.update(cx, |s, cx| {
        let r = s.current_receiver().unwrap();
        assert!(
            s.local
                .as_ref()
                .unwrap()
                .receiver_grants(&r)
                .unwrap()
                .permits_category(&r, LocalFilesDisclosure)
        );
        s.schedule_tick(due, cx);
        assert!(!s.studio.runtime.busy(Service::Goals));
        assert_eq!(s.studio.schedules.paused().count(), 2);
        assert!(s.studio.schedules.trial(plan).is_none());
    });
    assert_eq!(
        listener.accept().unwrap_err().kind(),
        std::io::ErrorKind::WouldBlock
    );
}

#[gpui_kit::test]
fn cleanup_one_trial_shows_the_pause_and_leaves_the_other_schedule_armed(cx: &mut TestAppContext) {
    let (win, app) = fixture(cx, false);
    cx.simulate_window_resize(win, gpui_kit::size(px(1100.), px(2100.)));
    let (a, b, run) = cx
        .update_window(win, |_, w, cx| {
            app.update(cx, |s, cx| {
                configure(s, "http://127.0.0.1:11434/v1", w, cx);
                let (a, b) = armed_pair(s, w, cx, 4102444800);
                let run = s.studio.schedules.armed[&a].0.last_run;
                s.open_schedule_result(a, run, w, cx);
                (a, b, run)
            })
        })
        .unwrap();
    for answer in ["保留", "确认清理"] {
        cx.update_window(win, |_, w, cx| {
            reveal(w, cx, "clear-receipt");
            w.click("clear-receipt", cx);
        })
        .unwrap();
        cx.run_until_parked();
        let (title, detail) = cx.pending_prompt().unwrap();
        assert!(title.contains("项目甲") && title.contains(&format!("#{run}")));
        assert!(detail.contains("2 份") && detail.contains("暂停") && detail.contains("重新试跑"));
        cx.simulate_prompt_answer(answer);
        cx.run_until_parked();
        app.read_with(cx, |s, _| {
            let state = &s.studio.schedules;
            assert_eq!(state.rows.len(), 2);
            assert!(state.armed.contains_key(&b));
            assert_eq!(state.armed.contains_key(&a), answer == "保留");
            assert_eq!(state.reviews[&a].receipt.is_some(), answer == "保留");
            assert_eq!(s.local.as_ref().unwrap().job(run).is_ok(), answer == "保留");
        });
    }
    cx.update_window(win, |_, w, cx| {
        w.render_frame(cx);
        assert!(w.try_find(("schedule-last", a as usize)).is_none());
        assert!(w.try_find(("schedule-last", b as usize)).is_some());
        assert!(w.try_find("schedule-accept").is_none());
    })
    .unwrap();
}

#[gpui_kit::test]
fn plain_once_keeps_stop_deadline_and_model_guard_until_settlement(cx: &mut TestAppContext) {
    use crate::runtime::Update;
    // At 795 px on macOS the buttons initially have just 3.5 px in view.
    for (reason, height) in [("user", 760.), ("deadline", 795.), ("model", 840.)] {
        let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let (base, server) = crate::inference::tests::serve_on(
            listener.try_clone().unwrap(),
            |socket, _, _| {
                let chunk = serde_json::json!({"choices":[{"delta":{"content":"迟到的结果"}}]});
                write!(socket,"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n\r\ndata: {chunk}\n\ndata: [DONE]\n\n").unwrap();
            },
        );
        let (win, app) = fixture(cx, false);
        cx.simulate_window_resize(win, gpui_kit::size(px(1110.), px(height)));
        cx.run_until_parked();
        let (tx, rx) = async_channel::bounded(16);
        let id = cx
            .update_window(win, |_, w, cx| {
                let id = app.update(cx, |s, cx| {
                    configure(s, &base, w, cx);
                    let db = s.local.as_ref().unwrap();
                    let id = db.start_job(Kind::Plan, None, "").unwrap().id;
                    db.publish_plan(
                        id,
                        &Plan::new("普通单次", r#"{"steps":["第一步","不得再收费"]}"#).unwrap(),
                    )
                    .unwrap();
                    s.open_plan(id, w, cx);
                    s.tx = tx;
                    id
                });
                prompt(w, cx);
                id
            })
            .unwrap();
        cx.run_until_parked();
        assert!(
            cx.has_pending_prompt(),
            "missing approval prompt for {reason}"
        );
        cx.simulate_prompt_answer("确认预约");
        cx.run_until_parked();
        let run = app.update(cx, |s, cx| {
            let due = s.studio.schedules.rows[0].due;
            s.schedule_tick(due, cx);
            assert!(s.studio.schedules.ticking);
            s.studio.schedules.flight.as_ref().unwrap().run
        });
        let step = next_event(&rx);
        assert!(matches!(
            step,
            Update::Step {
                index: 0,
                separate: false,
                ..
            }
        ));
        server.join().unwrap();
        cx.update_window(win, |_, w, cx| {
            app.update(cx, |s, cx| {
                let row = s.studio.schedules.rows[0].clone();
                match reason {
                    "deadline" => {
                        let started = s.studio.schedules.flight.as_ref().unwrap().started;
                        s.supervise_schedule(started + Duration::from_secs(1800));
                    }
                    "model" => s.chosen = "different-model".into(),
                    _ => s.unschedule(&row, cx),
                }
                s.work_event(step, w, cx);
            })
        })
        .unwrap();
        let finish = next_event(&rx);
        assert!(matches!(finish, Update::Finished { .. }));
        cx.update_window(win, |_, w, cx| {
            app.update(cx, |s, cx| {
                s.work_event(finish, w, cx);
                let db = s.local.as_ref().unwrap();
                assert_eq!(db.job(run).unwrap().state, "stopped", "{reason}");
                assert!(db.plan(Some(id)).unwrap().unwrap().drafts.is_empty());
                assert!(db.schedules().unwrap().is_empty());
                assert!(s.studio.schedules.flight.is_none());
            })
        })
        .unwrap();
        listener.set_nonblocking(true).unwrap();
        assert_eq!(
            listener.accept().unwrap_err().kind(),
            std::io::ErrorKind::WouldBlock
        );
    }
}

#[gpui_kit::test]
fn cancelling_in_flight_aborts_before_next_charge_and_overdue_peer_is_never_replayed(
    cx: &mut TestAppContext,
) {
    use crate::runtime::Update;
    let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let (base, server) = crate::inference::tests::serve_on(
        listener.try_clone().unwrap(),
        |socket, _, body| {
            let request: Value = serde_json::from_slice(&body).unwrap();
            let payload: Value =
                serde_json::from_str(request["messages"][1]["content"].as_str().unwrap()).unwrap();
            assert_eq!(payload["step"], "确认范围");
            assert_eq!(payload["goal"], "项目甲");
            let chunk = serde_json::json!({"choices":[{"delta":{"content":"结果"}}]});
            write!(socket,"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n\r\ndata: {chunk}\n\ndata: [DONE]\n\n").unwrap();
        },
    );
    let (win, app) = fixture(cx, false);
    let (tx, rx) = async_channel::bounded(16);
    let due = super::instant("2030-05-03 16:00").unwrap();
    let (a, b, worker) = cx
        .update_window(win, |_, w, cx| {
            app.update(cx, |s, cx| {
                configure(s, &base, w, cx);
                let (a, b) = armed_pair(s, w, cx, due);
                s.tx = tx;
                s.schedule_tick(due, cx);
                s.schedule_tick(due, cx);
                let state = &s.studio.schedules;
                let flight = state.flight.as_ref().unwrap();
                assert_eq!(flight.plan, a);
                assert_eq!(state.armed.len(), 1);
                assert!(state.armed.contains_key(&b));
                // The other plan is still scheduled. Its detail view must not
                // offer a Stop button that actually belongs to the running plan.
                assert!(s.plan_running(a));
                assert!(!s.plan_running(b));
                (a, b, flight.run)
            })
        })
        .unwrap();
    let step = next_event(&rx);
    assert!(matches!(step, Update::Step { index: 0, .. }));
    server.join().unwrap();
    cx.update_window(win, |_, w, cx| {
        w.render_frame(cx);
        let row = w.find(("stop-running-job", worker as usize));
        assert!(
            row.visible()
                && w.find("tasks-scroll")
                    .bounds()
                    .contains(&row.bounds().center())
        );
        assert!(
            row.label()
                .is_some_and(|s| s.contains(&format!("定时交付 #{worker} · 清单 #{a}")))
        );
        app.update(cx, |s, cx| {
            let row = s
                .studio
                .schedules
                .rows
                .iter()
                .find(|r| r.plan == a)
                .unwrap()
                .clone();
            s.unschedule(&row, cx);
            s.work_event(step, w, cx);
        })
    })
    .unwrap();
    let finished = next_event(&rx);
    assert!(matches!(finished, Update::Finished { .. }));
    cx.update_window(win, |_, w, cx| {
        app.update(cx, |s, cx| {
            s.work_event(finished, w, cx);
            s.schedule_tick(due + 301, cx);
            s.schedule_tick(due, cx);
            let db = s.local.as_ref().unwrap();
            let receipt = db.schedule_receipt(worker).unwrap().unwrap();
            assert_eq!(receipt.job.state, "stopped");
            assert!(receipt.drafts.is_empty());
            let note = &s.studio.schedules.reviews[&a].note;
            assert!(
                note.contains("已停止") && !note.contains("已暂停"),
                "{note}"
            );
            assert!(!s.studio.runtime.busy(Service::Goals));
            assert!(s.studio.schedules.armed.is_empty());
            let rows = db.schedules().unwrap();
            assert_eq!(rows.len(), 1);
            assert_eq!(rows[0].plan, b);
        })
    })
    .unwrap();
    listener.set_nonblocking(true).unwrap();
    assert_eq!(
        listener.accept().unwrap_err().kind(),
        std::io::ErrorKind::WouldBlock
    );
}
