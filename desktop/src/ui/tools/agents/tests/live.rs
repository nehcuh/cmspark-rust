//! Windows, explicit opt-in only. This runs a real executable with the current
//! account's permissions and may make paid model requests. Only the disposable
//! export.py fixture and an in-memory desktop profile are used.
use super::{Mode, Page, click, fixture};
use crate::execution::{
    patch::Draft,
    profile::{self, Profile, Target, acp_sample, panel},
};
use crate::protocol::options::Kind;
use gpui_kit::{AnyWindowHandle, AppContext, Entity, TestAppContext, test::TestWindowExt};
use std::{
    env,
    path::{Path, PathBuf},
    sync::atomic::AtomicBool,
    thread,
    time::{Duration, Instant},
};

mod project;
mod queue;

// Only print fixed categories. Neither the diagnostic nor the activity's
// source, directory, permission target or response may be copied to CI logs.
fn host_result(message: &str) -> &'static str {
    [
        ("智能体未正常返回完整的文本答复", "empty-or-incomplete"),
        ("智能体报告工具执行失败", "tool-error"),
        ("助手报告了审查或起草范围以外", "outside-requested-scope"),
        ("智能体未报告操作结果", "missing-tool-result"),
        ("操作请求与本轮", "inconsistent-permission"),
        ("批准后的操作对象已变化", "target-changed"),
        ("确认期间文件或目录已变化", "file-changed"),
        ("未批准本次读取", "read-denied"),
        ("未向助手授予", "reverse-request-denied"),
        ("本轮有操作未获授权", "permission-denied"),
        ("服务协议或响应不符合预期", "protocol-error"),
        ("服务拒绝了请求或报告错误", "rpc-error"),
        ("服务响应超出限制", "response-limit"),
        ("子进程响应中断", "pipe-closed"),
        ("程序或目录已变化", "binding-changed"),
        ("进程等待超时", "timeout"),
        ("连接已结束", "session-closed"),
        ("智能体已取消", "agent-cancelled"),
        ("已停止", "stopped"),
        ("程序或服务已返回", "returned"),
    ]
    .into_iter()
    .find_map(|(prefix, label)| message.starts_with(prefix).then_some(label))
    .unwrap_or("unclassified")
}

fn report_turn(rt: &crate::runtime::Runtime, turn: usize) {
    let phase = match turn {
        0 => "review",
        1 => "follow-up",
        _ => "proposal",
    };
    let state = rt.acp.as_ref().map(|a| a.snapshot());
    let outcome = match state.as_ref().and_then(|s| s.outcome) {
        Some("completed") => "completed",
        Some("failed") => "failed",
        Some("stopped") => "stopped",
        Some("denied") => "denied",
        _ => "unknown",
    };
    let last = state
        .as_ref()
        .and_then(|s| s.lines.iter().rev().find(|line| line.starts_with("工具 ")));
    let tool = last
        .and_then(|line| {
            [
                ("读取文件", "read"),
                ("执行命令", "execute"),
                ("编辑文件", "edit"),
                ("删除文件", "delete"),
                ("移动文件", "move"),
                ("搜索", "search"),
                ("访问网络", "fetch"),
            ]
            .into_iter()
            .find_map(|(name, label)| line.contains(name).then_some(label))
        })
        .unwrap_or("unknown");
    let stage = last
        .and_then(|line| {
            [
                ("已完成", "completed"),
                ("失败", "failed"),
                ("未授权", "blocked"),
                ("已允许本次读取", "granted"),
                ("执行中", "in-progress"),
                ("待执行", "pending"),
            ]
            .into_iter()
            .find_map(|(name, label)| line.ends_with(name).then_some(label))
        })
        .unwrap_or("unknown");
    let host = host_result(&rt.tool_status);
    eprintln!("ACP phase={phase} outcome={outcome} host={host} last-tool={tool} stage={stage}");
}

// Only compare the specified executable among this test's own direct children.
fn agent_pid(program: &Path) -> Option<u32> {
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
    use windows_sys::Win32::{
        Foundation::INVALID_HANDLE_VALUE,
        System::Diagnostics::ToolHelp::{
            CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW,
            TH32CS_SNAPPROCESS,
        },
    };
    let name = program.file_name().unwrap().to_str().unwrap();
    let mut found = None;
    // SAFETY: the read-only snapshot is owned for the whole iteration.
    unsafe {
        let h = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        assert_ne!(h, INVALID_HANDLE_VALUE);
        let snapshot = OwnedHandle::from_raw_handle(h);
        let mut entry = PROCESSENTRY32W {
            dwSize: size_of::<PROCESSENTRY32W>() as u32,
            ..Default::default()
        };
        let mut ok = Process32FirstW(snapshot.as_raw_handle(), &mut entry);
        assert_ne!(ok, 0);
        while ok != 0 {
            if entry.th32ParentProcessID == std::process::id() {
                let encoded = entry.szExeFile.split(|n| *n == 0).next().unwrap();
                if String::from_utf16_lossy(encoded).eq_ignore_ascii_case(name) {
                    assert!(
                        found.replace(entry.th32ProcessID).is_none(),
                        "duplicate agent"
                    );
                }
            }
            ok = Process32NextW(snapshot.as_raw_handle(), &mut entry);
        }
    }
    found
}

fn local_profile(root: &Path, program: &Path) -> Profile {
    Profile::new(
        "main-window-qa",
        Target::Program {
            agent: true,
            program: program.to_owned(),
            root: root.to_owned(),
            args: "[]".into(),
        },
        false,
        "",
        "",
    )
    .unwrap()
}

struct Events {
    work: async_channel::Receiver<crate::Event>,
    ui: async_channel::Sender<crate::Event>,
}

impl Events {
    fn pump(&self, cx: &mut TestAppContext) {
        while let Ok(event) = self.work.try_recv() {
            self.ui.try_send(event).unwrap();
        }
        cx.run_until_parked();
    }
}

fn main_window(
    cx: &mut TestAppContext,
    entry: &Profile,
) -> (AnyWindowHandle, Entity<crate::Workspace>, Events) {
    let (win, app) = fixture(cx, false);
    // Forward worker events through the normal UI pump from the thread owning
    // GPUI's deterministic scheduler, as in the desktop's live HTTP tests.
    let (events, work) = async_channel::bounded(16);
    let ui = cx
        .update_window(win, |_, w, cx| {
            w.activate_window();
            app.update(cx, |s, cx| {
                profile::change(s.local.as_ref().unwrap(), entry, false).unwrap();
                s.page(Page::Resources, w, cx);
                s.studio.tools.show = true;
                s.studio.tools.mode = Mode::Agent;
                std::mem::replace(&mut s.tx, events)
            })
        })
        .unwrap();
    cx.run_until_parked();
    (win, app, Events { work, ui })
}

#[gpui_kit::test]
#[ignore = "opt in with CMSPARK_TEST_REAL_ACP=1, isolated fixture, and a trusted real ACP executable"]
fn main_window_review_refuse_followup_and_propose(cx: &mut TestAppContext) {
    assert_eq!(env::var("CMSPARK_TEST_REAL_ACP").as_deref(), Ok("1"));
    let root = PathBuf::from(env::var_os("CMSPARK_TEST_REAL_ACP_WORKSPACE").unwrap());
    let program = PathBuf::from(env::var_os("CMSPARK_TEST_REAL_ACP_EXE").unwrap());
    let before = acp_sample(&root);
    let marker = before.lines().next().unwrap().strip_prefix("# ").unwrap();
    let entry = local_profile(&root, &program);
    assert!(agent_pid(&program).is_none());
    let code = uuid::Uuid::new_v4().simple().to_string()[..10].to_uppercase();
    let review = format!(
        "本轮核对编号 {code}，仅供后续追问。请用只读文件工具查看当前目录的 export.py。需求是 discount 应减去 7。只回答首行的完整 QA 编号、原表达式和正确表达式，保留符号和数字。"
    );
    let branch_check = env::var("CMSPARK_TEST_ACP_FORK").as_deref() == Ok("1");
    let later = uuid::Uuid::new_v4().simple().to_string()[..10].to_uppercase();
    let followup = "只回答上一轮的核对编号和文件首行完整 QA 编号，不再访问文件。";
    let marked = format!("补充核对编号 {later}，仅供之后核对。{followup}");
    let followup = if branch_check {
        marked.as_str()
    } else {
        followup
    };
    let proposal = "请用只读文件工具查看当前目录的 export.py。目标是让 discount 减去 7。仅为 return 行起草补丁，使用标准统一差异文件头和正确的行号、行数，保留其余内容。";
    let (win, app, events) = main_window(cx, &entry);
    let options = env::var("CMSPARK_TEST_ACP_OPTIONS").ok();
    assert!(matches!(
        options.as_deref(),
        None | Some("kimi" | "opencode")
    ));
    let opencode = options.as_deref() == Some("opencode");
    let direct = options.is_none() && env::var("CMSPARK_TEST_ACP_DIRECT").as_deref() == Ok("1");
    let disconnect = options.is_none() && env::var("CMSPARK_TEST_ACP_RESUME").as_deref() == Ok("1");
    let mut initial_model = None;
    const SECOND_MODEL: &str = "qa/auto/glm-5.3-flash";
    let mut resident = None;
    let mut last_job = None;
    for (turn, goal) in [review.as_str(), followup, proposal]
        .into_iter()
        .enumerate()
    {
        let draft = turn == 2;
        let binding = panel::agent_turn(&entry, goal, draft).unwrap();
        let expected = serde_json::to_string(&panel::agent_prompt(goal, draft).unwrap()).unwrap();
        cx.update_window(win, |_, w, cx| {
            if turn == 0 {
                click(("profile-select", 0usize).into(), w, cx);
                click(("agent-intent", 1usize).into(), w, cx);
                if !direct {
                    click("tool-conversation".into(), w, cx);
                }
            } else if draft {
                if direct {
                    assert!(app.read(cx).direct_turn().is_some());
                    click(("agent-intent", 2usize).into(), w, cx);
                    assert!(app.read(cx).direct_turn().is_none());
                    click(("agent-intent", 1usize).into(), w, cx);
                    assert!(app.read(cx).direct_turn().is_none());
                }
                if !disconnect || direct {
                    click("tool-conversation".into(), w, cx);
                }
                assert!(app.read(cx).studio.tools.conversation.is_none());
                click(("agent-intent", 2usize).into(), w, cx);
            }
            let task = app.read(cx).studio.tools.agent.task.clone();
            assert!(task.read(cx).value().is_empty());
            task.update(cx, |input, cx| input.focus(w, cx));
            w.render_frame(cx);
            w.input(goal, cx);
            assert!(task.read(cx).value().as_str() == goal);
        })
        .unwrap();
        cx.run_until_parked();
        if options.is_some() && turn == 1 {
            // Keep the agent idle long enough to catch failures hidden by a
            // near-instant scripted follow-up (model and mode review).
            if let Ok(raw) = env::var("CMSPARK_TEST_ACP_IDLE_SECS") {
                let pause = raw.parse::<u64>().unwrap();
                assert!((1..=180).contains(&pause));
                thread::sleep(Duration::from_secs(pause));
                cx.executor().advance_clock(Duration::from_secs(pause));
                cx.run_until_parked();
            }
            cx.update_window(win, |_, w, cx| {
                if opencode {
                    click("acp-model".into(), w, cx);
                    click(("acp-setting-choice", 1usize).into(), w, cx);
                }
                click("acp-mode".into(), w, cx);
                click(("acp-setting-choice", 1usize).into(), w, cx);
                let state = app.read(cx);
                let tools = &state.studio.tools;
                assert!(tools.agent.task.read(cx).value().as_str() == goal);
                assert!(state.studio.runtime.running().is_empty());
                assert!(tools.conversation.as_ref().unwrap().choices.changed());
                assert_eq!(agent_pid(&program), resident);
            })
            .unwrap();
            cx.run_until_parked();
        }
        if draft {
            let until = Instant::now() + Duration::from_secs(5);
            while agent_pid(&program).is_some() {
                assert!(
                    Instant::now() < until,
                    "previous conversation still running"
                );
                thread::sleep(Duration::from_millis(50));
            }
        }
        let resume = disconnect && turn == 1;
        if resume {
            cx.update(|cx| {
                let tools = &app.read(cx).studio.tools;
                tools
                    .conversation
                    .as_ref()
                    .unwrap()
                    .link
                    .disconnect_fixture();
            });
            for _ in 0..100 {
                thread::sleep(Duration::from_millis(100));
                cx.executor().advance_clock(Duration::from_millis(200));
                cx.run_until_parked();
                if cx.update(|cx| app.read(cx).studio.tools.can_resume()) {
                    break;
                }
            }
            cx.update_window(win, |_, w, cx| {
                w.render_frame(cx);
                let state = app.read(cx);
                assert!(state.studio.tools.can_resume() && state.direct_turn().is_none());
                assert_eq!(state.studio.runtime.tool_output_job, last_job);
                assert!(state.studio.tools.agent.task.read(cx).value().as_str() == goal);
            })
            .unwrap();
            assert!(agent_pid(&program).is_none());
        }
        let mut refused = None;
        for deny in [true, false] {
            if (deny && turn != 1) || (direct && turn == 1 && !deny && !resume) {
                continue;
            }
            cx.update_window(win, |_, w, cx| {
                click(
                    (if resume {
                        "acp-resume"
                    } else {
                        "prepare-process"
                    })
                    .into(),
                    w,
                    cx,
                );
                let state = app.read(cx);
                let action = state
                    .studio
                    .tools
                    .pending
                    .as_ref()
                    .expect("no approval preview");
                assert!(action.preview.contains(&expected));
                assert!(action.preview.contains(if draft {
                    "起草修改"
                } else {
                    "请求仅审查"
                }));
                assert_eq!(
                    action.preview.contains("连续会话"),
                    !draft && !(direct && turn == 0) && !resume
                );
                assert_eq!(action.preview.contains("接续原会话"), resume);
                if options.is_some() && turn == 1 {
                    let settings = action
                        .reviewed_settings()
                        .expect("missing reviewed settings");
                    assert_eq!(settings.changes.len(), if opencode { 2 } else { 1 });
                    assert!(
                        settings
                            .changes
                            .iter()
                            .any(|c| c.kind == Kind::Mode && c.id == "plan")
                    );
                    if opencode {
                        assert!(
                            settings
                                .changes
                                .iter()
                                .any(|c| c.kind == Kind::Model && c.id == SECOND_MODEL)
                        );
                    }
                    let live = state
                        .studio
                        .tools
                        .conversation
                        .as_ref()
                        .unwrap()
                        .link
                        .settings();
                    assert!(live.same_settings(&settings.original));
                    assert!(live.mode.as_ref().unwrap().current != "plan");
                    assert!(live.model.as_ref().map(|m| &m.current) == initial_model.as_ref());
                }
                if resume {
                    assert!(!action.preview.contains(&code) && !action.preview.contains(marker));
                }
                assert_eq!(
                    profile::identity(action).unwrap(),
                    profile::identity(&binding).unwrap()
                );
                assert_ne!(Some(action.ticket), refused);
                assert_eq!(w.find("confirm-process").disabled(), Some(true));
                if deny {
                    refused = Some(action.ticket);
                    click("deny-process".into(), w, cx);
                    let state = app.read(cx);
                    let tools = &state.studio.tools;
                    assert!(tools.pending.is_none() && state.studio.runtime.running().is_empty());
                    assert!(tools.agent.task.read(cx).value().as_str() == goal);
                    if resume {
                        assert!(tools.conversation.is_none() && tools.can_resume());
                        assert!(agent_pid(&program).is_none());
                    } else {
                        assert!(tools.conversation.as_ref().unwrap().link.active());
                        assert_eq!(agent_pid(&program), resident);
                    }
                    assert_eq!(state.studio.runtime.tool_output_job, last_job);
                    assert!(acp_sample(&root) == before);
                    println!("Follow-up denied, draft and previous result retained.");
                }
            })
            .unwrap();
            cx.run_until_parked();
        }
        // Approval uses real monotonic time. Rendering uses GPUI's virtual timer.
        thread::sleep(Duration::from_millis(610));
        cx.executor().advance_clock(Duration::from_millis(610));
        cx.run_until_parked();
        cx.update_window(win, |_, w, cx| {
            assert!(acp_sample(&root) == before);
            assert_eq!(
                agent_pid(&program),
                if turn == 1 && !resume { resident } else { None }
            );
            if direct && (turn == 0 || resume) {
                click("acp-direct-opt-in".into(), w, cx);
            }
            let action = if direct && turn == 1 && !resume {
                "acp-send"
            } else {
                "confirm-process"
            };
            if turn == 1 && direct && !resume && env::var("CMSPARK_TEST_ACP_KEYBOARD").is_ok() {
                let field = app.read(cx).studio.tools.agent.task.clone();
                field.update(cx, |input, cx| input.focus(w, cx));
                w.render_frame(cx);
                w.press("ctrl-enter", cx);
                w.render_frame(cx);
            } else {
                click(action.into(), w, cx);
            }
        })
        .unwrap();
        // PressEnter is emitted after the input handler yields to GPUI.
        cx.run_until_parked();
        let job = cx
            .update_window(win, |_, _, cx| {
                let state = app.read(cx);
                assert!(state.studio.tools.pending.is_none());
                let jobs = state.studio.runtime.running();
                assert_eq!(jobs.len(), 1, "approval did not launch exactly one agent");
                assert!(jobs[0].kind == crate::store::jobs::Kind::Agent);
                jobs[0].id
            })
            .unwrap();
        assert_ne!(Some(job), last_job);
        let mut resumed_pid = None;
        last_job = Some(job);
        let until = Instant::now() + Duration::from_secs(195);
        loop {
            if resume && resumed_pid.is_none() {
                resumed_pid = agent_pid(&program);
            }
            events.pump(cx);
            if cx.update(|cx| app.read(cx).studio.runtime.running().is_empty()) {
                break;
            }
            assert!(Instant::now() < until, "ACP turn timed out");
            thread::sleep(Duration::from_millis(15));
        }
        assert!(acp_sample(&root) == before);
        let answer = cx
            .update_window(win, |_, w, cx| {
                w.render_frame(cx);
                let state = app.read(cx);
                report_turn(&state.studio.runtime, turn);
                assert!(
                    state.studio.runtime.tool_output_job == Some(job),
                    "missing result for this turn"
                );
                // GPUI registers the result buttons, not the raw div wrapping
                // the text. Both must render for this exact successful job.
                assert_ne!(w.find("tool-to-draft").disabled(), Some(true));
                assert!(w.try_find("clear-output").is_some());
                assert!(state.studio.tools.agent.task.read(cx).value().is_empty());
                assert_eq!(state.direct_turn().is_some(), direct && !draft);
                assert_eq!(state.studio.tools.agent.transcript.len(), turn + 1);
                state.studio.runtime.tool_output.clone().unwrap()
            })
            .unwrap();
        if options.is_some() && !draft {
            // Late usage notifications arrive on the resident process's idle reader.
            let until = Instant::now() + Duration::from_secs(5);
            let actual = loop {
                cx.executor().advance_clock(Duration::from_millis(200));
                events.pump(cx);
                let settings = cx.update(|cx| {
                    app.read(cx)
                        .studio
                        .tools
                        .conversation
                        .as_ref()
                        .unwrap()
                        .link
                        .settings()
                });
                if settings.usage.is_some_and(|u| u.used > 0) {
                    break settings;
                }
                assert!(
                    Instant::now() < until,
                    "no context usage from the resident agent"
                );
                thread::sleep(Duration::from_millis(50));
            };
            let usage = actual.usage.unwrap();
            assert_eq!(usage.size, 131072);
            let mode = actual.mode.as_ref().expect("missing mode");
            let model = actual.model.as_ref().map(|m| m.current.clone());
            if turn == 0 {
                assert!(mode.current != "plan" && mode.choices[1].id == "plan");
                if opencode {
                    let m = actual.model.as_ref().expect("missing model");
                    assert!(m.current != SECOND_MODEL && m.choices[1].id == SECOND_MODEL);
                }
                initial_model = model;
            } else {
                assert!(mode.current == "plan");
                if opencode {
                    assert!(model.as_deref() == Some(SECOND_MODEL));
                } else {
                    assert!(model == initial_model);
                }
                cx.update(|cx| {
                    let s = app.read(cx);
                    assert!(
                        !s.studio
                            .tools
                            .conversation
                            .as_ref()
                            .unwrap()
                            .choices
                            .changed()
                    );
                    let a = s.studio.runtime.acp.as_ref().unwrap().snapshot();
                    assert!(!a.lines.iter().any(|l| l.starts_with("工具 ")));
                });
            }
            println!(
                "ACP settings verified turn={turn} used={} size={}",
                usage.used, usage.size
            );
        }
        match turn {
            0 => {
                let compact = answer.replace(' ', "");
                assert!(
                    answer.contains(marker)
                        && compact.contains("amount+7")
                        && compact.contains("amount-7")
                );
                resident = agent_pid(&program);
                assert!(resident.is_some());
                thread::sleep(Duration::from_secs(2));
                assert_eq!(agent_pid(&program), resident);
                println!("Review matched the undisclosed file marker and both expressions.");
            }
            1 => {
                assert!(answer.contains(&code) && answer.contains(marker));
                if resume {
                    assert!(resumed_pid.is_some() && resumed_pid != resident);
                    if direct {
                        assert_eq!(agent_pid(&program), resumed_pid);
                    }
                    cx.update(|cx| {
                        let state = app.read(cx);
                        assert_eq!(state.studio.tools.conversation.is_some(), direct);
                        let a = state.studio.runtime.acp.as_ref().unwrap().snapshot();
                        assert!(!a.lines.iter().any(|l| l.starts_with("工具 ")));
                    });
                    println!("New process recovered both markers without a second tool call.");
                } else {
                    assert_eq!(agent_pid(&program), resident);
                    println!("Reapproved follow-up retained the same process and random code.");
                }
            }
            _ => {
                let patch = Draft::parse(&answer).expect("missing or malformed unified diff");
                let preview = patch.review(&binding, &AtomicBool::new(false)).unwrap();
                let lines = preview.preview.lines().collect::<Vec<_>>();
                assert!(
                    lines.contains(&"-    return amount + 7")
                        && lines.contains(&"+    return amount - 7")
                );
                assert!(acp_sample(&root) == before);
                println!("Fresh proposal matched disk. No changes applied.");
            }
        }
    }
    if branch_check {
        // Select the first review after a follow-up and an independent proposal.
        // No model text or random markers may go into the diagnostic log.
        let (source, anchor) = cx
            .update_window(win, |_, w, cx| {
                let db = app.read(cx).local.as_ref().unwrap();
                let source = db.selected;
                let rows = db.acp_history(source, None, None).unwrap();
                assert_eq!(rows.len(), 3);
                let anchor = rows[0].job;
                assert!(rows[0].goal.contains(&code) && rows[1].goal.contains(&later));
                let button: gpui_kit::ElementId = ("acp-fork", anchor as usize).into();
                w.render_frame(cx);
                app.read(cx).studio.tools.agent.transcript.reveal_first();
                click(button, w, cx);
                let s = app.read(cx);
                assert_ne!(s.local.as_ref().unwrap().selected, source);
                assert!(s.studio.runtime.running().is_empty() && s.direct_turn().is_none());
                assert_eq!(s.studio.tools.agent.transcript.len(), 1);
                w.click("acp-preview", cx);
                w.render_frame(cx);
                w.click("acp-preview", cx);
                let task = app.read(cx).studio.tools.agent.task.clone();
                task.update(cx, |v, cx| v.focus(w, cx));
                w.render_frame(cx);
                w.input(
                    "只按附带的问答，列出其中所有核对编号和 QA 编号。只写编号，不调用工具。",
                    cx,
                );
                (source, anchor)
            })
            .unwrap();
        // Deliver InputEvent::Change before the separate click. A delayed edit
        // must invalidate an outstanding preview even if the text is identical.
        cx.run_until_parked();
        cx.update_window(win, |_, w, cx| {
            click("prepare-process".into(), w, cx);
            let pending = app
                .read(cx)
                .studio
                .tools
                .pending
                .as_ref()
                .expect("branch preview");
            assert!(pending.preview.contains(&code) && pending.preview.contains(marker));
            assert!(!pending.preview.contains(&later) && !pending.preview.contains(proposal));
            assert!(pending.preview.contains("1 轮") && pending.preview.contains("请求仅审查"));
        })
        .unwrap();
        cx.run_until_parked();
        thread::sleep(Duration::from_millis(620));
        cx.executor().advance_clock(Duration::from_millis(620));
        cx.run_until_parked();
        let job = cx
            .update_window(win, |_, w, cx| {
                w.render_frame(cx);
                let state = app.read(cx);
                let tools = &state.studio.tools;
                let ticket = tools.pending.as_ref().expect("lost branch prompt").ticket;
                assert!(
                    tools.agent.review_current(ticket, cx),
                    "stale branch review"
                );
                assert!(
                    tools.current(state.local.as_ref()),
                    "stale branch connection"
                );
                assert_ne!(w.find("confirm-process").disabled(), Some(true));
                click("confirm-process".into(), w, cx);
                let state = app.read(cx);
                assert!(
                    state.studio.tools.pending.is_none(),
                    "branch approval still open"
                );
                let active = state.studio.runtime.running();
                assert_eq!(active.len(), 1, "expected a single branch launch");
                active[0].id
            })
            .unwrap();
        let until = Instant::now() + Duration::from_secs(195);
        loop {
            events.pump(cx);
            if cx.update(|cx| app.read(cx).studio.runtime.running().is_empty()) {
                break;
            }
            assert!(Instant::now() < until, "branch timed out");
            thread::sleep(Duration::from_millis(15));
        }
        cx.update(|cx| {
            let s = app.read(cx);
            let db = s.local.as_ref().unwrap();
            assert_eq!(s.studio.runtime.tool_output_job, Some(job));
            assert_eq!(db.acp_history(source, None, None).unwrap().len(), 3);
            let rows = db.acp_history(db.selected, None, None).unwrap();
            assert_eq!(rows.len(), 2);
            assert_eq!(
                db.acp_context_jobs(db.selected, None, job).unwrap(),
                [anchor, job]
            );
            assert!(rows[1].session.is_none() && rows[1].tools.is_empty());
            let reply = rows[1].response.as_deref().expect("missing answer to fork");
            assert!(reply.contains(&code) && reply.contains(marker) && !reply.contains(&later));
        });
        assert!(acp_sample(&root) == before);
        println!("Branch matched only the first review, without another tool call.");
    }
}

#[gpui_kit::test]
#[ignore = "CMSPARK_TEST_CONTROLLED_ACP=1 with an isolated permission-requesting ACP fixture"]
fn main_window_acp_permission_allow_refuse_and_stop(cx: &mut TestAppContext) {
    assert_eq!(env::var("CMSPARK_TEST_CONTROLLED_ACP").as_deref(), Ok("1"));
    let root = PathBuf::from(env::var_os("CMSPARK_TEST_CONTROLLED_ACP_WORKSPACE").unwrap());
    let program = PathBuf::from(env::var_os("CMSPARK_TEST_CONTROLLED_ACP_EXE").unwrap());
    let before = acp_sample(&root);
    let entry = local_profile(&root, &program);
    let (win, app, events) = main_window(cx, &entry);
    let read = "请读取 export.py 并核对折扣的计算方法。";
    let mut previous = None;
    for (goal, outcome, error) in [
        (read, "completed", None),
        (read, "denied", None),
        (read, "stopped", None),
        ("空答复演练", "failed", Some("empty-or-incomplete")),
        ("失败演练", "failed", Some("tool-error")),
    ] {
        cx.update_window(win, |_, w, cx| {
            if previous.is_none() {
                click(("profile-select", 0usize).into(), w, cx);
                click(("agent-intent", 1usize).into(), w, cx);
            }
            let task = app.read(cx).studio.tools.agent.task.clone();
            if error.is_some() {
                task.update(cx, |input, cx| input.set_value("", w, cx));
            }
            if task.read(cx).value().is_empty() {
                task.update(cx, |input, cx| input.focus(w, cx));
                w.input(goal, cx);
            }
            assert!(task.read(cx).value().as_str() == goal);
        })
        .unwrap();
        events.pump(cx);
        cx.update_window(win, |_, w, cx| {
            click("prepare-process".into(), w, cx);
            let tools = &app.read(cx).studio.tools;
            let preview = &tools.pending.as_ref().expect("no preview").preview;
            assert!(preview.contains(goal) && preview.contains("请求仅审查"));
            assert!(agent_pid(&program).is_none());
        })
        .unwrap();
        events.pump(cx);
        thread::sleep(Duration::from_millis(620));
        cx.executor().advance_clock(Duration::from_millis(620));
        let job = cx
            .update_window(win, |_, w, cx| {
                click("confirm-process".into(), w, cx);
                let rt = &app.read(cx).studio.runtime;
                assert_eq!(rt.running().len(), 1);
                assert!(rt.tool_output.is_none());
                rt.running()[0].id
            })
            .unwrap();
        let until = Instant::now() + Duration::from_secs(30);
        if let Some(expected) = error {
            loop {
                events.pump(cx);
                if cx.update(|cx| {
                    let rt = &app.read(cx).studio.runtime;
                    assert!(
                        rt.acp.as_ref().unwrap().snapshot().pending.is_none(),
                        "unexpected permission"
                    );
                    rt.running().is_empty()
                }) {
                    break;
                }
                assert!(Instant::now() < until, "fixture did not finish");
                thread::sleep(Duration::from_millis(15));
            }
            cx.update_window(win, |_, w, cx| {
                w.render_frame(cx);
                let s = app.read(cx);
                let rt = &s.studio.runtime;
                let state = rt.acp.as_ref().unwrap().snapshot();
                let category = host_result(&rt.tool_status);
                eprintln!("ACP controlled failure expected={expected} host={category}");
                assert_eq!(category, expected);
                assert!(state.job == job && state.outcome == Some("failed"));
                assert!(rt.tool_output.is_none() && rt.tool_output_job.is_none());
                assert!(s.studio.tools.agent.task.read(cx).value().as_str() == goal);
                for control in ["acp-allow-once", "acp-refuse", "tool-to-draft"] {
                    assert!(w.try_find(control).is_none());
                }
                // Clear now belongs to the conversation, including earlier
                // successes. A failed turn must have no usable answer.
                assert!(w.try_find("clear-output").is_some());
                assert!(w.try_find(("copy-acp-answer", job as usize)).is_none());
            })
            .unwrap();
            assert!(acp_sample(&root) == before);
            assert!(agent_pid(&program).is_none());
            continue;
        }
        let permission = loop {
            events.pump(cx);
            let pending = cx.update(|cx| {
                let rt = &app.read(cx).studio.runtime;
                let state = rt.acp.as_ref().unwrap().snapshot();
                assert_eq!(job, state.job);
                assert!(
                    state.outcome.is_none(),
                    "turn ended before asking for permission"
                );
                state.pending
            });
            if let Some(request) = pending {
                break request;
            }
            assert!(Instant::now() < until, "no permission request");
            thread::sleep(Duration::from_millis(10));
        };
        assert!(permission.target == "export.py", "unexpected file target");
        let ticket = permission.ticket;
        assert_ne!(previous, Some((job, ticket)));
        // The activity watcher runs every 100 ms on the GPUI clock.
        cx.executor().advance_clock(Duration::from_millis(120));
        events.pump(cx);
        cx.update_window(win, |_, w, cx| {
            w.render_frame(cx);
            assert_ne!(w.find("acp-refuse").disabled(), Some(true));
            app.update(cx, |s, cx| {
                s.answer_acp(job, uuid::Uuid::new_v4(), true, 1, w, cx);
                s.answer_acp(job + 1, ticket, true, 1, w, cx);
                s.answer_acp(job, ticket, true, 2, w, cx);
                if let Some((old_job, old_ticket)) = previous {
                    s.answer_acp(old_job, old_ticket, true, 1, w, cx);
                }
                let state = s.studio.runtime.acp.as_ref().unwrap().snapshot();
                let pending = state.pending.expect("stale click consumed current request");
                assert_eq!(pending.ticket, ticket);
                if !pending.ready {
                    assert_eq!(w.find("acp-allow-once").disabled(), Some(true));
                }
            });
        })
        .unwrap();
        previous = Some((job, ticket));
        if outcome == "completed" {
            while !cx.update(|cx| {
                app.read(cx)
                    .studio
                    .runtime
                    .acp
                    .as_ref()
                    .unwrap()
                    .snapshot()
                    .pending
                    .is_some_and(|p| p.ticket == ticket && p.ready)
            }) {
                assert!(Instant::now() < until, "read approval never enabled");
                thread::sleep(Duration::from_millis(20));
                cx.executor().advance_clock(Duration::from_millis(20));
                events.pump(cx);
            }
            cx.executor().advance_clock(Duration::from_millis(120));
            events.pump(cx);
        }
        assert!(acp_sample(&root) == before);
        cx.update_window(win, |_, w, cx| match outcome {
            "completed" => click("acp-allow-once".into(), w, cx),
            "denied" => click("acp-refuse".into(), w, cx),
            _ => {
                click(("cancel-job", job as usize).into(), w, cx);
                assert_eq!(w.find(("cancel-job", job as usize)).disabled(), Some(true));
                assert!(w.try_find("acp-allow-once").is_none());
            }
        })
        .unwrap();
        loop {
            events.pump(cx);
            if cx.update(|cx| app.read(cx).studio.runtime.running().is_empty()) {
                break;
            }
            assert!(Instant::now() < until, "turn did not end after decision");
            thread::sleep(Duration::from_millis(15));
        }
        cx.update_window(win, |_, w, cx| {
            w.render_frame(cx);
            let s = app.read(cx);
            let rt = &s.studio.runtime;
            let activity = rt.acp.as_ref().unwrap();
            let state = activity.snapshot();
            assert_eq!(state.job, job);
            assert_eq!(state.outcome, Some(outcome));
            assert!(state.pending.is_none() && !activity.answer(ticket, true));
            assert!(w.try_find("acp-allow-once").is_none());
            assert!(w.try_find(("cancel-job", job as usize)).is_none());
            let task = s.studio.tools.agent.task.read(cx).value();
            if outcome == "completed" {
                assert!(task.is_empty());
                assert_eq!(rt.tool_output_job, Some(job));
                assert_eq!(
                    state
                        .lines
                        .iter()
                        .filter(|line| line.starts_with("工具 "))
                        .count(),
                    1,
                    "repeated updates must replace one tool row"
                );
                assert!(
                    rt.tool_output
                        .as_ref()
                        .is_some_and(|v| v.contains("ACP-READ-VERIFIED"))
                );
                assert!(w.try_find("tool-to-draft").is_some());
            } else {
                assert!(task.as_str() == goal);
                assert!(rt.tool_output_job.is_none() && rt.tool_output.is_none());
                assert!(w.try_find("tool-to-draft").is_none());
            }
        })
        .unwrap();
        assert!(acp_sample(&root) == before);
        assert!(agent_pid(&program).is_none());
        println!("Main-window ACP read permission · {outcome} · no duplicate or stale approval.");
    }
}
