use super::*;
use crate::{
    acp::Activity,
    execution::{fixture_project, profile::panel::agent_prompt},
};
use std::{
    sync::{Arc, atomic::AtomicBool},
    thread,
    time::{Duration, Instant},
};
mod permission;

fn start() -> Mock {
    let mut m = Mock::default();
    m.add(1, json!({"protocolVersion":1}));
    m.add(2, json!({"sessionId":"owned"}));
    m
}
fn update(body: Value) -> Value {
    json!({"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"owned","update":body}})
}
fn finish(m: &mut Mock, id: u64) {
    m.incoming.push_back(update(
        json!({"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"answer"}}),
    ));
    m.add(id, json!({"stopReason":"end_turn"}));
}
fn prompt(cwd: &str) -> Operation {
    Operation::AcpPrompt {
        cwd: cwd.into(),
        prompt: agent_prompt("核对用例", false).unwrap(),
    }
}
fn read() -> Value {
    json!({"jsonrpc":"2.0","method":"session/request_permission","id":"permission-1","params":{
        "sessionId":"owned","toolCall":{"toolCallId":"one","title":"untrusted title","kind":"read",
            "locations":[{"path":"export.py"}],"rawInput":{"path":"export.py"}},
        "options":[
            {"optionId":"persist","name":"Allow always","kind":"allow_always"},
            {"optionId":"temporary","name":"Allow once","kind":"allow_once"},
            {"optionId":"decline","name":"Reject once","kind":"reject_once"}]
    }})
}
fn monitor<'a>(activity: &'a Activity, stop: &'a AtomicBool) -> Observation<'a> {
    Observation {
        activity,
        stop,
        until: Instant::now() + Duration::from_secs(5),
        credential: None,
    }
}
fn answer(activity: &Activity, allow: bool) -> thread::JoinHandle<()> {
    let copy = activity.clone();
    thread::spawn(move || {
        let start = Instant::now();
        loop {
            if let Some(question) = copy.snapshot().pending
                && (!allow || question.ready)
            {
                assert_eq!(question.target, "export.py");
                assert!(copy.answer(question.ticket, allow));
                return;
            }
            assert!(
                start.elapsed() < Duration::from_secs(4),
                "no valid permission offered"
            );
            thread::sleep(Duration::from_millis(5));
        }
    })
}

// Capture a projection *between* frames, while the job is still live.
struct Watch {
    inner: Mock,
    activity: Activity,
    views: Vec<crate::acp::Snapshot>,
}
impl Watch {
    fn new(activity: &Activity, updates: impl IntoIterator<Item = Value>) -> Self {
        let mut inner = start();
        inner.incoming.extend(updates.into_iter().map(update));
        inner.add(3, json!({"stopReason":"end_turn"}));
        Self {
            inner,
            activity: activity.clone(),
            views: Vec::new(),
        }
    }
}
impl Transport for Watch {
    fn send(&mut self, frame: &Value) -> Result<()> {
        self.inner.send(frame)
    }
    fn receive(&mut self) -> Result<Value> {
        if self.inner.sent.len() == 3 {
            let shared = self.activity.snapshot();
            assert!(shared.phase.is_none() && shared.preview.is_none());
            assert!(!shared.lines.join(" ").contains(".py"));
            self.views.push(self.activity.desktop_snapshot());
        }
        self.inner.receive()
    }
}
fn message(text: &str) -> Value {
    json!({"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":text}})
}

#[test]
fn acp_desktop_projects_public_deltas_and_structured_read_targets_only() {
    let dir = fixture_project();
    let root = dir.path().canonicalize().unwrap();
    let stop = Arc::new(AtomicBool::new(false));
    let a = Activity::new(101, "Chrome".into(), "root".into(), stop.clone());
    let mut m = Watch::new(
        &a,
        [
            json!({"sessionUpdate":"agent_thought_chunk","content":{"type":"text","text":"private"}}),
            message("已定位"),
            message("到折扣公式。"),
            json!({"sessionUpdate":"tool_call","toolCallId":"one","kind":"read","status":"in_progress",
            "title":"untrusted.py","rawOutput":{"text":"private"}}),
            json!({"sessionUpdate":"tool_call_update","toolCallId":"one","locations":[{"path":"src/export.py"}]}),
            json!({"sessionUpdate":"tool_call_update","toolCallId":"one","rawInput":{"path":"other.py"}}),
            json!({"sessionUpdate":"tool_call_update","toolCallId":"one","status":"failed"}),
            json!({"sessionUpdate":"tool_call","toolCallId":"two","kind":"read","name":"ReadFile",
            "rawInput":{"path":"src/export.py"},"status":"completed"}),
            message("应减 7。"),
        ],
    );
    let err = Context::default()
        .run_observed(
            prompt(root.to_str().unwrap()),
            &mut m,
            Some(monitor(&a, &stop)),
        )
        .unwrap_err();
    assert!(err.contains("工具执行失败"));
    assert_eq!(m.views[1].phase, Some("思考中"));
    assert_eq!(m.views[2].preview.as_deref(), Some("已定位"));
    assert_eq!(m.views[3].preview.as_deref(), Some("已定位到折扣公式。"));
    assert!(m.views[4].preview.is_none() && !m.views[4].lines[0].contains(".py"));
    assert!(m.views[5].lines[0].contains("src/export.py"));
    assert!(!m.views[6].lines[0].contains(".py"));
    assert!(m.views[8].lines[0].ends_with("失败"));
    assert!(m.views[8].lines[1].contains("src/export.py"));
    assert_eq!(m.views[9].preview.as_deref(), Some("应减 7。"));
    for view in &m.views {
        let text = format!(
            "{} {}",
            view.lines.join(" "),
            view.preview.as_deref().unwrap_or_default()
        );
        assert!(!text.contains("private") && !text.contains("untrusted"));
        let debug = format!("{view:?} {a:?}");
        assert!(!debug.contains(".py") && !debug.contains("折扣"));
    }
    // The first read had conflicting paths, so a later read cannot
    // establish which file it retried. A failed turn keeps no partial answer.
    assert!(a.desktop_snapshot().preview.is_none());
}

#[test]
fn acp_preview_is_bounded_and_does_not_modify_the_returned_message() {
    let stop = Arc::new(AtomicBool::new(false));
    let a = Activity::new(102, "desktop".into(), "root".into(), stop.clone());
    let long = "汉🙂".repeat(160);
    let mut m = Watch::new(&a, [message(&long), message("\n结束")]);
    let answer = Context::default()
        .run_observed(prompt("/work"), &mut m, Some(monitor(&a, &stop)))
        .unwrap();
    assert_eq!(answer, format!("{long}\n结束"));
    let preview = m.views.last().unwrap().preview.as_deref().unwrap();
    assert!(preview.starts_with('…') && preview.ends_with(" 结束"));
    assert!(preview.chars().count() <= 241);
    assert!(a.desktop_snapshot().preview.is_none());
    a.finish("completed");
    a.progress(Some("思考中"), Some("late".into()));
    let end = a.desktop_snapshot();
    assert!(end.phase.is_none() && end.preview.is_none());
}

#[test]
fn acp_preview_hides_split_credentials_and_non_user_messages() {
    let stop = Arc::new(AtomicBool::new(false));
    for (first, last) in [
        ("开头 fixture-", "credential"),
        ("开头 sk-abc", "defghijklmnop"),
        ("开头 cmspark-rust-v1.abc", &"f".repeat(61)),
        ("开头 密码：", "value"),
        ("开头 \u{202e}", "value"),
    ] {
        let a = Activity::new(103, "desktop".into(), "root".into(), stop.clone());
        let mut m = Watch::new(
            &a,
            [
                json!({"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"private",
                "annotations":{"audience":["assistant"]}}}),
                message(first),
                message(last),
                message("用户内容"),
            ],
        );
        let mut observer = monitor(&a, &stop);
        observer.credential = Some("fixture-credential");
        Context::default()
            .run_observed(prompt("/work"), &mut m, Some(observer))
            .unwrap();
        assert!(m.views[1].preview.is_none());
        assert!(matches!(m.views[2].preview.as_deref(), None | Some("开头")));
        assert!(m.views[3].preview.is_none() && m.views[4].preview.is_none());
    }
}

#[test]
fn acp_once_is_bound_to_the_file_and_session_without_retaining_an_observer() {
    let root = fixture_project();
    let path = root.path().canonicalize().unwrap();
    let cwd = path.to_str().unwrap();
    std::fs::write(path.join("export.py"), "test").unwrap();
    let stop = Arc::new(AtomicBool::new(false));
    let mut ctx = Context::default();
    let a = Activity::new(100, "desktop".into(), "project".into(), stop.clone());
    let b = Activity::new(101, "desktop".into(), "project".into(), stop.clone());
    let mut m = start();
    let plan = update(json!({"sessionUpdate":"plan","entries":[
        {"content":"hidden","status":"completed"},{"content":"hidden","status":"in_progress"}]}));
    let pending = update(
        json!({"sessionUpdate":"tool_call","toolCallId":"one","status":"pending","kind":"read",
        "locations":[{"path":path.join("export.py")}],"title":"untrusted title"}),
    );
    let done = update(
        json!({"sessionUpdate":"tool_call_update","toolCallId":"one","status":"completed",
        "rawOutput":{"text":"hidden"}}),
    );
    for frame in [
        plan.clone(),
        plan,
        pending.clone(),
        read(),
        done.clone(),
        done,
        pending,
    ] {
        m.incoming.push_back(frame);
    }
    finish(&mut m, 3);
    let worker = answer(&a, true);
    let result = ctx.run_observed(prompt(cwd), &mut m, Some(monitor(&a, &stop)));
    worker.join().unwrap();
    assert_eq!(result.unwrap(), "answer");
    assert_eq!(
        m.sent[3],
        json!({"jsonrpc":"2.0","id":"permission-1","result":{"outcome":{
        "outcome":"selected","optionId":"temporary"}}})
    );
    let first = a.snapshot();
    assert!(first.pending.is_none());
    assert_eq!(first.lines.len(), 2);
    assert!(first.lines[1].contains("已完成"));
    for forbidden in ["hidden", "untrusted", "export.py", cwd] {
        assert!(!first.lines.join(" ").contains(forbidden));
    }
    // A read may end without a final tool update. Neither the plan, the
    // observer nor the prior read's authorization belongs to this prompt.
    m.incoming.push_back(update(
        json!({"sessionUpdate":"tool_call","toolCallId":"two",
        "kind":"read","status":"in_progress"}),
    ));
    finish(&mut m, 4);
    assert_eq!(
        ctx.run_observed(prompt(cwd), &mut m, Some(monitor(&b, &stop)))
            .unwrap(),
        "answer"
    );
    assert_eq!(first, a.snapshot());
    assert_eq!(b.snapshot().lines.len(), 1);
    let mut replay = read();
    replay["params"]["toolCall"]["toolCallId"] = json!("third");
    m.incoming.push_back(replay);
    assert!(
        ctx.run_observed(prompt(cwd), &mut m, Some(monitor(&b, &stop)))
            .is_err()
    );
    assert_eq!(
        m.sent.last().unwrap()["result"]["outcome"]["outcome"],
        "cancelled"
    );
}

#[test]
fn acp_rejects_unverifiable_permissions_before_asking_and_never_reuses_approval() {
    let dir = fixture_project();
    let root = dir.path().canonicalize().unwrap();
    let cwd = root.to_str().unwrap();
    std::fs::write(root.join("export.py"), "test").unwrap();
    std::fs::write(root.join("other.py"), "test").unwrap();
    let stop = Arc::new(AtomicBool::new(false));
    let a = Activity::new(1, "desktop".into(), "project".into(), stop.clone());
    let mut cases = vec![];
    for (field, value) in [
        ("/params/sessionId", json!("other")),
        ("/params/toolCall/kind", json!("edit")),
        ("/params/toolCall/kind", json!("execute")),
        ("/params/toolCall/locations/0/path", json!("other.py")),
        (
            "/params/toolCall/locations",
            json!([{"path":"export.py"},{"path":"other.py"}]),
        ),
        (
            "/params/toolCall/rawInput",
            json!({"path":"export.py","command":"hidden"}),
        ),
        ("/params/options/1/name", json!("Allow always")),
        ("/params/options/1/optionId", json!("persist")),
        ("/params/options/1/kind", json!("allow_always")),
        ("/params/options/0/kind", json!("allow_once")),
    ] {
        let mut v = read();
        *v.pointer_mut(field).unwrap() = value;
        cases.push(v);
    }
    for path in [
        "../export.py",
        "other/../export.py",
        ".env",
        "password.txt",
        "name\u{202e}.py",
        "export.py:other",
    ] {
        let mut v = read();
        v["params"]["toolCall"]["locations"][0]["path"] = json!(path);
        v["params"]["toolCall"]["rawInput"]["path"] = json!(path);
        cases.push(v);
    }
    for v in cases {
        let mut m = start();
        m.incoming.push_back(v);
        finish(&mut m, 3);
        let mut observer = monitor(&a, &stop);
        observer.until = Instant::now() + Duration::from_millis(100);
        assert!(
            Context::default()
                .run_observed(prompt(cwd), &mut m, Some(observer))
                .is_err()
        );
        assert_eq!(m.sent[3]["result"]["outcome"]["outcome"], "cancelled");
        assert!(a.snapshot().pending.is_none());
    }
    let mut m = start();
    m.incoming.push_back(read());
    finish(&mut m, 3);
    let worker = answer(&a, false);
    let result = Context::default().run_observed(prompt(cwd), &mut m, Some(monitor(&a, &stop)));
    worker.join().unwrap();
    assert!(result.is_err() && a.denied());
    assert_eq!(m.sent[3]["result"]["outcome"]["outcome"], "cancelled");
}

#[test]
fn acp_file_replaced_while_reviewing_and_expired_or_stopped_reads_are_cancelled() {
    let dir = fixture_project();
    let root = dir.path().canonicalize().unwrap();
    let cwd = root.to_str().unwrap();
    let target = root.join("export.py");
    std::fs::write(&target, "original").unwrap();
    for reason in ["replaced", "expired", "stopped", "sensitive"] {
        let mut m = start();
        m.incoming.push_back(read());
        finish(&mut m, 3);
        let stop = Arc::new(AtomicBool::new(reason == "stopped"));
        let a = Activity::new(1, "desktop".into(), "project".into(), stop.clone());
        let mut observer = monitor(&a, &stop);
        if reason == "expired" {
            observer.until = Instant::now();
        }
        if reason == "sensitive" {
            observer.credential = Some("export");
        }
        let replace = (reason == "replaced").then(|| {
            let target = target.clone();
            let a = a.clone();
            thread::spawn(move || {
                let start = Instant::now();
                loop {
                    if let Some(question) = a.snapshot().pending
                        && question.ready
                    {
                        std::fs::write(&target, "different edition").unwrap();
                        assert!(a.answer(question.ticket, true));
                        break;
                    }
                    assert!(start.elapsed() < Duration::from_secs(4));
                    thread::sleep(Duration::from_millis(5));
                }
            })
        });
        let result = Context::default().run_observed(prompt(cwd), &mut m, Some(observer));
        if let Some(worker) = replace {
            worker.join().unwrap();
        }
        assert!(result.is_err() && a.denied());
        assert_eq!(m.sent[3]["result"]["outcome"]["outcome"], "cancelled");
    }
}

#[test]
fn acp_signed_read_checks_the_original_version_at_completion_and_end_turn() {
    struct Replace {
        inner: Mock,
        path: std::path::PathBuf,
        before_completion: bool,
    }
    impl Transport for Replace {
        fn send(&mut self, frame: &Value) -> Result<()> {
            self.inner.send(frame)
        }
        fn receive(&mut self) -> Result<Value> {
            let frame = self.inner.receive()?;
            if (self.before_completion && frame["params"]["update"]["status"] == "completed")
                || (!self.before_completion && frame["result"]["stopReason"] == "end_turn")
            {
                assert_eq!(
                    self.inner.sent.last().unwrap()["result"]["outcome"]["optionId"],
                    "temporary"
                );
                std::fs::write(&self.path, "a different edition").unwrap();
            }
            Ok(frame)
        }
    }
    let dir = fixture_project();
    let root = dir.path().canonicalize().unwrap();
    let stop = Arc::new(AtomicBool::new(false));
    for before_completion in [true, false] {
        let mut m = Replace {
            inner: start(),
            path: root.join("export.py"),
            before_completion,
        };
        std::fs::write(&m.path, "original").unwrap();
        m.inner.incoming.push_back(read());
        m.inner.incoming.push_back(update(
            json!({"sessionUpdate":"tool_call_update","toolCallId":"one","status":"completed"}),
        ));
        finish(&mut m.inner, 3);
        let a = Activity::new(1, "desktop".into(), "project".into(), stop.clone());
        let worker = answer(&a, true);
        let result = Context::default().run_observed(
            prompt(root.to_str().unwrap()),
            &mut m,
            Some(monitor(&a, &stop)),
        );
        worker.join().unwrap();
        let error = result.unwrap_err();
        assert!(error.contains("文件在本轮期间已变化") && !error.contains("export.py"));
    }
}

#[test]
fn acp_late_failure_corrects_progress_and_only_a_fresh_read_can_recover() {
    let dir = fixture_project();
    let root = dir.path().canonicalize().unwrap();
    let cwd = root.to_str().unwrap();
    std::fs::write(root.join("export.py"), "sample").unwrap();
    let stop = Arc::new(AtomicBool::new(false));
    for (explicit, retry, success) in [
        (true, None, false),
        (false, None, false),
        (false, Some("Shell"), false),
        (false, Some("ReadFile"), true),
    ] {
        let a = Activity::new(1, "desktop".into(), "project".into(), stop.clone());
        let mut m = start();
        let done = update(
            json!({"sessionUpdate":"tool_call","toolCallId":"one","kind":"read",
            "locations":[{"path":"export.py"}],"status":"completed"}),
        );
        m.incoming.push_back(done.clone());
        m.incoming.push_back(update(if explicit {
            json!({"sessionUpdate":"tool_call_update","toolCallId":"one","status":"failed"})
        } else {
            json!({"sessionUpdate":"tool_call_update","toolCallId":"one",
                "status":"completed","rawOutput":{"isError":true}})
        }));
        m.incoming.push_back(done);
        if let Some(name) = retry {
            m.incoming.push_back(update(json!({"sessionUpdate":"tool_call","toolCallId":"two",
                "kind":"read","name":name,"rawInput":{"file_path":"export.py"},"status":"completed"})));
        }
        finish(&mut m, 3);
        let result = Context::default().run_observed(prompt(cwd), &mut m, Some(monitor(&a, &stop)));
        assert_eq!(result.is_ok(), success);
        let progress = a.snapshot();
        assert!(progress.lines[0].ends_with("失败"));
        if success {
            assert!(progress.lines[1].ends_with("已完成"));
        }
    }
}

#[test]
fn acp_id_only_permission_remembers_prior_tool_conflicts_before_asking() {
    let dir = fixture_project();
    let root = dir.path().canonicalize().unwrap();
    let cwd = root.to_str().unwrap();
    std::fs::write(root.join("export.py"), "sample").unwrap();
    let stop = Arc::new(AtomicBool::new(false));
    for conflict in [
        json!({"name":"Shell"}),
        json!({"content":[{"type":"diff","path":"export.py","newText":"changed"}]}),
        json!({"content":[{"type":"terminal","terminalId":"term"}]}),
    ] {
        let a = Activity::new(1, "desktop".into(), "project".into(), stop.clone());
        let mut m = start();
        let mut initial = json!({"sessionUpdate":"tool_call","toolCallId":"one","kind":"read",
            "title":"ReadFile","rawInput":{"path":"export.py"}});
        initial
            .as_object_mut()
            .unwrap()
            .extend(conflict.as_object().unwrap().clone());
        m.incoming.push_back(update(initial));
        m.incoming
            .push_back(update(json!({"sessionUpdate":"tool_call_update",
            "toolCallId":"one","name":"ReadFile","content":[]})));
        let mut permission = read();
        permission["params"]["toolCall"] = json!({"toolCallId":"one"});
        m.incoming.push_back(permission);
        finish(&mut m, 3);
        let err = Context::default()
            .run_observed(prompt(cwd), &mut m, Some(monitor(&a, &stop)))
            .unwrap_err();
        // A prompt that silently timed out would have a different reason.
        assert!(err.contains("一次性许可不符") && a.denied());
        assert_eq!(m.sent[3]["result"]["outcome"]["outcome"], "cancelled");
    }
}

#[test]
fn acp_read_permission_uses_structured_deltas_and_rechecks_after_approval() {
    let dir = fixture_project();
    let root = dir.path().canonicalize().unwrap();
    let cwd = root.to_str().unwrap();
    std::fs::write(root.join("export.py"), "sample").unwrap();
    let stop = Arc::new(AtomicBool::new(false));
    for conflict in [false, true] {
        let a = Activity::new(1, "desktop".into(), "project".into(), stop.clone());
        let mut m = start();
        m.incoming.push_back(update(
            json!({"sessionUpdate":"tool_call","toolCallId":"one",
            "kind":"read","name":"ReadFile","title":"Shell","rawInput":{"file_path":"export.py"}}),
        ));
        m.incoming.push_back(update(
            json!({"sessionUpdate":"tool_call_update","toolCallId":"one",
            "name":null,"content":[{"type":"content","content":{"type":"text","text":"diff"}}]}),
        ));
        let mut permission = read();
        permission["params"]["toolCall"] = json!({"toolCallId":"one"});
        m.incoming.push_back(permission);
        m.incoming
            .push_back(update(json!({"sessionUpdate":"tool_call_update",
            "toolCallId":"one","status":"completed"})));
        if conflict {
            m.incoming
                .push_back(update(json!({"sessionUpdate":"tool_call_update",
                "toolCallId":"one","name":"Shell"})));
        }
        finish(&mut m, 3);
        let worker = answer(&a, true);
        let result = Context::default().run_observed(prompt(cwd), &mut m, Some(monitor(&a, &stop)));
        worker.join().unwrap();
        assert_eq!(m.sent[3]["result"]["outcome"]["optionId"], "temporary");
        assert_eq!(result.is_err(), conflict);
        assert!(a.snapshot().lines[0].ends_with(if conflict { "失败" } else { "已完成" }));
    }
}

#[test]
fn acp_failed_read_requires_a_new_successful_read_of_the_same_target() {
    let dir = fixture_project();
    let root = dir.path().canonicalize().unwrap();
    let cwd = root.to_str().unwrap();
    std::fs::write(root.join("file.txt"), "sample").unwrap();
    std::fs::write(root.join("other.txt"), "different sample").unwrap();
    for (id, path, status, success) in [
        ("one", "file.txt", "completed", false),
        ("two", "other.txt", "completed", false),
        ("two", "file.txt", "in_progress", false),
        ("two", "file.txt", "completed", true),
    ] {
        let mut m = start();
        for (tool, target, state) in [("one", "file.txt", "failed"), (id, path, status)] {
            m.incoming.push_back(update(
                json!({"sessionUpdate":"tool_call","toolCallId":tool,
                "kind":"read","status":state,"locations":[{"path":target}]}),
            ));
        }
        finish(&mut m, 3);
        assert_eq!(run(prompt(cwd), &mut m).is_ok(), success);
    }
}

#[test]
#[cfg(windows)]
fn acp_one_windows_location_accepts_equivalent_read_reports_only() {
    let dir = fixture_project();
    let root = dir.path().canonicalize().unwrap();
    let cwd = root.to_str().unwrap();
    let actual = root.join("export.py");
    std::fs::write(&actual, "sample").unwrap();
    let absolute = actual.to_str().unwrap();
    let slash = absolute.trim_start_matches(r"\\?\").replace('\\', "/");
    for (raw, location, ok) in [
        (r".\export.py", absolute, true),
        ("./export.py", slash.as_str(), true),
        ("export.py", absolute, true),
        ("export.py", "other/export.py", false),
        (r"..\export.py", absolute, false),
        (r"\\?\UNC\test\export.py", absolute, false),
    ] {
        let mut m = start();
        m.incoming.push_back(update(
            json!({"sessionUpdate":"tool_call","toolCallId":"one",
            "kind":"read","status":"failed","rawInput":{"path":"export.py"}}),
        ));
        m.incoming.push_back(update(json!({"sessionUpdate":"tool_call","toolCallId":"two",
            "kind":"read","status":"in_progress","rawInput":{"file_path":raw},"locations":[{"path":location}]})));
        m.incoming.push_back(update(
            json!({"sessionUpdate":"tool_call_update","toolCallId":"two",
            "status":"completed","locations":[{"path":absolute}]}),
        ));
        finish(&mut m, 3);
        assert_eq!(run(prompt(cwd), &mut m).is_ok(), ok);
    }
}

#[test]
fn acp_explicit_failures_and_out_of_scope_edits_override_claimed_success() {
    for (goal, status, success) in [
        ("普通任务".into(), "completed", true),
        ("普通任务".into(), "failed", false),
        ("普通任务".into(), "in_progress", false),
        (agent_prompt("查看文件", false).unwrap(), "completed", false),
        (agent_prompt("查看文件", true).unwrap(), "completed", false),
    ] {
        let mut m = start();
        m.incoming.push_back(update(
            json!({"sessionUpdate":"tool_call","toolCallId":"one","kind":"edit","status":status}),
        ));
        finish(&mut m, 3);
        let result = run(
            Operation::AcpPrompt {
                cwd: "/project".into(),
                prompt: goal,
            },
            &mut m,
        );
        assert_eq!(result.is_ok(), success);
        if let Err(error) = result {
            assert!(error.contains("原件"));
        }
    }
    let mut m = start();
    m.add(3, json!({"stopReason":"end_turn"}));
    assert!(run(prompt("/project"), &mut m).is_err());
}
