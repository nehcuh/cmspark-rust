//! Phase 1B comprehensive protocol v2, ActionClass cruise, single-tab auth,
//! cloud-model browser unlock, and Desktop inline approval card tests.
use super::*;
use crate::host::cruise::{Authority, Binding, State as CruiseState, Tier};
use crate::host::desktop_web::Ready;
use crate::host::wire::Update;
use crate::host::wire::fixture::{paired, read};
use crate::inference::Provider;
use crate::store::{Store, private_test_dir};
use crate::tests::fixture;
use gpui_kit::{AppContext, TestAppContext, test::TestWindowExt};
use serde_json::{Value, json};
use std::time::{Duration, Instant};
use uuid::Uuid;

fn nav_key() -> String {
    "a".repeat(64)
}

fn sha_hex(ch: char) -> String {
    ch.to_string().repeat(64)
}

fn negotiate_v2(b: &mut Browser, peer: u64) -> Value {
    b.negotiate_capabilities(
        peer,
        &json!({
            "type": "client.capabilities",
            "id": "cap-test-1",
            "caps": protocol_v2::HOST_V2_CAPS
        }),
    )
    .expect("v2 negotiation should succeed")
}

fn confirm_and_execute(b: &mut Browser, peer: u64, prompt: &Value) -> Value {
    let frames = b.handle(
        peer,
        &json!({
            "type": "security.confirmation.response",
            "approved": true,
            "confirmation_id": prompt["confirmation_id"],
            "nonce_response": prompt["nonce_challenge"]
        }),
    );
    frames
        .into_iter()
        .find(|(_, f)| f["type"] == "tool.execute")
        .expect("approval should emit tool.execute")
        .1
}

fn seed_list_and_snapshot(
    b: &mut Browser,
    peer: u64,
    thread: &str,
    tab_id: u64,
    url: &str,
    rows: Value,
) -> String {
    let (prompts, rx) = b.dispatch(peer, thread, "list_tabs", json!({})).unwrap();
    let call = confirm_and_execute(b, peer, &prompts[0].1);
    b.handle(
        peer,
        &json!({
            "type": "tool.result",
            "tool_call_id": call["tool_call_id"],
            "result": {
                "success": true,
                "data": [{
                    "id": tab_id,
                    "url": url,
                    "title": "Test",
                    "active": true,
                    "navigation_key": nav_key(),
                    "isolated_controls": true,
                    "horizontal_scroll": true
                }]
            }
        }),
    );
    rx.try_recv().unwrap().unwrap();
    let (prompts, rx) = b
        .dispatch(
            peer,
            thread,
            "get_interactive_snapshot",
            json!({"tabId": tab_id}),
        )
        .unwrap();
    let call = confirm_and_execute(b, peer, &prompts[0].1);
    let snap_id = Uuid::new_v4().to_string();
    b.handle(
        peer,
        &json!({
            "type": "tool.result",
            "tool_call_id": call["tool_call_id"],
            "result": {
                "success": true,
                "data": {
                    "snapshot_id": snap_id,
                    "expires_in_ms": 30000,
                    "complete": true,
                    "rows": rows
                }
            }
        }),
    );
    rx.try_recv().unwrap().unwrap();
    snap_id
}

#[test]
fn phase1b_capability_negotiation_and_four_version_combos() {
    let mut b = Browser::new();
    b.connect(1, "panel", "ext-old");
    // Combo 3: New Rust + Old Ext (no `client.capabilities` sent) => fail closed on all v2 features.
    // (Combo 1 Old Rust + Old Ext baseline is covered by v1 `list_tabs`/`press_key`/`close_tab`
    //  receipt tests; Combo 2 Old Rust + New Ext is covered in `host-wire.mjs` + `phase1b-protocol-v2.test.ts`.)
    assert!(!b.peer_supports_v2(1, protocol_v2::CAP_RECEIPT_V2));
    assert!(!b.peer_supports_v2(1, protocol_v2::CAP_ACTIVATE_LINK_V2));
    assert!(!b.peer_supports_v2(1, protocol_v2::CAP_PARAM_NAV_V2));
    assert!(!b.peer_supports_v2(1, protocol_v2::CAP_FOCUSED_ENTER_V2));
    assert!(!b.peer_supports_v2(1, protocol_v2::CAP_PARTIAL_SNAPSHOT_V2));
    assert!(!b.peer_supports_v2(1, protocol_v2::CAP_SINGLE_TAB_AUTH_V2));

    let snap_id = seed_list_and_snapshot(
        &mut b,
        1,
        "t1",
        10,
        "https://ex.test/page",
        json!([
            {"id":1,"role":"link","label":"Docs","exact_label":true,"state":"ready","can_click":true,"can_type":false,"ambiguous":false},
            {"id":2,"role":"textbox","label":"Query","exact_label":true,"state":"filled","can_click":true,"can_type":true,"ambiguous":false}
        ]),
    );
    assert!(
        b.dispatch(
            1,
            "t1",
            "activate_link",
            json!({"tabId":10,"snapshot_id":snap_id,"element_id":1})
        )
        .is_err()
    );
    assert!(
        b.dispatch(
            1,
            "t1",
            "press_key",
            json!({"tabId":10,"key":"Enter","snapshot_id":snap_id,"element_id":2})
        )
        .is_err()
    );
    assert!(
        b.dispatch(
            1,
            "t1",
            "create_tab",
            json!({"url":"https://ex.test/search?q=1"})
        )
        .is_err()
    );
    assert!(
        b.dispatch(
            1,
            "t1",
            "get_interactive_snapshot",
            json!({"tabId":10,"offset":0,"limit":32,"viewport_only":true})
        )
        .is_err()
    );
    assert!(
        b.authorize_single_tab(
            1,
            "t1",
            &json!({"tab_id":10,"display_url":"https://ex.test/page","navigation_key":nav_key()})
        )
        .is_err()
    );

    // Partial caps WITHOUT `receipt_v2` MUST stay fail-closed.
    b.negotiate_capabilities(
        1,
        &json!({"type":"client.capabilities","id":"c-partial","caps":["activate_link_v2","param_nav_v2"]}),
    )
    .unwrap();
    assert!(!b.peer_supports_v2(1, protocol_v2::CAP_ACTIVATE_LINK_V2));
    assert!(!b.peer_supports_v2(1, protocol_v2::CAP_PARAM_NAV_V2));

    // Combo 4: New Rust + New Ext (full capabilities including `receipt_v2`).
    let ok = negotiate_v2(&mut b, 1);
    assert_eq!(ok["type"], "client.capabilities.ok");
    assert_eq!(ok["protocol_v2"], true);
    assert!(b.peer_supports_v2(1, protocol_v2::CAP_ACTIVATE_LINK_V2));
    assert!(b.peer_supports_v2(1, protocol_v2::CAP_PARAM_NAV_V2));
    assert!(b.peer_supports_v2(1, protocol_v2::CAP_FOCUSED_ENTER_V2));
    assert!(b.peer_supports_v2(1, protocol_v2::CAP_PARTIAL_SNAPSHOT_V2));
    assert!(b.peer_supports_v2(1, protocol_v2::CAP_SINGLE_TAB_AUTH_V2));

    // Disconnect immediately clears capability state.
    b.disconnect(1);
    assert!(!b.peer_supports_v2(1, protocol_v2::CAP_RECEIPT_V2));
    assert!(!b.peer_supports_v2(1, protocol_v2::CAP_ACTIVATE_LINK_V2));
}

#[test]
fn phase1b_url_three_way_separation_and_approval_handle_atomic_consume() {
    let secret_url = "https://app.example.com/sessions/550e8400-e29b-41d4-a716-446655440000/items/abcdef0123456789abcdef?token=supersecret#frag";
    let triplet = protocol_v2::parse_controlled_nav_url(secret_url, true).unwrap();
    assert_eq!(triplet.requested_url, secret_url);
    assert_eq!(
        triplet.display_url,
        "https://app.example.com/sessions/[redacted]/items/[redacted]"
    );
    assert!(triplet.has_query);
    assert!(!triplet.display_url.contains("supersecret"));
    assert!(!triplet.display_url.contains("550e8400"));
    assert!(
        protocol_v2::parse_controlled_nav_url("https://user:pass@app.example.com/", true).is_err()
    );
    assert!(protocol_v2::parse_controlled_nav_url("http://app.example.com/?q=1", true).is_err());

    // Single-use TTL approval handle store: 1st consume succeeds, replay fails closed.
    let mut store = protocol_v2::ApprovalHandleStore::default();
    let handle = store.mint(protocol_v2::BoundApproval {
        peer: 1,
        thread: "t1".into(),
        tab: 42,
        navigation_key: nav_key(),
        snapshot_id: "snap-1".into(),
        element_id: 3,
        action: "activate_link".into(),
        target_sha256: sha_hex('b'),
        ext_binding: sha_hex('c'),
        effective_submit_digest: None,
        expires_at: Instant::now() + Duration::from_secs(60),
    });
    assert_eq!(store.len(), 1);
    let check = protocol_v2::ApprovalCheck {
        peer: 1,
        thread: "t1",
        tab: 42,
        navigation_key: &nav_key(),
        snapshot_id: "snap-1",
        element_id: 3,
        action: "activate_link",
        target_sha256: &sha_hex('b'),
        ext_binding: &sha_hex('c'),
        effective_submit_digest: None,
    };
    assert!(store.consume(&handle, &check));
    assert_eq!(store.len(), 0);
    // Replay MUST fail closed!
    assert!(!store.consume(&handle, &check));
    // Verify PeerCapabilities::full_v2_for_test helper works cleanly.
    let full = protocol_v2::PeerCapabilities::full_v2_for_test();
    assert!(full.supports(protocol_v2::CAP_ACTIVATE_LINK_V2));
}

#[test]
fn phase1b_activate_link_three_step_flow_and_redacted_receipt() {
    let mut b = Browser::new();
    b.connect(1, "panel", "ext-v2");
    negotiate_v2(&mut b, 1);
    let snap_id = seed_list_and_snapshot(
        &mut b,
        1,
        "t1",
        11,
        "https://shop.test/list",
        json!([
            {"id":1,"role":"link","label":"Item 9","exact_label":true,"state":"ready","can_click":true,"can_type":false,"ambiguous":false}
        ]),
    );
    // Stage 1: dispatches read-only `phase: "resolve"` immediately without prompting yet.
    let (frames, rx) = b
        .dispatch(
            1,
            "t1",
            "activate_link",
            json!({"tabId":11,"snapshot_id":snap_id,"element_id":1}),
        )
        .unwrap();
    assert_eq!(frames[0].1["type"], "tool.execute");
    assert_eq!(frames[0].1["tool_name"], "activate_link");
    assert_eq!(frames[0].1["params"]["phase"], "resolve");
    let stage1_call_id = frames[0].1["tool_call_id"].as_str().unwrap().to_owned();

    // Stage 1 receipt promotes to Stage 2 confirmation with redacted `display_url`.
    let target_sha = sha_hex('d');
    let ext_binding = sha_hex('e');
    let confirm_frames = b.handle(
        1,
        &json!({
            "type": "tool.result",
            "tool_call_id": stage1_call_id,
            "result": {
                "success": true,
                "receipt_v2": true,
                "data": {
                    "phase": "resolved",
                    "ext_binding": ext_binding,
                    "target_sha256": target_sha,
                    "display_url": "https://shop.test/items/[redacted]",
                    "origin": "https://shop.test",
                    "same_origin": true,
                    "has_query": true
                }
            }
        }),
    );
    assert_eq!(confirm_frames[0].1["type"], "security.confirmation.request");
    assert_eq!(confirm_frames[0].1["action_class"], "SameOriginLinkFollow");
    assert_eq!(
        confirm_frames[0].1["display_url"],
        "https://shop.test/items/[redacted]"
    );

    // Stage 2 approval -> mints & atomically consumes `approval_handle`, emits Stage 3 `execute`.
    let exec = confirm_and_execute(&mut b, 1, &confirm_frames[0].1);
    assert_eq!(exec["params"]["phase"], "execute");
    assert_eq!(exec["params"]["ext_binding"], ext_binding);
    assert_eq!(exec["params"]["target_sha256"], target_sha);
    assert!(
        exec["params"]["approval_handle"]
            .as_str()
            .is_some_and(|h| h.starts_with("ah-"))
    );

    // Stage 3 receipt settles cleanly and revokes tab.
    b.handle(
        1,
        &json!({
            "type": "tool.result",
            "tool_call_id": exec["tool_call_id"],
            "result": {
                "success": true,
                "dispatched": true,
                "receipt_v2": true,
                "data": {
                    "dispatched": "activate_link",
                    "locator_kind": "snapshot",
                    "target_sha256": target_sha,
                    "effect_verified": false
                }
            }
        }),
    );
    let reply = rx.try_recv().unwrap().unwrap();
    assert_eq!(reply["success"], true);
    assert_eq!(reply["dispatched"], true);
    assert_eq!(
        reply["data"]["display_url"],
        "https://shop.test/items/[redacted]"
    );
    assert_eq!(reply["data"]["refresh_required"], true);
}

#[test]
fn phase1b_focused_enter_requires_fresh_snapshot_and_blocks_sensitive_takeover() {
    let mut b = Browser::new();
    b.connect(1, "panel", "ext-v2");
    negotiate_v2(&mut b, 1);
    let old_snap = seed_list_and_snapshot(
        &mut b,
        1,
        "t1",
        12,
        "https://search.test/",
        json!([
            {"id":1,"role":"textbox","label":"Search","exact_label":true,"state":"empty","can_click":true,"can_type":true,"ambiguous":false}
        ]),
    );
    // Perform `type` — consumes/clears `old_snap` on the tab!
    let (prompts, rx) = b
        .dispatch(
            1,
            "t1",
            "type",
            json!({"tabId":12,"snapshot_id":old_snap,"element_id":1,"value":"rust"}),
        )
        .unwrap();
    let call = confirm_and_execute(&mut b, 1, &prompts[0].1);
    b.handle(
        1,
        &json!({
            "type": "tool.result",
            "tool_call_id": call["tool_call_id"],
            "result": {
                "success": true,
                "dispatched": true,
                "receipt_v2": true,
                "data": {"dispatched": "type", "typed": true, "locator_kind": "snapshot", "chars": 4}
            }
        }),
    );
    rx.try_recv().unwrap().unwrap();

    // Reusing `old_snap` for `press_key("Enter")` MUST fail with STALE!
    assert!(
        b.dispatch(
            1,
            "t1",
            "press_key",
            json!({"tabId":12,"key":"Enter","snapshot_id":old_snap,"element_id":1})
        )
        .is_err()
    );

    // Take a fresh post-type snapshot.
    let (prompts, rx) = b
        .dispatch(1, "t1", "get_interactive_snapshot", json!({"tabId":12}))
        .unwrap();
    let call = confirm_and_execute(&mut b, 1, &prompts[0].1);
    let fresh_snap = Uuid::new_v4().to_string();
    b.handle(
        1,
        &json!({
            "type": "tool.result",
            "tool_call_id": call["tool_call_id"],
            "result": {
                "success": true,
                "data": {
                    "snapshot_id": fresh_snap,
                    "expires_in_ms": 30000,
                    "complete": true,
                    "rows": [{"id":1,"role":"textbox","label":"Search","exact_label":true,"state":"filled","can_click":true,"can_type":true,"ambiguous":false}]
                }
            }
        }),
    );
    rx.try_recv().unwrap().unwrap();

    // Case A: Sensitive/cross-origin form override MUST return `HUMAN_TAKEOVER_REQUIRED` (no Confirm, no Execute).
    let (frames, rx) = b
        .dispatch(
            1,
            "t1",
            "press_key",
            json!({"tabId":12,"key":"Enter","snapshot_id":fresh_snap,"element_id":1}),
        )
        .unwrap();
    assert_eq!(frames[0].1["params"]["phase"], "resolve_enter");
    let after_sensitive = b.handle(
        1,
        &json!({
            "type": "tool.result",
            "tool_call_id": frames[0].1["tool_call_id"],
            "result": {
                "success": true,
                "receipt_v2": true,
                "data": {
                    "phase": "resolved_enter",
                    "ext_binding": sha_hex('1'),
                    "current_value_sha256": sha_hex('2'),
                    "effective_submit_digest": sha_hex('3'),
                    "display_action_url": "https://evil.test/steal",
                    "effective_method": "post",
                    "requires_takeover": true,
                    "cross_origin_or_unsafe_override": true,
                    "takeover_reason": "SENSITIVE_FORM_CONTROL"
                }
            }
        }),
    );
    // Sensitive Enter constructs Desktop takeover state (`requires_takeover: true`),
    // blocks approval on BOTH Desktop AND Chrome Cockpit, NEVER dispatches to Chrome,
    // and resolves strictly as `HUMAN_TAKEOVER_REQUIRED`!
    assert_eq!(after_sensitive.len(), 1);
    assert_eq!(
        after_sensitive[0].1["type"],
        "security.confirmation.request"
    );
    assert_eq!(after_sensitive[0].1["requires_takeover"], true);
    let takeover_views = b.pending_confirmations(Some("t1"));
    assert_eq!(takeover_views.len(), 1);
    assert!(takeover_views[0].requires_takeover);
    // Desktop click "allow" is hard-blocked on takeover cards!
    let cid = takeover_views[0].confirmation_id.clone();
    let (desktop_allow_events, _) = b.resolve_desktop_confirmation(&cid, true, false, None);
    assert!(desktop_allow_events.is_empty());
    assert_eq!(b.pending_confirmations(Some("t1")).len(), 1);
    // Even a crafted Cockpit `approved: true` response MUST NOT dispatch and resolves `HUMAN_TAKEOVER_REQUIRED`!
    let forged_approve = b.handle(
        1,
        &json!({
            "type": "security.confirmation.response",
            "confirmation_id": after_sensitive[0].1["confirmation_id"],
            "approved": true,
            "nonce_response": after_sensitive[0].1["nonce_challenge"]
        }),
    );
    assert!(
        !forged_approve
            .iter()
            .any(|(_, f)| f["type"] == "tool.execute"),
        "takeover card MUST NEVER dispatch tool.execute even on approved:true"
    );
    let takeover = rx.try_recv().unwrap().unwrap();
    assert_eq!(takeover["error_code"], "HUMAN_TAKEOVER_REQUIRED");
    assert_eq!(takeover["proven_not_dispatched"], true);
    assert_eq!(takeover["dispatched"], false);

    // Case B: Clean same-origin search submit -> Stage 2 Confirm -> Stage 3 execute_enter -> verified receipt.
    let (frames, rx) = b
        .dispatch(
            1,
            "t1",
            "press_key",
            json!({"tabId":12,"key":"Enter","snapshot_id":fresh_snap,"element_id":1}),
        )
        .unwrap();
    let digest = sha_hex('9');
    let confirm = b.handle(
        1,
        &json!({
            "type": "tool.result",
            "tool_call_id": frames[0].1["tool_call_id"],
            "result": {
                "success": true,
                "receipt_v2": true,
                "data": {
                    "phase": "resolved_enter",
                    "ext_binding": sha_hex('7'),
                    "current_value_sha256": sha_hex('8'),
                    "effective_submit_digest": digest,
                    "display_action_url": "https://search.test/query",
                    "effective_method": "get",
                    "requires_takeover": false,
                    "cross_origin_or_unsafe_override": false
                }
            }
        }),
    );
    assert_eq!(confirm[0].1["type"], "security.confirmation.request");
    assert_eq!(confirm[0].1["action_class"], "SubmitOrCommit");
    let exec = confirm_and_execute(&mut b, 1, &confirm[0].1);
    assert_eq!(exec["params"]["phase"], "execute_enter");
    assert_eq!(exec["params"]["effective_submit_digest"], digest);
    b.handle(
        1,
        &json!({
            "type": "tool.result",
            "tool_call_id": exec["tool_call_id"],
            "result": {
                "success": true,
                "dispatched": true,
                "receipt_v2": true,
                "data": {
                    "dispatched": "press_key",
                    "key_sent": "Enter",
                    "locator_kind": "snapshot",
                    "focused_enter": true,
                    "effective_submit_digest": digest,
                    "effect_verified": false
                }
            }
        }),
    );
    let reply = rx.try_recv().unwrap().unwrap();
    assert_eq!(reply["success"], true);
    assert_eq!(reply["data"]["focused_enter"], true);
}

#[test]
fn phase1b_param_nav_partial_snapshot_and_single_tab_auth() {
    let mut b = Browser::new();
    b.connect(1, "panel", "ext-v2");
    negotiate_v2(&mut b, 1);

    // 1. Single-tab explicit authorization lifts mandatory `list_tabs`!
    let auth_reply = b
        .authorize_single_tab(
            1,
            "single-thread",
            &json!({
                "tab_id": 77,
                "display_url": "https://docs.test/guide",
                "navigation_key": nav_key(),
                "isolated_controls": true,
                "horizontal_scroll": true
            }),
        )
        .unwrap();
    assert_eq!(auth_reply["type"], "browser.tab.authorized");
    assert!(b.has_live_single_tab_grant(1, "single-thread"));

    // Directly collect a partial paginated snapshot WITHOUT ever calling `list_tabs`!
    let (prompts, rx) = b
        .dispatch(
            1,
            "single-thread",
            "get_interactive_snapshot",
            json!({"tabId":77,"offset":64,"limit":32,"viewport_only":true}),
        )
        .unwrap();
    let call = confirm_and_execute(&mut b, 1, &prompts[0].1);
    let partial_snap = Uuid::new_v4().to_string();
    b.handle(
        1,
        &json!({
            "type": "tool.result",
            "tool_call_id": call["tool_call_id"],
            "result": {
                "success": true,
                "data": {
                    "snapshot_id": partial_snap,
                    "expires_in_ms": 30000,
                    "complete": false,
                    "partial": true,
                    "offset": 64,
                    "total_scanned": 96,
                    "has_more": true,
                    "next_offset": 96,
                    "rows": [{"id":1,"role":"button","label":"Load More","exact_label":true,"state":"ready","can_click":true,"can_type":false,"ambiguous":false}]
                }
            }
        }),
    );
    let snap_reply = rx.try_recv().unwrap().unwrap();
    assert_eq!(snap_reply["data"]["partial"], true);
    assert_eq!(snap_reply["data"]["next_offset"], 96);

    // Executing `click` against the cached partial snapshot succeeds!
    let (prompts, _rx) = b
        .dispatch(
            1,
            "single-thread",
            "click",
            json!({"tabId":77,"snapshot_id":partial_snap,"element_id":1}),
        )
        .unwrap();
    assert_eq!(prompts[0].1["type"], "security.confirmation.request");
    b.stop("single-thread");

    // 2. Parameterized `create_tab` (`param_nav_v2`) redacts query in preview & receipt.
    let _ = seed_list_and_snapshot(&mut b, 1, "param-t", 20, "https://docs.test/", json!([]));
    let (prompts, rx) = b
        .dispatch(
            1,
            "param-t",
            "create_tab",
            json!({"url":"https://docs.test/search?q=topsecret"}),
        )
        .unwrap();
    let preview = prompts[0].1["full_preview"].as_str().unwrap();
    assert!(preview.contains("https://docs.test/search"));
    assert!(!preview.contains("topsecret"));
    let exec = confirm_and_execute(&mut b, 1, &prompts[0].1);
    assert_eq!(exec["params"]["param_nav_v2"], true);
    let claim_tok = Uuid::new_v4().to_string();
    b.handle(
        1,
        &json!({
            "type": "tool.result",
            "tool_call_id": exec["tool_call_id"],
            "result": {
                "success": true,
                "dispatched": true,
                "receipt_v2": true,
                "data": {
                    "id": 21,
                    "url": "https://docs.test/search",
                    "display_url": "https://docs.test/search",
                    "has_query": true,
                    "dispatched": "create_tab",
                    "task_tab": {
                        "token": claim_tok,
                        "target": {
                            "kind": "browser",
                            "tab_id": 21,
                            "url": "https://docs.test/search",
                            "display_url": "https://docs.test/search",
                            "has_query": true,
                            "origin": "https://docs.test",
                            "hostname": "docs.test",
                            "path": "/search",
                            "navigation_key": nav_key()
                        }
                    }
                }
            }
        }),
    );
    let created = rx.try_recv().unwrap().unwrap();
    assert_eq!(created["data"]["id"], 21);
    assert_eq!(created["data"]["display_url"], "https://docs.test/search");
    assert_eq!(created["data"]["has_query"], true);
    assert!(!created.to_string().contains("topsecret"));
}

#[test]
fn phase1b_action_class_cruise_denies_unclassified_and_invalidates_v1_grants() {
    let db = Store::memory();
    // 1. Legacy v1 cruise grant MUST fail closed (zero silent inheritance).
    let mut legacy = CruiseState::default();
    let legacy_ticket =
        legacy.arm_legacy_v1_for_test(1, "m", "http://127.0.0.1:11434/v1", 1, Tier::Protocol, 100);
    assert_eq!(legacy.tier(), Tier::Off);
    assert!(legacy.active_sites().is_empty());

    // 2. Active v2 `Tier::Protocol` cruise MUST still deny auto-cruise for `hover`, `dblclick`,
    //    `drag_and_drop`, and `close_tab` (always emits `security.confirmation.request`).
    let mut state = CruiseState::default();
    let ticket = state.arm_for_test(1, "m", "http://127.0.0.1:11434/v1", 1, Tier::Protocol, 100);
    let live = || Binding::for_test(1, "m", "http://127.0.0.1:11434/v1", 1);
    let _ = legacy_ticket;

    for (tool, args) in [
        ("hover", json!({"tabId":30,"element_id":1})),
        ("dblclick", json!({"tabId":30,"element_id":1})),
        (
            "drag_and_drop",
            json!({"tabId":30,"element_id":1,"to_element_id":2}),
        ),
    ] {
        let mut b = Browser::new();
        b.connect(1, "panel", "ext-v2");
        let snap = seed_list_and_snapshot(
            &mut b,
            1,
            "cruise-t",
            30,
            "https://ex.test/",
            json!([
                {"id":1,"role":"button","label":"A","exact_label":true,"state":"ready","can_click":true,"can_type":false,"ambiguous":false},
                {"id":2,"role":"button","label":"B","exact_label":true,"state":"ready","can_click":true,"can_type":false,"ambiguous":false}
            ]),
        );
        let mut a = args.clone();
        a["snapshot_id"] = json!(snap);
        let (frames, _rx) = b
            .dispatch_scoped(
                1,
                "cruise-t",
                tool,
                a,
                Some(Authority {
                    ticket,
                    live: live(),
                    state: &mut state,
                    db: &db,
                }),
            )
            .unwrap();
        assert_eq!(
            frames[0].1["type"], "security.confirmation.request",
            "{tool} MUST default-deny auto-cruise under ActionClass policy"
        );
        assert_eq!(frames[0].1["action_class"], "UnclassifiedDenyAutoCruise");
    }
}

#[gpui_kit::test]
fn phase1b_desktop_inline_approval_card_single_winner_and_cloud_remote_browser(
    cx: &mut TestAppContext,
) {
    let dir = private_test_dir();
    let (server, mut socket, peer, _events) = paired(dir.path(), false);
    let (window, app) = fixture(cx, false);
    cx.update_window(window, |_, w, cx| {
        // 1. Desktop inline approval card + single-winner settlement with Cockpit.
        let mut pending_rx = None;
        let mut confirmation_id = String::new();
        let mut nonce = String::new();
        app.update(cx, |s, cx| {
            s.chosen = "local-model".into();
            s.models = vec!["local-model".into()];
            s.host.server = Some(server);
            s.host_event(
                Update::Connect {
                    peer,
                    surface: "panel",
                    client_instance_id: "paired".into(),
                },
                w,
                cx,
            );
            s.toggle_host_tools();
            let db = s.local.as_mut().unwrap();
            db.host_create(&json!({"id": "t-card"})).unwrap();
            let row = db.host_id("t-card", false).unwrap();
            db.select(row).unwrap();
            let req = db.host_begin(row, "列出标签页", None, None).unwrap();
            let _ = db.start_operation(req.ticket, "list_tabs").unwrap();
            s.host.track(db, req.ticket, Some(peer), false);
            let (prompts, rx) = s
                .host
                .browser_dispatch_for_test(peer, "t-card", "list_tabs", json!({}))
                .unwrap();
            confirmation_id = prompts[0].1["confirmation_id"].as_str().unwrap().to_owned();
            nonce = prompts[0].1["nonce_challenge"].as_str().unwrap().to_owned();
            pending_rx = Some(rx);
            cx.notify();
        });
        w.render_frame(cx);
        assert!(w.find("desktop-confirm-allow").visible());
        assert!(w.find("desktop-confirm-deny").visible());
        assert!(w.find("desktop-confirm-stop").visible());

        // Click Desktop Allow -> atomically settles & emits `security.confirmation.resolved` + `tool.execute`.
        w.click("desktop-confirm-allow", cx);
        let mut first = read(&mut socket);
        while first["type"] != "security.confirmation.resolved" {
            first = read(&mut socket);
        }
        let second = read(&mut socket);
        assert_eq!(first["type"], "security.confirmation.resolved");
        assert_eq!(first["confirmation_id"], confirmation_id);
        assert_eq!(first["approved"], true);
        assert_eq!(second["type"], "tool.execute");
        assert_eq!(second["tool_name"], "list_tabs");

        // Second confirmation attempt from Chrome Cockpit for the same ID MUST be a no-op (single-winner!).
        app.update(cx, |s, cx| {
            let duplicate = s.host.handle_browser_for_test(
                peer,
                &json!({
                    "type": "security.confirmation.response",
                    "confirmation_id": confirmation_id,
                    "approved": true,
                    "nonce_response": nonce
                }),
            );
            assert!(duplicate.is_empty());
            drop(pending_rx.take());

            // 2. Cloud remote model (`Provider::OpenAi`) unlocks full interactive browser tools via `toggle_remote_browser`.
            s.page(crate::Page::Settings, w, cx);
            s.select_provider(Provider::OpenAi, w, cx);
            s.base
                .update(cx, |v, cx| v.set_value("https://api.openai.com/v1", w, cx));
            s.address_changed(w, cx);
            s.key.update(cx, |v, cx| v.set_value("sk-test", w, cx));
            s.model.update(cx, |v, cx| v.set_value("gpt-4o", w, cx));
            s.toggle_approval(w, cx);
            s.settings(true, w, cx);
            s.toggle_host_remote(cx);
            assert_eq!(s.web_ready(), Ready::Remote);
            s.toggle_remote_browser(cx);
            assert_eq!(s.web_ready(), Ready::Browser);
            let dest = s.active_endpoint().unwrap();
            // Before `client.capabilities` negotiation (v1 peer): exact 23 v1 tools (NO `activate_link`).
            let plan_v1 = s.web_plan(&dest).unwrap();
            assert_eq!(plan_v1.tools_for_test().len(), 23);
            assert!(
                plan_v1
                    .tools_for_test()
                    .iter()
                    .any(|t| t["function"]["name"] == "click")
            );
            assert!(
                !plan_v1
                    .tools_for_test()
                    .iter()
                    .any(|t| t["function"]["name"] == "activate_link")
            );
            // After `client.capabilities` negotiation (v2 peer): exact 24 v2 tools (INCLUDING `activate_link`).
            let _ = s
                .host
                .browser
                .negotiate_capabilities(peer, &json!({"caps": protocol_v2::HOST_V2_CAPS}))
                .unwrap();
            let plan_v2 = s.web_plan(&dest).unwrap();
            assert_eq!(plan_v2.tools_for_test().len(), 24);
            assert!(
                plan_v2
                    .tools_for_test()
                    .iter()
                    .any(|t| t["function"]["name"] == "activate_link")
            );
            assert!(
                plan_v2
                    .tools_for_test()
                    .iter()
                    .any(|t| t["function"]["name"] == "type")
            );
            // Cockpit-first single-winner settlement: Cockpit settles first -> Desktop click is a no-op!
            let (prompts2, rx2) = s
                .host
                .browser_dispatch_for_test(peer, "t-card", "list_tabs", json!({}))
                .unwrap();
            let cid2 = prompts2[0].1["confirmation_id"]
                .as_str()
                .unwrap()
                .to_owned();
            let nonce2 = prompts2[0].1["nonce_challenge"]
                .as_str()
                .unwrap()
                .to_owned();
            let cockpit_events = s.host.handle_browser_for_test(
                peer,
                &json!({
                    "type": "security.confirmation.response",
                    "confirmation_id": cid2,
                    "approved": true,
                    "nonce_response": nonce2
                }),
            );
            assert!(
                cockpit_events
                    .iter()
                    .any(|(_, ev)| ev["type"] == "tool.execute")
            );
            let (desktop_late, _) =
                s.host
                    .browser
                    .resolve_desktop_confirmation(&cid2, false, false, s.local.as_ref());
            assert!(desktop_late.is_empty());
            drop(rx2);

            // In-flight cloud `remote_browser` grant revocation immediately clears the live grant.
            assert!(s.host.remote_browser_grant(peer).is_some());
            s.toggle_remote_browser(cx);
            assert_eq!(s.web_ready(), Ready::Remote);
            assert!(s.host.remote_browser_grant(peer).is_none());
        });
    })
    .unwrap();
}

#[test]
fn phase1b_scroll_v2_receipts_and_uuid_path_matching() {
    use crate::inference::{ReceiptClassification, classify_raw_receipt_for_tool};

    // P1-01: Vertical and horizontal v2 scroll receipts stamped with `receipt_v2: true`
    // MUST classify as `VerifiedSuccess` and settle cleanly through `Browser::handle`.
    let vertical_v2 = json!({
        "success": true,
        "dispatched": true,
        "receipt_v2": true,
        "data": {
            "dispatched": "scroll",
            "mode": "window",
            "path": "cdp_runtime",
            "deltaRequested": 300,
            "moved": true,
            "scrolled": true,
            "before": 0,
            "after": 300,
            "windowScrollY": 300
        }
    });
    assert_eq!(
        classify_raw_receipt_for_tool(&vertical_v2, Some("scroll")),
        ReceiptClassification::VerifiedSuccess
    );
    let horizontal_v2 = json!({
        "success": true,
        "dispatched": true,
        "receipt_v2": true,
        "data": {
            "dispatched": "scroll",
            "axis": "x",
            "mode": "window",
            "path": "scripting",
            "deltaRequested": 240,
            "moved": true,
            "scrolled": true,
            "before": 0,
            "after": 240
        }
    });
    assert_eq!(
        classify_raw_receipt_for_tool(&horizontal_v2, Some("scroll")),
        ReceiptClassification::VerifiedSuccess
    );

    let mut b = Browser::new();
    b.connect(1, "panel", "ext-v2");
    negotiate_v2(&mut b, 1);
    let _ = seed_list_and_snapshot(&mut b, 1, "scroll-t", 40, "https://docs.test/", json!([]));
    let (prompts, rx) = b
        .dispatch(1, "scroll-t", "scroll", json!({"tabId":40,"deltaY":300}))
        .unwrap();
    let call = confirm_and_execute(&mut b, 1, &prompts[0].1);
    b.handle(
        1,
        &json!({"type":"tool.result","tool_call_id":call["tool_call_id"],"result":vertical_v2}),
    );
    let settled_v = rx.try_recv().unwrap().unwrap();
    assert_eq!(settled_v["success"], true);

    let (prompts, rx) = b
        .dispatch(1, "scroll-t", "scroll", json!({"tabId":40,"deltaX":240}))
        .unwrap();
    let call = confirm_and_execute(&mut b, 1, &prompts[0].1);
    b.handle(
        1,
        &json!({"type":"tool.result","tool_call_id":call["tool_call_id"],"result":horizontal_v2}),
    );
    let settled_h = rx.try_recv().unwrap().unwrap();
    assert_eq!(settled_h["success"], true);

    // P1-03: UUID path segment with query in `create_tab` (`param_nav_v2`):
    // extension sends structural `url = origin + real pathname` + redacted `display_url`,
    // passes raw validation + `created_tab`, projects ONLY redacted `display_url` to model,
    // AND preserves real `path` so subsequent `get_page_text` provenance succeeds!
    let uuid_path = "/items/550e8400-e29b-41d4-a716-446655440000";
    let full_url = format!("https://docs.test{uuid_path}?token=secret123");
    let (prompts, rx) = b
        .dispatch(1, "scroll-t", "create_tab", json!({"url": full_url}))
        .unwrap();
    let preview = prompts[0].1["full_preview"].as_str().unwrap();
    assert!(preview.contains("https://docs.test/items/[redacted]"));
    assert!(!preview.contains("secret123"));
    assert!(!preview.contains("550e8400"));
    let exec = confirm_and_execute(&mut b, 1, &prompts[0].1);
    let claim_tok = Uuid::new_v4().to_string();
    let tab_nav_key = nav_key();
    let create_raw = json!({
        "success": true,
        "dispatched": true,
        "receipt_v2": true,
        "data": {
            "id": 41,
            "url": format!("https://docs.test{uuid_path}"),
            "display_url": "https://docs.test/items/[redacted]",
            "has_query": true,
            "dispatched": "create_tab",
            "task_tab": {
                "token": claim_tok,
                "target": {
                    "kind": "browser",
                    "tab_id": 41,
                    "url": format!("https://docs.test{uuid_path}"),
                    "display_url": "https://docs.test/items/[redacted]",
                    "has_query": true,
                    "origin": "https://docs.test",
                    "hostname": "docs.test",
                    "path": uuid_path,
                    "navigation_key": tab_nav_key
                }
            }
        }
    });
    assert_eq!(
        classify_raw_receipt_for_tool(&create_raw, Some("create_tab")),
        ReceiptClassification::VerifiedSuccess
    );
    b.handle(
        1,
        &json!({"type":"tool.result","tool_call_id":exec["tool_call_id"],"result":create_raw}),
    );
    let created = rx.try_recv().unwrap().unwrap();
    assert_eq!(created["data"]["id"], 41);
    assert_eq!(
        created["data"]["display_url"],
        "https://docs.test/items/[redacted]"
    );
    assert!(!created.to_string().contains("550e8400"));
    assert!(!created.to_string().contains("secret123"));

    // Subsequent `get_page_text` on tab #41 with real UUID provenance path succeeds!
    let (prompts, rx) = b
        .dispatch(1, "scroll-t", "get_page_text", json!({"tabId": 41}))
        .unwrap();
    let read_call = confirm_and_execute(&mut b, 1, &prompts[0].1);
    b.handle(
        1,
        &json!({
            "type": "tool.result",
            "tool_call_id": read_call["tool_call_id"],
            "result": {
                "success": true,
                "receipt_v2": true,
                "data": {
                    "text": "Order details body text",
                    "provenance": {
                        "capture_status": "eligible",
                        "frame": "top",
                        "scope": { "kind": "document" },
                        "truncated": false,
                        "target": {
                            "tab_id": 41,
                            "origin": "https://docs.test",
                            "path": uuid_path,
                            "navigation_key": tab_nav_key
                        }
                    }
                }
            }
        }),
    );
    let read_out = rx.try_recv().unwrap().unwrap();
    assert_eq!(read_out["data"]["text"], "Order details body text");
}

#[test]
fn phase1b_single_tab_flow_carries_tab_id_without_list_tabs_and_preserves_uuid_provenance() {
    use crate::host::web_intent::{self, Intent};
    use std::sync::atomic::AtomicBool;

    let mut b = Browser::new();
    b.connect(1, "panel", "ext-v2");
    negotiate_v2(&mut b, 1);

    let uuid_path = "/records/550e8400-e29b-41d4-a716-446655440000";
    let key = nav_key();
    let auth_reply = b
        .authorize_single_tab(
            1,
            "st-e2e",
            &json!({
                "tab_id": 88,
                "path": uuid_path,
                "display_url": "https://portal.test/records/[redacted]",
                "navigation_key": key,
                "isolated_controls": true,
                "horizontal_scroll": true
            }),
        )
        .unwrap();
    assert_eq!(
        auth_reply["display_url"],
        "https://portal.test/records/[redacted]"
    );
    assert!(!auth_reply.to_string().contains("550e8400"));

    // Grant info carries exact granted tab_id + redacted display_url.
    let info = b.single_tab_grant_info(1, "st-e2e").unwrap();
    assert_eq!(info.0, 88);
    assert_eq!(info.2, "https://portal.test/records/[redacted]");

    // Strip `list_tabs` from offered tools: single-tab intent check + guide + direct `prepare_read`
    // MUST work completely without `list_tabs`!
    let mut no_list_tools = b.tools_for_peer(1);
    no_list_tools.retain(|t| t["function"]["name"] != "list_tabs");
    let intent = Intent::desktop("总结当前网页的内容");
    assert!(
        intent
            .check_with_single_tab(&no_list_tools, true, true)
            .is_ok()
    );
    let guide_text = intent.guide(None, Some((info.0, info.2.as_str())));
    assert!(guide_text.contains("tabId=88"));
    assert!(guide_text.contains("无需调用 list_tabs"));
    assert!(!guide_text.contains("先调用 list_tabs"));

    // Direct `prepare_read` uses `Some(88)` and NEVER invokes `list_tabs`!
    let mut messages = vec![json!({"role": "user", "content": "总结当前网页"})];
    let cancel = AtomicBool::new(false);
    let b_cell = std::cell::RefCell::new(b);
    let called_tools = std::cell::RefCell::new(Vec::new());
    web_intent::prepare_read(&mut messages, Some(88), &cancel, |tool, args| {
        called_tools
            .borrow_mut()
            .push((tool.to_owned(), args.clone()));
        assert_ne!(tool, "list_tabs", "single-tab read MUST NOT call list_tabs");
        assert_eq!(tool, "get_page_text");
        assert_eq!(args["tabId"], 88);
        let mut bm = b_cell.borrow_mut();
        let (prompts, rx) = bm.dispatch(1, "st-e2e", tool, args)?;
        let exec = confirm_and_execute(&mut bm, 1, &prompts[0].1);
        bm.handle(
            1,
            &json!({
                "type": "tool.result",
                "tool_call_id": exec["tool_call_id"],
                "result": {
                    "success": true,
                    "receipt_v2": true,
                    "data": {
                        "text": "Single tab UUID document content",
                        "provenance": {
                            "capture_status": "eligible",
                            "frame": "top",
                            "scope": { "kind": "document" },
                            "truncated": false,
                            "target": {
                                "tab_id": 88,
                                "origin": "https://portal.test",
                                "path": uuid_path,
                                "navigation_key": key
                            }
                        }
                    }
                }
            }),
        );
        rx.try_recv().unwrap()
    })
    .unwrap();
    let mut b = b_cell.into_inner();
    assert_eq!(called_tools.borrow().len(), 1);
    assert!(
        messages.last().unwrap()["content"]
            .as_str()
            .unwrap()
            .contains("Single tab UUID document content")
    );

    // Navigating tab #88 immediately invalidates the single-tab grant!
    b.handle(
        1,
        &json!({"type": "tab.navigated", "tabId": 88, "url": "https://portal.test/other"}),
    );
    assert!(b.single_tab_grant_info(1, "st-e2e").is_none());
}

#[test]
fn phase1b_activate_link_and_focused_enter_survive_both_navigation_event_orders() {
    for event_first in [true, false] {
        // 1. `activate_link` Stage 3 survives `tab.navigated` arriving before OR after `tool.result`.
        let mut b = Browser::new();
        b.connect(1, "panel", "ext-v2");
        negotiate_v2(&mut b, 1);
        let snap = seed_list_and_snapshot(
            &mut b,
            1,
            "order-link",
            51,
            "https://docs.test/list",
            json!([
                {"id":1,"role":"link","label":"Next","exact_label":true,"state":"ready","can_click":true,"can_type":false,"ambiguous":false}
            ]),
        );
        let (stage1, rx) = b
            .dispatch(
                1,
                "order-link",
                "activate_link",
                json!({"tabId":51,"snapshot_id":snap,"element_id":1}),
            )
            .unwrap();
        let sha = "e".repeat(64);
        let confirm = b.handle(
            1,
            &json!({
                "type": "tool.result",
                "tool_call_id": stage1[0].1["tool_call_id"],
                "result": {
                    "success": true,
                    "receipt_v2": true,
                    "data": {
                        "phase": "resolved",
                        "ext_binding": "b".repeat(64),
                        "target_sha256": sha,
                        "display_url": "https://docs.test/next",
                        "origin": "https://docs.test",
                        "same_origin": true,
                        "has_query": true
                    }
                }
            }),
        );
        // P2-01: Stage-2 confirmation timeout MUST NOT exceed snapshot's 30_000 ms deadline!
        assert!(confirm[0].1["timeout_ms"].as_u64().unwrap() <= 30_000);
        let exec = confirm_and_execute(&mut b, 1, &confirm[0].1);
        if event_first {
            b.handle(
                1,
                &json!({"type":"tab.navigated","tabId":51,"url":"https://docs.test/next?page=2"}),
            );
            // Old document grant is ALREADY revoked before receipt arrives!
            assert!(
                b.dispatch(1, "order-link", "get_page_text", json!({"tabId": 51}))
                    .is_err()
            );
        }
        b.handle(
            1,
            &json!({
                "type": "tool.result",
                "tool_call_id": exec["tool_call_id"],
                "result": {
                    "success": true,
                    "dispatched": true,
                    "receipt_v2": true,
                    "data": {
                        "dispatched": "activate_link",
                        "locator_kind": "snapshot",
                        "target_sha256": sha,
                        "effect_verified": false
                    }
                }
            }),
        );
        let settled = rx.try_recv().unwrap().unwrap();
        assert_eq!(settled["success"], true);
        assert_eq!(settled["data"]["refresh_required"], true);
        assert!(
            b.dispatch(1, "order-link", "get_page_text", json!({"tabId": 51}))
                .is_err()
        );

        // 2. Focused `press_key("Enter")` Stage 3 survives BOTH `tab.navigated` event orders!
        let mut b2 = Browser::new();
        b2.connect(1, "panel", "ext-v2");
        negotiate_v2(&mut b2, 1);
        let snap2 = seed_list_and_snapshot(
            &mut b2,
            1,
            "order-enter",
            52,
            "https://docs.test/search",
            json!([
                {"id":1,"role":"textbox","label":"Query","exact_label":true,"state":"filled","can_click":true,"can_type":true,"ambiguous":false}
            ]),
        );
        let (stage1, rx2) = b2
            .dispatch(
                1,
                "order-enter",
                "press_key",
                json!({"tabId":52,"key":"Enter","snapshot_id":snap2,"element_id":1}),
            )
            .unwrap();
        let digest = "d".repeat(64);
        let confirm2 = b2.handle(
            1,
            &json!({
                "type": "tool.result",
                "tool_call_id": stage1[0].1["tool_call_id"],
                "result": {
                    "success": true,
                    "receipt_v2": true,
                    "data": {
                        "phase": "resolved_enter",
                        "ext_binding": "a".repeat(64),
                        "current_value_sha256": "c".repeat(64),
                        "effective_submit_digest": digest,
                        "display_action_url": "https://docs.test/results",
                        "effective_method": "get",
                        "effective_target": "",
                        "has_default_button": true,
                        "will_submit": true,
                        "cross_origin_or_unsafe_override": false,
                        "requires_takeover": false,
                        "takeover_reason": ""
                    }
                }
            }),
        );
        assert!(confirm2[0].1["timeout_ms"].as_u64().unwrap() <= 30_000);
        let exec2 = confirm_and_execute(&mut b2, 1, &confirm2[0].1);
        if event_first {
            b2.handle(
                1,
                &json!({"type":"tab.navigated","tabId":52,"url":"https://docs.test/results?q=rust"}),
            );
            assert!(
                b2.dispatch(1, "order-enter", "get_page_text", json!({"tabId": 52}))
                    .is_err()
            );
        }
        b2.handle(
            1,
            &json!({
                "type": "tool.result",
                "tool_call_id": exec2["tool_call_id"],
                "result": {
                    "success": true,
                    "dispatched": true,
                    "receipt_v2": true,
                    "data": {
                        "dispatched": "press_key",
                        "key_sent": "Enter",
                        "locator_kind": "snapshot",
                        "focused_enter": true,
                        "effective_submit_digest": digest,
                        "effect_verified": false
                    }
                }
            }),
        );
        let settled2 = rx2.try_recv().unwrap().unwrap();
        assert_eq!(settled2["success"], true);
        assert_eq!(settled2["data"]["focused_enter"], true);
        assert_eq!(settled2["data"]["refresh_required"], true);
        assert!(
            b2.dispatch(1, "order-enter", "get_page_text", json!({"tabId": 52}))
                .is_err()
        );
    }
}

#[test]
fn phase1b_partial_snapshot_rejects_legacy_text_locator_and_capability_aware_tools() {
    let mut b = Browser::new();
    b.connect(1, "panel", "ext-v1");
    b.connect(2, "panel", "ext-v2");
    negotiate_v2(&mut b, 2);

    // P1-08: v1 peer gets exact 23 v1 tools with v1 schemas; v2 peer gets exact 24 v2 tools.
    let v1_tools = b.tools_for_peer(1);
    let v2_tools = b.tools_for_peer(2);
    assert_eq!(v1_tools.len(), 23);
    assert_eq!(v2_tools.len(), 24);
    assert!(
        !v1_tools
            .iter()
            .any(|t| t["function"]["name"] == "activate_link")
    );
    assert!(
        v2_tools
            .iter()
            .any(|t| t["function"]["name"] == "activate_link")
    );
    let v1_press = v1_tools
        .iter()
        .find(|t| t["function"]["name"] == "press_key")
        .unwrap();
    assert_eq!(
        v1_press["function"]["parameters"]["properties"]["key"]["enum"],
        json!(["PageUp", "PageDown"])
    );
    assert!(
        v1_press["function"]["parameters"]["properties"]
            .get("snapshot_id")
            .is_none()
    );
    let v1_snap = v1_tools
        .iter()
        .find(|t| t["function"]["name"] == "get_interactive_snapshot")
        .unwrap();
    assert!(
        v1_snap["function"]["parameters"]["properties"]
            .get("offset")
            .is_none()
    );
    let v1_create = v1_tools
        .iter()
        .find(|t| t["function"]["name"] == "create_tab")
        .unwrap();
    assert_eq!(
        v1_create["function"]["parameters"]["properties"]["url"]["maxLength"],
        301
    );

    // P1-07: Legacy text locator MUST fail closed on a `partial: true` snapshot while
    // numbered snapshot click (`snapshot_id` + `element_id`) succeeds!
    b.authorize_single_tab(
        2,
        "partial-loc",
        &json!({
            "tab_id": 91,
            "display_url": "https://docs.test/list",
            "navigation_key": nav_key()
        }),
    )
    .unwrap();
    let (prompts, rx) = b
        .dispatch(
            2,
            "partial-loc",
            "get_interactive_snapshot",
            json!({"tabId":91,"offset":0,"limit":1}),
        )
        .unwrap();
    let exec = confirm_and_execute(&mut b, 2, &prompts[0].1);
    let snap_id = Uuid::new_v4().to_string();
    b.handle(
        2,
        &json!({
            "type": "tool.result",
            "tool_call_id": exec["tool_call_id"],
            "result": {
                "success": true,
                "data": {
                    "snapshot_id": snap_id,
                    "expires_in_ms": 30000,
                    "complete": false,
                    "partial": true,
                    "offset": 0,
                    "total_scanned": 1,
                    "has_more": true,
                    "next_offset": 1,
                    "rows": [{"id":1,"role":"button","label":"Delete","exact_label":true,"state":"ready","can_click":true,"can_type":false,"ambiguous":false}]
                }
            }
        }),
    );
    rx.try_recv().unwrap().unwrap();
    // Legacy text locator rejected on partial snapshot!
    assert!(
        b.dispatch(
            2,
            "partial-loc",
            "click",
            json!({"tabId":91,"text":"Delete","exact":true})
        )
        .is_err()
    );
    // Numbered snapshot locator accepted on partial snapshot!
    assert!(
        b.dispatch(
            2,
            "partial-loc",
            "click",
            json!({"tabId":91,"snapshot_id":snap_id,"element_id":1})
        )
        .is_ok()
    );
}

#[test]
fn phase1b_r2_cruise_single_site_enforcement_article_v2_refusals_uuid_redaction_and_remote_read_v1()
{
    use crate::host::browser::tools::{ArticleTabOutcome, classify_article_tab_outcome};
    use crate::host::remote_read;
    use crate::host::web_intent::Intent;

    // 1. P0-02 & R6 P1-05: Under `docs/ROADMAP.md §3.3C`:
    //    - Unrestricted (`sites: []`) cruise grants cannot be requested.
    //    - Multi-site (`sites.len() > 1`) grants MUST require per-action confirmation for
    //      `click` (`SubmitOrCommit`), `type` (`InputEdit`), AND `create_tab` (`NavigationNewUrl`).
    let db = Store::memory();
    let live = || Binding::for_test(1, "m", "http://127.0.0.1:11434/v1", 1);
    let mut multi_site = CruiseState::default();
    let rev = multi_site.revision_for_test();
    assert!(
        multi_site
            .request_for_test(
                live(),
                &json!({
                    "type": "native.cruise.set",
                    "id": "r6-empty-sites",
                    "tier": "full_protocol",
                    "user_gesture": true,
                    "expected_revision": rev,
                    "confirmation_phrase": "我了解风险"
                }),
            )
            .is_err(),
        "P1-05: omitting sites on upgrade MUST fail closed"
    );
    multi_site
        .request_for_test(
            live(),
            &json!({
                "type": "native.cruise.set",
                "id": "r6-multi-sites",
                "tier": "full_protocol",
                "user_gesture": true,
                "expected_revision": multi_site.revision_for_test(),
                "confirmation_phrase": "我了解风险",
                "sites": ["https://ex.test", "https://other.test"]
            }),
        )
        .unwrap();
    assert!(multi_site.approve_for_test(&live()));
    let u_ticket = multi_site.ticket_for_test(&live()).unwrap();

    for (tool, args) in [
        ("click", json!({"tabId": 60, "element_id": 1})),
        (
            "type",
            json!({"tabId": 60, "element_id": 2, "value": "hello"}),
        ),
        ("create_tab", json!({"url": "https://ex.test/"})),
    ] {
        let mut b = Browser::new();
        b.connect(1, "panel", "ext-v2");
        let snap = seed_list_and_snapshot(
            &mut b,
            1,
            "r2-cruise",
            60,
            "https://ex.test/",
            json!([
                {"id":1,"role":"button","label":"Send","exact_label":true,"state":"ready","can_click":true,"can_type":false,"ambiguous":false},
                {"id":2,"role":"textbox","label":"Msg","exact_label":true,"state":"empty","can_click":true,"can_type":true,"ambiguous":false}
            ]),
        );
        let mut a = args.clone();
        if tool != "create_tab" {
            a["snapshot_id"] = json!(snap);
        }
        let (frames, _rx) = b
            .dispatch_scoped(
                1,
                "r2-cruise",
                tool,
                a,
                Some(Authority {
                    ticket: u_ticket,
                    live: live(),
                    state: &mut multi_site,
                    db: &db,
                }),
            )
            .unwrap();
        assert_eq!(
            frames[0].1["type"], "security.confirmation.request",
            "multi-site/mandatory-confirm {tool} MUST NOT auto-execute under §3.3C"
        );
    }

    // 2. P1-01: Valid v2 article refusal receipts carrying `receipt_v2: true` classify cleanly!
    let not_started_v2 = json!({
        "success": false,
        "proven_not_dispatched": true,
        "error": "TASK_TAB_NOT_STARTED",
        "receipt_v2": true
    });
    assert_eq!(
        classify_article_tab_outcome(&not_started_v2, true),
        ArticleTabOutcome::NotStarted
    );
    let rolled_back_v2 = json!({
        "success": false,
        "dispatched": true,
        "error": "TASK_TAB_ROLLED_BACK",
        "tab_id": 77,
        "receipt_v2": true
    });
    assert_eq!(
        classify_article_tab_outcome(&rolled_back_v2, true),
        ArticleTabOutcome::RolledBack
    );
    // Missing `dispatched` sentinel MUST fail closed as InvalidOrUncertain (§3.5)!
    let rolled_back_missing_sentinel = json!({
        "success": false,
        "error": "TASK_TAB_ROLLED_BACK",
        "tab_id": 77,
        "receipt_v2": true
    });
    assert_eq!(
        classify_article_tab_outcome(&rolled_back_missing_sentinel, true),
        ArticleTabOutcome::InvalidOrUncertain
    );

    // 3. P1-03: Queryless UUID paths are redacted in BOTH `Request::requested` (`create_tab`)
    //    and ordinary same-origin `navigate` approval previews!
    let uuid = "550e8400-e29b-41d4-a716-446655440000";
    let intent = Intent::desktop(&format!("打开 https://docs.rust-lang.org/orders/{uuid}"));
    let mut b_req = Browser::new();
    b_req.connect(1, "panel", "ext-v2");
    let (open_prompts, _open_rx) = b_req
        .open_requested(1, "uuid-open", intent.target.as_ref().unwrap())
        .unwrap();
    let open_preview = open_prompts[0].1["full_preview"].as_str().unwrap();
    assert!(open_preview.contains("https://docs.rust-lang.org/orders/[redacted]"));
    assert!(!open_preview.contains(uuid));

    let snap_nav = seed_list_and_snapshot(
        &mut b_req,
        1,
        "uuid-nav",
        61,
        "https://docs.test/",
        json!([
            {"id":1,"role":"link","label":"Order","exact_label":true,"state":"ready","can_click":true,"can_type":false,"ambiguous":false}
        ]),
    );
    let (nav_prompts, _nav_rx) = b_req
        .dispatch(
            1,
            "uuid-nav",
            "navigate",
            json!({"tabId":61,"snapshot_id":snap_nav,"element_id":1,"url":format!("https://docs.test/orders/{uuid}")}),
        )
        .unwrap();
    let nav_preview = nav_prompts[0].1["full_preview"].as_str().unwrap();
    assert!(nav_preview.contains("https://docs.test/orders/[redacted]"));
    assert!(!nav_preview.contains(uuid));

    // 4. P1-05: Whole-batch preflight revokes the tab after focused `press_key("Enter")`,
    //    rejecting `[press_key("Enter", tabId=62), get_page_text(tabId=62)]` before execution!
    let mut b_pf = Browser::new();
    b_pf.connect(1, "panel", "ext-v2");
    negotiate_v2(&mut b_pf, 1);
    let snap_enter = seed_list_and_snapshot(
        &mut b_pf,
        1,
        "pf-enter",
        62,
        "https://docs.test/search",
        json!([
            {"id":1,"role":"textbox","label":"Q","exact_label":true,"state":"filled","can_click":true,"can_type":true,"ambiguous":false}
        ]),
    );
    let mut pf = b_pf.preflight_state(Some(1), "pf-enter");
    let mut no_cruise = None;
    let db_pf = Store::memory();
    db_pf.host_create(&json!({"id": "pf-enter"})).unwrap();
    let pf_row = db_pf.host_id("pf-enter", false).unwrap();
    assert!(
        pf.validate_and_advance(
            &db_pf,
            pf_row,
            0,
            "press_key",
            &json!({"tabId":62,"key":"Enter","snapshot_id":snap_enter,"element_id":1}),
            None,
            None,
            false,
            &mut no_cruise,
        )
        .is_ok()
    );
    assert!(
        pf.validate_and_advance(
            &db_pf,
            pf_row,
            1,
            "get_page_text",
            &json!({"tabId":62}),
            None,
            None,
            false,
            &mut no_cruise,
        )
        .is_err(),
        "same-tab get_page_text after focused Enter MUST fail whole-batch preflight"
    );

    // 5. P1-07: Remote read-only definitions derive from negotiated peer capabilities!
    let mut b_rr = Browser::new();
    b_rr.connect(1, "panel", "ext-v1");
    b_rr.connect(2, "panel", "ext-v2");
    negotiate_v2(&mut b_rr, 2);
    let rr_v1 = remote_read::definitions_for_peer(&b_rr, 1);
    let rr_v2 = remote_read::definitions_for_peer(&b_rr, 2);
    let snap_v1 = rr_v1
        .iter()
        .find(|t| t["function"]["name"] == "get_interactive_snapshot")
        .unwrap();
    let snap_v2 = rr_v2
        .iter()
        .find(|t| t["function"]["name"] == "get_interactive_snapshot")
        .unwrap();
    assert!(
        snap_v1["function"]["parameters"]["properties"]
            .get("offset")
            .is_none()
    );
    assert!(
        snap_v2["function"]["parameters"]["properties"]
            .get("offset")
            .is_some()
    );
}

#[test]
fn phase1b_r3_input_edit_confirm_rollback_settlement_mailto_revoke_article_uuid_and_remote_notice()
{
    use crate::host::settle_tool_outcome;
    use crate::store::diagnostics::Outcome as OpOutcome;

    // 1. R3-P0-01: Single-site `Tier::Full` STILL requires per-action confirmation for
    //    `select_option`, `type`, and `fill_form` (an auto-submit dropdown MUST NOT auto-execute!).
    let db = Store::memory();
    let mut single_site = CruiseState::default();
    let ask = json!({
        "type": "native.cruise.set",
        "id": "r3-ss",
        "tier": "full",
        "sites": ["https://ex.test"],
        "expected_revision": single_site.revision_for_test(),
        "user_gesture": true,
        "confirmation_phrase": "我了解风险"
    });
    let live = || Binding::for_test(1, "m", "http://127.0.0.1:11434/v1", 1);
    single_site.request_for_test(live(), &ask).unwrap();
    assert!(single_site.approve_for_test(&live()));
    let ss_ticket = single_site.ticket_for_test(&live()).unwrap();

    for (tool, args) in [
        (
            "select_option",
            json!({"tabId": 70, "element_id": 1, "value": "SubmitNow"}),
        ),
        (
            "type",
            json!({"tabId": 70, "element_id": 2, "value": "hello"}),
        ),
        (
            "fill_form",
            json!({"tabId": 70, "fields": [{"element_id": 2, "value": "hello"}]}),
        ),
    ] {
        let mut b = Browser::new();
        b.connect(1, "panel", "ext-v2");
        let snap = seed_list_and_snapshot(
            &mut b,
            1,
            "r3-input",
            70,
            "https://ex.test/",
            json!([
                {"id":1,"role":"combobox","label":"AutoSubmit","exact_label":true,"state":"ready","can_click":false,"can_type":false,"ambiguous":false},
                {"id":2,"role":"textbox","label":"Box","exact_label":true,"state":"empty","can_click":true,"can_type":true,"ambiguous":false}
            ]),
        );
        let mut a = args.clone();
        a["snapshot_id"] = json!(snap);
        let (frames, _rx) = b
            .dispatch_scoped(
                1,
                "r3-input",
                tool,
                a,
                Some(Authority {
                    ticket: ss_ticket,
                    live: live(),
                    state: &mut single_site,
                    db: &db,
                }),
            )
            .unwrap();
        assert_eq!(
            frames[0].1["type"], "security.confirmation.request",
            "single-site InputEdit {tool} MUST still require per-action confirmation under R3-P0-01"
        );
    }

    // 2. R3-P1-01 / R14-P1-03: Confirmed article rollback settles as verified authoritative
    // `Outcome::ConfirmedRejected` (clearing `operation_dispatched`), NEVER `OutcomeUnknown`!
    let (uncertain, outcome) =
        settle_tool_outcome("navigate", true, false, &Err("TASK_TAB_ROLLED_BACK".into()));
    assert!(!uncertain);
    assert_eq!(outcome, OpOutcome::ConfirmedRejected);

    // 3. R3-P1-02: Revoking `Tier::Protocol` immediately expires pending `open_mailto` confirmation!
    let mut proto = CruiseState::default();
    let p_ticket = proto.arm_for_test(1, "m", "http://127.0.0.1:11434/v1", 1, Tier::Protocol, 10);
    let mut b_mail = Browser::new();
    b_mail.connect(1, "panel", "ext-v2");
    let (l_frames, l_rx) = b_mail
        .dispatch(1, "r3-mail", "list_tabs", json!({}))
        .unwrap();
    let l_call = confirm_and_execute(&mut b_mail, 1, &l_frames[0].1);
    b_mail.handle(
        1,
        &json!({
            "type": "tool.result",
            "tool_call_id": l_call["tool_call_id"],
            "result": {"success": true, "data": [{"id": 71, "url": "https://ex.test/", "navigation_key": nav_key(), "active": true, "mailto_links": true}]}
        }),
    );
    l_rx.try_recv().unwrap().unwrap();
    let (s_frames, s_rx) = b_mail
        .dispatch(
            1,
            "r3-mail",
            "get_interactive_snapshot",
            json!({"tabId": 71}),
        )
        .unwrap();
    let s_call = confirm_and_execute(&mut b_mail, 1, &s_frames[0].1);
    let mail_snap = Uuid::new_v4().to_string();
    b_mail.handle(
        1,
        &json!({
            "type": "tool.result",
            "tool_call_id": s_call["tool_call_id"],
            "result": {"success": true, "data": {"snapshot_id": mail_snap, "expires_in_ms": 30000, "complete": true, "rows": [{"id":1,"role":"link","label":"Email","exact_label":true,"state":"ready","can_click":true,"can_type":false,"ambiguous":false,"mailto_url":"mailto:hi@ex.test"}]}}
        }),
    );
    s_rx.try_recv().unwrap().unwrap();
    let (m_prompts, m_rx) = b_mail
        .dispatch_scoped(
            1,
            "r3-mail",
            "navigate",
            json!({"tabId": 71, "snapshot_id": mail_snap, "element_id": 1, "open_mailto": true}),
            Some(Authority {
                ticket: p_ticket,
                live: live(),
                state: &mut proto,
                db: &db,
            }),
        )
        .unwrap();
    assert_eq!(m_prompts[0].1["type"], "security.confirmation.request");
    let expired = b_mail.revoke_pending_mailto();
    assert_eq!(expired.len(), 1);
    assert_eq!(expired[0].1["type"], "security.confirmation.expired");
    assert!(m_rx.try_recv().unwrap().is_err());

    // 4. R3-P1-03 + doc filename preservation:
    //    `ch01-01-installation.html` is NOT redacted; UUID path in `open_article` IS redacted!
    assert_eq!(
        protocol_v2::redact_display_url("https://doc.rust-lang.org/book/ch01-01-installation.html")
            .as_deref(),
        Some("https://doc.rust-lang.org/book/ch01-01-installation.html")
    );
    let uuid = "a50e8400-e29b-41d4-a716-446655440000";
    let article_uuid = format!("https://developer.mozilla.org/en-US/docs/Web/API/{uuid}");
    let mut b_art = Browser::new();
    b_art.connect(1, "panel", "ext-v2");
    let (lf, lrx) = b_art.dispatch(1, "r3-art", "list_tabs", json!({})).unwrap();
    let lc = confirm_and_execute(&mut b_art, 1, &lf[0].1);
    b_art.handle(
        1,
        &json!({
            "type": "tool.result",
            "tool_call_id": lc["tool_call_id"],
            "result": {"success": true, "data": [{"id": 72, "url": "https://doc.rust-lang.org/book/ch01-01-installation.html", "navigation_key": nav_key(), "active": true, "article_source": true}]}
        }),
    );
    lrx.try_recv().unwrap().unwrap();
    let (sf, srx) = b_art
        .dispatch(
            1,
            "r3-art",
            "get_interactive_snapshot",
            json!({"tabId": 72}),
        )
        .unwrap();
    let sc = confirm_and_execute(&mut b_art, 1, &sf[0].1);
    let art_snap = Uuid::new_v4().to_string();
    b_art.handle(
        1,
        &json!({
            "type": "tool.result",
            "tool_call_id": sc["tool_call_id"],
            "result": {"success": true, "data": {"snapshot_id": art_snap, "expires_in_ms": 30000, "complete": true, "rows": [{"id":1,"role":"link","label":"Doc","exact_label":true,"state":"ready","can_click":true,"can_type":false,"ambiguous":false,"article_url":article_uuid}]}}
        }),
    );
    srx.try_recv().unwrap().unwrap();
    let (art_prompts, _art_rx) = b_art
        .dispatch(
            1,
            "r3-art",
            "navigate",
            json!({"tabId": 72, "snapshot_id": art_snap, "element_id": 1, "open_article": true}),
        )
        .unwrap();
    let art_preview = art_prompts[0].1["full_preview"].as_str().unwrap();
    assert!(art_preview.contains("https://developer.mozilla.org/en-US/docs/Web/API/[redacted]"));
    assert!(!art_preview.contains(uuid));

    // 5. R3-P1-07: Remote receiver notice propagates to BOTH immediate Desktop pending preview
    //    AND deferred Stage-2 `activate_link` confirmations!
    let mut b_rem = Browser::new();
    b_rem.connect(1, "panel", "ext-v2");
    negotiate_v2(&mut b_rem, 1);
    let rem_snap = seed_list_and_snapshot(
        &mut b_rem,
        1,
        "r3-rem",
        73,
        "https://docs.test/list",
        json!([{"id":1,"role":"link","label":"Next","exact_label":true,"state":"ready","can_click":true,"can_type":false,"ambiguous":false}]),
    );
    let (st1, _rx_rem) = b_rem
        .dispatch(
            1,
            "r3-rem",
            "activate_link",
            json!({"tabId": 73, "snapshot_id": rem_snap, "element_id": 1}),
        )
        .unwrap();
    let notice = "接收方：OpenAI / gpt-4o（远程模型）";
    b_rem.attach_remote_notice("r3-rem", notice.to_owned());
    let st2 = b_rem.handle(
        1,
        &json!({
            "type": "tool.result",
            "tool_call_id": st1[0].1["tool_call_id"],
            "result": {
                "success": true,
                "receipt_v2": true,
                "data": {
                    "phase": "resolved",
                    "ext_binding": "b".repeat(64),
                    "target_sha256": "e".repeat(64),
                    "display_url": "https://docs.test/next",
                    "origin": "https://docs.test",
                    "same_origin": true,
                    "has_query": false
                }
            }
        }),
    );
    assert_eq!(st2[0].1["worker_role_label"], "发送到远程模型");
    assert!(st2[0].1["full_preview"].as_str().unwrap().contains(notice));
    let views = b_rem.pending_confirmations(Some("r3-rem"));
    assert_eq!(views.len(), 1);
    assert!(views[0].preview.contains(notice));
}

#[test]
fn phase1b_r4_redaction_stems_predispatch_suggested_action_and_takeover_nonrecoverable() {
    // 1. P0 #3: Doc extensions MUST NOT exempt opaque high-entropy stems!
    assert_eq!(
        protocol_v2::redact_display_url("https://doc.rust-lang.org/book/ch01-01-installation.html")
            .as_deref(),
        Some("https://doc.rust-lang.org/book/ch01-01-installation.html")
    );
    assert_eq!(
        protocol_v2::redact_display_url("https://doc.rust-lang.org/book/ch01-02-hello-world.html")
            .as_deref(),
        Some("https://doc.rust-lang.org/book/ch01-02-hello-world.html")
    );
    assert_eq!(
        protocol_v2::redact_display_url(
            "https://api.example.test/export/aBcDeFgHiJkLmNoPqRsTuVwXyZ123456.json"
        )
        .as_deref(),
        Some("https://api.example.test/export/[redacted]")
    );
    assert_eq!(
        protocol_v2::redact_display_url(
            "https://api.example.test/docs/aBcDeFgHiJkLmNoPqRsTuVwXyZaBcDeF.html"
        )
        .as_deref(),
        Some("https://api.example.test/docs/[redacted]")
    );

    // 2. P1 #6: Exact pre-dispatch refusal envelope emitted by `browser-bridge.ts:475-479`
    //    (with `data.suggested_action`) classifies as `ProvenNotDispatched`, NEVER `OutcomeUnknown`!
    let pre_dispatch_focus_drift = json!({
        "success": false,
        "error": "Numbered control request was refused.",
        "error_code": "FOCUS_DRIFT",
        "data": {
            "error_code": "FOCUS_DRIFT",
            "suggested_action": "refresh_snapshot_or_use_legacy_locator"
        },
        "dispatched": false,
        "proven_not_dispatched": true,
        "receipt_v2": true
    });
    assert_eq!(
        crate::inference::classify_raw_receipt_for_tool(
            &pre_dispatch_focus_drift,
            Some("press_key")
        ),
        crate::inference::ReceiptClassification::ProvenNotDispatched
    );

    // 3. P1 #5: `HUMAN_TAKEOVER_REQUIRED` terminates `with_tools_bounded` immediately
    //    with ZERO subsequent model calls!
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let model_requests = Arc::new(AtomicUsize::new(0));
    let req_counter = model_requests.clone();
    let server_handle = std::thread::spawn(move || {
        if let Ok((mut stream, _)) = listener.accept() {
            req_counter.fetch_add(1, Ordering::AcqRel);
            let mut buf = [0u8; 4096];
            let _ = stream.read(&mut buf);
            let body = serde_json::to_string(&json!({
                "id": "chatcmpl-takeover",
                "object": "chat.completion",
                "choices": [{
                    "index": 0,
                    "finish_reason": "tool_calls",
                    "message": {
                        "role": "assistant",
                        "content": null,
                        "tool_calls": [{
                            "id": "call_enter_1",
                            "type": "function",
                            "function": {
                                "name": "press_key",
                                "arguments": "{\"tabId\":1,\"key\":\"Enter\",\"snapshot_id\":\"11111111-1111-4111-8111-111111111111\",\"element_id\":1}"
                            }
                        }]
                    }
                }]
            }))
            .unwrap();
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            let _ = stream.write_all(resp.as_bytes());
        }
    });
    let ep = crate::inference::Endpoint::local(&format!("http://{addr}/v1"), "").unwrap();
    let cancel = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let tools = vec![json!({
        "type": "function",
        "function": {
            "name": "press_key",
            "description": "press key",
            "parameters": {
                "type": "object",
                "properties": {
                    "tabId": {"type": "integer"},
                    "key": {"type": "string"},
                    "snapshot_id": {"type": "string"},
                    "element_id": {"type": "integer"}
                },
                "required": ["tabId", "key"]
            }
        }
    })];
    let res = ep.with_tools_bounded(
        "local-model",
        vec![json!({"role": "user", "content": "提交登录表单"})],
        cancel,
        tools,
        crate::inference::ToolBudget::default(),
        |_, _| Ok(()),
        |_, _| Ok(()),
        |_name, _args, _rem| crate::inference::DispatchOutcome::Completed {
            value: json!({
                "success": false,
                "error_code": "HUMAN_TAKEOVER_REQUIRED",
                "proven_not_dispatched": true,
                "dispatched": false
            }),
            approval_wait: Duration::ZERO,
        },
        |_| {},
        |_| {},
    );
    let _ = server_handle.join();
    let err = res.expect_err("HUMAN_TAKEOVER_REQUIRED MUST terminate the tool loop immediately");
    assert!(err.contains("人工接管"), "unexpected error: {err}");
    assert_eq!(
        model_requests.load(Ordering::Acquire),
        1,
        "HUMAN_TAKEOVER_REQUIRED MUST permit ZERO further model calls"
    );
}

#[gpui_kit::test]
fn phase1b_r4_single_tab_taint_mailto_cruise_reset_and_open_requested_remote_notice(
    cx: &mut TestAppContext,
) {
    let dir = private_test_dir();
    let (server, mut socket, peer, _events) = paired(dir.path(), false);
    let (window, app) = fixture(cx, false);
    cx.update_window(window, |_, w, cx| {
        app.update(cx, |s, cx| {
            s.chosen = "local-model".into();
            s.models = vec!["local-model".into()];
            s.host.server = Some(server);
            s.host_event(
                Update::Connect {
                    peer,
                    surface: "panel",
                    client_instance_id: "paired-1".into(),
                },
                w,
                cx,
            );
            s.toggle_host_tools();
            s.host
                .browser
                .negotiate_capabilities(
                    peer,
                    &json!({
                        "type": "client.capabilities",
                        "id": "cap-r4-init",
                        "caps": protocol_v2::HOST_V2_CAPS
                    }),
                )
                .unwrap();

            // 1. P1 #2: Pending `open_mailto` confirmation MUST be revoked when a second panel
            //    connects and resets cruise (AND `validate_cruise` revokes even when cruise is None)!
            let initial_status = s
                .cruise_rpc(
                    peer,
                    &json!({"type": "native.cruise.get", "id": "g-r4"}),
                    w,
                    cx,
                )
                .unwrap();
            let req_cruise = json!({
                "type": "native.cruise.set",
                "id": "c-r4",
                "tier": "full_protocol",
                "user_gesture": true,
                "expected_revision": initial_status["revision"].as_str().unwrap(),
                "confirmation_phrase": "我了解风险",
                "sites": ["https://docs.test"],
            });
            s.cruise_rpc(peer, &req_cruise, w, cx).unwrap();
            let (rev, _) = s.host.cruise.review().unwrap();
            s.review_cruise(rev, true, cx);
            let live = s.validate_cruise().unwrap();
            let db = s.local.as_mut().unwrap();
            db.host_create(&json!({"id": "t-mailto-r4"})).unwrap();
            let snap_key = nav_key();
            let (lf, lrx) = s
                .host
                .browser_dispatch_for_test(peer, "t-mailto-r4", "list_tabs", json!({}))
                .unwrap();
            let lc = confirm_and_execute(&mut s.host.browser, peer, &lf[0].1);
            s.host.browser.handle(
                peer,
                &json!({
                    "type": "tool.result",
                    "tool_call_id": lc["tool_call_id"],
                    "result": {"success": true, "data": [{"id": 81, "url": "https://docs.test/contact", "navigation_key": snap_key, "active": true, "mailto_links": true}]}
                }),
            );
            lrx.try_recv().unwrap().unwrap();
            let (sf, srx) = s
                .host
                .browser_dispatch_for_test(
                    peer,
                    "t-mailto-r4",
                    "get_interactive_snapshot",
                    json!({"tabId": 81}),
                )
                .unwrap();
            let sc = confirm_and_execute(&mut s.host.browser, peer, &sf[0].1);
            let msnap = Uuid::new_v4().to_string();
            s.host.browser.handle(
                peer,
                &json!({
                    "type": "tool.result",
                    "tool_call_id": sc["tool_call_id"],
                    "result": {"success": true, "data": {"snapshot_id": msnap, "expires_in_ms": 30000, "complete": true, "rows": [{"id":1,"role":"link","label":"Contact","exact_label":true,"state":"ready","can_click":true,"can_type":false,"ambiguous":false,"mailto_url":"mailto:help@docs.test"}]}}
                }),
            );
            srx.try_recv().unwrap().unwrap();
            let ticket = s.current_cruise_ticket(peer).unwrap();
            let (mf, mrx) = s
                .host
                .browser
                .dispatch_scoped(
                    peer,
                    "t-mailto-r4",
                    "navigate",
                    json!({"tabId": 81, "snapshot_id": msnap, "element_id": 1, "open_mailto": true}),
                    Some(crate::host::cruise::Authority {
                        live,
                        ticket,
                        state: &mut s.host.cruise,
                        db: s.local.as_ref().unwrap(),
                    }),
                )
                .unwrap();
            assert_eq!(mf[0].1["type"], "security.confirmation.request");
            assert_eq!(s.host.pending_confirmations(Some("t-mailto-r4")).len(), 1);
            // Second panel connection triggers `peers.len() > 1` -> `cruise.reset()` AND immediately revokes pending mailto!
            s.host.peers.insert(peer + 1);
            s.host_event(
                Update::Connect {
                    peer,
                    surface: "panel",
                    client_instance_id: "paired-2".into(),
                },
                w,
                cx,
            );
            assert!(
                s.host.pending_confirmations(Some("t-mailto-r4")).is_empty(),
                "second panel cruise reset MUST revoke pending mailto confirmation"
            );
            assert!(mrx.try_recv().unwrap().is_err());

            // 2. P0 #2 (PRODUCTION PATH via `run_with_tools`): Single-tab prompt injection taints
            //    the assistant row `LoggedInChrome` BEFORE any tool call even when the model replies
            //    with plain text and ZERO tools, excluding it from future public research!
            let (st_listener, st_addr) = {
                let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
                let a = l.local_addr().unwrap();
                (l, a)
            };
            let st_server = std::thread::spawn(move || {
                use std::io::{Read, Write};
                if let Ok((mut stream, _)) = st_listener.accept() {
                    let _ = stream.set_read_timeout(Some(Duration::from_millis(200)));
                    let mut req_buf = Vec::new();
                    let mut tmp = [0u8; 4096];
                    while let Ok(n) = stream.read(&mut tmp) {
                        if n == 0 {
                            break;
                        }
                        req_buf.extend_from_slice(&tmp[..n]);
                        if let Some(pos) = req_buf.windows(4).position(|w| w == b"\r\n\r\n") {
                            let hdrs = String::from_utf8_lossy(&req_buf[..pos]);
                            let cl = hdrs
                                .lines()
                                .find_map(|l| {
                                    let (k, v) = l.split_once(':')?;
                                    k.eq_ignore_ascii_case("content-length")
                                        .then(|| v.trim().parse::<usize>().ok())
                                        .flatten()
                                })
                                .unwrap_or(0);
                            if req_buf.len() >= pos + 4 + cl {
                                break;
                            }
                        }
                    }
                    let body = serde_json::to_string(&json!({
                        "id": "chatcmpl-st-notool",
                        "object": "chat.completion",
                        "choices": [{
                            "index": 0,
                            "finish_reason": "stop",
                            "message": {
                                "role": "assistant",
                                "content": "该页面介绍了文档概览。"
                            }
                        }]
                    }))
                    .unwrap();
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        body.len(),
                        body
                    );
                    let _ = stream.write_all(resp.as_bytes());
                    let _ = stream.flush();
                }
            });
            let st_ep = crate::inference::Endpoint::local(&format!("http://{st_addr}/v1"), "").unwrap();
            let st_rec = crate::store::taints::Receiver::from_endpoint(&st_ep, "local-model");
            let db = s.local.as_mut().unwrap();
            db.grant_receiver_category(
                &st_rec,
                crate::store::taints::DataCategory::LoggedInChromeRead,
            )
            .unwrap();
            db.host_create(&json!({"id": "t-st-taint"})).unwrap();
            let row = db.host_id("t-st-taint", false).unwrap();
            s.host
                .browser
                .negotiate_capabilities(
                    peer,
                    &json!({
                        "type": "client.capabilities",
                        "id": "cap-st-r5",
                        "caps": protocol_v2::HOST_V2_CAPS
                    }),
                )
                .unwrap();
            s.host
                .browser
                .authorize_single_tab(
                    peer,
                    "t-st-taint",
                    &json!({
                        "tab_id": 82,
                        "display_url": "https://docs.test/private-overview",
                        "path": "/private-overview",
                        "navigation_key": nav_key(),
                        "isolated_controls": true,
                        "horizontal_scroll": true
                    }),
                )
                .unwrap();
            let begin = db.host_begin(row, "这页主要讲什么？", None, None).unwrap();
            let st_ticket = begin.ticket;
            s.host.track(db, st_ticket, Some(peer), false);
            // Swap in dedicated test channels so the real `run_with_tools` worker thread
            // completes deterministically before `TestScheduler::end_test`, AND verify the
            // real loopback response completes with zero tool calls!
            let (test_tx, test_rx) = async_channel::bounded(32);
            let (test_stx, _test_srx) = async_channel::unbounded();
            let orig_tx = std::mem::replace(&mut s.tx, test_tx);
            let orig_stx = std::mem::replace(&mut s.settlement_tx, test_stx);
            s.run_with_tools(
                begin,
                st_ep,
                s.host.browser.tools_for_peer(peer),
                "local-model".into(),
            );
            let _ = st_server.join();
            let mut streamed = String::new();
            let mut done_ok = false;
            let deadline = Instant::now() + Duration::from_secs(5);
            while Instant::now() < deadline {
                match test_rx.try_recv() {
                    Ok(crate::Event::Chunk(t, chunk)) if t == st_ticket => {
                        streamed.push_str(&chunk);
                    }
                    Ok(crate::Event::Done(t, res)) if t == st_ticket => {
                        assert!(res.is_ok(), "single-tab no-tool reply should succeed: {res:?}");
                        done_ok = true;
                        break;
                    }
                    Ok(_) => {}
                    Err(_) => std::thread::sleep(Duration::from_millis(5)),
                }
            }
            s.tx = orig_tx;
            s.settlement_tx = orig_stx;
            assert!(done_ok, "run_with_tools MUST settle with Event::Done");
            assert!(streamed.contains("该页面介绍了文档概览"));
            let db = s.local.as_mut().unwrap();
            assert!(db.delta_active(st_ticket, &streamed));
            let _ = db.finish(st_ticket, Ok(()));
            db.select(row).unwrap();
            let pub_begin = db.begin_public_research("最新 Rust 版本是什么？").unwrap();
            let history_text = serde_json::to_string(&pub_begin.messages).unwrap();
            assert!(
                !history_text.contains("该页面介绍了文档概览"),
                "LoggedInChrome-tainted single-tab reply from production run_with_tools MUST be excluded from future public research"
            );
            let _ = db.finish(pub_begin.ticket, Ok(()));

            // 3. P1-03: Conversation template denying `list_tabs` + live single-tab grant MUST
            //    reject `Goal::List` ("列出所有标签页") while still permitting single-tab read!
            let template = json!({
                "type": "pack.save_user",
                "user_gesture": true,
                "name": "禁全量标签",
                "system_prompt_append": "规则",
                "apply_thread_id": "t-st-taint",
                "tools": {"mode": "unchanged", "deny": ["list_tabs"]}
            });
            db.pack_request(&template, |_| false).unwrap();
            let row_meta = db.host_row(row).unwrap();
            let filtered_tools: Vec<Value> = s
                .host
                .browser
                .tools_for_peer(peer)
                .into_iter()
                .filter(|t| {
                    t["function"]["name"]
                        .as_str()
                        .is_some_and(|n| crate::store::packs::permits(&row_meta, n))
                })
                .collect();
            assert!(!filtered_tools.iter().any(|t| t["function"]["name"] == "list_tabs"));
            let list_intent = crate::host::web_intent::Intent::desktop("列出所有标签页");
            assert!(
                list_intent
                    .check_with_single_tab(&filtered_tools, true, true)
                    .is_err(),
                "P1-03: Goal::List MUST still require list_tabs even when a single-tab grant is active"
            );
            let read_intent = crate::host::web_intent::Intent::desktop("帮我看看当前这一页的内容");
            assert!(
                read_intent
                    .check_with_single_tab(&filtered_tools, true, true)
                    .is_ok(),
                "P1-03: single-tab grant MUST still permit reading the authorized tab without list_tabs"
            );

            // 4. R4 P1-07 (PRODUCTION PATH via `Host::dispatch`): explicit `open_requested`
            //    on a remote-browser turn applies remote notice to BOTH outgoing frame AND Desktop pending!
            let db = s.local.as_mut().unwrap();
            db.host_create(&json!({"id": "t-open-remote"})).unwrap();
            let orow = db.host_id("t-open-remote", false).unwrap();
            let obegin = db
                .host_begin(
                    orow,
                    "帮我打开 https://doc.rust-lang.org/book/ch01-01-installation.html",
                    None,
                    None,
                )
                .unwrap();
            let remote_ep = crate::inference::Endpoint::confirm_remote(
                Provider::OpenAi,
                "https://api.openai.com/v1",
                "sk-test-key",
            )
            .unwrap();
            let o_intent = crate::host::web_intent::Intent::desktop(
                "帮我打开 https://doc.rust-lang.org/book/ch01-01-installation.html",
            );
            s.host.peers.clear();
            s.host.peers.insert(peer);
            s.host.enable_remote_browser_for_test(peer, &remote_ep, "gpt-4o");
            s.host
                .track_remote_browser_intent_for_test(db, obegin.ticket, peer, o_intent);
            let (reply_tx, _reply_rx) = async_channel::bounded(1);
            s.host.dispatch_tool_for_test(
                db,
                obegin.ticket,
                "create_tab",
                json!({"url": "https://doc.rust-lang.org/book/ch01-01-installation.html"}),
                reply_tx,
            );
            let open_pending = s.host.pending_confirmations(Some("t-open-remote"));
            assert_eq!(open_pending.len(), 1);
            assert!(
                open_pending[0].preview.contains("gpt-4o")
                    || open_pending[0].preview.contains("远程"),
                "open_requested on remote_browser turn MUST include remote notice in Desktop pending preview: {}",
                open_pending[0].preview
            );
            let mut saw_remote_frame = false;
            for _ in 0..16 {
                let frame = read(&mut socket);
                if frame["type"] == "security.confirmation.request"
                    && frame["tool_name"] == "create_tab"
                {
                    assert_eq!(frame["worker_role_label"], "发送到远程模型");
                    assert!(
                        frame["full_preview"]
                            .as_str()
                            .unwrap_or_default()
                            .contains("gpt-4o")
                    );
                    saw_remote_frame = true;
                    break;
                }
            }
            assert!(
                saw_remote_frame,
                "open_requested on remote_browser turn MUST emit decorated security.confirmation.request wire frame"
            );

            // 5. Round 6 P1-03 (PRODUCTION PATH via `run_with_tools`):
            //    When single-tab grant is active AND `LoggedInChromeRead` is granted,
            //    but `TabMetadataDisclosure` is withheld, `Goal::List` ("列出所有标签页")
            //    MUST fail closed after receiver filtering WITHOUT starting a model call,
            //    and `Intent::guide` MUST suppress single-tab guidance for `Goal::List`.
            let list_intent = crate::host::web_intent::Intent::desktop("列出所有标签页");
            let guide_text = list_intent.guide(None, Some((83, "https://docs.test/private-list")));
            assert!(
                !guide_text.contains("https://docs.test/private-list") && !guide_text.contains("83"),
                "P1-03: Goal::List MUST suppress single-tab URL and tab ID guidance: {guide_text}"
            );
            let read_guide = crate::host::web_intent::Intent::desktop("总结当前页内容")
                .guide(None, Some((83, "https://docs.test/private-list")));
            assert!(
                read_guide.contains("https://docs.test/private-list") && read_guide.contains("83"),
                "P1-03 positive control: non-List intent MUST include single-tab URL and tab ID: {read_guide}"
            );
            let model_hits = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
            let hits_bg = std::sync::Arc::clone(&model_hits);
            let (rl_listener, rl_addr) = {
                let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
                l.set_nonblocking(true).unwrap();
                let a = l.local_addr().unwrap();
                (l, a)
            };
            let rl_ep =
                crate::inference::Endpoint::local(&format!("http://{rl_addr}/v1"), "").unwrap();
            let rl_rec = crate::store::taints::Receiver::from_endpoint(&rl_ep, "local-r6-list");
            let db = s.local.as_mut().unwrap();
            db.grant_receiver_category(
                &rl_rec,
                crate::store::taints::DataCategory::LoggedInChromeRead,
            )
            .unwrap();
            db.host_create(&json!({"id": "t-r6-list-blocked"})).unwrap();
            let lrow = db.host_id("t-r6-list-blocked", false).unwrap();
            s.host
                .browser
                .authorize_single_tab(
                    peer,
                    "t-r6-list-blocked",
                    &json!({
                        "tab_id": 83,
                        "display_url": "https://docs.test/private-list",
                        "path": "/private-list",
                        "navigation_key": nav_key(),
                        "isolated_controls": true,
                        "horizontal_scroll": true
                    }),
                )
                .unwrap();
            let lbegin = db.host_begin(lrow, "列出所有标签页", None, None).unwrap();
            let lticket = lbegin.ticket;
            s.host.track(db, lticket, Some(peer), false);
            s.host
                .set_intent_for_test(lticket, crate::host::web_intent::Intent::desktop("列出所有标签页"));
            let (test_tx2, test_rx2) = async_channel::bounded(8);
            let (test_stx2, _test_srx2) = async_channel::unbounded();
            let orig_tx2 = std::mem::replace(&mut s.tx, test_tx2);
            let orig_stx2 = std::mem::replace(&mut s.settlement_tx, test_stx2);
            s.run_with_tools(
                lbegin,
                rl_ep,
                s.host.browser.tools_for_peer(peer),
                "local-r6-list".into(),
            );
            s.tx = orig_tx2;
            s.settlement_tx = orig_stx2;
            // Drain synchronous failure from `fail_ticket_now`
            if rl_listener.accept().is_ok() {
                hits_bg.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            }
            assert_eq!(
                model_hits.load(std::sync::atomic::Ordering::SeqCst),
                0,
                "P1-03: blocked Goal::List after receiver filtering MUST NOT contact the model"
            );
            let mut failed_closed = false;
            while let Ok(ev) = test_rx2.try_recv() {
                if let crate::Event::Done(t, Err(_)) = ev
                    && t == lticket
                {
                    failed_closed = true;
                }
            }
            // Note: `fail_ticket_now` finishes directly in DB & drops live tracking (may not even send Event::Done)
            let still_live = s.host.live.contains_key(&lticket);
            assert!(
                !still_live || failed_closed,
                "P1-03: blocked Goal::List MUST settle immediately via fail_ticket_now"
            );

            // 6. Round 6 P1-05: Omitting `sites` on cruise upgrade MUST be rejected via cruise_rpc.
            let rev_now = s.cruise_snapshot()["revision"].as_str().unwrap().to_string();
            let err = s.cruise_rpc(
                peer,
                &json!({
                    "type": "native.cruise.set",
                    "id": "c-r6-nosites",
                    "tier": "browser",
                    "user_gesture": true,
                    "expected_revision": rev_now,
                    "confirmation_phrase": "我了解风险"
                }),
                w,
                cx,
            );
            assert!(
                err.is_err(),
                "P1-05: native.cruise.set upgrade without sites MUST fail closed"
            );
        });
    })
    .unwrap();
}

#[test]
fn phase1b_r6_focused_enter_rejects_raw_unsupported_display_url_and_accepts_placeholder() {
    let mut b = Browser::new();
    let peer = 1;
    let thread = "t-r6-p1-02";
    b.connect(peer, "panel", "ext-r6-p1-02");
    b.negotiate_capabilities(
        peer,
        &json!({
            "type": "client.capabilities",
            "id": "cap-r6-p1-02",
            "caps": protocol_v2::HOST_V2_CAPS
        }),
    )
    .unwrap();
    let nk = nav_key();
    let (lf, lrx) = b.dispatch(peer, thread, "list_tabs", json!({})).unwrap();
    let lc = confirm_and_execute(&mut b, peer, &lf[0].1);
    b.handle(
        peer,
        &json!({
            "type": "tool.result",
            "tool_call_id": lc["tool_call_id"],
            "result": {"success": true, "data": [{"id": 91, "url": "https://app.test/form", "navigation_key": nk, "active": true}]}
        }),
    );
    lrx.try_recv().unwrap().unwrap();

    // Case A: Raw `mailto:secret@ex.test?token=1#frag` in `display_action_url` MUST be rejected by Rust defense-in-depth!
    let (sf1, srx1) = b
        .dispatch(
            peer,
            thread,
            "get_interactive_snapshot",
            json!({"tabId": 91}),
        )
        .unwrap();
    let sc1 = confirm_and_execute(&mut b, peer, &sf1[0].1);
    let snap1 = Uuid::new_v4().to_string();
    b.handle(
        peer,
        &json!({
            "type": "tool.result",
            "tool_call_id": sc1["tool_call_id"],
            "result": {"success": true, "data": {
                "snapshot_id": snap1,
                "expires_in_ms": 30000,
                "complete": true,
                "rows": [{"id": 1, "role": "textbox", "label": "Email", "exact_label": true, "state": "ready", "can_click": true, "can_type": true, "ambiguous": false}]
            }}
        }),
    );
    srx1.try_recv().unwrap().unwrap();

    let (ef1, erx1) = b
        .dispatch(
            peer,
            thread,
            "press_key",
            json!({"tabId": 91, "key": "Enter", "snapshot_id": snap1, "element_id": 1}),
        )
        .unwrap();
    let resolve_call1 = &ef1[0].1;
    assert_eq!(resolve_call1["type"], "tool.execute");
    let raw_events = b.handle(
        peer,
        &json!({
            "type": "tool.result",
            "tool_call_id": resolve_call1["tool_call_id"],
            "result": {
                "success": true,
                "data": {
                    "phase": "resolved_enter",
                    "focused_matches": true,
                    "current_value_sha256": "a".repeat(64),
                    "effective_submit_digest": "b".repeat(64),
                    "ext_binding": "c".repeat(64),
                    "display_action_url": "mailto:secret@ex.test?token=1#frag",
                    "effective_method": "get",
                    "requires_takeover": true,
                    "cross_origin_or_unsafe_override": true,
                    "has_form": true
                }
            }
        }),
    );
    assert!(
        raw_events.is_empty(),
        "P1-02: raw unsupported display_action_url MUST NOT emit confirmation frame"
    );
    assert!(
        erx1.try_recv().unwrap().is_err(),
        "P1-02: Rust MUST reject unredacted display_action_url"
    );

    // Case B: Safe placeholder `"[unsupported-action]"` MUST be accepted and emit takeover confirmation without any raw URL!
    let (sf2, srx2) = b
        .dispatch(
            peer,
            thread,
            "get_interactive_snapshot",
            json!({"tabId": 91}),
        )
        .unwrap();
    let sc2 = confirm_and_execute(&mut b, peer, &sf2[0].1);
    let snap2 = Uuid::new_v4().to_string();
    b.handle(
        peer,
        &json!({
            "type": "tool.result",
            "tool_call_id": sc2["tool_call_id"],
            "result": {"success": true, "data": {
                "snapshot_id": snap2,
                "expires_in_ms": 30000,
                "complete": true,
                "rows": [{"id": 1, "role": "textbox", "label": "Email", "exact_label": true, "state": "ready", "can_click": true, "can_type": true, "ambiguous": false}]
            }}
        }),
    );
    srx2.try_recv().unwrap().unwrap();

    let (ef2, _erx2) = b
        .dispatch(
            peer,
            thread,
            "press_key",
            json!({"tabId": 91, "key": "Enter", "snapshot_id": snap2, "element_id": 1}),
        )
        .unwrap();
    let resolve_call2 = &ef2[0].1;
    let safe_events = b.handle(
        peer,
        &json!({
            "type": "tool.result",
            "tool_call_id": resolve_call2["tool_call_id"],
            "result": {
                "success": true,
                "data": {
                    "phase": "resolved_enter",
                    "focused_matches": true,
                    "current_value_sha256": "a".repeat(64),
                    "effective_submit_digest": "b".repeat(64),
                    "ext_binding": "c".repeat(64),
                    "display_action_url": "[unsupported-action]",
                    "effective_method": "get",
                    "requires_takeover": true,
                    "cross_origin_or_unsafe_override": true,
                    "has_form": true
                }
            }
        }),
    );
    assert_eq!(safe_events.len(), 1);
    assert_eq!(safe_events[0].1["type"], "security.confirmation.request");
    assert_eq!(safe_events[0].1["requires_takeover"], true);
    let preview_str = safe_events[0].1["full_preview"]
        .as_str()
        .unwrap_or_default();
    assert!(preview_str.contains("[unsupported-action]"));
    assert!(!preview_str.contains("mailto:"));
}

#[gpui_kit::test]
fn phase1b_r8_new_host_old_extension_cruise_capability_gate(cx: &mut TestAppContext) {
    use crate::host::wire::{Update, fixture::paired};
    use crate::store::private_test_dir;
    use crate::tests::fixture;
    use gpui_kit::AppContext;

    let root = private_test_dir();
    let (server, _socket, peer, _rx) = paired(root.path(), false);
    let (window, app) = fixture(cx, false);
    cx.update_window(window, |_, w, cx| {
        app.update(cx, |s, cx| {
            s.model.update(cx, |i, cx| i.set_value("fixture", w, cx));
            s.settings(true, w, cx);
            s.host.server = Some(server);
            s.host.peers.insert(peer);
            s.host.browser.connect(peer, "panel", "old-ext");

            // 1. Absent negotiation (new Rust host + old v1 extension):
            //    `available` is false, `action_class_v2` is false, `grant_version` omitted,
            //    `native.cruise.get` works, non-off `native.cruise.set` fails, `tier: "off"` works!
            let get_v1 = s
                .cruise_rpc(peer, &json!({"type": "native.cruise.get", "id": "r8-g1"}), w, cx)
                .unwrap();
            assert_eq!(get_v1["available"], false);
            assert_eq!(get_v1["action_class_v2"], false);
            assert!(get_v1.get("grant_version").is_none());
            for tier in ["browser", "full", "full_protocol"] {
                assert!(
                    s.cruise_rpc(
                        peer,
                        &json!({
                            "type": "native.cruise.set",
                            "id": "r8-deny",
                            "tier": tier,
                            "user_gesture": true,
                            "expected_revision": get_v1["revision"],
                            "confirmation_phrase": "我了解风险",
                            "sites": ["https://docs.test"]
                        }),
                        w,
                        cx,
                    )
                    .is_err(),
                    "unnegotiated v1 peer MUST NOT request {tier} cruise"
                );
            }
            let off_v1 = s
                .cruise_rpc(
                    peer,
                    &json!({
                        "type": "native.cruise.set",
                        "id": "r8-off-v1",
                        "tier": "off",
                        "user_gesture": true,
                        "expected_revision": get_v1["revision"]
                    }),
                    w,
                    cx,
                )
                .unwrap();
            assert_eq!(off_v1["tier"], "off");
            assert_eq!(off_v1["available"], false);

            // 2. Partial capability negotiation (either `receipt_v2` OR `action_class_v2` missing):
            //    MUST stay fail-closed!
            for partial_caps in [vec!["receipt_v2"], vec!["action_class_v2"]] {
                s.host
                    .browser
                    .negotiate_capabilities(
                        peer,
                        &json!({"type": "client.capabilities", "id": "r8-partial", "caps": partial_caps}),
                    )
                    .unwrap();
                let snap = s.cruise_snapshot();
                assert_eq!(snap["available"], false);
                assert_eq!(snap["action_class_v2"], false);
                assert!(snap.get("grant_version").is_none());
                assert!(
                    s.cruise_rpc(
                        peer,
                        &json!({
                            "type": "native.cruise.set",
                            "id": "r8-partial-up",
                            "tier": "browser",
                            "user_gesture": true,
                            "expected_revision": snap["revision"],
                            "confirmation_phrase": "我了解风险",
                            "sites": ["https://docs.test"]
                        }),
                        w,
                        cx,
                    )
                    .is_err(),
                    "partial capabilities {partial_caps:?} MUST NOT enable v2 cruise"
                );
            }

            // 3. Full negotiation (`receipt_v2` + `action_class_v2`):
            //    becomes available, accepts scoped upgrade, issues v2 grant on desktop approval!
            s.host
                .browser
                .negotiate_capabilities(
                    peer,
                    &json!({
                        "type": "client.capabilities",
                        "id": "r8-full",
                        "caps": ["receipt_v2", "action_class_v2"]
                    }),
                )
                .unwrap();
            let snap_v2 = s.cruise_snapshot();
            assert_eq!(snap_v2["available"], true);
            assert_eq!(snap_v2["action_class_v2"], true);
            assert_eq!(snap_v2["grant_version"], 2);
            let pending = s
                .cruise_rpc(
                    peer,
                    &json!({
                        "type": "native.cruise.set",
                        "id": "r8-up",
                        "tier": "browser",
                        "user_gesture": true,
                        "expected_revision": snap_v2["revision"],
                        "confirmation_phrase": "我了解风险",
                        "sites": ["https://docs.test"]
                    }),
                    w,
                    cx,
                )
                .unwrap();
            assert_eq!(pending["pending"], "browser");
            let (rev, _) = s.host.cruise.review().unwrap();
            s.review_cruise(rev, true, cx);
            assert_eq!(s.host.cruise.tier(), Tier::Browser);
            assert!(s.current_cruise_ticket(peer).is_some());

            // 4a. Mid-session capability downgrade via `client.capabilities` resets active grant!
            s.handle_host(
                peer,
                json!({
                    "type": "client.capabilities",
                    "id": "r8-downgrade",
                    "caps": ["receipt_v2"]
                }),
                w,
                cx,
            );
            assert_eq!(s.host.cruise.tier(), Tier::Off);
            assert!(s.current_cruise_ticket(peer).is_none());
            assert_eq!(s.cruise_snapshot()["available"], false);

            // 4b. Re-negotiate, re-arm, then disconnect + reconnect without negotiating -> reset & unavailable!
            s.handle_host(
                peer,
                json!({
                    "type": "client.capabilities",
                    "id": "r8-re-up",
                    "caps": ["receipt_v2", "action_class_v2"]
                }),
                w,
                cx,
            );
            let rev2 = s.cruise_snapshot()["revision"].clone();
            s.cruise_rpc(
                peer,
                &json!({
                    "type": "native.cruise.set",
                    "id": "r8-up2",
                    "tier": "browser",
                    "user_gesture": true,
                    "expected_revision": rev2,
                    "confirmation_phrase": "我了解风险",
                    "sites": ["https://docs.test"]
                }),
                w,
                cx,
            )
            .unwrap();
            let (rev_id, _) = s.host.cruise.review().unwrap();
            s.review_cruise(rev_id, true, cx);
            assert_eq!(s.host.cruise.tier(), Tier::Browser);

            s.host_disconnected(peer);
            assert_eq!(s.host.cruise.tier(), Tier::Off);
            s.host_event(
                Update::Connect {
                    peer,
                    surface: "panel",
                    client_instance_id: "reconnected-old".into(),
                },
                w,
                cx,
            );
            assert_eq!(s.cruise_snapshot()["available"], false);
            assert_eq!(s.cruise_snapshot()["action_class_v2"], false);
            assert!(s.current_cruise_ticket(peer).is_none());
        });
    })
    .unwrap();
}

#[test]
fn phase1b_r9_capability_downgrade_revokes_pending_v2_and_single_tab_grants() {
    // Pure in-memory unit test (no temp dirs) covering BOTH P1-09-01 and P1-09-02!
    let peer = 1;

    // 1. P1-09-01: Pending confirmations for parameterized `create_tab`, parameterized `navigate`,
    //    AND explicitly paginated `get_interactive_snapshot` (`offset`/`limit`/`viewport_only`)
    //    MUST emit ZERO `tool.execute` frames when capability (or `receipt_v2`) is downgraded
    //    during `Phase::Confirm`!
    for downgrade_caps in [
        // Drop specific feature cap while keeping `receipt_v2`
        vec!["receipt_v2"],
        // Drop `receipt_v2` while keeping feature caps
        vec!["param_nav_v2", "partial_snapshot_v2"],
    ] {
        // 1a) Parameterized `create_tab`
        {
            let mut b = Browser::new();
            b.connect(peer, "panel", "ext-r9");
            negotiate_v2(&mut b, peer);
            let _ =
                seed_list_and_snapshot(&mut b, peer, "r9-ct", 11, "https://docs.test/", json!([]));
            let (prompts, rx) = b
                .dispatch(
                    peer,
                    "r9-ct",
                    "create_tab",
                    json!({"url": "https://docs.test/search?q=secret"}),
                )
                .unwrap();
            let prompt = &prompts[0].1;
            assert_eq!(prompt["type"], "security.confirmation.request");
            let (_, cancelled) = b
                .negotiate_capabilities_with_events(
                    peer,
                    &json!({"type": "client.capabilities", "id": "dg-ct", "caps": downgrade_caps}),
                )
                .unwrap();
            assert_eq!(cancelled.len(), 1);
            assert_eq!(cancelled[0].1["type"], "security.confirmation.resolved");
            assert_eq!(cancelled[0].1["approved"], false);
            assert!(rx.try_recv().unwrap().is_err());
            let late = b.handle(
                peer,
                &json!({
                    "type": "security.confirmation.response",
                    "approved": true,
                    "confirmation_id": prompt["confirmation_id"],
                    "nonce_response": prompt["nonce_challenge"]
                }),
            );
            assert!(
                !late.iter().any(|(_, f)| f["type"] == "tool.execute"),
                "downgraded parameterized create_tab MUST emit ZERO tool.execute frames"
            );
        }

        // 1b) Parameterized `navigate`
        {
            let mut b = Browser::new();
            b.connect(peer, "panel", "ext-r9");
            negotiate_v2(&mut b, peer);
            let snap = seed_list_and_snapshot(
                &mut b,
                peer,
                "r9-nav",
                12,
                "https://docs.test/",
                json!([{
                    "id": 1, "role": "link", "label": "Results", "exact_label": true,
                    "state": "ready", "can_click": true, "can_type": false, "ambiguous": false
                }]),
            );
            let (prompts, rx) = b
                .dispatch(
                    peer,
                    "r9-nav",
                    "navigate",
                    json!({
                        "tabId": 12,
                        "snapshot_id": snap,
                        "element_id": 1,
                        "url": "https://docs.test/results?page=2"
                    }),
                )
                .unwrap();
            let prompt = &prompts[0].1;
            assert_eq!(prompt["type"], "security.confirmation.request");
            let (_, cancelled) = b
                .negotiate_capabilities_with_events(
                    peer,
                    &json!({"type": "client.capabilities", "id": "dg-nav", "caps": downgrade_caps}),
                )
                .unwrap();
            assert_eq!(cancelled.len(), 1);
            assert_eq!(cancelled[0].1["approved"], false);
            assert!(rx.try_recv().unwrap().is_err());
            let late = b.handle(
                peer,
                &json!({
                    "type": "security.confirmation.response",
                    "approved": true,
                    "confirmation_id": prompt["confirmation_id"],
                    "nonce_response": prompt["nonce_challenge"]
                }),
            );
            assert!(
                !late.iter().any(|(_, f)| f["type"] == "tool.execute"),
                "downgraded parameterized navigate MUST emit ZERO tool.execute frames"
            );
        }

        // 1c) Explicitly paginated `get_interactive_snapshot` (`offset`, `limit`, `viewport_only`)
        for page_args in [
            json!({"tabId": 13, "offset": 10}),
            json!({"tabId": 13, "limit": 20}),
            json!({"tabId": 13, "viewport_only": true}),
        ] {
            let mut b = Browser::new();
            b.connect(peer, "panel", "ext-r9");
            negotiate_v2(&mut b, peer);
            let _ = seed_list_and_snapshot(
                &mut b,
                peer,
                "r9-snap",
                13,
                "https://docs.test/",
                json!([]),
            );
            let (prompts, rx) = b
                .dispatch(peer, "r9-snap", "get_interactive_snapshot", page_args)
                .unwrap();
            let prompt = &prompts[0].1;
            assert_eq!(prompt["type"], "security.confirmation.request");
            let (_, cancelled) = b
                .negotiate_capabilities_with_events(
                    peer,
                    &json!({"type": "client.capabilities", "id": "dg-snap", "caps": downgrade_caps}),
                )
                .unwrap();
            assert_eq!(cancelled.len(), 1);
            assert_eq!(cancelled[0].1["approved"], false);
            assert!(rx.try_recv().unwrap().is_err());
            let late = b.handle(
                peer,
                &json!({
                    "type": "security.confirmation.response",
                    "approved": true,
                    "confirmation_id": prompt["confirmation_id"],
                    "nonce_response": prompt["nonce_challenge"]
                }),
            );
            assert!(
                !late.iter().any(|(_, f)| f["type"] == "tool.execute"),
                "downgraded paginated snapshot MUST emit ZERO tool.execute frames"
            );
        }
    }

    // 2. P1-09-02: Single-tab grant AND its seeded catalog MUST be invalidated upon
    //    withdrawal of `single_tab_auth_v2` OR `receipt_v2`, AND renegotiating support
    //    MUST NOT resurrect the old grant without fresh explicit single-tab authorization!
    for withdraw_caps in [vec!["receipt_v2"], vec!["single_tab_auth_v2"]] {
        let mut b = Browser::new();
        b.connect(peer, "panel", "ext-r9-st");
        negotiate_v2(&mut b, peer);
        b.authorize_single_tab(
            peer,
            "t-st-r9",
            &json!({
                "tab_id": 77,
                "display_url": "https://docs.test/private-page",
                "path": "/private-page",
                "navigation_key": nav_key(),
                "isolated_controls": true,
                "horizontal_scroll": true
            }),
        )
        .unwrap();
        assert!(b.has_live_single_tab_grant(peer, "t-st-r9"));
        assert!(b.single_tab_grant_info(peer, "t-st-r9").is_some());

        // Withdraw `single_tab_auth_v2` or `receipt_v2`.
        b.negotiate_capabilities(
            peer,
            &json!({"type": "client.capabilities", "id": "dg-st", "caps": withdraw_caps}),
        )
        .unwrap();
        assert!(!b.has_live_single_tab_grant(peer, "t-st-r9"));
        assert!(b.single_tab_grant_info(peer, "t-st-r9").is_none());
        assert!(
            b.dispatch(peer, "t-st-r9", "get_page_text", json!({"tabId": 77}))
                .is_err(),
            "seeded single-tab catalog MUST be dropped upon capability withdrawal"
        );

        // Renegotiating full v2 caps MUST NOT resurrect the revoked single-tab grant!
        negotiate_v2(&mut b, peer);
        assert!(!b.has_live_single_tab_grant(peer, "t-st-r9"));
        assert!(b.single_tab_grant_info(peer, "t-st-r9").is_none());
        assert!(
            b.dispatch(peer, "t-st-r9", "get_page_text", json!({"tabId": 77}))
                .is_err(),
            "renegotiating v2 MUST require fresh explicit single-tab authorization"
        );

        // Fresh explicit single-tab authorization succeeds cleanly!
        b.authorize_single_tab(
            peer,
            "t-st-r9",
            &json!({
                "tab_id": 77,
                "display_url": "https://docs.test/private-page",
                "path": "/private-page",
                "navigation_key": nav_key(),
                "isolated_controls": true,
                "horizontal_scroll": true
            }),
        )
        .unwrap();
        assert!(b.has_live_single_tab_grant(peer, "t-st-r9"));
        assert!(
            b.dispatch(peer, "t-st-r9", "get_page_text", json!({"tabId": 77}))
                .is_ok()
        );
    }

    // 3. P1-10-01: Unsent `Phase::Confirm` operations (`get_page_text`, `press_key(PageDown)`)
    //    created from a single-tab grant MUST be cancelled on capability withdrawal so late
    //    approval produces ZERO `tool.execute` frames, while an already-dispatched `Phase::Execute`
    //    write preserves normal receipt / `OutcomeUnknown` handling!
    for withdraw_caps in [vec!["receipt_v2"], vec!["single_tab_auth_v2"]] {
        for (tool, args) in [
            ("get_page_text", json!({"tabId": 78})),
            ("press_key", json!({"tabId": 78, "key": "PageDown"})),
        ] {
            let mut b = Browser::new();
            b.connect(peer, "panel", "ext-r10-st");
            negotiate_v2(&mut b, peer);
            b.authorize_single_tab(
                peer,
                "t-st-r10",
                &json!({
                    "tab_id": 78,
                    "display_url": "https://docs.test/article",
                    "path": "/article",
                    "navigation_key": nav_key(),
                    "isolated_controls": true,
                    "horizontal_scroll": true
                }),
            )
            .unwrap();
            let (prompts, rx) = b.dispatch(peer, "t-st-r10", tool, args.clone()).unwrap();
            let prompt = &prompts[0].1;
            assert_eq!(prompt["type"], "security.confirmation.request");

            // Withdraw `single_tab_auth_v2` or `receipt_v2` while confirmation is pending.
            let (_, cancelled) = b
                .negotiate_capabilities_with_events(
                    peer,
                    &json!({"type": "client.capabilities", "id": "dg-r10", "caps": withdraw_caps}),
                )
                .unwrap();
            assert_eq!(
                cancelled.len(),
                1,
                "revoking single-tab catalog MUST cancel pending {tool} confirmation"
            );
            assert_eq!(cancelled[0].1["type"], "security.confirmation.resolved");
            assert_eq!(cancelled[0].1["approved"], false);
            assert!(rx.try_recv().unwrap().is_err());

            // Late approval MUST emit ZERO `tool.execute` frames!
            let late = b.handle(
                peer,
                &json!({
                    "type": "security.confirmation.response",
                    "approved": true,
                    "confirmation_id": prompt["confirmation_id"],
                    "nonce_response": prompt["nonce_challenge"]
                }),
            );
            assert!(
                !late.iter().any(|(_, f)| f["type"] == "tool.execute"),
                "late approval after single-tab withdrawal MUST emit ZERO tool.execute frames for {tool}"
            );

            // Renegotiating full v2 capabilities MUST NOT resurrect the cancelled confirmation or grant!
            negotiate_v2(&mut b, peer);
            assert!(!b.has_live_single_tab_grant(peer, "t-st-r10"));
            assert!(b.dispatch(peer, "t-st-r10", tool, args).is_err());
        }
    }

    // Already-dispatched `Phase::Execute` write (`press_key(PageDown)`) MUST settle
    // cleanly on valid production `key_sent` receipt after single-tab catalog withdrawal
    // without restoring the revoked catalog/grant, while preserving `OutcomeUnknown` for
    // malformed or timed-out receipts (`P1-11-01`).
    {
        use std::sync::Arc;
        use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU8, Ordering};
        use std::time::{Duration, Instant};

        // (a) Valid production `key_sent` receipt settles as verified `Ok` without restoring grant/catalog.
        let mut b = Browser::new();
        b.connect(peer, "panel", "ext-r11-inflight");
        negotiate_v2(&mut b, peer);
        b.authorize_single_tab(
            peer,
            "t-st-r11-ok",
            &json!({
                "tab_id": 79,
                "display_url": "https://docs.test/in-flight",
                "path": "/in-flight",
                "navigation_key": nav_key(),
                "isolated_controls": true,
                "horizontal_scroll": true
            }),
        )
        .unwrap();
        let (prompts, rx) = b
            .dispatch(
                peer,
                "t-st-r11-ok",
                "press_key",
                json!({"tabId": 79, "key": "PageDown"}),
            )
            .unwrap();
        let cancel = Arc::new(AtomicBool::new(false));
        let sent = Arc::new(AtomicBool::new(false));
        let op_id = Arc::new(AtomicI64::new(0));
        let clock = Arc::new(crate::host::ActiveClock::new(
            Instant::now() + Duration::from_secs(30),
        ));
        let gate = Arc::new(AtomicU8::new(crate::host::GATE_PREPARING));
        let terminal_outcome = Arc::new(AtomicU8::new(crate::host::TERMINAL_NONE));
        b.attach_telemetry(
            "t-st-r11-ok",
            cancel,
            sent.clone(),
            op_id,
            clock,
            None,
            Some(gate.clone()),
            None,
            terminal_outcome.clone(),
        );
        let exec = confirm_and_execute(&mut b, peer, &prompts[0].1);
        assert_eq!(exec["type"], "tool.execute");
        let call_id = exec["tool_call_id"].as_str().unwrap();
        b.commit_prepared_frame(call_id)
            .expect("commit_prepared_frame MUST establish sent_to_executor boundary");
        assert!(sent.load(Ordering::Acquire));
        assert_eq!(gate.load(Ordering::Acquire), crate::host::GATE_DISPATCHED);

        // Withdraw `single_tab_auth_v2` while retaining `receipt_v2`.
        let (_, cancelled) = b
            .negotiate_capabilities_with_events(
                peer,
                &json!({"type": "client.capabilities", "id": "dg-r11-ok", "caps": ["receipt_v2"]}),
            )
            .unwrap();
        assert!(
            cancelled.is_empty(),
            "in-flight Phase::Execute write MUST NOT be cancelled as an unsent confirmation"
        );
        assert!(!b.has_live_single_tab_grant(peer, "t-st-r11-ok"));
        assert!(
            rx.try_recv().is_err(),
            "in-flight write channel MUST remain open awaiting receipt or timeout/OutcomeUnknown"
        );

        // Deliver exact production extension receipt (`browser-bridge.ts:2933`: `data.key_sent`).
        b.handle(
            peer,
            &json!({
                "type": "tool.result",
                "tool_call_id": call_id,
                "result": {
                    "success": true,
                    "dispatched": true,
                    "receipt_v2": true,
                    "data": {
                        "dispatched": "press_key",
                        "key_sent": "PageDown",
                        "effect_verified": false
                    }
                }
            }),
        );
        let settled_res = rx.try_recv().expect("receipt MUST be delivered");
        let settled = settled_res
            .as_ref()
            .expect("valid delayed PageDown receipt MUST settle as Ok after catalog withdrawal");
        assert_eq!(settled["success"], true);
        assert_eq!(settled["dispatched"], true);
        assert_eq!(
            settled["data"],
            json!({
                "key_sent": "PageDown",
                "dispatched": "press_key",
                "effect_verified": false
            })
        );
        assert_eq!(
            crate::host::decode_terminal_outcome(terminal_outcome.load(Ordering::Acquire)),
            Some(crate::store::diagnostics::Outcome::Ok),
            "verified receipt MUST publish Outcome::Ok terminal outcome"
        );
        assert_eq!(
            crate::host::settle_tool_outcome(
                "press_key",
                sent.load(Ordering::Acquire),
                false,
                &settled_res,
            ),
            (false, crate::store::diagnostics::Outcome::Ok),
            "valid delayed PageDown receipt MUST NOT become OutcomeUnknown"
        );
        // Successful settlement MUST NEVER restore the revoked catalog or single-tab grant.
        assert!(!b.has_live_single_tab_grant(peer, "t-st-r11-ok"));
        assert!(
            b.dispatch(peer, "t-st-r11-ok", "get_page_text", json!({"tabId": 79}))
                .is_err()
        );
        assert!(
            b.dispatch(
                peer,
                "t-st-r11-ok",
                "press_key",
                json!({"tabId": 79, "key": "PageDown"})
            )
            .is_err()
        );

        // (b) Malformed receipt (`data.key` instead of `data.key_sent`) after dispatch + withdrawal
        //     MUST fail receipt validation and preserve `OutcomeUnknown`.
        let mut b_bad = Browser::new();
        b_bad.connect(peer, "panel", "ext-r11-malformed");
        negotiate_v2(&mut b_bad, peer);
        b_bad
            .authorize_single_tab(
                peer,
                "t-st-r11-bad",
                &json!({
                    "tab_id": 80,
                    "display_url": "https://docs.test/in-flight-bad",
                    "path": "/in-flight-bad",
                    "navigation_key": nav_key(),
                    "isolated_controls": true,
                    "horizontal_scroll": true
                }),
            )
            .unwrap();
        let (prompts_bad, rx_bad) = b_bad
            .dispatch(
                peer,
                "t-st-r11-bad",
                "press_key",
                json!({"tabId": 80, "key": "PageDown"}),
            )
            .unwrap();
        let sent_bad = Arc::new(AtomicBool::new(false));
        let gate_bad = Arc::new(AtomicU8::new(crate::host::GATE_PREPARING));
        let term_bad = Arc::new(AtomicU8::new(crate::host::TERMINAL_NONE));
        b_bad.attach_telemetry(
            "t-st-r11-bad",
            Arc::new(AtomicBool::new(false)),
            sent_bad.clone(),
            Arc::new(AtomicI64::new(0)),
            Arc::new(crate::host::ActiveClock::new(
                Instant::now() + Duration::from_secs(30),
            )),
            None,
            Some(gate_bad.clone()),
            None,
            term_bad.clone(),
        );
        let exec_bad = confirm_and_execute(&mut b_bad, peer, &prompts_bad[0].1);
        let call_bad = exec_bad["tool_call_id"].as_str().unwrap();
        b_bad.commit_prepared_frame(call_bad).unwrap();
        assert!(sent_bad.load(Ordering::Acquire));
        let (_, cancelled_bad) = b_bad
            .negotiate_capabilities_with_events(
                peer,
                &json!({"type": "client.capabilities", "id": "dg-r11-bad", "caps": ["receipt_v2"]}),
            )
            .unwrap();
        assert!(cancelled_bad.is_empty());
        b_bad.handle(
            peer,
            &json!({
                "type": "tool.result",
                "tool_call_id": call_bad,
                "result": {
                    "success": true,
                    "dispatched": true,
                    "receipt_v2": true,
                    "data": {
                        "key": "PageDown",
                        "dispatched": "press_key",
                        "effect_verified": false
                    }
                }
            }),
        );
        let bad_res = rx_bad.try_recv().expect("error reply MUST be delivered");
        assert!(
            bad_res.is_err(),
            "malformed data.key receipt MUST be rejected"
        );
        assert_eq!(term_bad.load(Ordering::Acquire), crate::host::TERMINAL_NONE);
        assert_eq!(
            crate::host::settle_tool_outcome(
                "press_key",
                sent_bad.load(Ordering::Acquire),
                false,
                &bad_res,
            ),
            (true, crate::store::diagnostics::Outcome::Unknown),
            "malformed receipt after dispatch MUST preserve OutcomeUnknown"
        );

        // (c) Missing / timed-out receipt after dispatch + withdrawal MUST preserve `OutcomeUnknown`.
        let mut b_to = Browser::new();
        b_to.connect(peer, "panel", "ext-r11-timeout");
        negotiate_v2(&mut b_to, peer);
        b_to.authorize_single_tab(
            peer,
            "t-st-r11-to",
            &json!({
                "tab_id": 81,
                "display_url": "https://docs.test/in-flight-timeout",
                "path": "/in-flight-timeout",
                "navigation_key": nav_key(),
                "isolated_controls": true,
                "horizontal_scroll": true
            }),
        )
        .unwrap();
        let (prompts_to, rx_to) = b_to
            .dispatch(
                peer,
                "t-st-r11-to",
                "press_key",
                json!({"tabId": 81, "key": "PageDown"}),
            )
            .unwrap();
        let sent_to = Arc::new(AtomicBool::new(false));
        let gate_to = Arc::new(AtomicU8::new(crate::host::GATE_PREPARING));
        let term_to = Arc::new(AtomicU8::new(crate::host::TERMINAL_NONE));
        b_to.attach_telemetry(
            "t-st-r11-to",
            Arc::new(AtomicBool::new(false)),
            sent_to.clone(),
            Arc::new(AtomicI64::new(0)),
            Arc::new(crate::host::ActiveClock::new(
                Instant::now() + Duration::from_millis(25),
            )),
            None,
            Some(gate_to.clone()),
            None,
            term_to.clone(),
        );
        let exec_to = confirm_and_execute(&mut b_to, peer, &prompts_to[0].1);
        let call_to = exec_to["tool_call_id"].as_str().unwrap();
        b_to.commit_prepared_frame(call_to).unwrap();
        assert!(sent_to.load(Ordering::Acquire));
        let (_, cancelled_to) = b_to
            .negotiate_capabilities_with_events(
                peer,
                &json!({"type": "client.capabilities", "id": "dg-r11-to", "caps": ["receipt_v2"]}),
            )
            .unwrap();
        assert!(cancelled_to.is_empty());
        std::thread::sleep(Duration::from_millis(45));
        b_to.tick();
        let to_res = rx_to.try_recv().expect("timeout error MUST be delivered");
        assert!(to_res.is_err(), "timed-out receipt MUST settle as Err");
        assert_eq!(term_to.load(Ordering::Acquire), crate::host::TERMINAL_NONE);
        assert_eq!(
            crate::host::settle_tool_outcome(
                "press_key",
                sent_to.load(Ordering::Acquire),
                false,
                &to_res,
            ),
            (true, crate::store::diagnostics::Outcome::Unknown),
            "timed-out receipt after dispatch MUST preserve OutcomeUnknown"
        );
    }
}
