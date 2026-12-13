use super::*;
use std::{fs, os::unix::fs::symlink, path::PathBuf};
use tempfile::TempDir;

fn fixture() -> (TempDir, PathBuf) {
    let temp = tempfile::Builder::new()
        .prefix("library-fixture-")
        .tempdir()
        .unwrap();
    let root = temp.path().canonicalize().unwrap().join("资料");
    fs::create_dir(&root).unwrap();
    (temp, root)
}

fn open(root: &Path) -> Library {
    Library::open(root, &AtomicBool::new(false)).unwrap()
}

#[test]
fn search_uses_only_the_chosen_snapshot_and_diagnostics_hide_the_content() {
    fn send<T: Send>() {}
    send::<Library>();
    let (_temp, root) = fixture();
    let sub = root.join("Project");
    fs::create_dir(&sub).unwrap();
    fs::write(root.join("welcome.TXT"), "Ready").unwrap();
    let path = sub.join("Roadmap.MARKDOWN");
    fs::write(&path, "\u{feff}下一步\nPlan Alpha").unwrap();
    fs::write(root.join("ignored.json"), "Alpha").unwrap();
    let library = open(&root);
    assert!(!library.limited());
    assert_eq!(library.name(), "资料");
    assert_eq!(library.search(""), [0, 1]);
    assert_eq!(library.search("  PROJECT/roadmap "), [0]);
    assert_eq!(library.search("下一步"), [0]);
    assert_eq!(library.search("ALPHA"), [0]);
    assert_eq!(library.search("ready"), [1]);
    assert_eq!(library.title(0), "Project/Roadmap.MARKDOWN");
    fs::remove_file(&path).unwrap();
    symlink(root.join("welcome.TXT"), &path).unwrap();
    assert_eq!(library.text(0), "下一步\nPlan Alpha");
    assert_eq!(library.title(usize::MAX), "");
    assert_eq!(library.text(2), "");
    let debug = format!("{library:?}");
    assert!(!debug.contains("资料") && !debug.contains("Roadmap") && !debug.contains("Alpha"));
}

#[test]
fn root_requires_a_real_authorized_directory_and_cancellation_returns_no_snapshot() {
    let (tmp, root) = fixture();
    let stop = AtomicBool::new(false);
    let alias = tmp.path().join("alias");
    symlink(&root, &alias).unwrap();
    fs::create_dir(root.join("sub")).unwrap();
    fs::write(root.join("leaf.txt"), "not a directory").unwrap();
    for unsafe_path in [
        alias.clone(),
        alias.join("sub"),
        root.join("leaf.txt"),
        root.join("sub/.."),
        root.join("../资料"),
        PathBuf::from("relative"),
    ] {
        assert_eq!(Library::open(&unsafe_path, &stop).unwrap_err(), UNAVAILABLE);
    }
    for denied in [
        "/",
        "/Users",
        "/private/etc/conf",
        "/UsR/local",
        "/Users/Someone/.ssh",
        "/Users/Someone/Library/Mail",
        "/Volumes/Public/Keychains",
        "/users/a/.cmspark-agent/models",
    ] {
        assert!(policy::root(Path::new(denied)).is_none());
    }
    stop.store(true, Ordering::Release);
    assert_eq!(Library::open(&root, &stop).unwrap_err(), STOPPED);
}

#[test]
fn symlinks_hard_links_special_files_and_hidden_entries_are_not_opened() {
    let (tmp, root) = fixture();
    let outside = tmp.path().join("outside.md");
    fs::write(&outside, "outside").unwrap();
    symlink(&outside, root.join("link.txt")).unwrap();
    symlink(tmp.path(), root.join("loop")).unwrap();
    fs::hard_link(&outside, root.join("hard.md")).unwrap();
    let hidden = root.join(".folder");
    fs::create_dir(&hidden).unwrap();
    fs::write(hidden.join("file.md"), "hidden").unwrap();
    fs::write(root.join(".note.txt"), "hidden").unwrap();
    let fifo =
        std::ffi::CString::new(root.join("pipe.txt").as_os_str().as_encoded_bytes()).unwrap();
    // SAFETY: create a private FIFO in this test's temporary directory.
    assert_eq!(unsafe { libc::mkfifo(fifo.as_ptr(), 0o600) }, 0);
    let library = open(&root);
    assert!(library.is_empty() && library.limited());
    assert_eq!(fs::read_to_string(outside).unwrap(), "outside");
}

#[test]
fn binary_or_sensitive_data_never_reaches_titles_or_text_search() {
    let (_tmp, root) = fixture();
    for file in [
        "Credentials.md",
        "prod.ENV.txt",
        "id_rsa.txt",
        "API_Key.md",
        "密码.txt",
        "GHp_12345678901234567890.md",
        "safe\u{202e}name.txt",
    ] {
        fs::write(root.join(file), "rejected").unwrap();
    }
    for (i, body) in [
        "-----BEGIN OPENSSH PRIVATE KEY-----\nmissing footer",
        "sk-0123456789",
        "GHP_12345678901234567890",
        "github_pat_abcdefghijklmnopqrst",
        "xoxp-12345678",
        "AKIA0123456789ABCDEF",
        "Authorization: BEARER example",
        "api-key = example",
        r#"{"password": "example"}"#,
        "密钥：示例",
        "\u{1b}[0m",
        "a\0b",
    ]
    .iter()
    .enumerate()
    {
        fs::write(root.join(format!("item{i}.txt")), body).unwrap();
    }
    fs::write(root.join("invalid.md"), [0xc3, 0x28]).unwrap();
    fs::write(root.join("valid.md"), "Public documentation").unwrap();
    let library = open(&root);
    assert_eq!(library.len(), 1);
    assert!(library.limited());
    assert_eq!(library.title(0), "valid.md");
    assert!(library.search("example").is_empty());
}

#[test]
fn replaced_entries_open_handles_and_ancestors_fail_identity_checks() {
    let (_tmp, root) = fixture();
    let path = root.join("item.md");
    fs::write(&path, "original").unwrap();
    let snapshot = directory::Root::open(&root).unwrap();
    let parent = &snapshot.directory;
    let mut listing = directory::Listing::new(parent).unwrap();
    let entry = listing.next().unwrap().unwrap();
    let child = entry.inspect(parent).unwrap();
    let file = child.open(parent).unwrap();
    assert!(child.unchanged(parent, &file));
    fs::rename(&path, root.join("original.md")).unwrap();
    fs::write(&path, "replaced").unwrap();
    assert!(entry.inspect(parent).is_none());
    assert!(child.open(parent).is_none());
    assert!(!child.unchanged(parent, &file));
    let sub = root.join("sub");
    fs::create_dir(&sub).unwrap();
    let nested = directory::Root::open(&sub).unwrap();
    let moved = root.with_file_name("moved");
    fs::rename(&root, &moved).unwrap();
    fs::create_dir(&root).unwrap();
    fs::rename(moved.join("sub"), &sub).unwrap();
    assert!(!nested.unchanged(&sub));
}

#[test]
fn single_file_and_depth_limits_skip_whole_entries() {
    let (_tmp, root) = fixture();
    let mut deepest = root.clone();
    for _ in 0..MAX_DEPTH {
        deepest.push("level");
    }
    fs::create_dir_all(deepest.join("extra")).unwrap();
    fs::write(deepest.join("extra/too-deep.txt"), "blocked").unwrap();
    fs::write(deepest.join("allowed.md"), "visible").unwrap();
    fs::write(root.join("oversized.md"), vec![b'a'; MAX_FILE + 1]).unwrap();
    let library = open(&root);
    assert!(library.limited());
    assert_eq!(library.len(), 1);
    assert_eq!(library.text(0), "visible");
}

#[test]
fn exhausted_budgets_stop_enumeration_and_count_invalid_data_too() {
    let (_tmp, root) = fixture();
    let mut library = open(&root);
    for i in 0..3 {
        fs::write(root.join(format!("item{i}.txt")), [0, 0, 0]).unwrap();
    }
    let directory = directory::Root::open(&root).unwrap().directory;
    let mut scan = Scan {
        library: &mut library,
        stop: &AtomicBool::new(false),
        entries: 0,
        bytes: MAX_BYTES - 4,
    };
    scan.visit(&directory, "", 0, Scope::Workspace).unwrap();
    assert_eq!(scan.bytes, MAX_BYTES - 1);
    assert_eq!(scan.entries, 3);
    assert!(scan.library.limited() && scan.library.is_empty());
    scan.entries = MAX_ENTRIES - 1;
    scan.bytes = 0;
    let directory = directory::Root::open(&root).unwrap().directory;
    scan.visit(&directory, "", 0, Scope::Workspace).unwrap();
    assert_eq!(scan.entries, MAX_ENTRIES);
    assert_eq!(scan.bytes, 3);
}

#[test]
fn document_limit_is_reported_and_entries_are_not_partially_imported() {
    let (_tmp, root) = fixture();
    for i in 0..=MAX_DOCUMENTS {
        fs::write(root.join(format!("note{i}.md")), "complete").unwrap();
    }
    let library = open(&root);
    assert_eq!(library.search("complete").len(), MAX_DOCUMENTS);
    assert!(library.limited());
}

#[cfg(target_os = "macos")]
#[test]
fn finder_hidden_ancestors_cannot_be_bypassed_by_selecting_a_descendant() {
    use std::os::fd::AsRawFd;
    let (_tmp, root) = fixture();
    let vault = root.join("hidden");
    let notes = vault.join("notes");
    fs::create_dir_all(&notes).unwrap();
    fs::write(notes.join("doc.md"), "hidden").unwrap();
    let directory = File::open(vault).unwrap();
    // SAFETY: only set Finder's hidden bit on a disposable test directory.
    assert_eq!(
        unsafe { libc::fchflags(directory.as_raw_fd(), libc::UF_HIDDEN) },
        0
    );
    assert!(open(&root).is_empty());
    assert!(Library::open(&notes, &AtomicBool::new(false)).is_err());
}

fn resource(root: &Path, name: &str, raw: &str) {
    let path = root.join(name);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, raw).unwrap();
}

fn legacy(root: &Path) -> Library {
    Library::open_legacy(root, &AtomicBool::new(false)).unwrap()
}

#[test]
fn legacy_skill_engine_layout_projects_passive_content_and_named_categories() {
    let (_temp, base) = fixture();
    let root = base.join(".cmspark-agent");
    for (path, text) in [
        (
            "skills/flat.md",
            "\u{feff}---\r\nname: weekly\r\ntitle: \"每周复盘\"\r\ndescription: Review tasks\r\ntype: prompt_template\r\n---\r\n整理本周成果。\r\n",
        ),
        (
            "skills/compare/SKILL.md",
            "---\ntype: tool_chain\nentries:\n  - tool: internal_command\n---\n比较两份记录。",
        ),
        (
            "skills/memo.md",
            "---\nname: memo\ntype: domain_knowledge\n---\n项目术语",
        ),
        (
            "builtin-skills/coach.md",
            "---\nname: 'interview'\n---\n每次只问一个问题。",
        ),
        (
            "knowledge/global/notes/SKILL.md",
            "---\ntitle: 每周复盘\ntype: tool_chain\nfolder: private_metadata\n---\n周报归档",
        ),
        (
            "knowledge/sites/reports/client.markdown",
            "---\ntype: site_knowledge\n---\n成果登记",
        ),
    ] {
        resource(&root, path, text);
    }
    assert!(Library::open(&root, &AtomicBool::new(false)).is_err());
    let lib = legacy(&root);
    assert!(lib.legacy() && !lib.limited());
    assert_eq!(lib.len(), 6);
    assert_eq!(lib.search("#知识").len(), 3);
    assert_eq!(lib.search("#提示词").len(), 2);
    assert_eq!(lib.search("每周复盘").len(), 2);
    assert_eq!(lib.search("#知识 成果"), lib.search("client.markdown"));
    let week = lib.search("#提示词  REVIEW tasks")[0];
    assert_eq!(lib.search("weekly"), [week]);
    assert_eq!(lib.title(week), "每周复盘");
    assert_eq!(lib.text(week), "整理本周成果。\r\n");
    assert_eq!(lib.source(week), "skills/flat.md");
    let only_skill = lib.search("#技能");
    assert_eq!(only_skill.len(), 1);
    let tool = only_skill[0];
    assert_eq!(lib.category(tool), "技能");
    assert_eq!(lib.title(tool), "compare");
    assert_eq!(lib.text(tool), "比较两份记录。");
    assert_eq!(lib.search("SKILL.md").len(), 2);
    assert!(lib.search("private_metadata").is_empty());
    assert!(lib.search("internal_command").is_empty());
    assert_eq!(legacy(&root.join("knowledge")).len(), 2);
    assert_eq!(legacy(&root.join("skills")).len(), 3);
    assert_eq!(legacy(&root.join("builtin-skills")).title(0), "interview");
    assert!(!format!("{lib:?}").contains("复盘"));
    for child in ["knowledge", "skills", "builtin-skills"] {
        assert!(Library::open(&root.join(child), &AtomicBool::new(false)).is_err());
    }
}

#[test]
fn legacy_profile_cannot_read_other_data_or_activate_resource_instructions() {
    let (_temp, base) = fixture();
    let root = base.join(".cmspark-agent");
    for path in [
        "unrelated.md",
        "threads/message.md",
        "meetings/notes.md",
        "models/other.md",
        "knowledge/cache/graph.md",
        "knowledge/global/notes/_folder.md",
        "knowledge/global/notes/.private.md",
        "knowledge/sites/invoice.txt",
        "skills/flat.markdown",
        "skills/pkg/instructions.md",
        "skills/pkg/docs/SKILL.md",
        "skills/pkg/start.sh",
        "skills/credentials.md",
        "skills/keys/.env",
        "builtin-skills/noexec.js",
        "builtin-skills/security/policy.md",
    ] {
        resource(&root, path, "private");
    }
    for (i, raw) in [
        "---js\nmodule.exports = {}\n---\nprivate",
        "---yaml\nname: ignored\n---\nprivate",
        "---\nname: private",
        "---\ntype: knowledge_folder\n---\nprivate",
        "---\npassword: private\n---\nbody",
        "---\ntitle: Private key\n---\nAPI_KEY=private",
        "---\nname: ignored\n---\n\0private",
        "---\ntitle: private\n---\n",
    ]
    .into_iter()
    .enumerate()
    {
        resource(&root, &format!("skills/f{i}.md"), raw);
    }
    let marker = base.join("marker");
    resource(
        &root,
        "skills/pkg/SKILL.md",
        &format!("---\ncommand: touch {}\n---\n说明", marker.display()),
    );
    let outside = base.join("outside.md");
    fs::write(&outside, "private").unwrap();
    symlink(&outside, root.join("skills/alias.md")).unwrap();
    symlink(&base, root.join("knowledge/global/alias")).unwrap();
    fs::hard_link(&outside, root.join("skills/linked.md")).unwrap();
    let lib = legacy(&root);
    assert!(lib.limited());
    assert_eq!(lib.len(), 1);
    assert_eq!(lib.text(0), "说明");
    assert!(lib.search("private").is_empty());
    assert!(lib.search("touch").is_empty());
    assert!(!marker.exists());
    for path in [
        root.join("threads"),
        root.join("knowledge/global"),
        root.join("skills/pkg"),
        root.join("skills/.."),
        base.join(".other/skills"),
    ] {
        assert!(policy::legacy_root(&path).is_none());
    }
    assert_eq!(
        Library::open_legacy(&root, &AtomicBool::new(true)).unwrap_err(),
        STOPPED
    );
}

#[test]
fn legacy_knowledge_depth_is_relative_to_the_bucket_and_workspace_reads_stay_literal() {
    let (_temp, root) = fixture();
    let leaf = root.join("knowledge/global/a/b/c/d/e/f");
    resource(&leaf, "article.md", "---\ntitle: draft\n---\n#技能");
    resource(&leaf, "g/deep.md", "excluded");
    for path in [&root, &root.join("knowledge")] {
        let lib = legacy(path);
        assert!(lib.limited());
        assert_eq!(lib.len(), 1);
        assert_eq!(lib.text(0), "#技能");
        assert!(lib.search("#技能").is_empty());
        assert_eq!(lib.search("#知识 #技能"), [0]);
    }
    let ordinary = open(&leaf);
    assert!(!ordinary.legacy());
    assert_eq!(ordinary.search("#技能"), [0]);
    assert!(ordinary.text(0).contains("title: draft"));
}

#[test]
fn revocation_and_reselection_reject_delayed_preview_and_draft_clicks() {
    let (_temp, root) = fixture();
    resource(&root, "skills/note.md", "first");
    let prior = Arc::new(legacy(&root));
    let shown = Arc::downgrade(&prior);
    assert_eq!(
        Library::resolve(Some(&prior), &shown, 0).unwrap().text(0),
        "first"
    );
    assert!(Library::resolve(Some(&prior), &shown, 1).is_none());
    // A search worker might still own the previous selection after revocation.
    assert!(Library::resolve(None, &shown, 0).is_none());
    resource(&root, "skills/note.md", "second");
    let replacement = Arc::new(legacy(&root));
    assert_eq!(replacement.text(0), "second");
    assert!(Library::resolve(Some(&replacement), &shown, 0).is_none());
    drop(prior);
    assert!(shown.upgrade().is_none());
}

#[test]
fn package_defaults_to_skill_and_ordinary_horizontal_rules_are_not_metadata() {
    let (_temp, base) = fixture();
    let root = base.join(".cmspark-agent");
    resource(
        &root,
        "skills/review/SKILL.md",
        "---\nname: review\ndescription: proofread\n---\n校阅正文",
    );
    resource(
        &root,
        "knowledge/global/short.md",
        "---\n会议要点\n---\n时间表",
    );
    resource(&root, "knowledge/global/open.md", "---\n# 简介\n普通正文");
    let lib = legacy(&root);
    assert_eq!(lib.len(), 3);
    assert_eq!(lib.search("#技能 proofread").len(), 1);
    assert!(lib.search("#提示词").is_empty());
    assert_eq!(
        lib.text(lib.search("会议要点")[0]),
        "---\n会议要点\n---\n时间表"
    );
    assert!(lib.text(lib.search("普通正文")[0]).starts_with("---"));
}

#[test]
fn audit_app_domain_only_under_sites_and_never_inside_a_macos_bundle() {
    let (_temp, root) = fixture();
    resource(
        &root,
        "knowledge/sites/linear.app/issue.md",
        "public release",
    );
    resource(
        &root,
        "knowledge/sites/portal.example.app/guides/reference.md",
        "public help",
    );
    for file in [
        "knowledge/global/linear.app/issue.md",
        "knowledge/sites/deeper/linear.app/issue.md",
        "knowledge/sites/secret.app/data.md",
        "knowledge/sites/not a domain.app/info.md",
        "knowledge/sites/tool.app/Contents/Resources/help.md",
        "knowledge/sites/tool.app/root.md",
        "knowledge/sites/program.app/Info.plist",
        "knowledge/sites/program.app/help.md",
        "skills/linear.app/SKILL.md",
    ] {
        resource(&root, file, "excluded");
    }
    let lib = legacy(&root);
    assert_eq!(lib.search("public").len(), 2);
    assert!(lib.search("excluded").is_empty());
    assert!(open(&root).search("public").is_empty());
}

#[test]
fn audit_model_limits_and_bearer_descriptions_do_not_mask_real_credentials() {
    let (_temp, root) = fixture();
    let descriptions = [
        "max_token: 4096",
        r#"{"max_token": 2048}"#,
        "Bearer 认证方式的说明",
        "认证方式为 Bearer ",
        "The bearer of the letter",
        "Our flagbearer carries it",
        "Use Bearer token authentication",
        "Bearer auth is enabled",
        "Bearer token",
        "eos_token: 2",
        r#"{"bos_token": 1, "pad_token": 0}"#,
    ];
    for (i, text) in descriptions.iter().enumerate() {
        resource(&root, &format!("knowledge/global/normal{i}.md"), text);
    }
    let dangerous = [
        "token: 4096",
        "access_token: 4096",
        "user_max_token: 4096",
        "max_token: 12abc",
        "Bearer sample",
        "Bearer abc123",
        "Bearer token_issued_123",
        "Bearer token=secret",
        "Authorization: Bearer token",
        "使用Bearer abc",
        "auth_token: 1234",
        "user_eos_token: 1234",
        "eos_token: 123-xyz",
        r#"Bearer "sample""#,
        "authorization: Bearer 非公开",
        "Bearer   \nexample",
    ];
    for (i, text) in dangerous.iter().enumerate() {
        resource(&root, &format!("knowledge/global/private{i}.md"), text);
    }
    let lib = legacy(&root);
    assert_eq!(lib.search("normal").len(), descriptions.len());
    assert!(lib.search("private").is_empty());
    assert!(lib.limited());
}
