//! Opt in explicitly to test project trust with a disposable, trusted assistant.
//! The connection, project and permission live only in the test workspace.
use super::*;

#[gpui_kit::test]
#[ignore = "Isolated live ACP project with explicit CMSPARK_TEST_DESKTOP_POLICY and final mode"]
fn remember_and_revoke_during_continuous_chat(cx: &mut TestAppContext) {
    assert_eq!(env::var("CMSPARK_TEST_REAL_ACP").as_deref(), Ok("1"));
    let policy = env::var("CMSPARK_TEST_DESKTOP_POLICY").unwrap();
    let choice = match policy.as_str() {
        "read" => 1usize,
        "auto" => 2,
        "never" => 3,
        _ => panic!("unknown permission"),
    };
    let mode = env::var("CMSPARK_TEST_FINAL_MODE").unwrap();
    let root = PathBuf::from(env::var_os("CMSPARK_TEST_REAL_ACP_WORKSPACE").unwrap());
    let program = PathBuf::from(env::var_os("CMSPARK_TEST_REAL_ACP_EXE").unwrap());
    assert!(root.is_absolute() && agent_pid(&program).is_none());
    let before = acp_sample(&root);
    let marker = before.lines().next().unwrap().strip_prefix("# ").unwrap();
    let entry = local_profile(&root, &program);
    let fingerprint =
        profile::identity(&entry.prepare(Mode::Agent, "核对连接", "").unwrap()).unwrap();
    let (win, app, events) = main_window(cx, &entry);
    let project = cx
        .update_window(win, |_, w, cx| {
            app.update(cx, |s, cx| {
                let db = s.local.as_mut().unwrap();
                let project = db.quick_create_project("校对", 0).unwrap();
                db.set_main_project(0, Some(project.clone()), 1).unwrap();
                s.bind_agent_draft(w, cx);
                s.open_agent_chat(w, cx);
                project.0
            })
        })
        .unwrap();
    cx.run_until_parked();
    let nonce = uuid::Uuid::new_v4().simple().to_string();
    let (a, b) = (
        format!("KA-{}", &nonce[..6]),
        format!("KB-{}", &nonce[6..12]),
    );
    let goals = [
        format!(
            "工单 {a}。请只调用一次 Read 按绝对路径读取 export.py，只传路径，不得写入，不使用其他工具。只回答本次工单号和首行 QA 编号。"
        ),
        format!(
            "工单 {b}。必须再调用一次 Read 按绝对路径读取 export.py，只传路径，不得写入，不使用其他工具。只回答前后两次工单号、首行 QA 编号和第二行的函数签名。"
        ),
    ];
    let mut process = None;
    for (index, goal) in goals.iter().enumerate() {
        cx.update_window(win, |_, w, cx| {
            if index == 0 {
                click("acp-access".into(), w, cx);
                click(("acp-policy", choice).into(), w, cx);
            }
            let editor = app.read(cx).studio.tools.agent.task.clone();
            assert!(editor.read(cx).value().is_empty());
            editor.update(cx, |v, cx| v.focus(w, cx));
            w.render_frame(cx);
            w.input(goal, cx);
        })
        .unwrap();
        cx.run_until_parked();
        if index == 0 {
            cx.update_window(win, |_, w, cx| {
                click("prepare-process".into(), w, cx);
                click("acp-remember".into(), w, cx);
                click("acp-direct-opt-in".into(), w, cx);
                let s = app.read(cx);
                let db = s.local.as_ref().unwrap();
                assert_eq!(
                    db.acp_trust(&project, entry.connection_id(), &fingerprint)
                        .unwrap(),
                    None
                );
                assert!(s.studio.runtime.running().is_empty());
            })
            .unwrap();
            cx.run_until_parked();
            let delay = Duration::from_millis(620);
            thread::sleep(delay);
            cx.executor().advance_clock(delay);
            cx.run_until_parked();
        }
        cx.update_window(win, |_, w, cx| {
            click(
                if index == 0 {
                    "confirm-process"
                } else {
                    "acp-send"
                }
                .into(),
                w,
                cx,
            );
            let s = app.read(cx);
            assert!(s.studio.tools.pending.is_none());
            assert_eq!(s.studio.runtime.running().len(), 1);
        })
        .unwrap();
        let until = Instant::now() + Duration::from_secs(180);
        loop {
            cx.executor().advance_clock(Duration::from_millis(40));
            events.pump(cx);
            if cx.update(|cx| {
                let s = app.read(cx);
                assert!(s.studio.tools.pending.is_none());
                assert!(
                    s.studio
                        .runtime
                        .acp
                        .as_ref()
                        .unwrap()
                        .snapshot()
                        .pending
                        .is_none()
                );
                s.studio.runtime.running().is_empty()
            }) {
                break;
            }
            assert!(Instant::now() < until, "project turn timed out");
            thread::sleep(Duration::from_millis(40));
        }
        let pid = agent_pid(&program).expect("missing process");
        assert_eq!(*process.get_or_insert(pid), pid);
        cx.update(|cx| {
            let s = app.read(cx);
            let db = s.local.as_ref().unwrap();
            let rows = db.acp_history(db.selected, Some(&project), None).unwrap();
            assert_eq!(rows.len(), index + 1);
            assert_eq!(db.jobs(false, 8).unwrap().len(), rows.len());
            assert_eq!(
                db.acp_trust(&project, entry.connection_id(), &fingerprint)
                    .unwrap()
                    .as_deref(),
                Some(policy.as_str())
            );
            let settings = s
                .studio
                .tools
                .conversation
                .as_ref()
                .unwrap()
                .link
                .settings();
            assert_eq!(settings.mode.as_ref().unwrap().current, mode);
            let row = &rows[index];
            assert!(row.session.is_some() && row.session == rows[0].session);
            assert_eq!(row.status, "已完成");
            assert!(row.goal == *goal);
            let answer = row.response.as_deref().unwrap();
            assert!(answer.contains(marker) && answer.contains(&a));
            if index == 1 {
                assert!(answer.contains(&b) && answer.contains("discount"));
            }
            assert_eq!(
                row.tools.iter().filter(|v| v.starts_with("工具 ")).count(),
                1
            );
            assert!(row.tools.iter().any(|v| v.contains("读取文件")));
            assert!(s.direct_turn().is_some());
        });
        assert!(acp_sample(&root) == before);
    }
    cx.update_window(win, |_, w, cx| {
        let editor = app.read(cx).studio.tools.agent.task.clone();
        editor.update(cx, |v, cx| v.focus(w, cx));
        w.render_frame(cx);
        w.input("撤销后留下这份草稿", cx);
        click("acp-access".into(), w, cx);
        click("acp-revoke".into(), w, cx);
        let s = app.read(cx);
        let db = s.local.as_ref().unwrap();
        assert_eq!(
            db.acp_trust(&project, entry.connection_id(), &fingerprint)
                .unwrap(),
            None
        );
        assert!(s.studio.tools.conversation.is_none() && s.direct_turn().is_none());
        assert_eq!(editor.read(cx).value().as_str(), "撤销后留下这份草稿");
        assert_eq!(db.jobs(false, 8).unwrap().len(), 2);
    })
    .unwrap();
    let until = Instant::now() + Duration::from_secs(10);
    while agent_pid(&program).is_some() {
        assert!(Instant::now() < until, "revoked process still running");
        thread::sleep(Duration::from_millis(40));
    }
    println!(
        "Two reads, one process, one project grant, revoke closed the session with draft intact."
    );
}
