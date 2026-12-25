use super::{super::WAIT, LIFETIME, Link, error};
use crate::{
    Page, Workspace,
    host::wire::fixture::{paired, read},
    store::private_test_dir,
    tests::fixture,
};
use gpui_kit::{AppContext, TestAppContext, test::TestWindowExt};
use serde_json::{Value, json};
use uuid::Uuid;

fn opening(id: &Value) -> Value {
    json!({"type":"terminal.review.open","user_gesture":true,"read_only":true,
           "thread_id":"a","review_id":id,"channel":Uuid::new_v4().to_string(),
           "id":format!("term.{}",Uuid::new_v4())})
}
fn input() -> Value {
    json!({"request_id":"sample","repository":"https://example.invalid/sample/fixture",
       "base":"8".repeat(40),"head":"a".repeat(40)})
}
fn submission(open: &Value) -> Value {
    let mut report = input();
    report.as_object_mut().unwrap().remove("request_id");
    report.as_object_mut().unwrap().extend(
        json!({"review_id":open["review_id"],"diff_hash":null,
        "status":"partial","summary":"private fixture text","reviewed_files":[],
        "findings":[],"mappings":[]})
        .as_object()
        .unwrap()
        .clone(),
    );
    json!({"type":"terminal.review.submit","channel":open["channel"],"id":open["id"],
        "report":report,"user_gesture":true})
}

#[test]
fn no_terminal_or_arbitrary_payload_can_claim_a_review() {
    let open = opening(&json!(Uuid::new_v4().to_string()));
    let link = Link::parse(1, &open, 0).unwrap();
    assert!(!link.matches(2, &open));
    for (key, value) in [
        ("id", json!("term.user")),
        ("channel", json!(null)),
        ("review_id", json!("id")),
        ("read_only", json!(false)),
        ("user_gesture", json!(false)),
        ("argv", json!([])),
        ("cols", json!(80)),
        ("cwd", json!(".")),
        ("command", json!("inert")),
    ] {
        let mut m = open.clone();
        m[key] = value;
        assert!(Link::parse(1, &m, 0).is_err(), "{key}");
    }
    assert!(
        !error(&json!({"id":"secret","channel":{"secret":0}}), "bad")
            .to_string()
            .contains("secret")
    );
}

fn request(s: &mut Workspace, peer: u64, tool: &str, params: Value, approve: bool) -> Value {
    let (events, rx) = s.host.browser.dispatch(peer, "a", tool, params).unwrap();
    let rec = crate::store::taints::Receiver::new(
        crate::inference::Provider::Local,
        "http://127.0.0.1:11434/v1",
        "review-test-model",
    );
    if let Some(db) = s.local.as_ref() {
        db.grant_receiver_category(
            &rec,
            crate::store::taints::DataCategory::LocalFilesDisclosure,
        )
        .unwrap();
    }
    s.host.browser.attach_telemetry(
        "a",
        std::sync::Arc::default(),
        std::sync::Arc::default(),
        std::sync::Arc::default(),
        std::sync::Arc::new(crate::host::ActiveClock::new(
            std::time::Instant::now() + std::time::Duration::from_secs(60),
        )),
        Some(rec),
        None,
        None,
        std::sync::Arc::default(),
    );
    let challenge = &events[0].1;
    assert_eq!(challenge["auto_confirm_eligible"], false);
    assert_eq!(
        challenge["risk_category"],
        if tool == "code_review_create" {
            "local_write"
        } else {
            "local_read"
        }
    );
    let msg = json!({"type":"security.confirmation.response","approved":approve,
        "confirmation_id":challenge["confirmation_id"],"nonce_response":challenge["nonce_challenge"]});
    let db = s.local.as_ref();
    assert!(
        s.host
            .browser
            .handle_with_store(peer + 1, &msg, db)
            .is_empty()
    );
    let replies = s.host.browser.handle_with_store(peer, &msg, db);
    let data = rx.try_recv().unwrap().unwrap();
    if approve {
        assert_eq!(replies.len(), 3);
        assert!(replies.iter().all(|(p, _)| *p == peer));
        assert_eq!(replies[1].1["type"], "tool.start");
        assert_eq!(replies[2].1["type"], "tool.result");
        let handle = &replies[2].1["result"]["data"];
        assert_eq!(handle["native_review"], true);
        assert_eq!(handle["review_id"], data["data"]["review_id"]);
        let wire = json!(replies).to_string();
        for private in ["example.invalid", "private fixture text", "tool.execute"] {
            assert!(!wire.contains(private));
        }
    } else {
        assert_eq!(replies.len(), 1);
        assert_eq!(data["error_code"], "user_denied");
    }
    data["data"].clone()
}

#[gpui_kit::test]
fn only_a_live_desktop_approval_can_write_and_a_separate_read_can_return_the_report(
    cx: &mut TestAppContext,
) {
    let dir = private_test_dir();
    let (server, mut socket, peer, _rx) = paired(dir.path(), false);
    let (win, app) = fixture(cx, false);
    let scope = cx
        .update_window(win, |_, w, cx| {
            w.activate_window();
            app.update(cx, |s, cx| {
                s.host.server = Some(server);
                for p in [peer, peer + 1] {
                    s.host.peers.insert(p);
                    s.host.browser.connect(p, "panel", &format!("fixture-{p}"));
                }
                for id in ["a", "b"] {
                    s.local
                        .as_ref()
                        .unwrap()
                        .host_create(&json!({"id":id}))
                        .unwrap();
                }
                s.page(Page::Resources, w, cx);
                s.studio.tools.show = true;
                cx.notify();
                // An old extension may probe for a Windows identity helper.
                // No style of probe creates a capability or emits a chat error.
                for kind in [
                    "cockpit.bridge.hello",
                    "cockpit.bridge.bound",
                    "cockpit.bridge.retire",
                ] {
                    let owner = "a".repeat(32);
                    s.handle_host(
                        peer,
                        json!({"type":kind,"v":1,"ownerNonce":owner,
                        "documentId":"document","windowId":1}),
                        w,
                        cx,
                    );
                    assert_eq!(
                        read(&mut socket),
                        json!({"type":"cockpit.bridge.state",
                        "ownerNonce":owner,"v":1,"state":"unavailable"})
                    );
                }
                let mut bad = input();
                bad["argv"] = json!([]);
                assert!(
                    s.host
                        .browser
                        .dispatch(peer, "a", "code_review_create", bad)
                        .is_err()
                );
                request(s, peer, "code_review_create", input(), false);
                request(s, peer, "code_review_create", input(), true)
            })
        })
        .unwrap();
    cx.run_until_parked();
    let id = &scope["review_id"];
    let query = json!({"review_id":id});
    for action in ["reject", "expire", "switch", "disconnect", "save"] {
        let open = opening(id);
        let submit = submission(&open);
        cx.update_window(win,|_,w,cx|{
            app.update(cx,|s,cx|{
                s.handle_host(peer,open.clone(),w,cx);
                let opened=read(&mut socket);
                assert_eq!(opened["type"],"terminal.opened","{opened}");
                assert_eq!(opened["platform"],"review_only");
                assert_eq!(opened["channel"],open["channel"]);
                assert!(opened["review_prompt"].as_str().unwrap().contains(id.as_str().unwrap()));
                for (key,value) in [("id",json!("other")),("channel",json!(Uuid::new_v4().to_string())),
                    ("argv",json!([])),("user_gesture",json!(false)),("thread_id",json!("b"))] {
                    let mut bad=submit.clone();
                    bad[key]=value;
                    s.handle_host(peer,bad,w,cx);
                    assert_eq!(read(&mut socket)["type"],"terminal.error");
                    assert!(s.host.plugins.pending.is_none());
                }
                s.handle_host(peer,submit.clone(),w,cx);
                let (ticket,preview,ready,run)=s.plugin_review().unwrap();
                assert!(!ready && !run && preview.contains("private fixture text"));
                assert!(s.host.plugins.busy_for("a"));
                s.answer_plugin(ticket,true,1,w,cx);
                let p=s.host.plugins.pending.as_mut().unwrap();
                p.received-=WAIT;
                if action=="expire" { s.host.plugins.reviews.get_mut(&peer).unwrap().issued-=LIFETIME; }
                if action=="switch" { s.review_thread_changed(peer,&json!({"type":"thread.select","thread_id":"b"}),&Value::Null,cx); }
                if action=="disconnect" { s.host.plugins.disconnect(peer); }
                s.plugin_tick(cx);
                s.answer_plugin(ticket,true,2,w,cx);
            });
            match action {
                "reject"|"save"=>{
                    w.render_frame(cx);
                    w.click(if action=="save"{"plugin-approve"}else{"plugin-reject"},cx);
                }
                _=>{}
            }
            app.update(cx,|s,cx|{
                assert!(s.host.plugins.pending.is_none());
                assert_eq!(s.local.as_ref().unwrap().read_review("a",&query).unwrap()["has_receipt"],action=="save");
                if action=="save" {
                    let receipt=read(&mut socket);
                    assert_eq!(receipt["type"],"terminal.review.received");
                    assert_eq!(receipt["review_id"],*id);
                    let msg=read(&mut socket);
                    assert_eq!(msg["type"],"code_review.handback.message");
                    assert!(!msg.to_string().contains("private fixture text"));
                    request(s,peer,"code_review_read",query.clone(),false);
                    let reviewed=request(s,peer,"code_review_read",query.clone(),true);
                    assert_eq!(reviewed["receipt"]["report"],submit["report"]);
                } else if action!="disconnect"{
                    let frame=read(&mut socket);
                    assert!(matches!(frame["type"].as_str(),Some("terminal.error"|"terminal.closed")));
                }
                if action=="reject" {
                    s.handle_host(peer,json!({"type":"terminal.review.close","channel":open["channel"],"id":open["id"]}),w,cx);
                    assert_eq!(read(&mut socket)["type"],"terminal.closed");
                }
            })
        }).unwrap();
    }
}
