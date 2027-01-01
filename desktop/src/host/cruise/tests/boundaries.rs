use super::*;

#[test]
fn an_approved_binding_must_match_at_issue_and_at_consumption() {
    for foreign in [
        Binding {
            model: "other".into(),
            ..binding()
        },
        Binding {
            endpoint: "changed".into(),
            ..binding()
        },
        Binding {
            epoch: 2,
            ..binding()
        },
        Binding {
            peer: 2,
            ..binding()
        },
    ] {
        let mut state = State::default();
        let id = arm(&mut state, Tier::Full);
        assert_eq!(state.ticket(&foreign), None);
        assert!(!state.consume(foreign.peer, Some(id), Tier::Browser, &foreign));
        assert_eq!(state.active.as_ref().unwrap().remaining, LIMIT);
        state.reconcile(Some(&foreign), true);
        assert_eq!(state.ticket(&binding()), None);
        assert_eq!(state.tier(), Tier::Off);
    }
}

fn approve_live(
    s: &mut crate::Workspace,
    peer: u64,
    cx: &mut gpui_kit::Context<crate::Workspace>,
) -> Uuid {
    let ask = request(&s.host.cruise, Tier::Browser);
    let identity = s.cruise_binding().unwrap();
    s.host.cruise.request(identity, &ask).unwrap();
    s.review_cruise(s.host.cruise.revision, true, cx);
    s.current_cruise_ticket(peer).unwrap()
}

#[gpui_kit::test]
fn settings_disconnect_tools_and_even_a_transient_second_socket_retire_approval(
    cx: &mut TestAppContext,
) {
    use crate::host::wire::{Update, fixture::connect};
    let root = private_test_dir();
    let (server, _socket, peer, rx) = paired(root.path(), false);
    let (window, app) = fixture(cx, false);
    cx.update_window(window, |_, w, cx| {
        app.update(cx, |s, cx| {
            s.model.update(cx, |m, cx| m.set_value("first", w, cx));
            s.settings(true, w, cx);
            s.host.server = Some(server);
            s.host.peers.insert(peer);
            s.host.browser.connect(peer, "panel", "original");
            s.host
                .browser
                .negotiate_capabilities(
                    peer,
                    &json!({
                        "type": "client.capabilities",
                        "id": "cap-b1",
                        "caps": crate::host::browser::protocol_v2::HOST_V2_CAPS
                    }),
                )
                .unwrap();
            let first = approve_live(s, peer, cx);
            assert_eq!(s.turn_cruise_ticket("ordinary", peer, false), Some(first));
            assert!(s.turn_cruise_ticket("queued", peer, true).is_none());
            s.model.update(cx, |m, cx| m.set_value("next", w, cx));
            s.settings(true, w, cx);
            assert_eq!(s.chosen, "next");
            assert_eq!(s.host.cruise.tier(), Tier::Off);
            let second = approve_live(s, peer, cx);
            assert_ne!(first, second);
            let revision = s.local.as_ref().unwrap().host_config_revision().unwrap();
            let patch = json!({"type":"config.set","config_revision":revision,"id":"panel",
                "config":{"llm":{"model_name":"first"}}});
            assert!(s.panel_config(&patch, w, cx).unwrap().model_changed);
            assert_eq!(s.chosen, "first");
            assert_eq!(s.host.cruise.tier(), Tier::Off);
            assert_eq!(s.current_cruise_ticket(peer), None);
            approve_live(s, peer, cx);
            s.toggle_host_tools();
            s.toggle_host_tools();
            assert!(s.host.tools);
            assert_eq!(s.current_cruise_ticket(peer), None);
            approve_live(s, peer, cx);
            let (other, other_peer) = connect(s.host.server.as_ref().unwrap(), &rx, false);
            // No UI Connect event delivered yet. The wire registry is authoritative.
            assert_eq!(s.current_cruise_ticket(peer), None);
            assert_eq!(s.cruise_snapshot()["tier"], "off");
            s.host.server.as_ref().unwrap().disconnect(other_peer);
            drop(other);
            assert_eq!(s.current_cruise_ticket(peer), None);
            s.validate_cruise();
            assert_eq!(s.host.cruise.tier(), Tier::Off);
            approve_live(s, peer, cx);
            s.host_disconnected(peer);
            assert_eq!(s.host.cruise.tier(), Tier::Off);
            assert!(s.host.cruise.review().is_none());
            s.host_event(
                Update::Connect {
                    peer,
                    surface: "panel",
                    client_instance_id: "fresh".into(),
                },
                w,
                cx,
            );
            assert_eq!(s.current_cruise_ticket(peer), None);
        })
    })
    .unwrap();
}

const SNAP: &str = "ad8cbefa-8c54-44d8-942b-fd5610314160";
const ORIGIN: &str = "https://developer.mozilla.org";
const ARTICLE: &str = "https://doc.rust-lang.org/book/ch01-01-installation.html";

fn prepared() -> browser::Browser {
    let mut b = browser::Browser::new();
    b.connect(1, "panel", "extension");
    for (name, args, data) in [
        (
            "list_tabs",
            json!({}),
            json!([
            {"id":4,"url":format!("{ORIGIN}/en-US/docs/Web/API/Window"),"article_source":true,"active":true,"navigation_key":"a".repeat(64)},
            {"id":5,"url":"https://outside.test/","navigation_key":"b".repeat(64)}]),
        ),
        (
            "get_interactive_snapshot",
            json!({"tabId":4}),
            json!({"snapshot_id":SNAP,"expires_in_ms":30000,"complete":true,
            "rows":[
            {"id":1,"role":"link","label":"Intro","state":"ready","can_click":true,"can_type":false,"ambiguous":false,"exact_label":true,"article_url":ARTICLE},
            {"id":2,"role":"textbox","label":"Search","state":"empty","can_click":true,"can_type":true,"ambiguous":false,"exact_label":true},
            {"id":3,"role":"link","label":"More","state":"ready","can_click":true,"can_type":false,"ambiguous":false,"exact_label":true},
            {"id":4,"role":"button","label":"Submit","state":"ready","can_click":true,"can_type":false,"ambiguous":false,"exact_label":true}
            ]}),
        ),
    ] {
        let (prompt, rx) = b.dispatch(1, "normal", name, args).unwrap();
        let req = &prompt[0].1;
        let frames=b.handle(1,&json!({"type":"security.confirmation.response","approved":true,"confirmation_id":req["confirmation_id"],"nonce_response":req["nonce_challenge"]}));
        let call = &frames[1].1;
        b.handle(1,&json!({"type":"tool.result","tool_call_id":call["tool_call_id"],"result":{"success":true,"data":data}}));
        rx.try_recv().unwrap().unwrap();
    }
    b
}

#[test]
fn all_supported_reads_two_sites_without_listing_or_form_submit_permission() {
    let example = scope_case("scope.all");
    let db = Store::memory();
    for tier in example["given"]["tiers"].as_array().unwrap() {
        let tier = Tier::parse(tier).unwrap();
        let mut state = State::default();
        let ask = scoped_request(&state, tier, json!({"kind":example["given"]["scope"]}));
        state.request(binding(), &ask).unwrap();
        assert!(state.ticket(&binding()).is_none());
        assert!(state.review_decision(state.revision, true, Some(&binding())));
        let ticket = state.ticket(&binding()).unwrap();
        let mut preflight = state
            .preflight_snapshot(1, Some(ticket), Some(&binding()))
            .unwrap();
        for source in [
            None,
            Some("http://example.org"),
            Some("null"),
            Some("https://example.org/path"),
            Some("chrome://settings"),
        ] {
            assert!(!state.within_scope(source, None));
            assert!(!preflight.try_consume_rule(Tier::Browser, false, source, None));
            assert!(!preflight.permits_protocol(source));
        }
        assert_eq!(
            preflight.permits_protocol(Some(ORIGIN)),
            tier == Tier::Protocol
        );
        assert!(!preflight.try_consume_rule(Tier::Browser, true, Some(ORIGIN), Some(ORIGIN)));
        assert!(!preflight.try_consume_rule(
            Tier::Browser,
            false,
            Some(ORIGIN),
            Some("http://example.org")
        ));
        assert!(preflight.try_consume_rule(Tier::Browser, false, Some(ORIGIN), None));
        for (name, args, expected) in [
            ("list_tabs", json!({}), json!("confirm")),
            (
                "get_page_text",
                json!({"tabId":4}),
                example["expect"]["read"].clone(),
            ),
            (
                "get_page_text",
                json!({"tabId":5}),
                example["expect"]["read"].clone(),
            ),
            (
                "create_tab",
                json!({"url":format!("{ORIGIN}/")}),
                json!("confirm"),
            ),
            (
                "click",
                json!({"tabId":4,"snapshot_id":SNAP,"element_id":4}),
                example["expect"]["submit"].clone(),
            ),
            (
                "fill_form",
                json!({"tabId":4,"fields":[{"text":"Search","value":"phrase"}]}),
                json!("confirm"),
            ),
        ] {
            let (events, _rx) = prepared()
                .dispatch_scoped(
                    1,
                    "normal",
                    name,
                    args,
                    Some(Authority {
                        state: &mut state,
                        live: binding(),
                        db: &db,
                        ticket,
                    }),
                )
                .unwrap_or_else(|err| panic!("{tier:?}: {name}: {err}"));
            let want = if expected == "automatic" {
                "tool.execute"
            } else {
                "security.confirmation.request"
            };
            assert_eq!(events[0].1["type"], want, "{tier:?}: {name}");
        }
        assert_eq!(state.active.unwrap().remaining, LIMIT - 2);
    }
}

#[test]
fn cruise_policy_checks_both_origins_and_only_auto_pages_with_non_activation_keys() {
    let db = Store::memory();
    for (tier, tool, args, expected) in [
        (
            Tier::Browser,
            "press_key",
            json!({"tabId":4,"key":"PageUp"}),
            "auto",
        ),
        (
            Tier::Browser,
            "press_key",
            json!({"tabId":4,"key":"PageDown"}),
            "auto",
        ),
        (
            Tier::Browser,
            "press_key",
            json!({"tabId":4,"key":"Enter"}),
            "reject",
        ),
        (
            Tier::Browser,
            "press_key",
            json!({"tabId":4,"key":"Space"}),
            "reject",
        ),
        (
            Tier::Browser,
            "press_key",
            json!({"tabId":4,"key":"PageDown","code":"Enter"}),
            "reject",
        ),
        (
            Tier::Browser,
            "create_tab",
            json!({"url":format!("{ORIGIN}/")}),
            "auto",
        ),
        (
            Tier::Browser,
            "create_tab",
            json!({"url":"https://outside.test/"}),
            "confirm",
        ),
        (
            Tier::Browser,
            "create_tab",
            json!({"url":"https://unseen.test/"}),
            "reject",
        ),
        (
            Tier::Browser,
            "create_tab",
            json!({"url":format!("{ORIGIN}/submit/")}),
            "reject",
        ),
        (
            Tier::Browser,
            "create_tab",
            json!({"url":format!("{ORIGIN}/?private")}),
            "reject",
        ),
        (
            Tier::Browser,
            "create_tab",
            json!({"url":format!("{ORIGIN}/"),"active":true}),
            "reject",
        ),
        (
            Tier::Browser,
            "navigate",
            json!({"tabId":4,"url":format!("{ORIGIN}/next"),"snapshot_id":SNAP,"element_id":3}),
            "auto",
        ),
        (
            Tier::Browser,
            "navigate",
            json!({"tabId":4,"url":"https://outside.test/next","snapshot_id":SNAP,"element_id":3}),
            "reject",
        ),
        (
            Tier::Browser,
            "navigate",
            json!({"tabId":4,"open_article":true,"snapshot_id":SNAP,"element_id":1}),
            "confirm",
        ),
        (
            Tier::Full,
            "navigate",
            json!({"tabId":4,"open_article":true,"snapshot_id":SNAP,"element_id":1}),
            "confirm",
        ),
        (
            Tier::Protocol,
            "navigate",
            json!({"tabId":4,"open_article":true,"snapshot_id":SNAP,"element_id":1}),
            "confirm",
        ),
        (
            Tier::Browser,
            "type",
            json!({"tabId":4,"text":"Search","value":"phrase"}),
            "confirm",
        ),
        (
            Tier::Browser,
            "fill_form",
            json!({"tabId":4,"fields":[{"text":"Search","value":"phrase"}]}),
            "confirm",
        ),
        (
            Tier::Full,
            "type",
            json!({"tabId":4,"text":"Search","value":"phrase"}),
            "confirm",
        ),
        (
            Tier::Full,
            "fill_form",
            json!({"tabId":4,"fields":[{"text":"Search","value":"phrase"}]}),
            "confirm",
        ),
    ] {
        let mut state = State::default();
        let mut ask = request(&state, tier);
        if args["open_article"] == true && tier != Tier::Protocol {
            ask["sites"] = json!([ORIGIN, "https://doc.rust-lang.org"]);
        } else {
            ask["sites"] = json!([ORIGIN]);
        }
        state.request(binding(), &ask).unwrap();
        assert!(state.review_decision(state.revision, true, Some(&binding())));
        let ticket = state.ticket(&binding()).unwrap();
        let mut b = prepared();
        let outcome = b.dispatch_scoped(
            1,
            "normal",
            tool,
            args.clone(),
            Some(Authority {
                state: &mut state,
                live: binding(),
                db: &db,
                ticket,
            }),
        );
        let actual = match outcome {
            Err(_) => "reject",
            Ok((events, _)) if events[0].1["type"] == "tool.execute" => {
                let params = &events[0].1["params"];
                if tool == "press_key" {
                    assert_eq!(params["code"], args["key"]);
                }
                if tool == "create_tab" {
                    assert_eq!(
                        params,
                        &json!({"url":format!("{ORIGIN}/"),"active":false,"wait_for_load":true})
                    );
                }
                "auto"
            }
            Ok((events, _)) => {
                assert_eq!(events[0].1["type"], "security.confirmation.request");
                "confirm"
            }
        };
        assert_eq!(actual, expected, "{tool} {args}");
        assert_eq!(
            state.active.unwrap().remaining,
            LIMIT - u32::from(expected == "auto")
        );
    }
}

#[gpui_kit::test]
fn switching_provider_or_delivering_a_second_panel_connection_resets_a_live_grant(
    cx: &mut TestAppContext,
) {
    use crate::host::wire::{Update, fixture::connect};
    use crate::inference::Provider;
    let root = private_test_dir();
    let (server, _socket, peer, rx) = paired(root.path(), false);
    let (window, app) = fixture(cx, false);
    cx.update_window(window, |_, w, cx| {
        app.update(cx, |s, cx| {
            s.host.server = Some(server);
            s.host.peers.insert(peer);
            s.host.browser.connect(peer, "panel", "first");
            s.host
                .browser
                .negotiate_capabilities(
                    peer,
                    &json!({
                        "type": "client.capabilities",
                        "id": "cap-b2",
                        "caps": crate::host::browser::protocol_v2::HOST_V2_CAPS
                    }),
                )
                .unwrap();
            for provider in [Provider::Responses, Provider::Local] {
                s.model.update(cx, |m, cx| m.set_value("same-model", w, cx));
                s.settings(true, w, cx);
                assert!(s.current_cruise_ticket(peer).is_none());
                approve_live(s, peer, cx);
                if provider == Provider::Responses {
                    s.select_provider(provider, w, cx);
                    assert!(s.current_cruise_ticket(peer).is_some());
                    s.apply_test_provider(provider, w, cx);
                    assert_eq!(s.host.cruise.tier(), Tier::Off);
                    assert!(s.current_cruise_ticket(peer).is_none());
                    assert!(!s.host.tools);
                    s.select_provider(Provider::Local, w, cx);
                }
            }
            let (_second, other) = connect(s.host.server.as_ref().unwrap(), &rx, false);
            s.host_event(
                Update::Connect {
                    peer: other,
                    surface: "panel",
                    client_instance_id: "second".into(),
                },
                w,
                cx,
            );
            assert_eq!(s.host.peers.len(), 2);
            assert_eq!(s.host.cruise.tier(), Tier::Off);
            assert!(s.cruise_binding().is_none());
            s.host.server.as_ref().unwrap().disconnect(other);
            s.host_event(Update::Disconnect(other), w, cx);
            assert_eq!(s.host.peers.len(), 1);
            assert!(s.current_cruise_ticket(peer).is_none());
        });
    })
    .unwrap();
}

#[test]
fn protocol_requires_the_destination_as_well_as_the_reviewed_document_site() {
    let db = Store::memory();
    let mut state = State::default();
    let mut ask = request(&state, Tier::Protocol);
    ask["sites"] = json!([ORIGIN, "https://doc.rust-lang.org"]);
    state.request(binding(), &ask).unwrap();
    assert!(state.review_decision(state.revision, true, Some(&binding())));
    let ticket = state.ticket(&binding()).unwrap();
    let mut b = prepared();
    let (events, _rx) = b
        .dispatch_scoped(
            1,
            "normal",
            "navigate",
            json!({"tabId":4,"open_article":true,"snapshot_id":SNAP,"element_id":1}),
            Some(Authority {
                state: &mut state,
                live: binding(),
                db: &db,
                ticket,
            }),
        )
        .unwrap();
    // Per `docs/ROADMAP.md §3.3C`, `ExternalProtocolOrDownload` (`open_article`) ALWAYS
    // requires per-action confirmation even when both source and destination origins are listed!
    assert_eq!(events[0].1["type"], "security.confirmation.request");
    assert_eq!(events[0].1["action_class"], "ExternalProtocolOrDownload");
    assert_eq!(state.active.as_ref().unwrap().remaining, LIMIT);
}
