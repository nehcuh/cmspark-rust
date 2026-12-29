//! Exercise the desktop composer with an in-memory store and a loopback model.
//! Public searches and articles are served only by in-memory test fixtures.
use crate::{Page, inference::tests::serve, tests::fixture};
use gpui_kit::{AppContext, TestAppContext, test::TestWindowExt};
use serde_json::{Value, json};
use std::{
    io::Write,
    time::{Duration, Instant},
};

const QUESTION: &str = "帮我查看下今天大盘运行情况";
const CLARIFY: &str = "你想了解哪个市场的指数？";

#[gpui_kit::test]
fn declining_public_lookup_leaves_it_off_and_preserves_the_draft(cx: &mut TestAppContext) {
    let (win, app) = fixture(cx, false);
    cx.update_window(win, |_, w, cx| {
        w.render_frame(cx);
        w.click("composer", cx);
        w.input(QUESTION, cx);
        w.click("research-toggle", cx);
    })
    .unwrap();
    cx.run_until_parked();
    assert!(cx.has_pending_prompt());
    cx.simulate_prompt_answer("取消");
    cx.run_until_parked();
    cx.update(|cx| {
        let s = app.read(cx);
        assert!(!s.host.research_enabled && !s.busy());
        assert_eq!(s.input.read(cx).value().as_str(), QUESTION);
        assert_eq!(s.count(), 0);
    });
}

#[gpui_kit::test]
fn ordinary_question_reaches_model_without_a_source_picker(cx: &mut TestAppContext) {
    exercise(cx, false, false);
}

#[gpui_kit::test]
fn text_only_keeps_streaming_without_tools_with_research_enabled(cx: &mut TestAppContext) {
    exercise(cx, true, false);
}

#[gpui_kit::test]
fn retry_public_lookup_sends_original_without_draft_or_partial_answer(cx: &mut TestAppContext) {
    exercise(cx, false, true);
}

#[gpui_kit::test]
fn retry_as_text_keeps_the_failed_public_lookup_and_omits_all_tools(cx: &mut TestAppContext) {
    exercise(cx, true, true);
}

#[gpui_kit::test]
fn main_lookup_keeps_the_read_source_after_repeated_search_and_accepts_a_followup(
    cx: &mut TestAppContext,
) {
    repeated_search(cx, false);
}

#[gpui_kit::test]
fn switching_off_main_lookup_while_concluding_discards_the_late_answer(cx: &mut TestAppContext) {
    repeated_search(cx, true);
}

fn repeated_search(cx: &mut TestAppContext, revoke: bool) {
    use super::{FetchedPage, ResearchConsent, ResearchSurface, SearchProvider};
    use crate::inference::tool_fixture::{call, response, serve};
    use std::sync::{Arc, Mutex, atomic::Ordering, mpsc};

    const ASK: &str = "查一下城市图书馆本周六几点开门";
    const ANSWER: &str = "本周六上午九点半开门 [1]。";
    const NEXT: &str = "下周有没有活动？";
    const CLARIFICATION: &str = "你想参加哪一类活动？";
    const SOURCE: &str = "https://example.org/library";
    let (ready, waiting) = mpsc::channel();
    let (release, resume) = mpsc::channel();
    let (base, server) = serve(if revoke { 5 } else { 6 }, move |round, req| {
        let messages = req["messages"].as_array().unwrap();
        if round == 5 {
            assert!(req.get("tools").is_none());
            assert!(messages.iter().any(|m| m["tool_call_id"] == "read"
                && m["content"].as_str().unwrap().contains("九点半")));
            assert_eq!(messages.iter().filter(|m| m["role"] == "tool").count(), 4);
            if revoke {
                ready.send(()).unwrap();
                resume.recv_timeout(Duration::from_secs(5)).unwrap();
            }
            return response(Some(ANSWER), vec![], 10, 0);
        }
        assert!(req["tools"].as_array().is_some_and(|t| !t.is_empty()));
        if round == 6 {
            assert_eq!(messages.last().unwrap()["content"], NEXT);
            assert!(messages.iter().all(|m| m["role"] != "tool"));
            return response(Some(CLARIFICATION), vec![], 10, 0);
        }
        let proposal = match round {
            1 | 3 | 4 => call(
                &format!("search-{round}"),
                "web_search",
                json!({"query":"城市图书馆 开门时间"}),
            ),
            2 => call("read", "web_read", json!({"id":1})),
            _ => unreachable!(),
        };
        response(Some("准备继续检索"), vec![proposal], 10, 0)
    });
    let (win, app) = fixture(cx, false);
    let fetched = Arc::new(Mutex::new(Vec::new()));
    let (tx, rx) = async_channel::bounded(64);
    let ui_tx = cx
        .update_window(win, |_, w, cx| {
            let old = app.update(cx, |s, cx| {
                s.page(Page::Settings, w, cx);
                s.base.update(cx, |v, cx| v.set_value(base, w, cx));
                s.address_changed(w, cx);
                s.model.update(cx, |v, cx| v.set_value("fixture", w, cx));
                s.settings(true, w, cx);
                let seen = fetched.clone();
                s.host.research_fetch_override = Some(Arc::new(move |page| {
                    seen.lock().unwrap().push(page.host().to_owned());
                    let html = if page.search_page() {
                        format!(r#"<div class="result"><a class="result__a" href="{SOURCE}">图书馆公告</a></div>"#)
                    } else {
                        "<main>城市图书馆本周六上午九点半开门，下午五点闭馆。临时开放安排自本周生效，其他日期的时间不变。</main>".into()
                    };
                    Ok(FetchedPage {
                        html,
                        final_page: page.clone(),
                        fetched_at: chrono::Local::now().fixed_offset(),
                    })
                }));
                let receiver = s.current_receiver().unwrap();
                assert!(s.save_research_consent(
                    ResearchConsent {
                        v2: true,
                        surfaces: [ResearchSurface::Main].into_iter().collect(),
                        search_providers: [SearchProvider::DuckDuckGo].into_iter().collect(),
                        receiver_fingerprint: Some(receiver.fingerprint()),
                        proxy_compat: false,
                    },
                    cx,
                ));
                std::mem::replace(&mut s.tx, tx)
            });
            w.render_frame(cx);
            w.click("composer", cx);
            w.input(ASK, cx);
            w.click("submit", cx);
            assert!(app.read(cx).busy());
            old
        })
        .unwrap();
    if revoke {
        waiting.recv_timeout(Duration::from_secs(5)).unwrap();
        cx.update_window(win, |_, w, cx| {
            w.render_frame(cx);
            w.click("research-toggle", cx);
            assert!(!app.read(cx).host.research_enabled);
        })
        .unwrap();
        release.send(()).unwrap();
    }
    // Revocation makes the UI idle before the worker exits. Deliver even the
    // late terminal event, then reload the stored transcript before asserting.
    let drain = |cx: &mut TestAppContext| {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            while let Ok(event) = rx.try_recv() {
                ui_tx.try_send(event).unwrap();
            }
            cx.run_until_parked();
            assert!(!cx.has_pending_prompt());
            if cx.update(|cx| {
                let s = app.read(cx);
                !s.busy() && s.host.research_workers_in_flight.load(Ordering::Acquire) == 0
            }) && rx.is_empty()
            {
                break;
            }
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(2));
        }
    };
    drain(cx);
    let first = app.update(cx, |s, _| {
        let db = s.local.as_mut().unwrap();
        db.select(db.selected).unwrap();
        assert_eq!(db.lines.len(), 2);
        assert_eq!(db.lines[0].body, ASK);
        let reply = &db.lines[1];
        assert!(reply.public_query);
        assert!(!reply.body.contains("准备继续检索"));
        if revoke {
            assert_eq!(reply.state, "已停止生成");
            assert!(reply.body.is_empty());
        } else {
            assert_eq!(reply.state, "");
            assert!(reply.body.starts_with(ANSWER), "{}", reply.body);
            assert!(reply.body.contains(&format!("已读取来源\n[1] {SOURCE}")));
        }
        reply.body.clone()
    });
    if !revoke {
        cx.update_window(win, |_, w, cx| {
            w.render_frame(cx);
            w.click("composer", cx);
            w.input(NEXT, cx);
            w.click("submit", cx);
            assert!(app.read(cx).busy());
        })
        .unwrap();
        drain(cx);
        app.update(cx, |s, _| {
            let db = s.local.as_mut().unwrap();
            db.select(db.selected).unwrap();
            assert_eq!(db.lines.len(), 4);
            assert_eq!(db.lines[1].body, first);
            assert_eq!(db.lines[2].body, NEXT);
            assert_eq!(db.lines[3].body, CLARIFICATION);
            assert!(db.lines[3].state.is_empty());
        });
    }
    server.join().unwrap();
    assert_eq!(
        *fetched.lock().unwrap(),
        ["html.duckduckgo.com", "example.org"]
    );
}

fn exercise(cx: &mut TestAppContext, text_only: bool, retry: bool) {
    const DRAFT: &str = "下一条草稿不联网，打开 https://example.com";
    const PARTIAL: &str = "上次未完成的答复";
    let (win, app) = fixture(cx, false);
    let before = chrono::Local::now().date_naive();
    let (base, server) = serve(move |socket, headers, body| {
        assert!(headers.starts_with("POST /v1/chat/completions "));
        let request: Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(request["model"], "fixture");
        assert_eq!(request["stream"], text_only);
        let messages = request["messages"].as_array().unwrap();
        assert!(!request.to_string().contains("下一条草稿"));
        assert!(!request.to_string().contains(PARTIAL));
        assert_eq!(
            messages.last().unwrap(),
            &json!({"role":"user","content":QUESTION})
        );
        assert!(messages.iter().any(|m| {
            m["role"] == "system"
                && m["content"].as_str().is_some_and(|text| {
                    [before, chrono::Local::now().date_naive()]
                        .iter()
                        .any(|date| text.contains(&format!("设备本地日期 {date}（星期")))
                })
        }));
        if text_only {
            assert!(request.get("tools").is_none());
            let delta = json!({"choices":[{"delta":{"content":CLARIFY},"finish_reason":"stop"}]});
            write!(socket, "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\ndata: {delta}\n\ndata: [DONE]\n\n").unwrap();
        } else {
            let mut names: Vec<_> = request["tools"]
                .as_array()
                .unwrap()
                .iter()
                .map(|t| t["function"]["name"].as_str().unwrap())
                .collect();
            names.sort_unstable();
            assert_eq!(names, ["web_read", "web_search"]);
            let body = json!({"choices":[{"index":0,"message":{
                "role":"assistant","content":CLARIFY
            },"finish_reason":"stop"}]})
            .to_string();
            write!(socket, "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).unwrap();
        }
    });

    // Forward real HTTP events to GPUI on the test scheduler's own thread.
    let (tx, rx) = async_channel::bounded(16);
    let ui_tx = cx
        .update_window(win, |_, w, cx| {
            let old = app.update(cx, |s, cx| {
                s.page(Page::Settings, w, cx);
                s.base.update(cx, |v, cx| v.set_value(base, w, cx));
                s.address_changed(w, cx);
                s.model.update(cx, |v, cx| v.set_value("fixture", w, cx));
                s.settings(true, w, cx);
                std::mem::replace(&mut s.tx, tx)
            });
            w.render_frame(cx);
            assert_eq!(w.find("research-toggle").checked(), Some(false));
            if retry {
                app.update(cx, |s, cx| {
                    let db = s.local.as_mut().unwrap();
                    let req = db.begin_public_research(QUESTION).unwrap();
                    db.delta(req.ticket, PARTIAL);
                    db.finish(req.ticket, Err("请求失败".into())).unwrap();
                    db.select(db.selected).unwrap();
                    s.sync_list(false, cx);
                    s.set_input(DRAFT.into(), w, cx);
                    s.mark_draft_taints(&crate::store::taints::TaintSet::singleton(
                        crate::store::taints::TaintClass::PrivateLocal,
                    ));
                    s.stash(cx).unwrap();
                    cx.notify();
                });
                w.render_frame(cx);
                assert_eq!(w.find("retry").label(), Some("仅重答文字"));
                assert_eq!(w.find("retry-search").label(), Some("重新查证"));
                w.click("retry-search", cx);
                let s = app.read(cx);
                assert!(!s.notice.is_empty() && !s.busy());
                assert_eq!(s.count(), 2);
                assert_eq!(s.input.read(cx).value().as_str(), DRAFT);
            }
            w.click("research-toggle", cx);
            assert!(!app.read(cx).host.research_enabled);
            old
        })
        .unwrap();
    cx.run_until_parked();
    assert!(cx.has_pending_prompt());
    cx.simulate_prompt_answer("开启自动联网");
    cx.run_until_parked();
    cx.update_window(win, |_, w, cx| {
        w.render_frame(cx);
        assert!(app.read(cx).host.research_enabled);
        assert_eq!(w.find("research-toggle").checked(), Some(true));
        if retry {
            w.click(if text_only { "retry" } else { "retry-search" }, cx);
        } else {
            w.click("composer", cx);
            w.input(QUESTION, cx);
            if text_only {
                w.click("web-turn", cx);
                w.render_frame(cx);
                assert!(app.read(cx).web_open());
                w.click("web-text-only", cx);
            } else {
                w.click("submit", cx);
            }
        }
        assert!(app.read(cx).busy());
        assert!(!app.read(cx).web_open());
    })
    .unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        while let Ok(event) = rx.try_recv() {
            ui_tx.try_send(event).unwrap();
        }
        cx.run_until_parked();
        assert!(!cx.has_pending_prompt());
        if cx.update(|cx| !app.read(cx).busy()) {
            break;
        }
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(2));
    }
    server.join().unwrap();
    cx.update_window(win, |_, w, cx| {
        w.render_frame(cx);
        let lines = &app.read(cx).local.as_ref().unwrap().lines;
        assert!(app.read(cx).host.research_status.is_empty());
        assert!(app.read(cx).research_permitted());
        let start = if retry { 2 } else { 0 };
        assert_eq!(lines.len(), start + 2);
        assert_eq!(lines[start].body, QUESTION);
        assert_eq!(lines[start + 1].body, CLARIFY);
        if retry {
            assert_eq!(lines[1].body, PARTIAL);
            assert_eq!(lines[1].state, "请求失败");
            assert_eq!(lines[3].public_query, !text_only);
            let s = app.read(cx);
            assert_eq!(s.input.read(cx).value().as_str(), DRAFT);
            assert_eq!(s.local.as_ref().unwrap().draft().unwrap(), DRAFT);
        }
        assert!(app.read(cx).host.research_enabled);
        w.click("research-toggle", cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update(|cx| {
        let s = app.read(cx);
        assert!(!s.host.research_enabled);
        let db = s.local.as_ref().unwrap();
        assert_eq!(db.get(super::PREFERENCE).unwrap().as_deref(), Some("off"));
    });
}
