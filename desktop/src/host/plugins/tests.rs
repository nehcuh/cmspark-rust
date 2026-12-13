use super::{TTL, WAIT};
use crate::{
    Event, Page,
    execution::profile::{self, Profile, Target},
    host::wire,
    store::private_test_dir,
    tests::fixture,
};
use gpui_kit::{AppContext, TestAppContext, px, test::TestWindowExt};
use ring::hmac;
use serde_json::{Value, json};
use std::{
    fs,
    net::TcpStream,
    os::unix::fs::PermissionsExt,
    time::{Duration, Instant},
};
use tungstenite::{Message, WebSocket, client::IntoClientRequest};

fn read(socket: &mut WebSocket<TcpStream>) -> Value {
    serde_json::from_str(socket.read().unwrap().to_text().unwrap()).unwrap()
}

// Authenticate with our private, ephemeral listener only. No startup app,
// saved extension, system profiles, Keychain records or remote services.
fn paired(
    dir: &std::path::Path,
) -> (
    wire::Server,
    WebSocket<TcpStream>,
    u64,
    async_channel::Receiver<Event>,
) {
    let extension = "abcdefghijklmnopabcdefghijklmnop";
    let (tx, rx) = async_channel::bounded(16);
    let server = wire::Server::start(dir, 0, extension, tx).unwrap();
    let port = server.port();
    let tcp = TcpStream::connect(("127.0.0.1", port)).unwrap();
    tcp.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
    let mut request = format!("ws://127.0.0.1:{port}/")
        .into_client_request()
        .unwrap();
    request.headers_mut().insert(
        "origin",
        format!("chrome-extension://{extension}").parse().unwrap(),
    );
    let (mut socket, _) = tungstenite::client(request, tcp).unwrap();
    let nonce = read(&mut socket)["nonce"].as_str().unwrap().to_owned();
    let client_nonce = "1234567890abcdef".repeat(2);
    let body = format!("CMspark/ws/v1|extension|{port}|{extension}|{nonce}|{client_nonce}");
    let mac = hmac::Key::new(hmac::HMAC_SHA256, server.pairing_key().as_bytes());
    let frame = json!({"type":"auth.handshake","native_auth":1,"protocol_version":1,"client_nonce":client_nonce,
        "proof":hex::encode(hmac::sign(&mac,body.as_bytes()))});
    socket.send(Message::text(frame.to_string())).unwrap();
    assert_eq!(read(&mut socket)["type"], "auth.ok");
    let Event::Host(wire::Update::Connect { peer, .. }) = rx.recv_blocking().unwrap() else {
        panic!()
    };
    (server, socket, peer, rx)
}

#[gpui_kit::test]
fn desktop_controls_require_fresh_single_click_and_live_peer(cx: &mut TestAppContext) {
    for small in [false, true] {
        let dir = private_test_dir();
        let (server, _socket, peer, _rx) = paired(dir.path());
        let (win, app) = fixture(cx, small);
        cx.update_window(win, |_, w, cx| {
            w.activate_window();
            app.update(cx, |s, cx| {
                s.host.server = Some(server);
                s.host.peers.insert(peer);
                s.page(Page::Resources, w, cx);
                s.studio.mac.tools.show = true;
                cx.notify();
            });
        })
        .unwrap();
        cx.run_until_parked();
        cx.update_window(win,|_,w,cx|{
            let mut request=json!({"type":"mcp.add","name":"fixture","server":{
                "transport":"http","url":"https://fixture.test/private","trust_level":"first-use"}});
            for action in ["reject","expire","approve","disconnect"]{
                request["name"]=json!(action);
                app.update(cx,|s,cx|{
                    assert!(s.handle_plugin(peer,&request,w,cx).unwrap().is_none());
                    assert!(s.handle_plugin(peer,&request,w,cx).is_err());
                });
                w.render_frame(cx);
                assert_eq!(w.find("plugin-approve").disabled(),Some(true));
                let approve=w.find("plugin-approve").bounds();
                let reject=w.find("plugin-reject").bounds();
                assert!(approve.left()>reject.right() && approve.right()<=px(if small{440.}else{1110.}));
                app.update(cx,|s,cx|{
                    let p=s.host.plugins.pending.as_mut().unwrap();
                    p.received-=if action=="expire"{TTL}else{WAIT};
                    let ticket=p.ticket;
                    s.plugin_tick(cx);
                    s.answer_plugin(ticket,true,2,w,cx);
                });
                w.render_frame(cx);
                match action{
                    "reject"=>w.click("plugin-reject",cx),
                    "approve"=>w.click("plugin-approve",cx),
                    "expire"=>{},
                    _=>{
                        app.update(cx,|s,_|s.host.server.as_ref().unwrap().disconnect(peer));
                        w.click("plugin-approve",cx);
                    }
                }
                let s=app.read(cx);
                assert!(s.host.plugins.pending.is_none());
                let rows=profile::list(s.local.as_ref().unwrap()).unwrap();
                if matches!(action,"approve"|"disconnect"){
                    assert_eq!(rows.len(),1);
                    assert_eq!(rows[0].name,"approve");
                }else{assert!(rows.is_empty());}
            }
        }).unwrap();
    }
}

#[gpui_kit::test]
fn acp_review_requires_scope_and_only_returns_native_lifecycle(cx: &mut TestAppContext) {
    let dir = private_test_dir();
    let root = dir.path().canonicalize().unwrap();
    let exe = root.join("test-agent");
    fs::write(&exe,r#"#!/bin/sh
set -eu
read -r request
echo '{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":1}}'
read -r request
echo '{"jsonrpc":"2.0","id":2,"result":{"sessionId":"test"}}'
read -r request
echo '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"test","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"DESKTOP_ONLY"}}}}'
echo '{"jsonrpc":"2.0","id":3,"result":{"stopReason":"end_turn"}}'
"#).unwrap();
    fs::set_permissions(&exe, fs::Permissions::from_mode(0o700)).unwrap();
    let p = Profile::new(
        "audit",
        Target::Program {
            agent: true,
            program: exe,
            root: root.clone(),
            args: "[]".into(),
        },
        true,
        "",
        "",
    )
    .unwrap();
    let (server, mut socket, peer, _rx) = paired(&root);
    let (win, app) = fixture(cx, false);
    let (events, work) = async_channel::bounded(16);
    let ui = cx.update(|cx| app.update(cx, |s, _| std::mem::replace(&mut s.tx, events)));
    cx.update_window(win,|_,w,cx|{
        w.activate_window();
        app.update(cx,|s,cx|{
            let db=s.local.as_ref().unwrap();
            db.host_create(&json!({"id":"thread","alias":"fixture"})).unwrap();
            profile::change(db,&p,false).unwrap();
            s.host.server=Some(server);
            s.host.peers.insert(peer);
            s.host.browser.connect(peer,"panel","fixture");
            s.page(Page::Resources,w,cx);
            s.studio.mac.tools.show=true;
            let start=json!({"type":"acp.ui_start","thread_id":"thread","agent_id":"audit",
                "workspace_root":root,"goal":"Review this","mode":"review_readonly","cloud_disclosure_accepted":true});
            s.handle_plugin(peer,&start,w,cx).unwrap();
            assert!(s.studio.runtime.running().is_empty());
        });
    }).unwrap();
    let offered = read(&mut socket);
    assert_eq!(offered["state"], "offered");
    cx.run_until_parked();
    std::thread::sleep(WAIT + Duration::from_millis(20));
    cx.update_window(win, |_, w, cx| {
        app.update(cx, |s, cx| s.plugin_tick(cx));
        w.render_frame(cx);
        assert!(w.is_window_active());
        w.click("plugin-approve", cx);
        let s = app.read(cx);
        assert!(s.host.plugins.running.is_some(), "{}", s.notice);
    })
    .unwrap();
    let until = Instant::now() + Duration::from_secs(6);
    loop {
        while let Ok(update) = work.try_recv() {
            ui.try_send(update).unwrap();
        }
        cx.run_until_parked();
        let done = cx.update(|cx| {
            app.update(cx, |s, cx| {
                s.plugin_tick(cx);
                s.host.plugins.running.is_none()
            })
        });
        if done {
            break;
        }
        assert!(Instant::now() < until);
        std::thread::sleep(Duration::from_millis(5));
    }
    cx.update(|cx| {
        assert_eq!(
            app.read(cx).studio.runtime.tool_output.as_deref(),
            Some("DESKTOP_ONLY")
        )
    });
    for state in ["running", "running", "closed"] {
        let msg = read(&mut socket);
        assert_eq!(msg["state"], state);
        assert_eq!(msg["session_id"], offered["session_id"]);
        assert!(!msg.to_string().contains("DESKTOP_ONLY"));
        assert!(!msg.to_string().contains(root.to_str().unwrap()));
    }
}
