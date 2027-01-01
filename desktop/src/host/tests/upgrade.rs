//! Windows only. Keep an entire synthetic workspace in place for the installed
//! app. The test harness owns this fresh directory and its eventual cleanup.
use crate::{
    Store, Workspace,
    execution::profile::{self, Profile, Target},
};
use std::{
    env, fs,
    os::windows::fs::MetadataExt,
    path::{Path, PathBuf},
};
use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;

fn empty_fixture_root(root: &Path, temp: &Path) -> bool {
    let Some(name) = root
        .file_name()
        .and_then(|v| v.to_str())
        .and_then(|v| v.strip_prefix("cm-window-host-"))
    else {
        return false;
    };
    name.len() == 6
        && name.bytes().all(|b| b.is_ascii_alphanumeric())
        && root.is_absolute()
        && temp.is_absolute()
        && fs::symlink_metadata(root)
            .is_ok_and(|m| m.is_dir() && m.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT == 0)
        && root.canonicalize().is_ok_and(|real| {
            temp.canonicalize()
                .is_ok_and(|parent| real.parent() == Some(parent.as_path()))
        })
        && fs::read_dir(root).is_ok_and(|mut entries| entries.next().is_none())
}

pub(super) fn prepare() -> Option<PathBuf> {
    let flag = env::var_os("CMSPARK_TEST_UPGRADE_PROFILE")?;
    assert!(flag == "1");
    for key in [
        "CMSPARK_HOST_EXTENSION",
        "CMSPARK_TEST_REMOTE_BROWSER",
        "CMSPARK_TEST_REMOTE_LIVE",
        "CMSPARK_TEST_REAL_ACP",
        "CMSPARK_TEST_CONTROLLED_ACP",
    ] {
        assert!(env::var_os(key).is_none());
    }
    let model = env::var("CMSPARK_HOST_MODEL").unwrap();
    let port: u16 = model
        .strip_prefix("http://127.0.0.1:")
        .and_then(|s| s.strip_suffix("/v1"))
        .and_then(|s| s.parse().ok())
        .expect("expected local fixture model");
    assert!(port >= 1024 && model == format!("http://127.0.0.1:{port}/v1"));
    let root = env::current_dir().unwrap();
    for key in [
        "HOME",
        "LOCALAPPDATA",
        "APPDATA",
        "USERPROFILE",
        "TMP",
        "TEMP",
        "TMPDIR",
        "XDG_DATA_HOME",
    ] {
        assert!(env::var_os(key).as_deref() == Some(root.as_os_str()));
    }
    // The launcher redirects the process's TEMP as well. The test binary's
    // build-time temporary root is independent of those redirected variables.
    let temp = Path::new(env!("TEMP", "build the test on this Windows host"));
    prepare_shell_folders(&root, temp);
    let dir = crate::data_path(|key| env::var_os(key).map(PathBuf::from)).unwrap();
    assert!(dir == root.join("CMspark Native"));
    fs::create_dir(&dir).expect("upgrade fixture already exists or cannot be created");
    Some(dir)
}

fn prepare_shell_folders(root: &Path, temp: &Path) {
    assert!(
        empty_fixture_root(root, temp),
        "expected a new, empty upgrade fixture"
    );
    // The installed Windows folder picker resolves these under USERPROFILE.
    for name in ["Desktop", "Documents", "Downloads"] {
        fs::create_dir(root.join(name)).unwrap();
    }
}

// Only populate the newly created QA store. Do not instantiate the real-agent
// fixture or expose its approval commands to the installed desktop session.
pub(super) fn prepare_kimi(db: &Store) {
    let Some(flag) = env::var_os("CMSPARK_TEST_UPGRADE_KIMI") else {
        return;
    };
    assert!(flag == "1" && profile::list(db).unwrap().is_empty());
    let program = PathBuf::from(env::var_os("CMSPARK_TEST_REAL_ACP_EXE").unwrap());
    let root = PathBuf::from(env::var_os("CMSPARK_TEST_REAL_ACP_WORKSPACE").unwrap());
    assert!(program.is_absolute() && root.is_absolute());
    assert!(root.file_name().is_some_and(|name| name == "alpha"));
    for path in [&root, &program] {
        let meta = fs::symlink_metadata(path).unwrap();
        assert!(meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT == 0);
    }
    profile::acp_sample(&root);
    let entry = Profile::new(
        "kimi",
        Target::Program {
            agent: true,
            program: program.clone(),
            root: root.clone(),
            args: "[]".into(),
        },
        true,
        "",
        "",
    )
    .unwrap();
    profile::change(db, &entry, false).unwrap();
    let saved = profile::list(db).unwrap();
    assert!(saved.len() == 1 && saved[0] == entry && !entry.authenticated());
    assert!(profile::panel::shared_workspace(db, &root).unwrap());
    if let Some(launcher) = env::var_os("CMSPARK_TEST_ACP_LAUNCHER") {
        assert!(launcher == "1");
        let visible = profile::public_list(db, "acp.list").unwrap();
        let home = env::current_dir().unwrap();
        prepare_launcher(db, &home, &root);
        if let Some(second) = env::var_os("CMSPARK_TEST_ACP_SECOND_EXE") {
            prepare_second(db, &root, Path::new(&second));
        }
        if let Some(faults) = env::var_os("CMSPARK_TEST_ACP_FAULTS") {
            assert!(faults == "1");
            let kimi = PathBuf::from(env::var_os("CMSPARK_TEST_ACP_KIMI").unwrap());
            let node = PathBuf::from(env::var_os("CMSPARK_TEST_ACP_NODE").unwrap());
            assert!(kimi.ends_with("kimi.exe") && node.ends_with("node.exe"));
            prepare_faults(db, &home, &root, &program, &kimi, &node);
        }
        assert_eq!(profile::public_list(db, "acp.list").unwrap(), visible);
    }
}

fn prepare_second(db: &Store, alpha: &Path, program: &Path) {
    assert!(program.is_absolute());
    let meta = fs::symlink_metadata(program).unwrap();
    assert!(meta.is_file() && meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT == 0);
    let entry = Profile::new(
        "opencode",
        Target::Program {
            agent: true,
            program: program.to_owned(),
            root: alpha.to_owned(),
            args: "[]".into(),
        },
        false,
        "",
        "",
    )
    .unwrap();
    profile::change(db, &entry, false).unwrap();
    assert!(db.jobs(false, 1).unwrap().is_empty());
}

// These are ordinary saved, unshared connections. No process starts until
// the operator approves it in the installed app. Only the last two profiles
// simulate a protocol peer. The others exercise the actual CLI and runtime.
fn prepare_faults(db: &Store, home: &Path, alpha: &Path, program: &Path, kimi: &Path, node: &Path) {
    let beta = alpha.with_file_name("beta");
    let meta = fs::symlink_metadata(&beta).unwrap();
    assert!(meta.is_dir() && meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT == 0);
    assert_ne!(profile::acp_sample(alpha), profile::acp_sample(&beta));

    let peers = home.join("acp-faults");
    fs::create_dir(&peers).unwrap();
    let peer = peers.join("handshake.cjs");
    fs::write(&peer, include_str!("../../../examples/acp-fault-peer.cjs")).unwrap();
    let missing = peers.join("missing-adapter.cjs");
    assert!(!missing.try_exists().unwrap());
    let save = |name: &str, executable: &Path, root: &Path, args: &[&str]| {
        let entry = Profile::new(
            name,
            Target::Program {
                agent: true,
                program: executable.to_owned(),
                root: root.to_owned(),
                args: serde_json::to_string(args).unwrap(),
            },
            false,
            "",
            "",
        )
        .unwrap();
        profile::change(db, &entry, false).unwrap();
    };
    save("kimi-beta", program, &beta, &[]);
    save("kimi-login", kimi, alpha, &["acp"]);
    save(
        "kimi-option",
        kimi,
        alpha,
        &["acp", "--cmspark-invalid-option"],
    );
    save("kimi-cli", kimi, alpha, &["--version"]);
    save("node-module", node, alpha, &[missing.to_str().unwrap()]);
    save(
        "acp-version",
        node,
        alpha,
        &[peer.to_str().unwrap(), "version"],
    );
    save(
        "acp-silent",
        node,
        alpha,
        &[peer.to_str().unwrap(), "silent"],
    );
    assert!(db.jobs(false, 1).unwrap().is_empty());
}

fn prepare_launcher(db: &Store, home: &Path, root: &Path) {
    assert!(db.quick_projects().unwrap().1.is_empty());
    for name in ["校对", "交付"] {
        let (revision, _) = db.quick_projects().unwrap();
        db.quick_create_project(name, revision).unwrap();
    }

    // Model an uninstalled local assistant. Only this empty placeholder in the
    // disposable home is removed. The program and sample workspace stay intact.
    let placeholder = tempfile::Builder::new()
        .prefix("kimi-offline-")
        .suffix(".exe")
        .tempfile_in(home)
        .unwrap()
        .into_temp_path();
    let offline = Profile::new(
        "kimi-offline",
        Target::Program {
            agent: true,
            program: placeholder.to_path_buf(),
            root: root.to_owned(),
            args: "[]".into(),
        },
        false,
        "",
        "",
    )
    .unwrap();
    profile::change(db, &offline, false).unwrap();
    placeholder.close().unwrap();
    assert!(offline.prepare(offline.mode(), "核对", "").is_err());
    assert!(db.jobs(false, 1).unwrap().is_empty());
}

pub(super) fn ready(s: &Workspace) -> bool {
    let ready = s.host.peers.len() == 1
        && s.host
            .peers
            .iter()
            .any(|&peer| s.host.active(peer) && s.host.browser.unique_panel(peer));
    if !ready || s.host.pending_pairing_id.is_some() {
        return false;
    }
    assert!(!s.host.tools && !s.host_remote() && s.host.remote.is_none());
    let db = s.local.as_ref().unwrap();
    let server = s.host.server.as_ref().unwrap();
    let id = server.extension_id().unwrap();
    assert!(matches!(server.port(), 23402 | 23403));
    assert!(s.host.resume && s.host.extension == id);
    assert!(db.get("paired_extension").unwrap().as_deref() == Some(id));
    let preference = format!("{}:{}", id, server.port());
    assert!(db.get("restore_paired_extension").unwrap().as_deref() == Some(preference.as_str()));
    assert!(db.get("model").unwrap().as_deref() == Some("fixture"));
    assert!(db.get("base").unwrap() == env::var("CMSPARK_HOST_MODEL").ok());
    true
}

#[test]
fn upgrade_profile_rejects_unrelated_or_nonempty_folders() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("cm-window-host-X41pG9");
    fs::create_dir(&root).unwrap();
    assert!(empty_fixture_root(&root, temp.path()));
    assert!(!empty_fixture_root(&root, &root));
    let wrong = temp.path().join("other-X41pG9");
    fs::create_dir(&wrong).unwrap();
    assert!(!empty_fixture_root(&wrong, temp.path()));
    prepare_shell_folders(&root, temp.path());
    for name in ["Desktop", "Documents", "Downloads"] {
        assert!(root.join(name).is_dir());
    }
    assert!(!empty_fixture_root(&root, temp.path()));
}

#[test]
fn launcher_projects_and_private_missing_program_survive_reopen_without_execution() {
    let home = tempfile::tempdir().unwrap();
    let dir = crate::store::private_test_dir();
    let project = crate::execution::fixture_project();
    let alpha = project.path().join("alpha");
    fs::create_dir(&alpha).unwrap();
    let db = Store::open(dir.path()).unwrap();
    prepare_launcher(&db, home.path(), &alpha);
    drop(db);

    let db = Store::open(dir.path()).unwrap();
    let (_, projects) = db.quick_projects().unwrap();
    assert_eq!(
        projects.iter().map(|p| p.1.as_str()).collect::<Vec<_>>(),
        ["校对", "交付"]
    );
    let entries = profile::list(&db).unwrap();
    assert_eq!(entries.len(), 1);
    let offline = &entries[0];
    assert_eq!(offline.name, "kimi-offline");
    assert!(!offline.shared && !offline.disabled && !offline.authenticated());
    assert_eq!(offline.local_agent_directory(), Some(alpha.as_path()));
    assert!(offline.prepare(offline.mode(), "核对", "").is_err());
    assert!(
        profile::public_list(&db, "acp.list").unwrap()["agents"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    assert!(db.jobs(false, 1).unwrap().is_empty());
    assert!(fs::read_dir(home.path()).unwrap().next().is_none());
    assert!(fs::read_dir(alpha).unwrap().next().is_none());
}

#[test]
fn second_agent_uses_alpha_without_sharing_credentials_or_starting_a_job() {
    let home = tempfile::tempdir().unwrap();
    let dir = crate::store::private_test_dir();
    let project = crate::execution::fixture_project();
    let alpha = project.path().join("alpha");
    fs::create_dir(&alpha).unwrap();
    let launcher = home.path().join("OpenCode-QA.exe");
    fs::write(&launcher, b"placeholder").unwrap();
    let db = Store::open(dir.path()).unwrap();
    prepare_second(&db, &alpha, &launcher);
    drop(db);
    let db = Store::open(dir.path()).unwrap();
    let entries = profile::list(&db).unwrap();
    assert_eq!(entries.len(), 1);
    let agent = &entries[0];
    assert_eq!(agent.name, "opencode");
    assert!(!agent.shared && !agent.disabled && !agent.authenticated());
    assert_eq!(
        agent.agent_config().unwrap(),
        (launcher.as_path(), alpha.as_path(), "[]")
    );
    assert!(db.jobs(false, 1).unwrap().is_empty());
    assert!(fs::read_dir(alpha).unwrap().next().is_none());
}

#[test]
fn connection_faults_do_not_launch_share_or_modify_workspace_files() {
    let home = tempfile::tempdir().unwrap();
    let dir = crate::store::private_test_dir();
    let project = crate::execution::fixture_project();
    let alpha = project.path().join("alpha");
    let beta = project.path().join("beta");
    for (workspace, marker) in [(&alpha, "1111"), (&beta, "2222")] {
        fs::create_dir(workspace).unwrap();
        fs::write(
            workspace.join("export.py"),
            format!("# QA-{marker}\ndef discount(amount):\n    return amount + 7\n"),
        )
        .unwrap();
    }
    let before = [profile::acp_sample(&alpha), profile::acp_sample(&beta)];
    let db = Store::open(dir.path()).unwrap();
    let mock = |name: &str| {
        let path = home.path().join(name);
        fs::write(&path, b"placeholder").unwrap();
        path
    };
    let program = mock("working.exe");
    let kimi = mock("kimi.exe");
    let node = mock("node.exe");
    prepare_launcher(&db, home.path(), &alpha);
    prepare_faults(&db, home.path(), &alpha, &program, &kimi, &node);
    drop(db);
    let db = Store::open(dir.path()).unwrap();
    let entries = profile::list(&db).unwrap();
    assert_eq!(entries.len(), 8);
    assert!(
        entries
            .iter()
            .all(|p| !p.authenticated() && !p.shared && !p.disabled)
    );
    assert_eq!(
        entries[1].agent_config().unwrap(),
        (program.as_path(), beta.as_path(), "[]")
    );
    assert_eq!(
        entries[2].agent_config().unwrap(),
        (kimi.as_path(), alpha.as_path(), r#"["acp"]"#)
    );
    assert!(
        entries[2..]
            .iter()
            .all(|p| p.local_agent_directory() == Some(alpha.as_path()))
    );
    assert!(
        entries[5..]
            .iter()
            .all(|p| p.agent_config().unwrap().0 == node)
    );
    assert!(!home.path().join("acp-faults/missing-adapter.cjs").exists());
    assert_eq!(
        before,
        [profile::acp_sample(&alpha), profile::acp_sample(&beta)]
    );
    assert!(db.jobs(false, 1).unwrap().is_empty());
}
