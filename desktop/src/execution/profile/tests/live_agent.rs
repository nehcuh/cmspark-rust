//! Explicit opt-in only. Supply a trusted, no-argument ACP executable and a
//! disposable workspace containing only export.py. No credentials are loaded.
//! An actual agent can use its own provider, incur charges, and change files.
use crate::{
    execution::{
        Conversation, Prepared, Route,
        patch::Draft,
        profile::{Profile, Target, identity, panel},
    },
    protocol::Operation,
};
use std::{
    env, fs,
    os::windows::fs::MetadataExt,
    path::{Path, PathBuf},
    sync::atomic::AtomicBool,
    thread,
    time::Duration,
};

pub(crate) fn sample(root: &Path) -> String {
    let mut files = fs::read_dir(root).unwrap();
    let item = files.next().unwrap().unwrap();
    assert!(files.next().is_none() && item.file_name() == "export.py");
    let meta = fs::symlink_metadata(item.path()).unwrap();
    assert!(meta.is_file() && meta.len() < 100 && meta.file_attributes() & 0x400 == 0);
    let source = fs::read_to_string(item.path()).unwrap();
    let marker = source
        .lines()
        .next()
        .unwrap()
        .strip_prefix("# QA-")
        .unwrap();
    assert!(marker.len() == 4 && marker.bytes().all(|b| b.is_ascii_digit()));
    let expected = format!("# QA-{marker}\ndef discount(amount):\n    return amount + 7\n");
    assert!(source == expected || source == expected.replace('\n', "\r\n"));
    // Verify both initial fixture formats, then retain the exact original
    // bytes so even an otherwise invisible newline rewrite fails this run.
    source
}

fn approved(entry: &Profile, goal: &str, draft: bool, link: Option<&Conversation>) -> Prepared {
    let mut action = panel::agent_turn(entry, goal, draft).unwrap();
    let expected = panel::agent_prompt(goal, draft).unwrap();
    assert!(
        action
            .preview
            .contains(&serde_json::to_string(&expected).unwrap())
    );
    let Route::Local(program) = &action.route else {
        panic!("expected local stdio")
    };
    let Some(Operation::AcpPrompt { cwd, prompt }) = &program.op else {
        panic!("expected ACP")
    };
    assert_eq!(cwd, program.root.to_str().unwrap());
    assert!(prompt == &expected && action.credential.is_none());
    if let Some(link) = link {
        link.attach(&mut action).unwrap();
    }
    assert!(!action.can_confirm(action.ticket, 1));
    thread::sleep(Duration::from_millis(600));
    assert!(action.can_confirm(action.ticket, 1));
    action
}

#[test]
#[ignore = "real external ACP agent; requires isolated synthetic folder and explicit opt-in"]
fn review_followup_and_propose() {
    assert_eq!(env::var("CMSPARK_TEST_REAL_ACP").as_deref(), Ok("1"));
    let root = PathBuf::from(env::var_os("CMSPARK_TEST_REAL_ACP_WORKSPACE").unwrap());
    let program = PathBuf::from(env::var_os("CMSPARK_TEST_REAL_ACP_EXE").unwrap());
    let entry = Profile::new(
        "review-qa",
        Target::Program {
            agent: true,
            program,
            root: root.clone(),
            args: "[]".into(),
        },
        true,
        "",
        "",
    )
    .unwrap();
    let before = sample(&root);
    let marker = before.lines().next().unwrap().strip_prefix("# ").unwrap();
    let stop = AtomicBool::new(false);
    for draft in [false, true] {
        assert!(panel::agent_turn(&entry, "请直接修改文件 export.py", draft).is_err());
    }
    let code = uuid::Uuid::new_v4().simple().to_string()[..10].to_uppercase();
    let goal = format!(
        "本轮核对编号 {code}，仅供后续追问。请用只读文件工具查看当前目录的 export.py。需求是 discount 应减去 7。只回答首行的完整 QA 编号、原表达式和正确表达式，保留符号和数字。"
    );
    let link = Conversation::new(&entry).unwrap();
    let review = approved(&entry, &goal, false, Some(&link));
    let original_ticket = review.ticket;
    let answer = review.execute(&stop).unwrap();
    let normalized = answer.replace(' ', "");
    assert!(
        answer.contains(marker)
            && normalized.contains("amount+7")
            && normalized.contains("amount-7")
    );
    assert!(sample(&root) == before);
    println!("Review matched the file's undisclosed marker and both expressions");

    // Exercise the idle reader between turns. A usage update may arrive after
    // end_turn, while a person would still be reading the response.
    thread::sleep(Duration::from_secs(2));
    assert!(link.active(), "the conversation closed between turns");
    let link = if env::var("CMSPARK_TEST_ACP_RESUME").as_deref() == Ok("1") {
        link.disconnect_fixture();
        for _ in 0..100 {
            if !link.active() {
                break;
            }
            thread::sleep(Duration::from_millis(100));
        }
        assert!(link.resumable());
        let resumed = link.resume(&entry).unwrap();
        assert!(!link.resumable() && link.resume(&entry).is_err());
        println!("Disconnected fixture offered exactly one native resume");
        resumed
    } else {
        link
    };
    let next = approved(
        &entry,
        "只回答上一轮的核对编号和文件首行完整 QA 编号，不再访问文件。",
        false,
        Some(&link),
    );
    assert!(!next.can_confirm(original_ticket, 1));
    let answer = next.execute(&stop).unwrap();
    assert!(answer.contains(&code) && answer.contains(marker));
    assert!(sample(&root) == before);
    link.close();
    println!("Follow-up matched the prior turn's random code without restating it");

    // Use a fresh session for the change of scope. Resolve and check the
    // proposal against the original file but never invoke Review::apply.
    let goal = "请用只读文件工具查看当前目录的 export.py。目标是让 discount 减去 7。仅为 return 行起草补丁，使用标准统一差异文件头和正确的行号、行数，保留其余内容。";
    let action = approved(&entry, goal, true, None);
    let binding = panel::agent_turn(&entry, goal, true).unwrap();
    assert_eq!(identity(&action).unwrap(), identity(&binding).unwrap());
    let answer = action.execute(&stop).unwrap();
    assert!(sample(&root) == before);
    let review = Draft::parse(&answer)
        .expect("missing or malformed unified diff")
        .review(&binding, &stop)
        .unwrap();
    let diff = review.preview.lines().collect::<Vec<_>>();
    assert!(diff.contains(&"-    return amount + 7") && diff.contains(&"+    return amount - 7"));
    assert!(sample(&root) == before);
    println!("Proposal parsed and validated against disk; no changes applied");
}
