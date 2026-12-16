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
            let call = |id: &str| json!({"id":id,"type":"function","function":{"name":TOOL,"arguments":"{\"action\":\"open\"}"}});
            let mut message = json!({"role":"assistant","content":"已完成，已打开演示应用"});
            let mut finish = "stop";
            if scenario != "fabricated" {
                message["tool_calls"] = json!([call("first"), call("second")]);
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
                    let Event::ToolReceipt(_, ref name, outcome) = result else {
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
