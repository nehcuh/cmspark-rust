//! Explicit live-service check. Use an isolated test account and the exact
//! ignored test. The switch test uses a catalog request and two billable calls.
//! Public research separately authorizes web queries and multiple paid calls.
use super::{AnyWindowHandle, AppContext, Entity, Page, TestAppContext, TestWindowExt, Workspace};
use crate::{Event, Panel, inference::Provider};
use serde_json::Value;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use zeroize::Zeroizing;

const QUESTIONS: [&str; 2] = [
    "仓库有 26 箱，运走 7 箱，还剩多少箱？只回答数字。",
    "接着上次的结果，又收到 8 箱。现在一共多少箱？只回答数字。",
];
const ANSWERS: [&str; 2] = ["19", "27"];

// Attached only to the in-memory workspace's approved endpoint. Inspect the
// serialized body and service frames, never store or log their contents.
#[derive(Clone)]
pub(crate) struct Probe {
    model: String,
    turn: usize,
    observed: Arc<Mutex<Observed>>,
    browser_guard: Option<String>,
}

#[derive(Default)]
struct Observed {
    posts: usize,
    responses: usize,
    correct_request: bool,
    reported: bool,
    mismatch: bool,
    tool_requests: Vec<Vec<&'static str>>,
}

impl Probe {
    pub(crate) fn browser(model: String, guard: String) -> Self {
        Self {
            model,
            turn: 0,
            observed: Arc::default(),
            browser_guard: Some(guard),
        }
    }
    pub(crate) fn browser_counts(&self) -> (usize, usize, bool) {
        let seen = self.observed.lock().unwrap();
        (
            seen.posts,
            seen.responses,
            seen.reported && !seen.mismatch && seen.correct_request,
        )
    }
    pub(crate) fn browser_tools(&self) -> Vec<Vec<&'static str>> {
        self.observed.lock().unwrap().tool_requests.clone()
    }

    pub(crate) fn request(&self, bytes: &[u8]) {
        let mut seen = self.observed.lock().unwrap();
        seen.posts += 1;
        let Ok(body) = serde_json::from_slice::<Value>(bytes) else {
            return;
        };
        if let Some(guard) = &self.browser_guard {
            // The concurrent draft belongs to the other, synthetic tab.
            // This hook runs before connecting to the live receiver.
            assert!(
                !String::from_utf8_lossy(bytes).contains(guard),
                "unexpected daily-tab draft"
            );
            assert!(
                body["model"] == self.model && seen.posts <= 16,
                "unexpected model or request budget"
            );
            seen.correct_request = true;
            return;
        }
        let turns = &body["messages"];
        seen.correct_request = body["model"] == self.model
            && turns
                .as_array()
                .is_some_and(|m| m.len() == self.turn * 2 + 1)
            && turns[self.turn * 2]["content"] == QUESTIONS[self.turn]
            && (self.turn == 0
                || (turns[0]["content"] == QUESTIONS[0]
                    && turns[1]["role"] == "assistant"
                    && turns[1]["content"]
                        .as_str()
                        .is_some_and(|s| s.trim() == ANSWERS[0])));
    }

    pub(crate) fn response(&self, bytes: &[u8]) {
        let Ok(event) = serde_json::from_slice::<Value>(bytes) else {
            return;
        };
        if let Some(id) = event["message"]["model"]
            .as_str()
            .or_else(|| event["model"].as_str())
        {
            let mut seen = self.observed.lock().unwrap();
            seen.responses += 1;
            seen.reported = true;
            seen.mismatch |= !id.eq_ignore_ascii_case(&self.model);
            if self.browser_guard.is_some() {
                let tools = event["content"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter(|block| block["type"] == "tool_use")
                    .map(|block| match block["name"].as_str() {
                        Some("get_page_text") => "get_page_text",
                        Some("get_interactive_snapshot") => "get_interactive_snapshot",
                        Some("get_visible_page_structure") => "get_visible_page_structure",
                        Some("get_element_info") => "get_element_info",
                        Some("wait_for") => "wait_for",
                        Some("click") => "click",
                        Some("list_tabs") => "list_tabs",
                        Some("create_tab") => "create_tab",
                        _ => "other",
                    })
                    .take(16)
                    .collect();
                seen.tool_requests.push(tools);
            }
        }
    }
}

fn required(name: &str) -> String {
    std::env::var(name)
        .ok()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| panic!("missing test configuration: {name}"))
}

// As in keyboard_to_loopback_stream_and_saved_history, forward HTTP worker
// events on the GPUI scheduler's owning thread.
fn wait_for(
    cx: &mut TestAppContext,
    win: AnyWindowHandle,
    app: &Entity<Workspace>,
    rx: &async_channel::Receiver<Event>,
    ui: &async_channel::Sender<Event>,
    ready: impl Fn(&Workspace) -> bool,
) {
    let deadline = Instant::now() + Duration::from_secs(120);
    loop {
        while let Ok(event) = rx.try_recv() {
            assert!(ui.try_send(event).is_ok(), "UI event queue unavailable");
        }
        cx.run_until_parked();
        if cx
            .update_window(win, |_, _, cx| ready(app.read(cx)))
            .unwrap()
        {
            return;
        }
        assert!(Instant::now() < deadline, "remote operation timed out");
        std::thread::sleep(Duration::from_millis(5));
    }
}

// The separate opt-in also permits public search and transmitting the
// retrieved public excerpts. No user workspace, saved key or live page hook.
#[cfg(feature = "native-runtime")]
#[gpui_kit::test]
#[ignore = "Requires explicit remote AND public research opt-ins and a paid model"]
fn anthropic_public_research(cx: &mut TestAppContext) {
    use crate::host::research::{ResearchConsent, ResearchSurface, SearchProvider};
    for flag in ["CMSPARK_TEST_REMOTE_LIVE", "CMSPARK_TEST_REMOTE_RESEARCH"] {
        assert!(
            std::env::var(flag).as_deref() == Ok("1"),
            "live research disabled"
        );
    }
    let base = required("CMSPARK_TEST_REMOTE_BASE");
    let key = Zeroizing::new(required("CMSPARK_TEST_REMOTE_KEY"));
    let model = required("CMSPARK_TEST_REMOTE_FIRST");
    let proxy = std::env::var("CMSPARK_TEST_REMOTE_PROXY").as_deref() == Ok("1");
    let (win, app) = super::fixture(cx, false);
    let (tx, rx) = async_channel::bounded(256);
    let ui = cx.update_window(win, |_, w, cx| {
        let ui = app.update(cx, |s, cx| {
            s.page(Page::Settings,w,cx);
            s.select_provider(Provider::Anthropic, w,cx);
            s.base.update(cx, |v,cx|v.set_value(base,w,cx));
            s.address_changed(w,cx);
            s.key.update(cx, |v,cx|v.set_value(key.to_string(),w,cx));
            s.toggle_approval(w,cx);
            if proxy {s.toggle_model_proxy(w,cx);}
            s.model.update(cx, |v,cx|v.set_value(model,w,cx));
            s.settings(true,w,cx);
            let receiver = s.current_receiver().unwrap();
            assert!(s.save_research_consent(ResearchConsent {
                v2:true,surfaces:[ResearchSurface::Main].into_iter().collect(),
                search_providers:[SearchProvider::DuckDuckGo, SearchProvider::Bing].into_iter().collect(),
                receiver_fingerprint:Some(receiver.fingerprint()),proxy_compat:proxy
            },cx));
            std::mem::replace(&mut s.tx, tx)
        });
        w.render_frame(cx);
        w.click("composer",cx);
        w.input("请实际搜索并读取 SQLite 官网首页，简要回答它是什么语言的库，实现哪种引擎？附官网来源。",cx);
        w.click("submit",cx);
        assert!(app.read(cx).busy(),"public chat did not start");
        ui
    }).unwrap();
    wait_for(cx, win, &app, &rx, &ui, |s| !s.busy());
    cx.update_window(win, |_, w, cx| {
        w.render_frame(cx);
        let db = app.read(cx).local.as_ref().unwrap();
        let line = db.lines.last().unwrap();
        assert!(
            !line.user && line.state.is_empty(),
            "incomplete remote research"
        );
        let (text, sources) = line
            .body
            .rsplit_once("\n\n已读取来源")
            .expect("missing host footer");
        assert!(
            sources.contains("https://sqlite.org/") || sources.contains("https://www.sqlite.org/"),
            "SQLite home page was not read"
        );
        assert!(
            text.contains('C') && text.contains("SQL") && text.contains("引擎"),
            "missing requested facts"
        );
    })
    .unwrap();
}

#[gpui_kit::test]
#[ignore = "Requires explicit CMSPARK_TEST_REMOTE_LIVE=1, test credentials and two paid models"]
fn anthropic_composer_switches_live_models(cx: &mut TestAppContext) {
    assert!(
        std::env::var("CMSPARK_TEST_REMOTE_LIVE").as_deref() == Ok("1"),
        "live test requires explicit opt-in"
    );
    let base = required("CMSPARK_TEST_REMOTE_BASE");
    let key = Zeroizing::new(required("CMSPARK_TEST_REMOTE_KEY"));
    let models = [
        required("CMSPARK_TEST_REMOTE_FIRST"),
        required("CMSPARK_TEST_REMOTE_SECOND"),
    ];
    assert!(models[0] != models[1], "choose two different test models");
    let (win, app) = super::fixture(cx, false);
    let (tx, rx) = async_channel::bounded(128);
    let ui = cx
        .update_window(win, |_, w, cx| {
            let ui = app.update(cx, |s, _| std::mem::replace(&mut s.tx, tx));
            w.render_frame(cx);
            w.click("preferences", cx);
            w.render_frame(cx);
            w.click(("provider", 3usize), cx);
            app.update(cx, |s, cx| {
                assert!(s.form_provider() == Provider::Anthropic);
                s.base.update(cx, |v, cx| v.set_value(base, w, cx));
                s.address_changed(w, cx);
                s.key
                    .update(cx, |v, cx| v.set_value(key.to_string(), w, cx));
            });
            w.render_frame(cx);
            assert!(w.find("models").disabled() == Some(true));
            w.click("authorize-model", cx);
            w.render_frame(cx);
            assert!(
                app.read(cx).form_approved(cx),
                "test connection not approved"
            );
            if std::env::var("CMSPARK_TEST_REMOTE_PROXY").as_deref() == Ok("1") {
                assert!(!app.read(cx).form_model_proxy());
                w.click("model-proxy-compat", cx);
                w.render_frame(cx);
                assert!(app.read(cx).form_model_proxy());
            }
            w.click("models", cx);
            assert!(app.read(cx).connection_state.request.is_some());
            ui
        })
        .unwrap();
    wait_for(cx, win, &app, &rx, &ui, |s| {
        s.connection_state.request.is_none()
    });
    cx.update_window(win, |_, w, cx| {
        app.update(cx, |s, cx| {
            assert!(
                models.iter().all(|m| s.models.contains(m)),
                "catalog missing a test model"
            );
            // Start on the second model so both turns require a real switch.
            s.model
                .update(cx, |v, cx| v.set_value(models[1].clone(), w, cx));
        });
        w.render_frame(cx);
        w.click("save", cx);
        assert!(app.read(cx).approved(cx) && app.read(cx).page == Page::Chat);
    })
    .unwrap();

    for (turn, model) in models.iter().enumerate() {
        let probe = Probe {
            model: model.clone(),
            turn,
            observed: Arc::default(),
            browser_guard: None,
        };
        cx.update_window(win, |_, w, cx| {
            w.render_frame(cx);
            w.click("composer", cx);
            w.input(QUESTIONS[turn], cx);
            w.click("choose", cx);
        })
        .unwrap();
        cx.run_until_parked();
        #[cfg(feature = "native-runtime")]
        wait_for(cx, win, &app, &rx, &ui, |s| !s.host.book.busy);
        cx.update_window(win, |_, w, cx| {
            w.render_frame(cx);
            w.click("model-filter", cx);
            w.input(model, cx);
            w.render_frame(cx);
            assert!(app.read(cx).model_query.read(cx).value().as_ref() == model);
            assert!(w.find("picker-apply").disabled() != Some(true));
            w.press("enter", cx);
        })
        .unwrap();
        cx.run_until_parked();
        cx.update_window(win, |_, w, cx| {
            w.render_frame(cx);
            let button = w.find("choose");
            assert!(button.visible() && button.label().is_some_and(|label| label.ends_with(model)));
            app.update(cx, |s, cx| {
                assert!(s.chosen == *model && s.approved(cx) && s.panel == Panel::None);
                assert!(s.input.read(cx).value().as_ref() == QUESTIONS[turn]);
                assert!(s.count() == turn * 2);
                s.connection_state.remote.as_mut().unwrap().live_probe = Some(probe.clone());
            });
            w.click("submit", cx);
            assert!(app.read(cx).busy(), "chat did not start");
        })
        .unwrap();
        wait_for(cx, win, &app, &rx, &ui, |s| !s.busy());
        {
            let seen = probe.observed.lock().unwrap();
            assert!(seen.posts == 1, "expected one POST per turn");
            assert!(
                seen.correct_request,
                "unexpected request model or conversation"
            );
            assert!(seen.reported, "provider did not report a response model");
            assert!(!seen.mismatch, "response model differs from the selection");
        }
        cx.update_window(win, |_, w, cx| {
            w.render_frame(cx);
            assert!(w.find(("line", turn * 2 + 1)).visible());
            let db = app.read(cx).local.as_ref().unwrap();
            assert!(db.lines.len() == turn * 2 + 2);
            let reply = db.lines.last().unwrap();
            assert!(
                !reply.user && reply.state.is_empty(),
                "remote response incomplete"
            );
            assert!(
                reply.body.trim() == ANSWERS[turn],
                "unexpected answer to synthetic question"
            );
            assert!(db.get("model").is_ok_and(|v| v.is_none()));
            assert!(db.get("base").is_ok_and(|v| v.is_none()));
        })
        .unwrap();
    }
}
