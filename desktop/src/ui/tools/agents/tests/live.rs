//! Windows, explicit opt-in only. This runs a real executable with the current
//! account's permissions and may make paid model requests. Only the disposable
//! export.py fixture and an in-memory desktop profile are used.
use super::{Mode, Page, click, fixture};
use crate::execution::{
    patch::Draft,
    profile::{self, Profile, Target, acp_sample, panel},
};
use gpui_kit::{AppContext, TestAppContext, test::TestWindowExt};
use std::{
    env,
    path::{Path, PathBuf},
    sync::atomic::AtomicBool,
    thread,
    time::{Duration, Instant},
};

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

#[gpui_kit::test]
#[ignore = "opt in with CMSPARK_TEST_REAL_ACP=1, isolated fixture, and a trusted real ACP executable"]
fn main_window_review_refuse_followup_and_propose(cx: &mut TestAppContext) {
    assert_eq!(env::var("CMSPARK_TEST_REAL_ACP").as_deref(), Ok("1"));
    let root = PathBuf::from(env::var_os("CMSPARK_TEST_REAL_ACP_WORKSPACE").unwrap());
    let program = PathBuf::from(env::var_os("CMSPARK_TEST_REAL_ACP_EXE").unwrap());
    let before = acp_sample(&root);
    let marker = before.lines().next().unwrap().strip_prefix("# ").unwrap();
    let entry = Profile::new(
        "main-window-qa",
        Target::Program {
            agent: true,
            program: program.clone(),
            root: root.clone(),
            args: "[]".into(),
        },
        false,
        "",
        "",
    )
    .unwrap();
    assert!(agent_pid(&program).is_none());
    let code = uuid::Uuid::new_v4().simple().to_string()[..10].to_uppercase();
    let review = format!(
        "本轮核对编号 {code}，仅供后续追问。请用只读文件工具查看当前目录的 export.py。需求是 discount 应减去 7。只回答首行的完整 QA 编号、原表达式和正确表达式，保留符号和数字。"
    );
    let followup = "只回答上一轮的核对编号和文件首行完整 QA 编号，不再访问文件。";
    let proposal = "请用只读文件工具查看当前目录的 export.py。目标是让 discount 减去 7。仅为 return 行起草补丁，使用标准统一差异文件头和正确的行号、行数，保留其余内容。";
    let (win, app) = fixture(cx, false);
    // Forward worker events through the normal UI pump from the thread owning
    // GPUI's deterministic scheduler, as in the desktop's live HTTP tests.
    let (events, work) = async_channel::bounded(16);
    let ui = cx
        .update_window(win, |_, w, cx| {
            w.activate_window();
            app.update(cx, |s, cx| {
                profile::change(s.local.as_ref().unwrap(), &entry, false).unwrap();
                s.page(Page::Resources, w, cx);
                s.studio.tools.show = true;
                s.studio.tools.mode = Mode::Agent;
                std::mem::replace(&mut s.tx, events)
            })
        })
        .unwrap();
    cx.run_until_parked();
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
                click("tool-conversation".into(), w, cx);
            } else if draft {
                click("tool-conversation".into(), w, cx);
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
        let mut refused = None;
        for deny in [true, false] {
            if deny && turn != 1 {
                continue;
            }
            cx.update_window(win, |_, w, cx| {
                click("prepare-process".into(), w, cx);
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
                assert_eq!(action.preview.contains("连续会话"), !draft);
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
                    assert!(tools.conversation.as_ref().unwrap().link.active());
                    assert_eq!(state.studio.runtime.tool_output_job, last_job);
                    assert_eq!(agent_pid(&program), resident);
                    assert!(acp_sample(&root) == before);
                    println!(
                        "Follow-up denied; draft, previous result and original agent retained."
                    );
                }
            })
            .unwrap();
            cx.run_until_parked();
        }
        // Approval uses real monotonic time. Rendering uses GPUI's virtual timer.
        thread::sleep(Duration::from_millis(610));
        cx.executor().advance_clock(Duration::from_millis(610));
        cx.run_until_parked();
        let job = cx
            .update_window(win, |_, w, cx| {
                assert!(acp_sample(&root) == before);
                assert_eq!(agent_pid(&program), if turn == 1 { resident } else { None });
                click("confirm-process".into(), w, cx);
                let state = app.read(cx);
                assert!(state.studio.tools.pending.is_none());
                let jobs = state.studio.runtime.running();
                assert_eq!(jobs.len(), 1, "approval did not launch exactly one agent");
                assert!(jobs[0].kind == crate::store::jobs::Kind::Agent);
                jobs[0].id
            })
            .unwrap();
        assert_ne!(Some(job), last_job);
        last_job = Some(job);
        let until = Instant::now() + Duration::from_secs(195);
        loop {
            while let Ok(event) = work.try_recv() {
                ui.try_send(event).unwrap();
            }
            cx.run_until_parked();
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
                assert_eq!(state.studio.runtime.tool_output_job, Some(job));
                // GPUI registers the result buttons, not the raw div wrapping
                // the text. Both must render for this exact successful job.
                assert_ne!(w.find("tool-to-draft").disabled(), Some(true));
                assert!(w.try_find("clear-output").is_some());
                assert!(state.studio.tools.agent.task.read(cx).value().is_empty());
                state.studio.runtime.tool_output.clone().unwrap()
            })
            .unwrap();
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
                assert_eq!(agent_pid(&program), resident);
                assert!(answer.contains(&code) && answer.contains(marker));
                println!("Reapproved follow-up retained the same process and random code.");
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
}
