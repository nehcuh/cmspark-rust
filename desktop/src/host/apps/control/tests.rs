//! The real native chat path and an isolated loopback model. The target is a
//! synthetic bundle which the platform backend cannot launch.
use super::*;
use crate::{inference::tests::serve_on, tests::fixture};
use gpui_kit::{AppContext, TestAppContext};
use std::{io::Write, net::TcpListener};

#[test]
fn one_target_cannot_be_redirected_or_used_for_keyboard_or_coordinates() {
    let state = Controls::default();
    for invalid in [
        json!({"action":"open","path":"/Applications/other.app"}),
        json!({"action":"open","arguments":["--flag"]}),
        json!({"action":"open","app":"other"}),
        json!({"action":"inspect","pid":29}),
        json!({"action":"inspect","screen":true}),
        json!({"action":"press","control":"madeup"}),
        json!({"action":"press","control":1}),
        json!({"action":"press","x":0,"y":0}),
        json!({"action":"key","key":"Return"}),
        json!({"action":"exec"}),
        json!({"action":"open","approval":true}),
        json!(null),
    ] {
        assert!(Action::parse(&invalid, &state).is_err(), "{invalid}");
    }
    for action in ["open", "inspect"] {
        assert!(Action::parse(&json!({"action":action}), &state).is_ok());
    }
    assert!(!control::accessibility_enabled());
}

fn read(events: &async_channel::Receiver<Event>) -> Event {
    let start = Instant::now();
    loop {
        if let Ok(event) = events.try_recv() {
            if matches!(event, Event::Diagnostic(..)) {
                continue;
            }
            return event;
        }
        assert!(
            start.elapsed() < Duration::from_secs(4),
            "missing model event"
        );
        std::thread::sleep(Duration::from_millis(1));
    }
}
#[gpui_kit::test]
fn no_tool_no_receipt_and_denied_or_stale_approval_never_allow_a_second_call(
    cx: &mut TestAppContext,
) {
    for scenario in [
        "fabricated",
        "deny",
        "cancel-sheet",
        "different-model",
        "stop",
    ] {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let (base, server) = serve_on(listener.try_clone().unwrap(), move |socket, _, bytes| {
            let msg: Value = serde_json::from_slice(&bytes).unwrap();
            assert_eq!(msg["tools"], json!([tool()]));
            assert!(
                msg["messages"][0]["content"]
                    .as_str()
                    .unwrap()
                    .contains("演示应用")
            );
            assert!(!msg.to_string().contains("/fixture/"));
            let call = |id: &str, action: &str| json!({"id":id,"type":"function","function":{"name":TOOL,"arguments":json!({"action":action}).to_string()}});
            let mut message = json!({"role":"assistant","content":"已完成，已打开演示应用"});
            let mut finish = "stop";
            if scenario != "fabricated" {
                message["tool_calls"] = json!([call("first", "open"), call("second", "inspect")]);
                finish = "tool_calls";
            }
            let body = json!({"choices":[{"finish_reason":finish,"message":message}]}).to_string();
            write!(socket,"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",body.len()).unwrap();
        });
        let (window, app) = fixture(cx, false);
        let (send, events) = async_channel::bounded(16);
        cx.update_window(window, |_, w, cx| {
            app.update(cx, |s, cx| {
                s.page(Page::Settings, w, cx);
                s.base.update(cx, |v, cx| v.set_value(base, w, cx));
                s.address_changed(w, cx);
                s.model.update(cx, |v, cx| v.set_value("fixture", w, cx));
                s.settings(true, w, cx);
                let receiver = s.current_receiver().unwrap();
                s.local
                    .as_ref()
                    .unwrap()
                    .grant_receiver_category(
                        &receiver,
                        crate::store::taints::DataCategory::LocalFilesDisclosure,
                    )
                    .unwrap();
                s.page(Page::Chat, w, cx);
                let app = control::fixture();
                let ep = s.active_endpoint().unwrap();
                assert!(
                    s.app_plan(&Endpoint::local("http://127.0.0.1:24", "").unwrap(), &app)
                        .is_err()
                );
                let plan = s.app_plan(&ep, &app).unwrap();
                let request = s.local.as_mut().unwrap().begin_app("打开演示应用").unwrap();
                let old = std::mem::replace(&mut s.tx, send);
                s.start_app(request, ep, plan);
                s.tx = old;
                assert!(s.app_active() && !s.web_open() && s.host.server.is_none());
                if scenario != "fabricated" {
                    let first = read(&events);
                    assert!(matches!(first, Event::App(_)));
                    s.receive(first, w, cx);
                    assert!(s.studio.mac.app_review.is_some());
                }
            })
        })
        .unwrap();
        if scenario != "fabricated" {
            cx.run_until_parked();
            assert!(cx.has_pending_prompt());
            cx.update_window(window, |_, _, cx| {
                app.update(cx, |s, cx| match scenario {
                    "cancel-sheet" => s.studio.cancel_approvals(),
                    "different-model" => s.chosen = "another".into(),
                    "stop" => s.stop_selected(cx),
                    _ => {}
                })
            })
            .unwrap();
            cx.simulate_prompt_answer(if scenario == "deny" {
                "停止"
            } else {
                "仅允许这一步"
            });
            cx.executor().advance_clock(Duration::from_millis(100));
            cx.run_until_parked();
        }
        cx.update_window(window, |_, w, cx| {
            app.update(cx, |s, cx| {
                let mut result = read(&events);
                if scenario != "fabricated" && !matches!(result, Event::Done(..)) {
                    let Event::ToolReceipt(_, ref name, outcome, _) = result else {
                        panic!("unexpected execution")
                    };
                    assert_eq!(name, TOOL);
                    if scenario == "deny" {
                        assert!(outcome == Outcome::Denied)
                    } else {
                        assert!(outcome != Outcome::Ok)
                    }
                    s.receive(result, w, cx);
                    result = read(&events);
                }
                let Event::Done(_, Err(ref e)) = result else {
                    panic!("must fail without action")
                };
                if scenario == "deny" {
                    assert!(e.contains("未批准"))
                }
                if scenario == "fabricated" {
                    assert!(e.contains("模型未请求工具"), "{e}")
                }
                s.receive(result, w, cx);
                assert!(!s.sending() && !s.app_active() && s.studio.mac.app_review.is_none());
                let last = s.local.as_ref().unwrap().lines.last().unwrap();
                assert!(last.desktop_app && last.body.is_empty() && !last.state.is_empty());
            })
        })
        .unwrap();
        server.join().unwrap();
        assert!(events.is_empty());
        listener.set_nonblocking(true).unwrap();
        assert!(
            listener.accept().is_err(),
            "no follow-up request after refusal"
        );
    }
}

#[test]
fn opening_or_reading_cannot_stand_in_for_a_requested_press() {
    let mut receipts = AppReceipts::default();
    let request = "请打开计算器，然后点击清除";
    assert!(receipts.verify(request).is_err());
    receipts.observe(&json!({"action":"open"}));
    assert!(receipts.verify("打开计算器").is_ok());
    receipts.observe(&json!({"action":"inspect"}));
    assert!(
        receipts
            .verify(request)
            .unwrap_err()
            .contains("没有点按回执")
    );
    receipts.observe(&json!({"action":"press"}));
    assert!(receipts.verify(request).is_ok());
    assert!(receipts.verify("点击计算，再按一下清除").is_err());
    receipts.observe(&json!({"action":"press"}));
    assert!(receipts.verify("点击计算，再按一下清除").is_ok());
    for request in [
        "打开应用查看有哪些可点击按钮，不要点击",
        "只查看按钮",
        "inspect without clicking",
    ] {
        assert_eq!(AppReceipts::minimum_presses(request), None);
        let mut inspect = AppReceipts::default();
        inspect.observe(&json!({"action":"inspect"}));
        assert!(inspect.verify(request).is_ok());
    }
}

#[test]
fn literal_never_accepts_injected_controls_or_secrets() {
    for value in [
        "",
        "  ",
        "foo\nsubmit",
        "x\u{2066}y",
        " leading",
        "sk-123456789012345678901234567890abcdef",
    ] {
        assert!(literal(&json!({"text":value}), "text").is_err());
    }
    assert!(literal(&json!({"text":"字".repeat(91)}), "text").is_err());
    assert_eq!(
        literal(&json!({"text":"Hello 会议"}), "text").unwrap(),
        "Hello 会议"
    );
}

#[test]
fn preview_open_produces_a_plan_and_background_never_launches() {
    for mode in [Mode::Guide, Mode::Preview, Mode::Background] {
        let (tx, rx) = async_channel::bounded(4);
        let (settlement_tx, _settlement_rx) = async_channel::unbounded();
        let primary_sent = std::cell::Cell::new(0u64);
        let used_fallback = std::cell::Cell::new(false);
        let session = Arc::new(Session {
            origin: Origin::Main,
            app: Box::new(control::fixture()),
            endpoint: Endpoint::local("http://127.0.0.1:1", "").unwrap(),
            model: "mock".to_owned(),
            ticket: 19,
            mode,
            cancel: Arc::default(),
        });
        let mut controls = Controls::new(mode == Mode::Background);
        let action = json!({"action":"open"});
        let mut approval_wait = Duration::ZERO;
        let mut dispatched = false;
        let channels = DispatchChannels {
            tx: &tx,
            settlement_tx: &settlement_tx,
            primary_sent: &primary_sent,
            used_fallback: &used_fallback,
        };
        let mut exec = ExecutionContext {
            controls: &mut controls,
            request: "打开",
            remaining_active: Duration::from_secs(30),
            approval_wait_out: &mut approval_wait,
            dispatched_out: &mut dispatched,
        };
        let outcome = session.execute(&channels, &action, &mut exec);
        if mode == Mode::Preview {
            assert_eq!(outcome.unwrap()["executed"], false);
            assert_eq!(primary_sent.get(), 1);
            let Event::Chunk(19, s) = rx.try_recv().unwrap() else {
                panic!("unexpected approval or write")
            };
            assert!(s.contains("预演") && s.contains("未执行"));
        } else {
            assert!(outcome.is_err());
            assert_eq!(primary_sent.get(), 0);
        }
        assert!(!dispatched);
        assert!(rx.is_empty());
        session.cancel.store(true, Ordering::Release);
        let mut exec_cancelled = ExecutionContext {
            controls: &mut controls,
            request: "打开",
            remaining_active: Duration::from_secs(30),
            approval_wait_out: &mut approval_wait,
            dispatched_out: &mut dispatched,
        };
        assert!(
            session
                .execute(&channels, &action, &mut exec_cancelled)
                .is_err()
        );
        assert!(rx.is_empty());
    }
}

#[gpui_kit::test]
fn guidance_never_offers_tools_or_sends_the_selected_path(cx: &mut TestAppContext) {
    let (base, server) = crate::inference::tests::serve(|socket, _, body| {
        let req: Value = serde_json::from_slice(&body).unwrap();
        assert!(req.get("tools").is_none() && !req.to_string().contains("/fixture/"));
        assert!(
            req["messages"][0]["content"]
                .as_str()
                .unwrap()
                .contains("操作指引")
        );
        write!(socket,"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n\r\ndata: {{\"choices\":[{{\"delta\":{{\"content\":\"请点按搜索\"}}}}]}}\n\ndata: [DONE]\n\n").unwrap()
    });
    let (win, ws) = fixture(cx, false);
    let (tx, events) = async_channel::bounded(8);
    cx.update_window(win, |_, w, cx| {
        ws.update(cx, |s, cx| {
            s.page(Page::Settings, w, cx);
            s.base.update(cx, |v, cx| v.set_value(base, w, cx));
            s.address_changed(w, cx);
            s.model.update(cx, |v, cx| v.set_value("fixture", w, cx));
            s.settings(true, w, cx);
            let receiver = s.current_receiver().unwrap();
            s.local
                .as_ref()
                .unwrap()
                .grant_receiver_category(
                    &receiver,
                    crate::store::taints::DataCategory::LocalFilesDisclosure,
                )
                .unwrap();
            s.page(Page::Chat, w, cx);
            let db = s.local.as_mut().unwrap();
            let req = db.begin_app("如何搜索").unwrap();
            let ep = s.active_endpoint().unwrap();
            let old = std::mem::replace(&mut s.tx, tx);
            s.start_app(
                req,
                ep,
                AppTurn {
                    app: Box::new(control::fixture()),
                    mode: Mode::Guide,
                    origin: Origin::Main,
                },
            );
            s.tx = old;
            let mut text = String::new();
            loop {
                let event = read(&events);
                match &event {
                    Event::Chunk(_, s) => text.push_str(s),
                    Event::Done(_, Ok(_)) => {
                        s.receive(event, w, cx);
                        break;
                    }
                    _ => panic!("guidance should not request tools"),
                };
                s.receive(event, w, cx)
            }
            assert!(text.contains("请点按搜索") && text.contains("未读取或操作应用"));
            assert!(!s.sending() && s.live_app().is_none());
        })
    })
    .unwrap();
    server.join().unwrap();
}

#[test]
fn accepted_button_allows_readback_then_pauses_before_a_second_side_effect() {
    for observed in ["press_accepted", "controls_changed"] {
        let mut trail = AppReceipts::default();
        let click = json!({"action":"press","control":"control-A"});
        trail
            .invoke(Mode::Background, &click, || {
                Ok(json!({"observed":observed,"needs_user_check":true}))
            })
            .unwrap();
        let peek = json!({"action":"inspect"});
        assert!(
            trail
                .invoke(Mode::Background, &peek, || Ok(json!({"controls":[]})))
                .is_ok()
        );
        assert!(
            trail
                .invoke(Mode::Background, &click, || panic!("cannot replay a write"))
                .is_err()
        );
        assert!(trail.stopped_before_write);
        let msg = trail
            .summary(
                Mode::Background,
                "点击复制，再点击刷新",
                "已成功复制并刷新".into(),
            )
            .unwrap();
        assert!(msg.contains("未核实") && !msg.contains("成功复制"));
    }
}

#[test]
fn preview_caches_one_approved_inspection_and_counts_only_distinct_plans() {
    let mut trail = AppReceipts::default();
    let read = json!({"action":"inspect"});
    let frame = json!({"controls":[{"control":"demo"}]});
    trail
        .invoke(Mode::Preview, &read, || Ok(frame.clone()))
        .unwrap();
    assert!(
        trail
            .summary(Mode::Preview, "点击按钮", "已预演".into())
            .is_err()
    );
    let action = json!({"action":"press","control":"demo"});
    trail
        .invoke(Mode::Preview, &action, || {
            Ok(json!({"preview_only":true,"executed":false}))
        })
        .unwrap();
    assert_eq!(
        trail
            .invoke(Mode::Preview, &read, || panic!("extra inspection"))
            .unwrap(),
        frame
    );
    assert_eq!(
        trail
            .invoke(Mode::Preview, &action, || panic!("duplicate preview"))
            .unwrap()["already_planned"],
        true
    );
    assert!(
        trail
            .summary(Mode::Preview, "点击一次，再点击另一项", "已完成".into())
            .unwrap()
            .contains("部分")
    );
    assert_eq!(trail.planned.len(), 1);
    assert_eq!(trail.presses, 0);
}

#[gpui_kit::test]
fn preview_closed_app_retains_plan_and_never_prompts_to_open(cx: &mut TestAppContext) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}/v1", listener.local_addr().unwrap());
    let server = std::thread::spawn(move || {
        // Round 1 proposes an invalid batch containing a guessed control id;
        // whole-batch deterministic preflight must reject all 3 calls with 0 actions.
        let (_, r1) = serve_on(listener.try_clone().unwrap(), |socket, _, _| {
            let steps = [
                json!({"action":"open"}),
                json!({"action":"inspect"}),
                json!({"action":"press","control":"guessed"}),
            ];
            let calls = steps
                .iter()
                .enumerate()
                .map(|(i, step)| {
                    json!({"id":format!("step{i}"),"type":"function","function":{"name":TOOL,"arguments":step.to_string()}})
                })
                .collect::<Vec<_>>();
            let payload = json!({"choices":[{"finish_reason":"tool_calls","message":{"role":"assistant","content":"虚假完成","tool_calls":calls}}]}).to_string();
            write!(
                socket,
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                payload.len(),
                payload
            )
            .unwrap();
        });
        r1.join().unwrap();
        // Round 2 retries with valid preview steps (no guessed control id).
        let (_, r2) = serve_on(listener.try_clone().unwrap(), |socket, _, _| {
            let steps = [json!({"action":"open"}), json!({"action":"inspect"})];
            let calls = steps
                .iter()
                .enumerate()
                .map(|(i, step)| {
                    json!({"id":format!("retry{i}"),"type":"function","function":{"name":TOOL,"arguments":step.to_string()}})
                })
                .collect::<Vec<_>>();
            let payload = json!({"choices":[{"finish_reason":"tool_calls","message":{"role":"assistant","content":"虚假完成","tool_calls":calls}}]}).to_string();
            write!(
                socket,
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                payload.len(),
                payload
            )
            .unwrap();
        });
        r2.join().unwrap();
        // Round 3 returns a clean tool-free summary after Round 2 preview receipts.
        let (_, r3) = serve_on(listener, |socket, _, _| {
            let payload = json!({"choices":[{"finish_reason":"stop","message":{"role":"assistant","content":"已保留预览计划，等待用户手动打开应用。"}}]}).to_string();
            write!(
                socket,
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                payload.len(),
                payload
            )
            .unwrap();
        });
        r3.join().unwrap();
    });
    let (win, ws) = fixture(cx, false);
    let (tx, events) = async_channel::bounded(8);
    cx.update_window(win, |_, w, cx| {
        ws.update(cx, |s, cx| {
            s.page(Page::Settings, w, cx);
            s.base.update(cx, |v, cx| v.set_value(base, w, cx));
            s.address_changed(w, cx);
            s.model.update(cx, |v, cx| v.set_value("fixture", w, cx));
            s.settings(true, w, cx);
            let receiver = s.current_receiver().unwrap();
            s.local
                .as_ref()
                .unwrap()
                .grant_receiver_category(
                    &receiver,
                    crate::store::taints::DataCategory::LocalFilesDisclosure,
                )
                .unwrap();
            s.page(Page::Chat, w, cx);
            let req = s
                .local
                .as_mut()
                .unwrap()
                .begin_app("打开，查看并点击")
                .unwrap();
            let ep = s.active_endpoint().unwrap();
            let old = std::mem::replace(&mut s.tx, tx);
            s.start_app(
                req,
                ep,
                AppTurn {
                    app: Box::new(control::fixture()),
                    mode: Mode::Preview,
                    origin: Origin::Main,
                },
            );
            s.tx = old;
            let mut text = String::new();
            loop {
                let event = read(&events);
                match &event {
                    Event::Chunk(_, chunk) => text.push_str(chunk),
                    Event::App(p) => assert!(matches!(*p.action, Action::Inspect)),
                    Event::ToolReceipt(..) => {}
                    Event::Done(_, Ok(_)) => {
                        s.receive(event, w, cx);
                        break;
                    }
                    _ => panic!("preview must hand off to user"),
                }
                s.receive(event, w, cx);
            }
            assert!(
                text.contains("预演") && text.contains("应用未运行") && !text.contains("虚假完成")
            );
            assert!(s.studio.mac.app_review.is_none() && !s.sending());
        })
    })
    .unwrap();
    assert!(!cx.has_pending_prompt());
    server.join().unwrap();
}

#[gpui_kit::test]
fn deselection_does_not_make_emergency_stop_target_another_thread(cx: &mut TestAppContext) {
    let (win, ws) = fixture(cx, false);
    cx.update_window(win, |_, _, cx| {
        ws.update(cx, |s, cx| {
            let db = s.local.as_mut().unwrap();
            let first = db.begin_app("查看").unwrap();
            s.studio.mac.active_app = Some(Active {
                ticket: first.ticket,
                name: "demo".into(),
                mode: Mode::Background,
                cancel: first.cancel.clone(),
            });
            db.select(0).unwrap();
            let next = db.begin("其他任务", false).unwrap();
            assert_eq!(s.live_app().unwrap().ticket, first.ticket);
            s.stop_app(first.ticket, cx);
            assert!(first.cancel.load(Ordering::Acquire));
            assert!(!next.cancel.load(Ordering::Acquire));
            let db = s.local.as_ref().unwrap();
            assert_eq!(db.ticket_for(db.selected), Some(next.ticket));
            assert!(s.live_app().is_none());
        })
    })
    .unwrap();
}

#[test]
fn null_optionals_cannot_escape_snapshot_cache_or_block_read_only_handoff() {
    let literal = json!({"action":"inspect"});
    let nullable = json!({"action":"inspect","control":null,"text":null,"expect":null});
    let frame = json!({"controls":[{"control":"id"}]});
    let controls = Controls::default();
    for (first, next) in [(&literal, &nullable), (&nullable, &literal)] {
        assert!(matches!(
            Action::parse(first, &controls),
            Ok(Action::Inspect)
        ));
        let mut cache = AppReceipts::default();
        cache
            .invoke(Mode::Preview, first, || Ok(frame.clone()))
            .unwrap();
        assert_eq!(
            cache
                .invoke(Mode::Preview, next, || panic!("second inspection"))
                .unwrap(),
            frame
        );
    }
    let mut pending = AppReceipts {
        pending_check: true,
        ..Default::default()
    };
    assert_eq!(
        pending
            .invoke(Mode::Assisted, &nullable, || Ok(frame.clone()))
            .unwrap(),
        frame
    );
    assert!(!pending.stopped_before_write);
    assert_eq!(
        canonical(&json!({"action":"press","control":"button","expect":null,"text":null})).unwrap(),
        json!({"action":"press","control":"button"})
    );
    for invalid in [
        json!({"action":"inspect","control":"foo"}),
        json!({"action":"inspect","screen":null}),
        json!({"action":"inspect","text":false}),
        json!({"action":"press","control":null}),
        json!({"action":"fill","control":"id","text":null}),
        json!({"action":"open","arguments":null}),
        json!({"action":"inspect","path":"/tmp"}),
    ] {
        assert!(Action::parse(&invalid, &controls).is_err());
        let mut cache = AppReceipts {
            preview_scan: Some(frame.clone()),
            ..Default::default()
        };
        assert!(
            cache
                .invoke(Mode::Preview, &invalid, || panic!("invalid tool"))
                .is_err()
        );
        assert!(
            pending
                .invoke(Mode::Assisted, &invalid, || panic!("invalid handoff"))
                .is_err()
        );
    }
}

#[test]
fn r13_p1_10_and_p2_04_app_batch_state_simulation_and_nullable_schema() {
    // R13-P1-10: Assisted-mode batch preflight simulates Controls binding/snapshot transitions.
    let controls = Controls::default();
    let dup_open = preflight_app_batch(
        &[
            (TOOL.into(), json!({"action": "open"})),
            (TOOL.into(), json!({"action": "open"})),
        ],
        &controls,
        Mode::Assisted,
        "打开演示应用",
        false,
    )
    .unwrap_err();
    assert!(dup_open[0].is_none() && dup_open[1].is_some());

    let inspect_then_open = preflight_app_batch(
        &[
            (TOOL.into(), json!({"action": "inspect"})),
            (TOOL.into(), json!({"action": "open"})),
        ],
        &controls,
        Mode::Assisted,
        "打开并查看演示应用",
        false,
    )
    .unwrap_err();
    assert!(inspect_then_open[0].is_none() && inspect_then_open[1].is_some());

    // Positive controls: [open, inspect] in Assisted and [open, open] in Preview pass preflight.
    assert!(
        preflight_app_batch(
            &[
                (TOOL.into(), json!({"action": "open"})),
                (TOOL.into(), json!({"action": "inspect"})),
            ],
            &controls,
            Mode::Assisted,
            "打开并查看演示应用",
            false,
        )
        .is_ok()
    );
    assert!(
        preflight_app_batch(
            &[
                (TOOL.into(), json!({"action": "open"})),
                (TOOL.into(), json!({"action": "open"})),
            ],
            &controls,
            Mode::Preview,
            "预演打开演示应用",
            false,
        )
        .is_ok()
    );
    // R14-P1-06: In Preview mode without a cached scan, `Action::Inspect` executes
    // and binds `controls.process`, so `[inspect, open]` MUST fail preflight at index 1.
    let preview_inspect_then_open = preflight_app_batch(
        &[
            (TOOL.into(), json!({"action": "inspect"})),
            (TOOL.into(), json!({"action": "open"})),
        ],
        &controls,
        Mode::Preview,
        "预演查看并打开演示应用",
        false,
    )
    .unwrap_err();
    assert!(preview_inspect_then_open[0].is_none() && preview_inspect_then_open[1].is_some());
    // R15-P2-03: With `preview_scan_cached = true`, repeated `[inspect, inspect]` in Preview
    // reuses the cached scan without re-invalidating snapshot state (while `[inspect, open]`
    // still fails because the target is bound).
    assert!(
        preflight_app_batch(
            &[
                (TOOL.into(), json!({"action": "inspect"})),
                (TOOL.into(), json!({"action": "inspect"})),
            ],
            &controls,
            Mode::Preview,
            "预演查看演示应用",
            true,
        )
        .is_ok()
    );
    let cached_preview_open = preflight_app_batch(
        &[
            (TOOL.into(), json!({"action": "inspect"})),
            (TOOL.into(), json!({"action": "open"})),
        ],
        &controls,
        Mode::Preview,
        "预演查看并打开演示应用",
        true,
    )
    .unwrap_err();
    assert!(cached_preview_open[0].is_none() && cached_preview_open[1].is_some());

    // R16-P2-04: Discriminating `Action::Control` regression for cached vs uncached Preview
    // inspection: seed a bound button snapshot (`"btn-1"`) and verify that
    // `[inspect, press(control="btn-1")]` PASSES when `preview_scan_cached = true`
    // and FAILS at index 1 when `preview_scan_cached = false`!
    let seeded = Controls::with_test_button("btn-1", "确认");
    assert!(
        preflight_app_batch(
            &[
                (TOOL.into(), json!({"action": "inspect"})),
                (TOOL.into(), json!({"action": "press", "control": "btn-1"})),
            ],
            &seeded,
            Mode::Preview,
            "预演查看并点击确认",
            true,
        )
        .is_ok(),
        "R16-P2-04: cached Preview inspect MUST preserve bound control snapshot for Action::Control"
    );
    let uncached_preview_control = preflight_app_batch(
        &[
            (TOOL.into(), json!({"action": "inspect"})),
            (TOOL.into(), json!({"action": "press", "control": "btn-1"})),
        ],
        &seeded,
        Mode::Preview,
        "预演查看并点击确认",
        false,
    )
    .unwrap_err();
    assert!(
        uncached_preview_control[0].is_none() && uncached_preview_control[1].is_some(),
        "R16-P2-04: uncached Preview inspect MUST invalidate bound control snapshot for Action::Control"
    );

    // R13-P2-04: Model-response schema validation accepts explicit null optional fields on `tool()`.
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}/v1", listener.local_addr().unwrap());
    let srv = std::thread::spawn(move || {
        let (_, r1) = serve_on(listener.try_clone().unwrap(), |socket, _, _| {
            let payload = json!({
                "choices": [{
                    "finish_reason": "tool_calls",
                    "message": {
                        "role": "assistant",
                        "content": "",
                        "tool_calls": [{
                            "id": "tc-null-ok",
                            "type": "function",
                            "function": {
                                "name": TOOL,
                                "arguments": "{\"action\":\"inspect\",\"control\":null,\"text\":null,\"expect\":null}"
                            }
                        }]
                    }
                }]
            })
            .to_string();
            write!(
                socket,
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                payload.len(),
                payload
            )
            .unwrap();
        });
        r1.join().unwrap();
        let (_, r2) = serve_on(listener, |socket, _, _| {
            let payload = json!({
                "choices": [{
                    "finish_reason": "stop",
                    "message": {"role": "assistant", "content": "已完成控件检查"}
                }]
            })
            .to_string();
            write!(
                socket,
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                payload.len(),
                payload
            )
            .unwrap();
        });
        r2.join().unwrap();
    });
    let ep = Endpoint::local(&base, "").unwrap();
    let cb_count = std::sync::atomic::AtomicUsize::new(0);
    let mut emitted = String::new();
    ep.with_tools_bounded(
        "m",
        vec![json!({"role": "user", "content": "检查控件"})],
        Arc::new(AtomicBool::new(false)),
        vec![tool()],
        crate::inference::ToolBudget::browse(),
        |_, _| Ok(()),
        |batch, _| preflight_app_batch(batch, &controls, Mode::Assisted, "检查控件", false),
        |name, args, _| {
            assert_eq!(name, TOOL);
            assert!(matches!(
                Action::parse(&args, &controls),
                Ok(Action::Inspect)
            ));
            cb_count.fetch_add(1, Ordering::SeqCst);
            crate::inference::DispatchOutcome::Completed {
                value: json!({"success": true, "controls": []}),
                approval_wait: Duration::ZERO,
            }
        },
        |chunk| emitted.push_str(&chunk),
        |_| {},
    )
    .unwrap();
    srv.join().unwrap();
    assert_eq!(cb_count.load(Ordering::SeqCst), 1);
    assert_eq!(emitted, "已完成控件检查");
}
