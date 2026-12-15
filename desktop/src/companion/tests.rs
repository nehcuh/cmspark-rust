use super::*;

fn one(mut frames: Vec<Value>) -> Value {
    assert_eq!(frames.len(), 1);
    frames.pop().unwrap()
}

fn ready() -> Companion {
    let mut c = Companion::default();
    let requests = c.receive(
        json!({"type":"desktop.ready","protocol_version":1,"conversation_font_size":"standard"}),
    );
    assert_eq!(requests.len(), 4);
    c
}

fn history(open: &Value, messages: Value) -> Value {
    json!({"type":"desktop.thread.open.result","id":open["id"],"thread_id":open["thread_id"],"ok":true,
        "history":{"title":"测试","thread_id":open["thread_id"],"messages":messages,"hidden_messages":0},
        "owned_run_id":null,"running":false})
}

fn load(c: &mut Companion, target: &str) {
    let request = one(c.open(target));
    assert_eq!(request["type"], OPEN);
    assert!(!c.can_send());
    c.receive(history(&request, json!([])));
}

fn start(c: &mut Companion) -> Value {
    let request = one(c.send("你好"));
    assert_eq!(request["type"], SEND);
    c.receive(json!({"type":"desktop.chat.send.result","id":request["id"],"thread_id":request["thread_id"],
        "ok":true,"accepted":true,"run_id":request["id"]}));
    request
}

fn event(send: &Value, kind: &str, content: &str) -> Value {
    // Match desktop/dialog.ts. A done frame reports persistence without content.
    let mut frame = match kind {
        "user" | "assistant" => json!({"persisted":true,"message_id":kind,"content":content}),
        "snapshot" => json!({"content":content}),
        "done" => {
            json!({"persisted":true,"message_id":"reply","truncated":false,"round_limit":false})
        }
        "terminal" => json!({"state":content,"user_persisted":true}),
        "confirmation_unavailable" => json!({"error_code":"DESKTOP_CONFIRMATION_UNAVAILABLE"}),
        _ => json!({}),
    };
    frame["type"] = json!("desktop.chat.event");
    frame["kind"] = json!(kind);
    frame["id"] = send["id"].clone();
    frame["run_id"] = send["id"].clone();
    frame["thread_id"] = send["thread_id"].clone();
    frame
}

#[test]
fn list_search_supersession_and_read_projections() {
    let mut c = Companion::default();
    assert!(c.send("offline").is_empty() && c.create().is_empty());
    assert!(
        c.receive(json!({"type":"desktop.ready","protocol_version":2}))
            .is_empty()
    );
    let requests = c.connected();
    for (frame, (key, row)) in requests.iter().zip([
        ("threads",json!({"id":"alpha","title":"文档","topic_folder":"项目","user_tags":["会议"],"updated_at":"2026-01-01"})),
        ("skills",json!({"id":"skill","title":"写作","description":"草稿"})),
        ("docs",json!({"id":"doc","name":"手册","description":"指南"})),
        ("servers",json!({"id":"mcp","name":"server","status":"connected"})),
    ]) {
        assert_eq!(frame.as_object().unwrap().len(), 2);
        c.receive(json!({"type":frame["type"],"id":frame["id"],(key):[row],"truncated":false}));
    }
    assert_eq!(c.threads[0].detail, "项目 · #会议");
    assert_eq!(c.skills[0].title, "写作");
    assert_eq!(c.knowledge[0].title, "手册");
    assert_eq!(c.mcp[0].detail, "connected");
    assert!(c.search(&"💬".repeat(61)).is_empty());
    let old = one(c.search("旧"));
    let new = one(c.search(" 新 "));
    assert_eq!(new["query"], "新");
    for request in [new, old] {
        c.receive(json!({"type":"thread.search_result","id":request["id"],"threads":[{"id":"hit","title":request["query"]}],"truncated":true}));
    }
    assert_eq!(c.threads[0].title, "新");
    assert!(c.truncated);
    assert_eq!(one(c.search(""))["type"], LIST);
}

#[gpui_kit::test]
fn legacy_linked_projection_does_not_advertise_local_id_search(cx: &mut gpui_kit::TestAppContext) {
    use gpui_kit::{AppContext, test::TestWindowExt};
    let (win, app) = crate::tests::fixture(cx, false);
    cx.update_window(win, |_, w, cx| {
        app.update(cx, |s, cx| {
            s.local = None;
            s.socket = Some(std::sync::mpsc::channel().0);
            s.client = ready();
            let request = one(s.client.search("标题"));
            s.client
                .receive(json!({"type":"thread.search_result","id":request["id"],
                "threads":[{"id":"legacy","title":"标题"}],"truncated":false}));
            load(&mut s.client, "legacy");
            #[cfg(feature = "native-runtime")]
            {
                crate::mini::chat::open(s, cx);
                assert!(s.studio.quick.token.is_none());
            }
            cx.notify();
        });
        w.render_frame(cx);
        assert!(w.find("thread-legacy").visible());
        assert!(w.try_find("thread-id-legacy").is_none());
        w.click("more", cx);
        w.render_frame(cx);
        assert!(w.find("copy-all").visible());
        assert!(w.try_find("current-thread-id").is_none());
    })
    .unwrap();
}

#[test]
fn snapshots_replace_and_only_persisted_events_clear_drafts() {
    let mut c = ready();
    load(&mut c, "a");
    let send = start(&mut c);
    assert!(c.is_sending() && c.send("重复发送").is_empty());
    let mut user = event(&send, "user", "脱敏文本");
    user["persisted"] = json!(false);
    c.receive(user.clone());
    assert!(c.messages.is_empty() && c.take_persisted().is_none());
    user["persisted"] = json!(true);
    c.receive(user.clone());
    c.receive(user);
    assert_eq!(c.take_persisted(), Some(("a".into(), "你好".into())));
    assert!(c.take_persisted().is_none());
    c.receive(event(&send, "snapshot", "你"));
    c.receive(event(&send, "snapshot", "你好"));
    assert!(c.messages.last().unwrap().live);
    assert_eq!(c.messages.last().unwrap().content, "你好");
    c.receive(event(&send, "assistant", "你好！"));
    c.receive(event(&send, "assistant", "你好！"));
    assert_eq!(c.messages.len(), 2);
    assert_eq!(c.messages[0].content, "脱敏文本");
    assert!(!c.messages[1].live);
    c.receive(event(&send, "done", ""));
    assert!(c.is_busy());
    let terminal = event(&send, "terminal", "done");
    let after = c.receive(terminal.clone());
    assert_eq!(after.len(), 2);
    assert_eq!(after[0]["type"], OPEN);
    assert_eq!(after[1]["type"], LIST);
    assert!(!c.can_send());
    assert!(c.receive(terminal).is_empty());
    c.receive(history(
        &after[0],
        json!([{"id":"real","role":"assistant","content":"持久历史"}]),
    ));
    assert!(c.can_send());
    assert!(c.status.is_empty());
    assert_eq!(c.messages.len(), 1);
    assert_eq!(c.messages[0].content, "持久历史");
}

#[test]
fn done_preserves_incomplete_work_through_terminal_and_history_refresh() {
    for (reason, notice) in [
        ("round_limit", "任务未完成"),
        ("truncated", "截断"),
        ("confirmation_unavailable", "未执行"),
    ] {
        let mut c = ready();
        load(&mut c, "a");
        let run = start(&mut c);
        let mut done = event(&run, "done", "");
        match reason {
            "confirmation_unavailable" => {
                c.receive(event(&run, reason, ""));
                assert!(c.status.contains("未执行"));
            }
            "round_limit" => {
                done["round_limit"] = json!(true);
                done["persisted"] = json!(false);
                done.as_object_mut().unwrap().remove("message_id");
            }
            _ => done["truncated"] = json!(true),
        }
        c.receive(done.clone());
        assert!(c.is_sending() && c.take_persisted().is_none());
        let after = c.receive(event(&run, "terminal", "done"));
        assert!(c.status.contains(notice), "{reason}: {}", c.status);
        assert!(!c.can_send());
        c.receive(history(&after[0], json!([])));
        c.receive(json!({"type":LIST,"id":after[1]["id"],"threads":[],"truncated":false}));
        assert!(c.status.contains(notice) && c.can_send());
        assert!(c.messages.is_empty() && c.take_persisted().is_none());

        let next = start(&mut c);
        c.receive(done);
        c.receive(event(&run, "confirmation_unavailable", ""));
        c.receive(event(&run, "terminal", "unknown"));
        assert!(c.is_sending() && !c.status.contains(notice));
        c.receive(event(&next, "done", ""));
        c.receive(event(&next, "terminal", "done"));
        assert!(c.status.is_empty());
    }
}

#[test]
fn evidence_only_applies_to_the_accepted_run_and_its_thread() {
    let mut c = ready();
    load(&mut c, "a");
    let run = start(&mut c);
    load(&mut c, "b");
    let other_status = c.status.clone();
    c.receive(event(&run, "confirmation_unavailable", ""));
    let mut partial = event(&run, "done", "");
    partial["truncated"] = json!(true);
    c.receive(partial);
    assert_eq!(c.status, other_status);
    let reopen = one(c.open("a"));
    let mut owned = history(&reopen, json!([]));
    owned["owned_run_id"] = run["id"].clone();
    c.receive(owned);
    c.receive(event(&run, "error", ""));
    c.receive(event(&run, "terminal", "stopped_or_failed"));
    for notice in ["中止", "截断", "未执行"] {
        assert!(c.status.contains(notice), "{}", c.status);
    }
    load(&mut c, "b");
    assert!(c.status.is_empty());
    let next = start(&mut c);
    for key in ["thread_id", "id", "run_id"] {
        let mut foreign = event(&next, "confirmation_unavailable", "");
        foreign[key] = json!("another");
        c.receive(foreign);
    }
    c.receive(event(&next, "done", ""));
    c.receive(event(&next, "terminal", "done"));
    assert!(c.status.is_empty());

    load(&mut c, "a");
    let last = start(&mut c);
    load(&mut c, "b");
    c.receive(event(&last, "confirmation_unavailable", ""));
    assert_eq!(
        one(c.receive(event(&last, "terminal", "done")))["type"],
        LIST
    );
    assert!(c.status.is_empty() && c.can_send());
}

#[test]
fn unknown_or_interrupted_terminal_cannot_be_overridden_by_a_saved_reply() {
    for state in ["unknown", "done"] {
        let mut c = ready();
        load(&mut c, "a");
        let run = start(&mut c);
        if state == "done" {
            c.receive(event(&run, "error", ""));
        }
        c.receive(event(&run, "done", ""));
        let requests = c.receive(event(&run, "terminal", state));
        assert!(c.status.contains("核对历史"));
        c.receive(event(&run, "terminal", "done"));
        c.receive(history(&requests[0], json!([])));
        assert!(c.status.contains("核对历史") && c.can_send());
    }
}

#[test]
fn terminal_without_persistence_evidence_never_implies_a_saved_reply() {
    for missing in [
        "done",
        "message_id",
        "persisted",
        "user_persisted",
        "truncated",
        "round_limit",
    ] {
        let mut c = ready();
        load(&mut c, "a");
        let run = start(&mut c);
        let mut done = event(&run, "done", "");
        let mut terminal = event(&run, "terminal", "done");
        match missing {
            "user_persisted" => terminal[missing] = json!(false),
            "persisted" => done[missing] = json!(false),
            _ => {
                done.as_object_mut().unwrap().remove(missing);
            }
        }
        if missing != "done" {
            c.receive(done);
        }
        c.receive(terminal);
        assert!(c.status.contains("核对历史"), "{missing}: {}", c.status);
        assert!(c.take_persisted().is_none());
    }
}

#[test]
fn late_open_peek_error_and_foreign_history_never_replace_selection() {
    let mut c = ready();
    assert!(c.open("../config").is_empty());
    let old = one(c.open("a"));
    let peek = one(c.peek("a"));
    let new = one(c.open("b"));
    c.receive(json!({"type":"thread.peek_result","id":peek["id"],"ok":true,"thread_id":"a","markdown":"late"}));
    c.receive(history(&old, json!([])));
    c.receive(json!({"type":"desktop.error","id":old["id"]}));
    assert!(c.preview.is_empty() && c.status.is_empty() && !c.can_send());
    let mut wrong = history(&new, json!([]));
    wrong["thread_id"] = json!("a");
    c.receive(wrong);
    assert!(c.is_busy());
    let mut mismatch = history(&new, json!([]));
    mismatch["history"]["thread_id"] = json!("a");
    c.receive(mismatch);
    assert!(!c.can_send() && !c.is_busy() && !c.status.is_empty());
    let next = one(c.open("b"));
    c.receive(history(
        &next,
        json!([{"id":"m1","role":"tool","content":"never display"}]),
    ));
    assert!(c.messages.is_empty() && !c.can_send());
    let valid = one(c.peek("b"));
    c.receive(json!({"type":"thread.peek_result","id":valid["id"],"ok":true,"thread_id":"b","markdown":"摘要"}));
    assert_eq!(c.preview, "摘要");
}

#[test]
fn stop_is_bound_to_owned_run_and_waits_for_terminal() {
    let mut c = ready();
    load(&mut c, "a");
    let run = start(&mut c);
    load(&mut c, "b");
    c.receive(event(&run, "snapshot", "旧回复"));
    assert!(c.stop().is_empty() && !c.is_sending() && !c.can_send());
    assert!(c.messages.is_empty());
    load(&mut c, "a");
    c.receive(event(&run, "snapshot", "未确认所有权"));
    assert!(c.messages.is_empty());
    let reopen = one(c.open("a"));
    let mut owned = history(&reopen, json!([]));
    owned["owned_run_id"] = run["id"].clone();
    c.receive(owned);
    c.receive(event(&run, "snapshot", "已重新订阅"));
    assert_eq!(c.messages.len(), 1);
    let stop = one(c.stop());
    assert_eq!(stop["run_id"], run["id"]);
    assert!(c.stop().is_empty());
    c.receive(
        json!({"type":"desktop.chat.stop.result","id":stop["id"],"thread_id":"a",
        "run_id":run["id"],"ok":true,"stopped":true}),
    );
    assert!(c.is_busy() && c.stop().is_empty());
    c.receive(event(&run, "snapshot", "迟到"));
    assert_eq!(c.messages[0].content, "已重新订阅");
    let frames = c.receive(event(&run, "terminal", "stopped_or_failed"));
    assert_eq!(c.status, "已停止。");
    c.receive(history(&frames[0], json!([])));
    let _next = start(&mut c);
    c.receive(event(&run, "snapshot", "不应出现"));
    c.receive(event(&run, "terminal", ""));
    assert!(c.is_sending() && c.messages.is_empty());
}

#[test]
fn invalid_first_message_cannot_create_an_empty_thread() {
    let mut c = ready();
    assert!(c.create_and_send("   ").is_empty());
    assert!(c.create_and_send(&"x".repeat(10 * 1024 * 1024)).is_empty());
    assert!(!c.is_busy() && c.selected.is_none());
    load(&mut c, "a");
    assert!(c.send(&"\0".repeat(2 * 1024 * 1024)).is_empty());
    assert!(c.can_send());
}

#[test]
fn overlapping_create_or_replay_never_sends_twice() {
    let mut c = ready();
    let create = one(c.create_and_send("第一条"));
    assert!(c.create_and_send("第二条").is_empty());
    let ack = json!({"type":"desktop.thread.create.result","id":create["id"],"created":true,"ok":true,"thread_id":"new"});
    let follow = c.receive(ack.clone());
    assert!(c.receive(ack).is_empty());
    assert_eq!(follow[0]["type"], OPEN);
    let opened = history(&follow[0], json!([]));
    let send = one(c.receive(opened.clone()));
    assert_eq!(send["message"], "第一条");
    assert!(c.receive(opened).is_empty());
    c.receive(
        json!({"type":"desktop.error","id":send["id"],"error_code":"do not render raw error"}),
    );
    assert!(c.can_send() && c.take_persisted().is_none() && !c.status.contains("raw"));
}

#[test]
fn canceled_creation_and_disconnection_do_not_replay_intent() {
    let mut c = ready();
    let create = one(c.create_and_send("草稿"));
    load(&mut c, "other");
    let response = c.receive(json!({"type":"desktop.thread.create.result","id":create["id"],"thread_id":"new","ok":true,"created":true}));
    assert_eq!(one(response)["type"], LIST);
    assert_eq!(c.selected.as_deref(), Some("other"));
    let run = start(&mut c);
    c.receive(json!({"type":"desktop.offline"}));
    assert!(c.selected.is_none() && c.messages.is_empty() && !c.online);
    assert!(
        c.connected()
            .iter()
            .all(|r| r["type"].as_str().unwrap().ends_with(".list"))
    );
    load(&mut c, "other");
    let next = start(&mut c);
    assert_ne!(run["id"], next["id"]);
    c.receive(event(&run, "terminal", ""));
    c.receive(event(&run, "snapshot", "stale"));
    assert!(c.is_sending() && c.messages.is_empty());
}

#[test]
fn cross_window_and_wrong_run_events_are_ignored() {
    let (mut a, mut b) = (ready(), ready());
    load(&mut a, "same");
    load(&mut b, "same");
    let (left, right) = (start(&mut a), start(&mut b));
    assert_ne!(left["id"], right["id"]);
    b.receive(event(&left, "snapshot", "wrong window"));
    let mut wrong = event(&right, "snapshot", "wrong run");
    wrong["run_id"] = left["id"].clone();
    b.receive(wrong);
    let mut wrong = event(&right, "terminal", "");
    wrong["thread_id"] = json!("other");
    b.receive(wrong);
    assert!(b.messages.is_empty() && b.is_sending());
}

#[test]
fn archive_consumes_only_current_idle_snapshot_and_metadata_is_a_patch() {
    let mut c = ready();
    load(&mut c, "a");
    assert!(c.rename(" ").is_empty());
    let patch = one(c.rename("  新名称 "));
    assert_eq!(patch["payload_json"], json!({"alias":"新名称"}).to_string());
    c.receive(json!({"type":"desktop.thread.metadata.save.result","id":patch["id"],"ok":true,"thread_id":"a","saved":true,"metadata":{"alias":"新名称"}}));
    let state = |r: &Value, activity: &str| {
        json!({"type":"desktop.archive.state.result","id":r["id"],"thread_id":r["thread_id"],
        "ok":true,"state":{"activity":activity,"revision":"b".repeat(64),"archived":false}})
    };
    let stale = one(c.archive());
    load(&mut c, "b");
    assert!(c.receive(state(&stale, "idle")).is_empty());
    let busy = one(c.archive());
    assert!(c.receive(state(&busy, "busy")).is_empty());
    let current = one(c.archive());
    let set = one(c.receive(state(&current, "idle")));
    assert_eq!(set["type"], ARCHIVE_SET);
    assert_eq!(set["thread_id"], "b");
    assert_eq!(set["archived"], true);
    assert!(c.receive(state(&current, "idle")).is_empty());
    c.receive(json!({"type":"desktop.archive.set.result","id":set["id"],"ok":true,"saved":true,"thread_id":"b","archived":true}));
    assert!(c.selected.is_none());
    let request = one(c.archived(""));
    assert_eq!(request["type"], ARCHIVED);
    load(&mut c, "b");
    assert!(c.archive().is_empty() && !c.can_send());
    let restore = one(c.restore());
    let mut archived = state(&restore, "idle");
    archived["state"]["archived"] = json!(true);
    assert_eq!(one(c.receive(archived))["archived"], false);
}

#[test]
fn browser_does_not_select_tabs_and_workspace_is_revision_bound() {
    let mut c = ready();
    assert!(c.workspace().is_empty());
    load(&mut c, "a");
    let status = one(c.browser());
    let tasks = one(c.receive(json!({"type":"desktop.browser.status.result","id":status["id"],"ok":true,"availability":"multiple_peers"})));
    assert_eq!(tasks["type"], TASKS);
    assert!(c.receive(json!({"type":"desktop.browser.tasks.result","id":tasks["id"],"thread_id":"a","ok":true,
        "context_id":"d".repeat(32),"remaining_ms":4500,"choices":[{"peer_label":"Chrome 扩展 1","hostname":"example.com",
        "selection_id":"a".repeat(32),"association":"explicit_candidate","title":"测试"}],"truncated":false})).is_empty());
    assert_eq!(c.tabs[0].title, "测试");
    assert_ne!(c.tabs[0].id, "a".repeat(32));
    for good in [false, true] {
        let state = one(c.workspace());
        let files = one(c.receive(json!({"type":"desktop.workspace.state.result","id":state["id"],"thread_id":"a","ok":true,
            "state":{"module":"enabled","bound":true,"revision":"a".repeat(64),"display_name":"示例","activity":"idle"}})));
        assert_eq!(files["type"], FILES);
        assert_eq!(files["revision"], "a".repeat(64));
        assert!(c.receive(json!({"type":"desktop.workspace.list.result","id":files["id"],"ok":true,"thread_id":"a",
            "path":".","revision":if good {"a".repeat(64)} else {"f".repeat(64)},"truncated":false,
            "entries":[{"name":"文档","type":"dir","path":"文档","readable":true}]})).is_empty());
        assert_eq!(c.files.len(), usize::from(good));
    }
    c.deselect();
    assert!(c.tabs.is_empty() && c.files.is_empty());
}

fn documents() -> Companion {
    let mut client = Companion::default();
    for request in client.connected() {
        let key = match request["type"].as_str().unwrap() {
            SKILLS => "skills",
            KNOWLEDGE => "docs",
            _ => continue,
        };
        client.receive(
            json!({"type":request["type"],"id":request["id"],"truncated":false,
            (key):[{"id":"shared","title":"已列出","name":"shared","description":"列表"}]}),
        );
    }
    client
}

fn document(request: &Value) -> Value {
    json!({"type":"desktop.resource.read.result","id":request["id"],"ok":true,
        "doc":{"kind":request["kind"],"resource_id":"shared","text":"只读正文",
            "complete":true,"redacted":false,"truncated":false,"builtin":false}})
}

#[test]
fn reads_only_the_selected_resource_from_the_current_projection() {
    let mut c = documents();
    assert!(c.read("knowledge", "unlisted").is_empty());
    assert!(c.read("mcp", "shared").is_empty());
    let earlier = one(c.read("skill", "shared"));
    assert_eq!(
        earlier,
        json!({"type":DOC_READ,"id":earlier["id"],"kind":"skill","resource_id":"shared"})
    );
    let request = one(c.read("knowledge", "shared"));
    c.receive(document(&earlier));
    assert!(c.reader.as_ref().unwrap().text.is_empty());
    let mut mismatch = document(&request);
    mismatch["doc"]["kind"] = json!("skill");
    c.receive(mismatch);
    assert!(c.reader.as_ref().unwrap().text.is_empty());
    assert!(c.reader.as_ref().unwrap().status.contains("暂时不可用"));
    let request = one(c.read("skill", "shared"));
    let mut redacted = document(&request);
    redacted["doc"]["complete"] = json!(false);
    redacted["doc"]["truncated"] = json!(true);
    redacted["doc"]["redacted"] = json!(true);
    assert!(c.receive(redacted).is_empty());
    let reader = c.reader.as_ref().unwrap();
    assert_eq!(reader.text, "只读正文");
    assert!(reader.status.contains("隐藏") && reader.status.contains("512 KB"));
    let request = one(c.read("knowledge", "shared"));
    c.close_reader();
    c.receive(document(&request));
    assert!(c.reader.is_none());
    let request = one(c.read("knowledge", "shared"));
    c.refresh();
    c.receive(document(&request));
    assert!(c.reader.is_none() && c.read("knowledge", "shared").is_empty());
}

fn list_root(c: &mut Companion) -> Value {
    let state = one(c.workspace());
    one(c.receive(json!({"type":"desktop.workspace.state.result","id":state["id"],"thread_id":"a","ok":true,
        "state":{"module":"enabled","bound":true,"revision":"c".repeat(64),"display_name":"项目","activity":"idle"}})))
}

fn listed(request: &Value, entries: Value) -> Value {
    json!({"type":"desktop.workspace.list.result","id":request["id"],"thread_id":"a","ok":true,
        "revision":request["revision"], "path":request["path"].as_str().unwrap_or("."),
        "entries":entries,"truncated":false})
}

fn file_reply(request: &Value) -> Value {
    json!({"type":"desktop.workspace.read.result","id":request["id"],"thread_id":"a","ok":true,
        "revision":request["revision"],"path":request["path"], "size":6,"text":"正文","complete":true,"redacted":false})
}

#[test]
fn workspace_can_descend_and_ascend_only_through_listed_folders() {
    let mut c = ready();
    load(&mut c, "a");
    let root = list_root(&mut c);
    assert!(root.get("path").is_none());
    c.receive(listed(
        &root,
        json!([
        {"name":"docs","type":"dir","path":"docs","readable":true},
        {"name":"link","type":"other","path":null,"readable":false}]),
    ));
    assert!(c.files[0].directory && c.files[0].readable);
    assert!(!c.files[1].readable && !c.can_go_up());
    let disabled = c.files[1].id.clone();
    assert!(c.read("file", &disabled).is_empty());
    assert!(c.read("file", "docs").is_empty());
    let id = c.files[0].id.clone();
    let folder = one(c.read("file", &id));
    assert_eq!(folder["path"], "docs");
    assert!(c.files.is_empty() && !c.can_go_up());
    c.receive(listed(
        &folder,
        json!([{"name":"子目录","type":"dir","path":"docs/子目录","readable":true}]),
    ));
    assert!(c.read("file", &id).is_empty());
    let nested = one(c.read("file", &c.files[0].id.clone()));
    c.receive(listed(
        &nested,
        json!([{"name":"文档.md","type":"file","path":"docs/子目录/文档.md","readable":true}]),
    ));
    assert_eq!(c.workspace_status, "项目 / docs / 子目录");
    let read = one(c.read("file", &c.files[0].id.clone()));
    assert_eq!(
        read,
        json!({"type":FILE_READ,"id":read["id"],"thread_id":"a",
        "revision":"c".repeat(64),"path":"docs/子目录/文档.md"})
    );
    assert!(c.receive(file_reply(&read)).is_empty());
    assert_eq!(c.reader.as_ref().unwrap().text, "正文");
    let up = one(c.workspace_up());
    assert_eq!(up["path"], "docs");
    assert!(c.reader.is_none());
    c.receive(listed(&up, json!([])));
    let root = one(c.workspace_up());
    assert!(root.get("path").is_none());
    c.receive(listed(&root, json!([])));
    assert!(!c.can_go_up() && c.workspace_up().is_empty());
}

#[test]
fn malformed_paths_and_stale_or_oversized_bodies_are_never_rendered() {
    let mut c = ready();
    load(&mut c, "a");
    for path in ["../secret", "/tmp/secret", "other", "C:\\x"] {
        let list = list_root(&mut c);
        c.receive(listed(
            &list,
            json!([{"name":"x","path":path,"readable":true,"type":"file"}]),
        ));
        assert!(c.files.is_empty());
    }
    let list = list_root(&mut c);
    c.receive(listed(
        &list,
        json!([{"name":"x","path":"x","readable":true,"type":"file"}]),
    ));
    let id = c.files[0].id.clone();
    for (key, bad) in [
        ("path", json!("y")),
        ("revision", json!("b".repeat(64))),
        ("size", json!(524289)),
        ("complete", json!(false)),
        ("text", json!("wrong length")),
    ] {
        let request = one(c.read("file", &id));
        let mut reply = file_reply(&request);
        reply[key] = bad;
        c.receive(reply);
        assert!(c.reader.as_ref().unwrap().text.is_empty());
    }
    let request = one(c.read("file", &id));
    let mut hidden = file_reply(&request);
    hidden["complete"] = json!(false);
    hidden["redacted"] = json!(true);
    hidden["size"] = json!(43);
    c.receive(hidden);
    assert!(c.reader.as_ref().unwrap().status.contains("隐藏"));
    let request = one(c.read("file", &id));
    load(&mut c, "b");
    c.receive(file_reply(&request));
    assert!(c.reader.is_none() && c.files.is_empty() && c.read("file", &id).is_empty());
}
