//! Verify both boundaries. A simulated local model sees exactly the permitted
//! tools and even a forged request for a hidden operation fails at dispatch.
use crate::{
    Store, connection,
    host::{ToolRequest, wire::fixture::paired},
    store::private_test_dir,
};
use gpui_kit::{AppContext, TestAppContext};
use serde_json::{Value, json};
use std::{
    fs,
    io::{BufRead, BufReader, Read, Write},
    net::{Ipv4Addr, TcpListener},
    sync::atomic::AtomicBool,
    time::{Duration, Instant},
};

fn request(listener: &TcpListener) -> Value {
    let deadline = Instant::now() + Duration::from_secs(4);
    let mut stream = loop {
        match listener.accept() {
            Ok((stream, _)) => break stream,
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock && Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(5))
            }
            other => panic!("expected local model request: {other:?}"),
        }
    };
    stream.set_nonblocking(false).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(4)))
        .unwrap();
    let mut r = BufReader::new(&stream);
    let mut length = None;
    for line in (&mut r).lines() {
        let line = line.unwrap();
        if line.is_empty() {
            break;
        }
        if let Some(n) = line.to_ascii_lowercase().strip_prefix("content-length:") {
            length = Some(n.trim().parse::<usize>().unwrap());
        }
    }
    let mut body = vec![0; length.filter(|n| *n < 1024 * 1024).unwrap()];
    r.read_exact(&mut body).unwrap();
    let body: Value = serde_json::from_slice(&body).unwrap();
    let (mime, answer) = if body["stream"] == true {
        (
            "text/event-stream",
            "data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"ok\"},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n",
        )
    } else {
        (
            "application/json",
            r#"{"choices":[{"index":0,"message":{"role":"assistant","content":"ok"},"finish_reason":"stop"}]}"#,
        )
    };
    write!(stream,"HTTP/1.1 200 OK\r\nContent-Length: {}\r\nContent-Type: {mime}\r\nConnection: close\r\n\r\n{answer}",answer.len()).unwrap();
    body
}

#[gpui_kit::test]
fn imported_caps_apply_to_actual_definitions_and_to_dispatch(cx: &mut TestAppContext) {
    let dir = private_test_dir();
    let (server, _socket, peer, _events) = paired(dir.path(), false);
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    listener.set_nonblocking(true).unwrap();
    let source = dir.path().canonicalize().unwrap().join("backup");
    let data = source.join("threads");
    fs::create_dir_all(&data).unwrap();
    let stamp = "2025-02-01T09:08:07.000Z";
    let cases = [
        ("plan", "plan_readonly", json!(["click"])),
        ("empty", "default", json!([])),
        ("unknown", "default", json!(["mcp__*", "old-tool"])),
        ("limited", "default", json!(["list_tabs", "mcp__*"])),
    ];
    let mut headers = vec![];
    for (alias, policy, cap) in &cases {
        headers.push(json!({"id":alias,"alias":alias,"execution_policy":policy,"tool_whitelist":cap,
        "created_at":stamp,"updated_at":stamp,"active_mcp_server_ids":["ignored"],"auto_approve":true}));
        fs::write(
            data.join(format!("{alias}.json")),
            json!({"messages":[
                {"thread_id":alias,"role":"user","id":"u","created_at":stamp,"content":"prompt"},
                {"thread_id":alias,"role":"assistant","id":"a","created_at":stamp,"content":"reply"}
            ]})
            .to_string(),
        )
        .unwrap();
    }
    fs::write(
        data.join("index.json"),
        json!({"threads":headers}).to_string(),
    )
    .unwrap();
    let db = Store::open(&dir.path().join("native")).unwrap();
    let stop = AtomicBool::new(false);
    let p = db
        .migration_target(false)
        .unwrap()
        .preview(source, &stop)
        .unwrap();
    db.migration_target(false)
        .unwrap()
        .import(p, false, &stop)
        .unwrap();
    let (window, app) = crate::tests::fixture(cx, false);
    cx.update_window(window,|_,_,cx|{
        app.update(cx,|s,cx|{
            // Deliver worker events into a detached channel. The deterministic
            // GPUI executor cannot be woken from the inference thread.
            let (tx, events)=async_channel::bounded(32);
            let ui=std::mem::replace(&mut s.tx,tx);
            s.local=Some(db);
            s.host.server=Some(server);
            s.host.peers.insert(peer);
            s.host.browser.connect(peer,"panel","synthetic");
            s.host.tools=true;
            let base=format!("http://{}/v1",listener.local_addr().unwrap());
            s.connection_state=connection::State::new(base.clone().into());
            s.endpoint=base;
            s.chosen="fixture".into();
            if let (Some(db), Some(receiver)) = (&s.local, s.current_receiver()) {
                for cat in [
                    crate::store::taints::DataCategory::LocalFilesDisclosure,
                    crate::store::taints::DataCategory::TabMetadataDisclosure,
                    crate::store::taints::DataCategory::LoggedInChromeRead,
                ] {
                    let _ = db.grant_receiver_category(&receiver, cat);
                }
            }
            for (alias,policy,_) in cases {
                let db=s.local.as_ref().unwrap();
                let row=db.list(alias,false).unwrap()[0].id;
                let public=db.public_id(row).unwrap();
                if policy=="plan_readonly" {
                    let fake=json!({"type":"thread.execution_policy.set","thread_id":public,"policy":"default"});
                    assert_eq!(s.loop_request(peer,&fake,cx).unwrap_err(),"user_gesture_required");
                }
                let turn=json!({"type":"chat.create","thread_id":public,"message":"follow-up"});
                assert!(s.host_submit(peer,&turn,cx,None).unwrap().is_none());
                let db=s.local.as_ref().unwrap();
                let ticket=db.ticket_for(row).unwrap();
                let body=request(&listener);
                assert_eq!(body["model"],"fixture");
                if alias=="limited" {
                    let defs=body["tools"].as_array().unwrap();
                    assert_eq!(defs.len(),1);
                    assert_eq!(defs[0]["function"]["name"],"list_tabs");
                } else {
                    assert!(body.get("tools").is_none(),"{alias}");
                }
                let (reply,rx)=async_channel::bounded(1);
                s.host.dispatch(
                    db,
                    ToolRequest::new_for_test(ticket, "click", json!({}), reply),
                );
                let err=rx.try_recv().unwrap().err().unwrap();
                assert_eq!(err,if policy=="plan_readonly"{"loop_off"}else{"此对话没有授权该工具"});
                let deadline=Instant::now()+Duration::from_secs(4);
                loop {
                    assert!(Instant::now()<deadline,"fixture model did not finish");
                    match events.try_recv(){
                        Ok(crate::Event::Done(done,result))=>{
                            assert_eq!(done,ticket);
                            if let Err(e)=result { panic!("{alias}: {e}") }
                            break;
                        }
                        Ok(crate::Event::Tool(_))=>panic!("unexpected inference operation"),
                        Ok(_)=>{}
                        Err(_)=>std::thread::sleep(Duration::from_millis(2))
                    }
                }
                if policy=="plan_readonly" {
                    let gesture=json!({"type":"thread.execution_policy.set","thread_id":public,"policy":"default","user_gesture":true});
                    let updated=s.loop_request(peer,&gesture,cx).unwrap().unwrap();
                    assert_eq!(updated["thread"]["execution_policy"],"default");
                    assert_eq!(updated["thread"]["tool_whitelist"],json!(["click"]));
                }
            }
            s.tx=ui;
        })
    }).unwrap();
}
