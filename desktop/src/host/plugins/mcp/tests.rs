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
        s.host.dispatch(
            s.local.as_ref().unwrap(),
            ToolRequest {
                ticket,
                name: name.into(),
                args,
                reply,
            },
        );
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
            let db=s.local.as_mut().unwrap();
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
        let db=s.local.as_ref().unwrap();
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
