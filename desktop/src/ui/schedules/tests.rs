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
    w.render_frame(cx);
    if !w.find("schedule-later").visible() {
        let delta = px(220.) - w.find("schedule-later").bounds().top();
        w.scroll("plan-manual", ScrollDelta::Pixels(point(px(0.), delta)), cx);
        w.render_frame(cx);
    }
    w.click("schedule-later", cx);
    w.render_frame(cx);
    w.click("schedule-draft", cx);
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
                assert!(s.local.as_ref().unwrap().schedules().unwrap().is_empty());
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
    for mode in ["cancel", "stale", "remove", "late", "revoke"] {
        cx.update_window(win, |_, w, cx| {
            prompt(w, cx);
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
            let scheduled = !matches!(mode, "cancel" | "stale");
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
