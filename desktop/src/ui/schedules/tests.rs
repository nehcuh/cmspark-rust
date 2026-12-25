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
            app.update(cx, |s, cx| {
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
            assert!(s.studio.schedules.note.contains("已保存到清单"));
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
                w.render_frame(cx);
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
                    .is_empty()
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

fn reveal(w: &mut Window, cx: &mut App, id: &'static str) {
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
        "{id} {:?} in {page:?}",
        target.bounds()
    );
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
            assert!(s.studio.schedules.note.contains("试跑"));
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
        assert!(s.studio.schedules.trial.is_none());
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
    run_linked_schedule(cx, true)
}

#[gpui_kit::test]
fn linked_once_needs_adoption_and_keeps_the_cited_receipt_on_completion(cx: &mut TestAppContext) {
    run_linked_schedule(cx, false)
}

fn run_linked_schedule(cx: &mut TestAppContext, weekly: bool) {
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
    assert!(app.read_with(cx, |s, _| s.studio.schedules.note.contains("试跑")));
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
            s.studio
                .schedules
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
    let trial = app.read_with(cx, |s, _| s.studio.schedules.trial.as_ref().unwrap().run);
    cx.update_window(win, |_, w, cx| {
        app.update(cx, |s, cx| {
            s.confirm_schedule(None, false, w, cx);
            assert!(s.studio.schedules.confirming.is_none());
            assert!(s.studio.schedules.note.contains("采用"));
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
    let next_server = serve(true);
    let due = app.update(cx, |s, cx| {
        assert!(s.studio.schedules.trial.is_none() && s.studio.schedules.accepted.is_none());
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
        let run = state.receipt.as_ref().unwrap().job.id;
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
    listener.set_nonblocking(true).unwrap();
    assert_eq!(
        listener.accept().unwrap_err().kind(),
        std::io::ErrorKind::WouldBlock
    );
}

fn armed_pair(
    s: &mut Workspace,
    w: &mut Window,
    cx: &mut Context<Workspace>,
    due: i64,
) -> (u64, u64) {
    use super::{Appointment, Cadence, Consent, Dispatch, Start};
    let mut prepare = |title: &str| {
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
        let row = db
            .book(
                id,
                0,
                &batch,
                Appointment {
                    now: due - 1,
                    due,
                    cadence: Cadence::Daily,
                    trial: Some(trial),
                    prior: None,
                },
            )
            .unwrap();
        s.studio.schedules.armed.insert(
            id,
            (
                row,
                Consent {
                    batch,
                    model,
                    scope: None,
                },
            ),
        );
        id
    };
    let ids = (prepare("项目甲"), prepare("项目乙"));
    s.reload_jobs(cx);
    ids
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
                (a, b, flight.run)
            })
        })
        .unwrap();
    let step = next_event(&rx);
    assert!(matches!(step, Update::Step { index: 0, .. }));
    server.join().unwrap();
    cx.update_window(win, |_, w, cx| {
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
