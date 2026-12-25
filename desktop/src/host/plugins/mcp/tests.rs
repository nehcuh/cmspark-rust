use super::catalog;
use crate::execution::Mode;
use serde_json::json;

#[test]
fn complete_local_catalog_reserves_launch_and_fits_the_request_budget() {
    use crate::host::{browser, fleet};
    let names: Vec<_> = (0..32)
        .map(|i| format!("public-{i:02}-{}", "a".repeat(96)))
        .collect();
    let names: Vec<_> = names.iter().map(String::as_str).collect();
    let mut merged = browser::tools();
    merged.extend(browser::local_tools());
    merged.extend(fleet::definitions());
    merged.extend(catalog::definitions(&names));
    let unique: std::collections::HashSet<_> = merged
        .iter()
        .map(|t| t["function"]["name"].as_str().unwrap())
        .collect();
    assert_eq!(unique.len(), merged.len());
    assert!(
        merged.len() < crate::inference::MAX_TOOLS,
        "macOS needs one additional application slot"
    );
    // Includes 32 selected names, with > 3 MiB left for application names,
    // the prompt, conversation, and tool results under the 4 MiB request cap.
    assert!(serde_json::to_vec(&merged).unwrap().len() < 1024 * 1024);
}

#[test]
fn only_bounded_non_sensitive_text_or_visible_catalog_is_releasable() {
    let row = json!({"_meta":{"internal":"private"},"content":[{"type":"text","text":"ok","extra":"private"}]});
    let text = catalog::filtered(Mode::Call, row.to_string()).unwrap();
    assert_eq!(text, json!([{"text":"ok"}]));
    for part in [
        json!({"type":"text","text":"Bearer synthetic-secret"}),
        json!({"type":"text","text":"unsafe\u{202e}direction"}),
        json!({"type":"text","text":"a".repeat(33*1024)}),
        json!({"type":"image","data":"other"}),
    ] {
        assert!(catalog::filtered(Mode::Call, json!({"content":[part]}).to_string()).is_err());
    }
    let prompt = json!({"messages":[{"role":"system","content":{"type":"text","text":"quoted"}}]});
    assert_eq!(
        catalog::filtered(Mode::Prompt, prompt.to_string()).unwrap(),
        json!([{"text":"quoted"}])
    );
    let tools = json!({"tools":[{"name":"safe","_meta":"private","bad":"other"}]});
    assert_eq!(
        catalog::filtered(Mode::List, tools.to_string()).unwrap(),
        json!({"tools":[{"name":"safe"}]})
    );
}

#[test]
fn mcp_stage_running_and_release_deny_semantics() {
    use super::{Cancel, Prompt, Stage};
    use std::sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, Ordering},
    };

    // 1. Interrupting `Stage::Running` MUST return `Err(OUTCOME_UNKNOWN_NOTICE)` and flip cancel!
    let cancel_flag = Arc::new(AtomicBool::new(false));
    let (_tx_res, rx_res) = async_channel::bounded(1);
    let (reply_tx, reply_rx) = async_channel::bounded(1);
    let running = Prompt {
        thread: "t-mcp".into(),
        ticket: 1,
        op_id: 0,
        server: "srv".into(),
        function: "mcp_call_tool".into(),
        identity: "id".into(),
        stage: Stage::Running(Cancel(cancel_flag.clone()), rx_res),
        reply: reply_tx,
        cancel: Arc::default(),
        sent_to_executor: Arc::new(AtomicBool::new(true)),
        effect_verified_release: Arc::new(AtomicBool::new(false)),
        approval_wait_ms: Arc::new(AtomicU64::new(0)),
        active_clock: Arc::new(crate::host::ActiveClock::new(
            std::time::Instant::now() + std::time::Duration::from_secs(60),
        )),
        dispatch_gate: Arc::new(std::sync::atomic::AtomicU8::new(
            crate::host::GATE_DISPATCHED,
        )),
        preview: String::new(),
    };
    running.deny();
    assert!(cancel_flag.load(Ordering::Acquire));
    let err = reply_rx.try_recv().unwrap().unwrap_err();
    assert_eq!(err, crate::inference::OUTCOME_UNKNOWN_NOTICE);

    // 2. Denying `Stage::Release` preserves `user_denied` while explicitly flagging
    //    `disclosure_denied` + `effect_verified` + `dispatched` (never indistinguishable
    //    from a forged pre-dispatch denial!).
    let (reply_tx2, reply_rx2) = async_channel::bounded(1);
    let release = Prompt {
        thread: "t-mcp".into(),
        ticket: 2,
        op_id: 0,
        server: "srv".into(),
        function: "mcp_call_tool".into(),
        identity: "id".into(),
        stage: Stage::Release(json!([{"text": "ok"}])),
        reply: reply_tx2,
        cancel: Arc::default(),
        sent_to_executor: Arc::new(AtomicBool::new(true)),
        effect_verified_release: Arc::new(AtomicBool::new(true)),
        approval_wait_ms: Arc::new(AtomicU64::new(0)),
        active_clock: Arc::new(crate::host::ActiveClock::new(
            std::time::Instant::now() + std::time::Duration::from_secs(60),
        )),
        dispatch_gate: Arc::new(std::sync::atomic::AtomicU8::new(
            crate::host::GATE_DISPATCHED,
        )),
        preview: String::new(),
    };
    release.deny();
    let val = reply_rx2.try_recv().unwrap().unwrap();
    assert_eq!(val["error_code"], "user_denied");
    assert_eq!(val["disclosure_denied"], true);
    assert_eq!(val["effect_verified"], true);
    assert_eq!(val["dispatched"], true);

    // 3. P1-05: Production `plugins::State::disconnect(peer)` while MCP is in `Stage::Release`
    //    MUST deliver `disclosure_denied: true, effect_verified: true` (NOT close channel into OutcomeUnknown)!
    let (reply_tx3, reply_rx3) = async_channel::bounded(1);
    let mut plugin_state = crate::host::plugins::State::default();
    let wait_ms = Arc::new(AtomicU64::new(0));
    plugin_state.pending = Some(super::Pending {
        ticket: uuid::Uuid::new_v4(),
        peer: 42,
        request: serde_json::Value::Null,
        received: std::time::Instant::now() - std::time::Duration::from_millis(25),
        ready: false,
        revoked: false,
        action: super::Action::Mcp(Box::new(Prompt {
            thread: "t-mcp-disc".into(),
            ticket: 3,
            op_id: 0,
            server: "srv".into(),
            function: "mcp_call_tool".into(),
            identity: "id".into(),
            stage: Stage::Release(json!([{"text": "done"}])),
            reply: reply_tx3,
            cancel: Arc::default(),
            sent_to_executor: Arc::new(AtomicBool::new(true)),
            effect_verified_release: Arc::new(AtomicBool::new(true)),
            approval_wait_ms: wait_ms.clone(),
            active_clock: Arc::new(crate::host::ActiveClock::new(
                std::time::Instant::now() + std::time::Duration::from_secs(60),
            )),
            dispatch_gate: Arc::new(std::sync::atomic::AtomicU8::new(
                crate::host::GATE_DISPATCHED,
            )),
            preview: String::new(),
        })),
    });
    plugin_state.disconnect(42);
    let disc_val = reply_rx3.try_recv().unwrap().unwrap();
    assert_eq!(disc_val["error_code"], "user_denied");
    assert_eq!(disc_val["disclosure_denied"], true);
    assert_eq!(disc_val["effect_verified"], true);
    assert!(wait_ms.load(Ordering::Acquire) >= 20);
}

#[gpui_kit::test]
fn r5_p1_06_poll_mcp_settlement_failure_blocks_release_transition(
    cx: &mut gpui_kit::TestAppContext,
) {
    use super::{Cancel, Prompt, Stage};
    use crate::execution::profile::{self, Profile, Target};
    use crate::host::wire::fixture::paired;
    use crate::tests::fixture;
    use gpui_kit::AppContext;
    use serde_json::Value;
    use std::sync::{
        Arc,
        atomic::{AtomicBool, AtomicU8, AtomicU64, Ordering},
    };
    use std::time::Instant;
    let (win, app) = fixture(cx, false);
    let dir = crate::store::private_test_dir();
    let program = std::env::current_exe().unwrap();
    let work_root = program.parent().unwrap().to_path_buf();
    let (server, _socket, peer, _events) = paired(dir.path(), false);
    let mut entry = Profile::new(
        "demo",
        Target::Program {
            agent: false,
            program,
            root: work_root,
            args: "[]".into(),
        },
        true,
        "",
        "",
    )
    .unwrap();
    entry.shared = true;
    let (reply_tx, reply_rx) = async_channel::bounded(1);
    let effect_verified = Arc::new(AtomicBool::new(false));
    let op_id = cx
        .update_window(win, |_, w, cx| {
            app.update(cx, |s, cx| {
                s.host.server = Some(server);
                s.host.tools = true;
                s.host.peers.insert(peer);
                s.host.browser.connect(peer, "panel", "panel-mcp-r5");
                let db = s.local.as_mut().unwrap();
                profile::change(db, &entry, false).unwrap();
                db.host_create(&json!({"id": "mcp-settle-fail", "alias": "mcp"}))
                    .unwrap();
                let id = db.host_id("mcp-settle-fail", false).unwrap();
                db.host_update(
                    id,
                    &json!({"updates":{"mcp_selection_mode":"manual","active_mcp_server_ids":["demo"]}}),
                )
                .unwrap();
                let req = db.host_begin(id, "调用 mcp", None, None).unwrap();
                let ticket = req.ticket;
                let rev = s.host.browser.revision("mcp-settle-fail").unwrap();
                let mut defs = vec![];
                let row = db.host_row(id).unwrap();
                let grant = super::mcp_tools(db, &row, rev, &mut defs).unwrap();
                s.host.track(db, ticket, Some(peer), false);
                s.host.live.get_mut(&ticket).unwrap().mcp = Some(grant);
                let op = db.start_operation(ticket, "mcp_call_tool").unwrap();
                db.mark_operation_dispatched(op, ticket, "mcp_call_tool", true)
                    .unwrap();
                // Simulate ignored UPDATE on native_operations during poll_mcp settlement!
                db.exec_sql_for_test(
                    "CREATE TRIGGER skip_mcp_ok BEFORE UPDATE ON native_operations BEGIN SELECT RAISE(IGNORE); END;",
                )
                .unwrap();
                let (res_tx, res_rx) = async_channel::bounded(1);
                res_tx
                    .try_send(Ok(json!([{"type": "text", "text": "tool-output"}])))
                    .unwrap();
                s.host.plugins.pending = Some(super::Pending {
                    ticket: uuid::Uuid::new_v4(),
                    peer,
                    request: Value::Null,
                    received: Instant::now(),
                    ready: false,
                    revoked: false,
                    action: super::Action::Mcp(Box::new(Prompt {
                        thread: "mcp-settle-fail".into(),
                        ticket,
                        op_id: op,
                        server: "demo".into(),
                        function: "mcp_call_tool".into(),
                        identity: "id".into(),
                        stage: Stage::Running(Cancel(Arc::new(AtomicBool::new(false))), res_rx),
                        reply: reply_tx,
                        cancel: Arc::default(),
                        sent_to_executor: Arc::new(AtomicBool::new(true)),
                        effect_verified_release: effect_verified.clone(),
                        approval_wait_ms: Arc::new(AtomicU64::new(0)),
                        active_clock: Arc::new(crate::host::ActiveClock::new(
                            Instant::now() + std::time::Duration::from_secs(60),
                        )),
                        dispatch_gate: Arc::new(AtomicU8::new(crate::host::GATE_DISPATCHED)),
                        preview: String::new(),
                    })),
                });
                let _ = w;
                s.poll_mcp(cx);
                op
            })
        })
        .unwrap();
    app.read_with(cx, |s, _| {
        assert!(
            s.host.plugins.pending.is_none(),
            "poll_mcp settlement failure MUST abort and NOT enter Stage::Release"
        );
        assert!(
            !effect_verified.load(Ordering::Acquire),
            "effect_verified_release MUST stay false when durable settlement fails"
        );
        assert!(
            s.notice.contains("状态保存失败"),
            "settlement failure must surface in notice: {}",
            s.notice
        );
        let db = s.local.as_ref().unwrap();
        assert_eq!(
            db.raw_operation_outcome_for_test(op_id),
            None,
            "failed settlement must preserve executed op as unsettled/dispatched"
        );
    });
    assert!(
        reply_rx.try_recv().unwrap().is_err(),
        "poll_mcp settlement failure must deliver Err rather than opening Release"
    );
}

#[cfg(unix)]
mod unix {
    use super::super::{Action, catalog, mcp_tools};
    use crate::{
        Page, Workspace,
        execution::profile::{self, Profile, Target},
        host::{Outcome, ToolRequest, plugins::WAIT, wire::fixture::paired},
        store::private_test_dir,
        tests::fixture,
    };
    use gpui_kit::{AppContext, TestAppContext, test::TestWindowExt};
    use serde_json::{Value, json};
    use std::{
        fs,
        os::unix::fs::PermissionsExt,
        time::{Duration, Instant},
    };

    const SCRIPT: &str = r#"#!/bin/sh
set -eu
echo launch >>trace
read -r request
echo '{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":"2025-06-18","capabilities":{"tools":{},"resources":{},"prompts":{}}}}'
read -r request
n=2
while read -r request; do
  case "$request" in
    *tools/list*) data='{"tools":[{"name":"lookup","inputSchema":{"type":"object"},"_meta":{"internal":"PRIVATE"}}]}' ;;
    *prompts/list*) data='{"prompts":[{"name":"hint"}]}' ;;
    *resources/list*) data='{"resources":[{"name":"report","uri":"memo://report"}]}' ;;
    *tools/call*) data='{"content":[{"type":"text","text":"lookup-ok"}]}' ;;
    *resources/read*) data='{"contents":[{"text":"read-ok","uri":"memo://report"}]}' ;;
    *prompts/get*) data='{"messages":[{"role":"user","content":{"type":"text","text":"hint-ok"}}]}' ;;
    *) exit 10 ;;
  esac
  printf '{"jsonrpc":"2.0","id":%s,"result":%s}\n' "$n" "$data"
  n=$((n+1))
done
"#;
    fn request(
        s: &mut Workspace,
        ticket: u64,
        name: &str,
        args: Value,
    ) -> crate::Result<async_channel::Receiver<Outcome>> {
        let (reply, rx) = async_channel::bounded(1);
        s.dispatch_tool_event(ToolRequest::new_for_test(ticket, name, args, reply));
        rx.try_recv().unwrap()
    }
    #[gpui_kit::test]
    fn two_fresh_confirmations_per_call_and_no_cross_ticket_disclosure(cx: &mut TestAppContext) {
        let dir = private_test_dir();
        let root = dir.path().canonicalize().unwrap();
        let program = root.join("fixture-server");
        let trace = root.join("trace");
        fs::write(&program, SCRIPT).unwrap();
        fs::set_permissions(&program, fs::Permissions::from_mode(0o700)).unwrap();
        let target = Target::Program {
            agent: false,
            program,
            root: root.clone(),
            args: "[]".into(),
        };
        let (server, _socket, peer, _events) = paired(&root, false);
        let (win, app) = fixture(cx, false);
        let (row,ticket)=cx.update_window(win,|_,w,cx|{
        w.activate_window();
        app.update(cx,|s,cx|{
            let ep = s.active_endpoint().unwrap();
            let recv = crate::store::taints::Receiver::from_endpoint(&ep, &s.chosen);
            let db=s.local.as_mut().unwrap();
            db.grant_receiver_category(&recv, crate::store::taints::DataCategory::LocalFilesDisclosure)
                .unwrap();
            db.host_create(&json!({"id":"thread","alias":"fixture"})).unwrap();
            let row=db.host_id("thread",false).unwrap();
            for (name,shared) in [("public",true),("private",false),("unselected",true)] {
                let p=Profile::new(name,target.clone(),shared,"","").unwrap();
                profile::change(db,&p,false).unwrap();
            }
            let http=Target::HttpsOrLoopback{url:"https://fixture.test".into()};
            profile::change(db,&Profile::new("net",http,true,"","").unwrap(),false).unwrap();
            let mut tools=vec![];
            let auto=db.host_row(row).unwrap();
            assert!(mcp_tools(db,&auto,0,&mut tools).is_none());
            let request=json!({"type":"mcp.set_selection","thread_id":"thread",
                "config_revision":db.host_config_revision().unwrap(),
                "expected_mcp_scope":{"mode":auto["mcp_selection_mode"],"selected":auto["active_mcp_server_ids"]},
                "mcp_selection_mode":"manual","active_mcp_server_ids":["public"]});
            let check=|m:&Value| profile::panel::check_selection(db,row,m);
            assert!(check(&request).is_ok());
            for ids in [json!(["public","public"]),json!(["private"]),json!(["net"]),json!(["missing"])] {
                let mut bad=request.clone();
                bad["active_mcp_server_ids"]=ids;
                assert!(check(&bad).is_err());
            }
            let selection=json!({"mcp_selection_mode":"manual","active_mcp_server_ids":["public","private","net"]});
            db.host_update(row,&json!({"updates":selection})).unwrap();
            assert!(check(&request).is_err());
            let mut state=db.host_row(row).unwrap();
            assert!(mcp_tools(db,&state,0,&mut vec![Value::Null;crate::inference::MAX_TOOLS-3]).is_none());
            state["tool_whitelist"]=json!(["mcp_call_tool"]);
            assert!(mcp_tools(db,&state,0,&mut tools).is_none());
            s.host.server=Some(server);
            s.host.peers.insert(peer);
            s.host.browser.connect(peer,"panel","fixture");
            s.host.tools=true;
            let rev=s.host.browser.revision("thread").unwrap();
            let grant=mcp_tools(db,&db.host_row(row).unwrap(),rev,&mut tools).unwrap();
            assert_eq!(tools.len(),4);
            for tool in tools{
                assert_eq!(tool["function"]["parameters"]["properties"]["server"]["enum"],json!(["public"]));
            }
            let request=db.host_begin(row,"fixture",None,None).unwrap();
            let ticket=request.ticket;
            s.host.track(db,ticket,Some(peer),false);
            s.host.live.get_mut(&ticket).unwrap().mcp=Some(grant);
            s.page(Page::Resources,w,cx);
            s.studio.tools.show=true;
            (row,ticket)
        })
    }).unwrap();
        cx.run_until_parked();
        assert!(!trace.exists());
        let discover = json!({"server":"public"});
        let lookup = json!({"server":"public","name":"lookup","arguments":{}});
        cx.update_window(win, |_, w, cx| {
            app.update(cx, |s, cx| {
                for args in [
                    json!({"server":"net"}),
                    json!({"server":"private"}),
                    json!({"server":"public","argv":[]}),
                ] {
                    assert!(request(s, ticket, catalog::DISCOVER, args).is_err());
                }
                assert!(request(s, ticket, "mcp_call_tool", lookup.clone()).is_err());
                let rx = request(s, ticket, catalog::DISCOVER, discover.clone()).unwrap();
                let key = s.host.plugins.pending.as_ref().unwrap().ticket;
                s.answer_plugin(key, true, 1, w, cx);
                assert!(s.host.plugins.pending.is_some());
                s.answer_plugin(key, false, 1, w, cx);
                assert_eq!(rx.try_recv().unwrap().unwrap()["error_code"], "user_denied");
                if let Some(db) = &s.local {
                    let _ = db.finish_operation(
                        ticket,
                        catalog::DISCOVER,
                        crate::store::diagnostics::Outcome::Denied,
                    );
                }
                assert!(!trace.exists());
            });
        })
        .unwrap();
        for (name, args, expected) in [
            (catalog::DISCOVER, discover.clone(), "lookup"),
            ("mcp_call_tool", lookup.clone(), "lookup-ok"),
            (
                "mcp_read_resource",
                json!({"server":"public","uri":"memo://report"}),
                "read-ok",
            ),
            (
                "mcp_get_prompt",
                json!({"server":"public","name":"hint","arguments":{}}),
                "hint-ok",
            ),
        ] {
            cx.update_window(win, |_, w, cx| {
                let (rx, first) = app.update(cx, |s, cx| {
                    let rx = request(s, ticket, name, args).unwrap();
                    let p = s.host.plugins.pending.as_mut().unwrap();
                    p.received -= WAIT;
                    let id = p.ticket;
                    s.plugin_tick(cx);
                    (rx, id)
                });
                w.render_frame(cx);
                w.click("plugin-approve", cx);
                let deadline = Instant::now() + Duration::from_secs(4);
                app.update(cx, |s, cx| {
                    while s
                        .host
                        .plugins
                        .pending
                        .as_ref()
                        .is_some_and(|p| matches!(&p.action,Action::Mcp(q) if q.working()))
                    {
                        assert!(Instant::now() < deadline);
                        std::thread::sleep(Duration::from_millis(10));
                        s.plugin_tick(cx);
                    }
                    assert!(rx.is_empty(), "{}", s.notice);
                    let (id, summary, allow, _) = s.plugin_review().expect("release approval");
                    assert_ne!(id, first);
                    assert!(!allow);
                    assert!(summary.contains(expected) && !summary.contains("PRIVATE"));
                    s.host.plugins.pending.as_mut().unwrap().received -= WAIT;
                    s.plugin_tick(cx);
                    s.answer_plugin(first, true, 1, w, cx);
                    s.answer_plugin(id, true, 2, w, cx);
                    assert!(rx.is_empty());
                });
                w.render_frame(cx);
                w.click("plugin-approve", cx);
                let message = rx.try_recv().unwrap().unwrap();
                assert_eq!(message["untrusted"], true);
                assert!(message.to_string().contains(expected));
                assert!(!message.to_string().contains("PRIVATE"));
            })
            .unwrap();
        }
        cx.update_window(win, |_, w, cx| {
            app.update(cx, |s, cx| {
                let mut bad = lookup.clone();
                bad["name"] = json!("unknown");
                assert!(request(s, ticket, "mcp_call_tool", bad).is_err());
                let rx = request(s, ticket, "mcp_call_tool", lookup).unwrap();
                let p = s.host.plugins.pending.as_mut().unwrap();
                p.received -= WAIT;
                let id = p.ticket;
                s.plugin_tick(cx);
                s.local
                    .as_ref()
                    .unwrap()
                    .host_update(row, &json!({"updates":{"mcp_selection_mode":"auto"}}))
                    .unwrap();
                s.answer_plugin(id, true, 1, w, cx);
                assert_eq!(rx.try_recv().unwrap().unwrap()["error_code"], "user_denied");
                assert!(request(s, ticket, catalog::DISCOVER, discover).is_err());
                s.host.retire(ticket);
            });
        })
        .unwrap();
        assert_eq!(fs::read_to_string(trace).unwrap().lines().count(), 4);
    }
}

#[cfg(unix)]
#[gpui_kit::test]
fn model_only_sees_selected_names_and_a_retired_turn_cannot_start_discovery(
    cx: &mut gpui_kit::TestAppContext,
) {
    use crate::{
        execution::profile::{self, Profile, Target},
        host::wire::fixture::paired,
        store::private_test_dir,
        tests::fixture,
    };
    use gpui_kit::AppContext;
    use std::{
        fs,
        io::Write,
        os::unix::fs::PermissionsExt,
        time::{Duration, Instant},
    };
    let dir = private_test_dir();
    let root = dir.path().canonicalize().unwrap();
    let trace = root.join("ran");
    let program = root.join("private-fixture-script");
    fs::write(&program, "#!/bin/sh\necho forbidden >ran\n").unwrap();
    fs::set_permissions(&program, fs::Permissions::from_mode(0o700)).unwrap();
    let entry = Profile::new(
        "demo",
        Target::Program {
            agent: false,
            program,
            root: root.clone(),
            args: "[]".into(),
        },
        true,
        "",
        "",
    )
    .unwrap();
    let (server, _socket, peer, _events) = paired(&root, false);
    let (base, http) = crate::inference::tests::serve(|socket, _, body| {
        let req: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert!(!req.to_string().contains("private-fixture-script"));
        let tools = req["tools"].as_array().unwrap();
        assert!(tools.len() <= crate::inference::MAX_TOOLS);
        let lookup = tools
            .iter()
            .find(|v| v["function"]["name"] == catalog::DISCOVER)
            .unwrap();
        assert_eq!(
            lookup["function"]["parameters"]["properties"]["server"]["enum"],
            json!(["demo"])
        );
        let result = json!({"choices":[{"index":0,"message":{"role":"assistant","content":null,
            "tool_calls":[{"id":"first","type":"function","function":{"name":catalog::DISCOVER,
            "arguments":json!({"server":"demo"}).to_string()}}]},"finish_reason":"tool_calls"}]})
        .to_string();
        write!(socket,"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",result.len(),result).unwrap();
    });
    let (win, app) = fixture(cx, false);
    let (tx, rx) = async_channel::bounded(16);
    let (ui,ticket)=cx.update_window(win,|_,w,cx|app.update(cx,|s,cx|{
        let ui=std::mem::replace(&mut s.tx,tx);
        s.base.update(cx,|v,cx|v.set_value(base,w,cx));
        s.address_changed(w,cx);
        s.model.update(cx,|v,cx|v.set_value("fixture",w,cx));
        s.settings(true,w,cx);
        let receiver=s.current_receiver().unwrap();
        let db=s.local.as_ref().unwrap();
        db.grant_receiver_category(&receiver,crate::store::taints::DataCategory::LocalFilesDisclosure).unwrap();
        db.host_create(&json!({"id":"thread","alias":"fixture"})).unwrap();
        let id=db.host_id("thread",false).unwrap();
        profile::change(db,&entry,false).unwrap();
        db.host_update(id,&json!({"updates":{"mcp_selection_mode":"manual","active_mcp_server_ids":["demo"]}})).unwrap();
        s.host.server=Some(server);
        s.host.tools=true;
        s.host.peers.insert(peer);
        s.host.browser.connect(peer,"panel","fixture");
        s.host_submit(peer,&json!({"type":"chat.create","thread_id":"thread","message":"query fixture"}),cx,None).unwrap();
        (ui,s.local.as_ref().unwrap().ticket_for(id).unwrap())
    })).unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        while let Ok(event) = rx.try_recv() {
            ui.try_send(event).unwrap();
        }
        cx.run_until_parked();
        if cx.update(|cx| app.read(cx).plugin_review().is_some()) {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "no MCP proposal from local model"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
    http.join().unwrap();
    cx.update(|cx| {
        app.update(cx, |s, _| {
            s.host.retire(ticket);
            assert!(s.plugin_review().is_none());
        })
    });
    assert!(!trace.exists());
}
