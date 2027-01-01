use crate::{
    Page,
    host::wire::fixture::{paired, read},
    inference::Provider,
    store::private_test_dir,
    tests::fixture,
};
use gpui_kit::{AppContext, ScrollDelta, TestAppContext, point, px, test::TestWindowExt};
use serde_json::{Value, json};

fn configure(protocol: &str) -> Value {
    json!({"type":"native.chat.configure","protocol":protocol,"id":"open-1","user_gesture":true})
}

#[gpui_kit::test]
fn paired_chat_handoff_preserves_drafts_and_requires_desktop_actions(cx: &mut TestAppContext) {
    let dir = private_test_dir();
    let (server, mut socket, peer, _rx) = paired(dir.path(), false);
    let (window, app) = fixture(cx, false);
    cx.update_window(window, |_, w, cx| {
        app.update(cx, |s, cx| {
            s.host.server = Some(server);
            s.host.peers.insert(peer);
            s.host.browser.connect(peer, "panel", "test");
            s.model
                .update(cx, |m, cx| m.set_value("private-draft", w, cx));
            s.key.update(cx, |k, cx| k.set_value("private-key", w, cx));
            for (field, value) in [
                ("user_gesture", json!(false)),
                ("protocol", json!("custom")),
                ("base_url", json!("https://untrusted.test")),
                ("api_key", json!("private-key")),
                ("authorized", json!(true)),
                ("id", json!("")),
            ] {
                let mut request = configure("responses");
                request[field] = value;
                s.handle_host(peer, request, w, cx);
                let err = read(&mut socket);
                assert_eq!(err["family"], "native.chat");
                assert!(!err.to_string().contains("private"));
                assert!(s.page == Page::Chat && s.host.chat_setup.is_none());
            }
            s.handle_host(peer, configure("responses"), w, cx);
            assert_eq!(
                read(&mut socket),
                json!({"type":"native.chat.opened","protocol":"responses","id":"open-1"})
            );
            assert!(s.page == Page::Settings && !s.host.pair_settings);
            assert_eq!(s.connection_state.provider, Provider::Local);
            assert_eq!(s.model.read(cx).value().as_str(), "private-draft");
            assert_eq!(s.key.read(cx).value().as_str(), "private-key");
            s.handle_host(peer, json!({"type":"config.get","id":"read"}), w, cx);
            let reply = read(&mut socket);
            assert!(!reply.to_string().contains("private"));
            assert_eq!(
                reply["config"]["native_chat"],
                json!({"protocol":"local","ready":false,"authorized":false,"model_name":""})
            );
        });
        w.render_frame(cx);
        assert!(w.try_find("task-models").is_none());
        w.click("extension-select-provider", cx);
        w.render_frame(cx);
        app.update(cx, |s, cx| {
            s.handle_host(peer, json!({"type":"config.get","id":"draft"}), w, cx)
        });
        assert_eq!(
            read(&mut socket)["config"]["native_chat"]["protocol"],
            "local"
        );
        assert_eq!(app.read(cx).form_provider(), Provider::Responses);
        assert_eq!(w.find("models").disabled(), Some(true));
        app.update(cx, |s, cx| {
            assert!(s.key.read(cx).value().is_empty());
            s.key.update(cx, |k, cx| k.set_value("fixture-key", w, cx));
            s.model
                .update(cx, |m, cx| m.set_value("fixture-model", w, cx));
        });
        w.render_frame(cx);
        w.click("authorize-model", cx);
        w.render_frame(cx);
        assert!(app.read(cx).form_approved(cx));
        assert_ne!(w.find("models").disabled(), Some(true));
        if !w.find("save").visible() {
            let delta = px(280.) - w.find("save").bounds().top();
            w.scroll(
                "authorize-model",
                ScrollDelta::Pixels(point(px(0.), delta)),
                cx,
            );
            w.render_frame(cx);
        }
        w.click("save", cx);
        assert!(app.read(cx).host.pair_settings && !app.read(cx).host_remote());
        assert_eq!(
            read(&mut socket)["config"]["native_chat"]["authorized"],
            false
        );
        w.render_frame(cx);
        w.click("host-remote", cx);
        assert!(app.read(cx).host_remote());
        assert_eq!(
            read(&mut socket)["config"]["native_chat"]["authorized"],
            true
        );
        app.update(cx, |s, cx| {
            assert!(!s.remote_read_enabled());
            s.toggle_remote_read(cx);
            assert_eq!(read(&mut socket)["type"], "config.updated");
            let grant = s.host.reader(peer).unwrap();
            s.host.peers.insert(peer + 1);
            assert!(!s.host_remote() && !s.remote_read_enabled());
            s.host.peers.remove(&(peer + 1));
            assert!(s.remote_read_enabled() && !s.host.tools);
            let preview = s
                .host
                .remote_preview(grant, peer, "list_tabs", &json!({}))
                .unwrap();
            assert!(preview.contains("fixture-model") && !preview.contains("fixture-key"));
            assert!(
                s.host
                    .remote_preview(
                        grant,
                        peer,
                        "get_page_text",
                        &json!({"review_comparison":true})
                    )
                    .is_err()
            );
            assert!(
                s.host
                    .remote_preview(grant, peer, "click", &json!({}))
                    .is_err()
            );
            assert!(
                s.host
                    .remote_preview(grant, peer + 1, "list_tabs", &json!({}))
                    .is_err()
            );
            s.toggle_remote_read(cx);
            assert_eq!(read(&mut socket)["type"], "config.updated");
            s.toggle_remote_read(cx);
            assert_eq!(read(&mut socket)["type"], "config.updated");
            assert!(
                s.host
                    .remote_preview(grant, peer, "list_tabs", &json!({}))
                    .is_err()
            );
            s.handle_host(peer, configure("gemini"), w, cx);
            assert_eq!(read(&mut socket)["protocol"], "gemini");
            assert!(s.host_remote() && s.approved(cx));
            assert_eq!(s.active_endpoint().unwrap().provider(), Provider::Responses);
            s.host_disconnected(peer);
            assert!(!s.host_remote() && s.host.chat_setup.is_none() && !s.remote_read_enabled());
        });
    })
    .unwrap();
}

#[gpui_kit::test]
fn all_remote_protocols_share_the_approved_endpoint_without_changing_local_defaults(
    cx: &mut TestAppContext,
) {
    let dir = private_test_dir();
    let (server, mut socket, peer, _rx) = paired(dir.path(), false);
    let (window, app) = fixture(cx, false);
    cx.update_window(window, |_, w, cx| {
        app.update(cx, |s, cx| {
            s.host.server = Some(server);
            s.host.peers.insert(peer);
            s.host.browser.connect(peer, "panel", "test");
            let db = s.local.as_ref().unwrap();
            db.host_create(&json!({"id":"conversation"})).unwrap();
            let thread = db.host_id("conversation", false).unwrap();
            let request = json!({"thread_id":"conversation"});
            let revision = db.host_config_revision().unwrap();
            let patch = |revision: &str, config: Value| {
                json!({"type":"config.set","id":"settings","config_revision":revision,"config":config})
            };
            let limit = json!({"llm":{"max_tokens":512}});
            for (protocol, provider) in [
                ("openai",Provider::OpenAi),
                ("responses",Provider::Responses),
                ("anthropic",Provider::Anthropic),
                ("gemini",Provider::Gemini),
            ] {
                let model = format!("model-{protocol}");
                let previous = s.chosen.clone();
                s.select_provider(provider, w, cx);
                s.handle_host(peer, json!({"type":"config.get","id":"read-active"}), w, cx);
                let during = read(&mut socket);
                assert_eq!(during["id"], "read-active");
                assert_eq!(during["config"]["native_chat"]["model_name"], previous);
                s.key.update(cx, |k,cx| k.set_value("fixture-secret", w, cx));
                s.model.update(cx, |m,cx| m.set_value(model.clone(), w, cx));
                s.toggle_approval(w, cx);
                s.settings(true, w, cx);
                let saved = read(&mut socket);
                assert_eq!(saved["config"]["llm"]["model_name"], "");
                let current = json!({
                    "protocol":protocol,"model_name":model,"ready":true,"authorized":false
                });
                assert_eq!(saved["config"]["native_chat"], current);
                assert_eq!(saved["config_revision"], revision);
                assert!(!saved.to_string().contains("fixture-secret"));
                assert!(!saved.to_string().contains(provider.default_base()));
                assert!(s.host_scope(thread, &request).is_err_and(|e| e.contains("授权扩展")));
                s.handle_host(peer, json!({"type":"config.test","id":"probe"}), w, cx);
                let denied = read(&mut socket);
                assert_eq!(denied["id"], "probe");
                assert_eq!(denied["ok"], false);
                s.toggle_host_remote(cx);
                let allowed = read(&mut socket);
                assert_eq!(allowed["config"]["native_chat"]["authorized"], true);
                assert_eq!(allowed["config_revision"], revision);
                let scope = s.host_scope(thread, &request).unwrap();
                assert_eq!(scope.model, model);
                assert_eq!(scope.endpoint.provider(),provider);
                s.handle_host(peer, patch("stale", limit.clone()), w, cx);
                let conflict = read(&mut socket);
                assert_eq!(conflict["type"], "config.conflict");
                assert_eq!(conflict["config"], allowed["config"]);
                s.toggle_host_remote(cx);
                assert_eq!(read(&mut socket)["config"]["native_chat"]["authorized"], false);
                assert!(s.host_scope(thread, &request).is_err_and(|e| e.contains("授权扩展")));
            }
            let reply = s.panel_config(&patch(&revision, limit), w, cx).unwrap();
            assert_eq!(reply.response["config"]["llm"]["max_tokens"], 512);
            assert_eq!(reply.broadcast.unwrap()["config"], reply.response["config"]);
            assert_eq!(s.active_endpoint().unwrap().provider(),Provider::Gemini);
            let revision = reply.response["config_revision"].as_str().unwrap();
            let edit = json!({"native_chat":{"authorized":true}});
            let forged = s.panel_config(&patch(revision, edit), w, cx).unwrap();
            assert_eq!(forged.response["type"],"error");
            assert!(!s.host_remote());
            let edit = json!({"llm":{"model_name":"local-test","base_url":crate::DEFAULT_BASE}});
            let local = s.panel_config(&patch(revision, edit), w, cx).unwrap();
            let expected = json!({
                "protocol":"local","model_name":"local-test","ready":true,"authorized":true
            });
            assert_eq!(local.response["config"]["native_chat"], expected);
            assert_eq!(local.broadcast.unwrap()["config"],local.response["config"]);
            assert_eq!(s.host_scope(thread,&request).unwrap().endpoint.provider(),Provider::Local);
        });
    }).unwrap();
}
