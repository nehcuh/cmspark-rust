//! Drain real worker events only after staging two follow-ups and a newer draft.
use super::*;

#[gpui_kit::test]
#[ignore = "CMSPARK_TEST_REAL_ACP=1 with an isolated workspace and a trusted ACP executable"]
fn main_window_queued_followups_preserve_newer_draft(cx: &mut TestAppContext) {
    assert_eq!(env::var("CMSPARK_TEST_REAL_ACP").as_deref(), Ok("1"));
    let root = PathBuf::from(env::var_os("CMSPARK_TEST_REAL_ACP_WORKSPACE").unwrap());
    let program = PathBuf::from(env::var_os("CMSPARK_TEST_REAL_ACP_EXE").unwrap());
    assert!(root.is_absolute() && agent_pid(&program).is_none());
    let before = acp_sample(&root);
    let marker = before.lines().next().unwrap().strip_prefix("# ").unwrap();
    let [a, b, c, d] = ["AA", "BB", "CC", "DD"].map(|prefix| {
        let value = uuid::Uuid::new_v4().simple().to_string();
        format!("{prefix}-{}", value[..8].to_uppercase())
    });
    let first = format!(
        "工单 {a}。仅用内置 Read 工具读取绝对路径「{}」一次，只传路径，拒绝后停止，不用其他工具。仅回答本次工单号和文件首行完整 QA 编号。",
        root.join("export.py").display()
    );
    let second = format!(
        "工单 {b}。禁止调用工具或再读取文件。只列出首问 AA 工单号、本次 BB 工单号和首问的完整 QA 编号。"
    );
    let third = format!(
        "工单 {c}。禁止调用工具或再读取文件。只列出上一轮 BB 工单号、本次 CC 工单号和首问的完整 QA 编号。"
    );
    let draft = format!("保留在输入框的下一条草稿 {d}");
    let access = env::var("CMSPARK_TEST_DESKTOP_POLICY").ok();
    let policy = match access.as_deref() {
        None => None,
        Some("read") => Some(1usize),
        Some("auto") => Some(2usize),
        Some("never") => Some(3usize),
        _ => panic!("invalid test permission choice"),
    };
    let (win, app, events) = main_window(cx, &local_profile(&root, &program));
    let editor = cx
        .update_window(win, |_, w, cx| {
            click(("profile-select", 0usize).into(), w, cx);
            if policy.is_none_or(|v| v == 1) {
                click(("agent-intent", 1usize).into(), w, cx);
            }
            if let Some(i) = policy {
                click("acp-access".into(), w, cx);
                click(("acp-policy", i).into(), w, cx);
            }
            let editor = app.read(cx).studio.tools.agent.task.clone();
            editor.update(cx, |v, cx| v.focus(w, cx));
            w.render_frame(cx);
            w.input(&first, cx);
            editor
        })
        .unwrap();
    cx.run_until_parked();
    cx.update_window(win, |_, w, cx| click("prepare-process".into(), w, cx))
        .unwrap();
    cx.run_until_parked();
    thread::sleep(Duration::from_millis(620));
    cx.executor().advance_clock(Duration::from_millis(620));
    cx.run_until_parked();
    let first_job = cx
        .update_window(win, |_, w, cx| {
            click("acp-direct-opt-in".into(), w, cx);
            click("confirm-process".into(), w, cx);
            let rt = &app.read(cx).studio.runtime;
            assert_eq!(rt.running().len(), 1);
            rt.running()[0].id
        })
        .unwrap();
    cx.run_until_parked();
    // No worker event reaches GPUI yet, even if the assistant answers quickly.
    // The two queue actions must neither approve a new run nor change the job.
    for (index, goal) in [&second, &third, &draft].into_iter().enumerate() {
        cx.update_window(win, |_, w, cx| {
            assert!(app.read(cx).studio.tools.agent.task == editor);
            assert!(editor.read(cx).value().is_empty());
            editor.update(cx, |v, cx| v.focus(w, cx));
            w.render_frame(cx);
            w.input(goal, cx);
        })
        .unwrap();
        cx.run_until_parked();
        cx.update_window(win, |_, w, cx| {
            w.render_frame(cx);
            assert!(editor.read(cx).value().as_str() == goal.as_str());
            match index {
                0 => {
                    w.press("ctrl-enter", cx);
                }
                1 => click("acp-enqueue".into(), w, cx),
                _ => {}
            }
        })
        .unwrap();
        cx.run_until_parked();
        cx.update(|cx| {
            let s = app.read(cx);
            let db = s.local.as_ref().unwrap();
            assert!(s.studio.tools.pending.is_none());
            assert_eq!(s.studio.runtime.running().len(), 1);
            assert_eq!(s.studio.runtime.running()[0].id, first_job);
            assert_eq!(db.jobs(false, 8).unwrap().len(), 1);
            assert_eq!(
                db.acp_queue(db.selected, None).unwrap().len(),
                (index + 1).min(2)
            );
        });
    }
    let until = Instant::now() + Duration::from_secs(10);
    let pid = loop {
        if let Some(pid) = agent_pid(&program) {
            break pid;
        }
        assert!(
            Instant::now() < until,
            "missing continuous assistant process"
        );
        thread::sleep(Duration::from_millis(25));
    };
    let until = Instant::now() + Duration::from_secs(3 * 195);
    let decision = env::var("CMSPARK_TEST_QUEUE_PERMISSION").ok();
    assert!(matches!(
        decision.as_deref(),
        None | Some("deny" | "stop" | "allow" | "pause")
    ));
    let mut answered = false;
    loop {
        cx.executor().advance_clock(Duration::from_millis(50));
        events.pump(cx);
        if policy.is_some() {
            cx.update(|cx| {
                assert!(
                    app.read(cx)
                        .studio
                        .runtime
                        .acp
                        .as_ref()
                        .unwrap()
                        .snapshot()
                        .pending
                        .is_none(),
                    "unexpected manual permission"
                )
            });
        }
        if let Some(action) = decision.as_deref()
            && !answered
            && cx.update(|cx| {
                app.read(cx)
                    .studio
                    .runtime
                    .acp
                    .as_ref()
                    .unwrap()
                    .snapshot()
                    .pending
                    .is_some_and(|p| p.ready && p.target == "export.py")
            })
        {
            cx.update_window(win, |_, w, cx| {
                w.render_frame(cx);
                let s = app.read(cx);
                let turn = s
                    .permission_turn(first_job)
                    .expect("missing original question");
                assert_eq!(turn.goal, first);
                assert!(s.permission_turn(first_job + 1).is_none());
                assert!(
                    w.try_find(("acp-read-question", first_job as usize))
                        .is_some()
                );
                match action {
                    "allow" => click("acp-allow-once".into(), w, cx),
                    "pause" => {
                        let db = app.read(cx).local.as_ref().unwrap();
                        let id = db.acp_queue(db.selected, None).unwrap()[0].id;
                        click(("acp-take", id as usize).into(), w, cx);
                        w.render_frame(cx);
                        click("acp-allow-once".into(), w, cx);
                    }
                    "deny" => click("acp-refuse".into(), w, cx),
                    _ => click(("cancel-job", first_job as usize).into(), w, cx),
                }
            })
            .unwrap();
            answered = true;
        }
        let finished = cx.update(|cx| {
            let s = app.read(cx);
            let rt = &s.studio.runtime;
            assert!(
                s.studio.tools.pending.is_none(),
                "unexpected second approval"
            );
            assert!(s.studio.tools.agent.task == editor);
            assert!(editor.read(cx).value().as_str() == draft.as_str());
            assert!(rt.running().len() <= 1);
            if rt.running().is_empty() {
                report_turn(rt, 1);
                true
            } else {
                false
            }
        });
        if finished {
            break;
        }
        assert!(Instant::now() < until, "queue did not finish");
        thread::sleep(Duration::from_millis(30));
    }
    if let Some(action) = decision {
        assert!(answered, "no approval for export.py");
        if action != "allow" {
            cx.update(|cx| {
                let s = app.read(cx);
                let db = s.local.as_ref().unwrap();
                assert_eq!(db.jobs(false, 8).unwrap().len(), 1);
                let queue = db.acp_queue(db.selected, None).unwrap();
                assert_eq!(queue.len(), 2);
                assert!(
                    queue[0].goal == second
                        && queue[1].goal == third
                        && !queue.iter().any(|v| v.claimed)
                );
                assert!(db.acp_draft(db.selected, None).unwrap().unwrap().goal == draft);
                if action != "pause" {
                    assert!(s.direct_turn().is_none());
                }
                assert_eq!(
                    s.studio.runtime.acp.as_ref().unwrap().snapshot().outcome,
                    if action == "deny" {
                        Some("denied")
                    } else if action == "pause" {
                        Some("completed")
                    } else {
                        Some("stopped")
                    }
                );
            });
            assert!(acp_sample(&root) == before);
            return;
        }
    }
    cx.update_window(win, |_, w, cx| {
        w.render_frame(cx);
        let s = app.read(cx);
        let db = s.local.as_ref().unwrap();
        let rows = db.acp_history(db.selected, None, None).unwrap();
        let jobs = db.jobs(false, 8).unwrap();
        if let Ok(expected) = env::var("CMSPARK_TEST_FINAL_MODE") {
            let actual = s
                .studio
                .tools
                .conversation
                .as_ref()
                .unwrap()
                .link
                .settings();
            assert_eq!(actual.mode.as_ref().unwrap().current, expected);
        }
        assert_eq!(jobs.len(), 3, "expected exactly three submissions");
        assert_eq!(rows.len(), 3);
        assert_eq!(rows[0].job, first_job);
        assert!(rows[0].session.is_some());
        for (i, goal) in [&first, &second, &third].into_iter().enumerate() {
            let row = &rows[i];
            assert!(row.goal == *goal, "wrong question at queue position {i}");
            assert!(row.session == rows[0].session);
            assert!(jobs.iter().any(|job| job.id == row.job && job.saved()));
            assert_eq!(row.status, "已完成");
            assert_eq!(
                row.intent,
                if policy.is_some_and(|p| p > 1) {
                    "普通任务"
                } else {
                    "请求仅审查"
                }
            );
            let answer = row.response.as_deref().expect("missing answer");
            assert!(answer.contains(marker) && !answer.contains(&d));
            match i {
                0 => {
                    assert!(row.tools.iter().any(|line| line.contains("读取文件")));
                    assert!(answer.contains(&a) && !answer.contains(&b) && !answer.contains(&c));
                }
                1 => assert!(answer.contains(&a) && answer.contains(&b) && !answer.contains(&c)),
                _ => assert!(answer.contains(&b) && answer.contains(&c)),
            }
            if i > 0 {
                assert!(!row.tools.iter().any(|line| line.starts_with("工具 ")));
            }
        }
        assert_eq!(s.studio.runtime.tool_output_job, Some(rows[2].job));
        assert!(db.acp_queue(db.selected, None).unwrap().is_empty());
        let saved = db
            .acp_draft(db.selected, None)
            .unwrap()
            .expect("missing draft");
        assert!(saved.goal == draft && saved.attempted.is_none());
        assert!(editor.read(cx).value().as_str() == draft.as_str());
        assert_eq!(agent_pid(&program), Some(pid));
        click("tool-conversation".into(), w, cx);
    })
    .unwrap();
    assert!(acp_sample(&root) == before);
    println!("One live process, two FIFO follow-ups, three jobs, untouched unsent draft.");
}
