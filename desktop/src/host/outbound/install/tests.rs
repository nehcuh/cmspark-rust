use super::*;
use ClientKind::{Claude, Codex};
use std::{
    fs,
    os::unix::fs::{MetadataExt, PermissionsExt, symlink},
    path::PathBuf,
};

fn location(home: &Path, kind: ClientKind) -> PathBuf {
    home.join(if kind == Codex {
        ".codex/config.toml"
    } else {
        ".claude.json"
    })
}

fn sample(kind: ClientKind, contents: &str) -> (tempfile::TempDir, PathBuf, PathBuf) {
    let temp = crate::store::private_test_dir();
    let home = temp.path().canonicalize().unwrap();
    let path = location(&home, kind);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    set_mode(path.parent().unwrap(), 0o700);
    fs::write(&path, contents).unwrap();
    set_mode(&path, 0o600);
    (temp, home, path)
}

fn set_mode(path: &Path, mode: u32) {
    fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
}

fn config(kind: ClientKind) -> Zeroizing<String> {
    let exe = std::env::current_exe().unwrap();
    kind.config(&exe, &format!("cmg_{}", "a1".repeat(32)))
        .unwrap()
}

#[test]
fn codex_preserves_comments_peers_and_permissions_without_staging_residue() {
    for original in [
        "",
        "# 保留\r\nmodel='test'\r\n[mcp_servers.other]\r\ncommand='demo' # note",
    ] {
        let (_tmp, home, path) = sample(Codex, original);
        let plan = prepare_in(&home, &path, Codex).unwrap();
        assert_eq!(plan.path(), path);
        assert!(fs::read_to_string(&path).unwrap() == original);
        let old = path.metadata().unwrap().ino();
        let fragment = config(Codex);
        plan.apply(&fragment).unwrap();
        let now = fs::read_to_string(&path).unwrap();
        assert!(now.starts_with(original) && now.ends_with(fragment.as_str()));
        assert!(has_server(&now).unwrap());
        assert_ne!(path.metadata().unwrap().ino(), old);
        assert_eq!(path.metadata().unwrap().mode() & 0o7777, 0o600);
        assert_eq!(path.parent().unwrap().read_dir().unwrap().count(), 1);
        assert!(prepare_in(&home, &path, Codex).is_err());
    }
}

#[test]
fn claude_adds_one_root_server_and_preserves_json_lexemes() {
    for old in [
        " {} \n",
        "{\"mcpServers\": { }}",
        r#"{"projects":{"sample":{"mcpServers":{"cmspark":{}}}},"n":2.500e+05}"#,
        r#"{"memo":"{}","projects":{"a":{"mcpServers":{}}},"mcp\u0053ervers": {"other" : {}},"n":1.2000}"#,
    ] {
        let (_tmp, home, path) = sample(Claude, old);
        let plan = prepare_in(&home, &path, Claude).unwrap();
        let at = plan.at;
        let fragment = config(Claude);
        plan.apply(&fragment).unwrap();
        let now = fs::read_to_string(&path).unwrap();
        assert!(now.starts_with(&old[..at]) && now.ends_with(&old[at..]));
        let mut expected: serde_json::Value = serde_json::from_str(old).unwrap();
        let from: serde_json::Value = serde_json::from_str(&fragment).unwrap();
        expected["mcpServers"]["cmspark"] = from["mcpServers"]["cmspark"].clone();
        assert!(serde_json::from_str::<serde_json::Value>(&now).unwrap() == expected);
        assert!(prepare_in(&home, &path, Claude).is_err());
        assert_eq!(path.metadata().unwrap().mode() & 0o7777, 0o600);
        assert_eq!(home.read_dir().unwrap().count(), 1);
    }
}

#[test]
fn malformed_ambiguous_or_existing_entries_are_never_overwritten() {
    for (kind, raw) in [
        (Claude, "[]"),
        (Claude, "{}{}"),
        (Claude, r#"{"mcpServers": null}"#),
        (Claude, r#"{"mcpServers":[]}"#),
        (Claude, r#"{"mcpServers":{}, "mcp\u0053ervers":{}}"#),
        (Claude, r#"{"mcpServers":{"x":{}, "x":{}}}"#),
        (Claude, r#"{"mcpServers":{"c\u006dSpark":{}}}"#),
        (Codex, "[bad\nx='synthetic'"),
        (Codex, "mcp_servers = {}"),
        (Codex, "mcp_servers.cmspark.command='keep'"),
        (Codex, "[mcp_servers.'CMspark']\ncommand='keep'"),
    ] {
        let (_tmp, home, path) = sample(kind, raw);
        let failure = prepare_in(&home, &path, kind).err().unwrap();
        assert!(matches!(failure.as_str(), INVALID | EXISTS));
        assert!(fs::read_to_string(path).unwrap() == raw);
    }
}

#[test]
fn only_exact_personal_paths_and_matching_clients() {
    let (_tmp, home, path) = sample(Claude, "{}");
    for kind in [Codex, ClientKind::Kimi, ClientKind::Other] {
        assert!(prepare_in(&home, &path, kind).is_err());
    }
    for relative in [
        "./.claude.json",
        "project/../.claude.json",
        "project/.mcp.json",
        ".mcp.json",
    ] {
        assert!(prepare_in(&home, &home.join(relative), Claude).is_err());
    }
    fs::remove_file(&path).unwrap();
    assert!(prepare_in(&home, &path, Claude).is_err());
    assert!(!path.exists());
}

#[test]
fn shared_paths_and_links_at_any_level_fail_closed() {
    let (_tmp, home, path) = sample(Codex, "");
    let dir = path.parent().unwrap();
    for mode in [0o644, 0o666, 0o400, 0o700] {
        set_mode(&path, mode);
        assert!(prepare_in(&home, &path, Codex).is_err());
    }
    set_mode(&path, 0o600);
    for ancestor in [&home as &Path, dir] {
        set_mode(ancestor, 0o770);
        assert!(prepare_in(&home, &path, Codex).is_err());
        set_mode(ancestor, 0o700);
    }
    let second = home.join("second");
    fs::hard_link(&path, &second).unwrap();
    assert!(prepare_in(&home, &path, Codex).is_err());
    fs::remove_file(&path).unwrap();
    symlink(&second, &path).unwrap();
    assert!(prepare_in(&home, &path, Codex).is_err());
    fs::remove_file(&path).unwrap();
    fs::rename(&second, &path).unwrap();
    fs::rename(dir, &second).unwrap();
    symlink(&second, dir).unwrap();
    assert!(prepare_in(&home, &path, Codex).is_err());
    assert!(fs::read(path).unwrap().is_empty());
}

#[test]
fn post_confirmation_changes_and_bad_fragments_are_refused() {
    for action in [
        "replace",
        "edit",
        "link",
        "chmod",
        "new_command",
        "cross_client",
    ] {
        let (_tmp, home, path) = sample(Claude, "{}");
        let plan = prepare_in(&home, &path, Claude).unwrap();
        let mut fragment = config(Claude);
        match action {
            "replace" => {
                let new = home.join("changed");
                fs::write(&new, "{}").unwrap();
                set_mode(&new, 0o600);
                fs::rename(new, &path).unwrap();
            }
            "edit" => fs::write(&path, "{\"retain\":true}").unwrap(),
            "link" => fs::hard_link(&path, home.join("new")).unwrap(),
            "chmod" => set_mode(&path, 0o644),
            "new_command" => *fragment = fragment.replace("mcp-serve", "other"),
            "cross_client" => fragment = config(Codex),
            _ => unreachable!(),
        }
        let latest = fs::read(&path).unwrap();
        assert!(plan.apply(&fragment).is_err());
        assert!(fs::read(path).unwrap() == latest);
    }
}

#[test]
fn no_oversized_or_non_utf8_output() {
    let (_tmp, home, path) = sample(Codex, &" ".repeat(512 * 1024));
    let plan = prepare_in(&home, &path, Codex).unwrap();
    assert!(plan.apply(&config(Codex)).is_err());
    assert_eq!(path.metadata().unwrap().len(), 512 * 1024);
    fs::write(&path, [0xff]).unwrap();
    assert!(prepare_in(&home, &path, Codex).is_err());
}

#[test]
fn concurrent_exclusive_writer_prevents_registration() {
    let (_tmp, home, path) = sample(Claude, "{}");
    let plan = prepare_in(&home, &path, Claude).unwrap();
    let writer = fs::File::options().write(true).open(&path).unwrap();
    writer.try_lock().unwrap();
    assert!(plan.apply(&config(Claude)).is_err());
    assert!(fs::read(&path).unwrap() == b"{}");
    assert_eq!(home.read_dir().unwrap().count(), 1);
}

#[cfg(target_os = "macos")]
#[test]
fn darwin_acl_grants_override_private_mode_bits_and_are_rejected() {
    use std::process::Command;
    for directory in [false, true] {
        let (_tmp, home, path) = sample(Claude, "{}");
        let target = if directory { &home } else { &path };
        let rule = if directory {
            "everyone allow add_file"
        } else {
            "everyone allow read"
        };
        assert!(
            Command::new("/bin/chmod")
                .args(["+a", rule])
                .arg(target)
                .status()
                .unwrap()
                .success()
        );
        let rejected = prepare_in(&home, &path, Claude).is_err();
        assert!(
            Command::new("/bin/chmod")
                .arg("-N")
                .arg(target)
                .status()
                .unwrap()
                .success()
        );
        assert!(rejected);
        assert!(prepare_in(&home, &path, Claude).is_ok());
    }
}

#[test]
fn confirmation_must_recheck_both_codex_directories() {
    for parent in [false, true] {
        let (_tmp, home, path) = sample(Codex, "# unchanged");
        let dir = path.parent().unwrap();
        let target = if parent { dir } else { &home };
        let plan = prepare_in(&home, &path, Codex).unwrap();
        set_mode(target, 0o770);
        let result = plan.apply(&config(Codex));
        set_mode(target, 0o700);
        assert!(result.is_err());
        assert!(fs::read(&path).unwrap() == b"# unchanged");
        assert_eq!(dir.read_dir().unwrap().count(), 1);
    }
}

#[cfg(target_os = "macos")]
#[test]
fn darwin_rechecks_directory_acls_while_allowing_only_directory_delete_guards() {
    use std::process::Command;
    for item in ["home", "codex", "file"] {
        for deny in [false, true] {
            let (_tmp, home, path) = sample(Codex, "# original");
            let dir = path.parent().unwrap();
            let target = match item {
                "home" => &home,
                "codex" => dir,
                _ => &path,
            };
            let rule = if deny {
                "everyone deny delete"
            } else if item == "file" {
                "everyone allow read"
            } else {
                "everyone allow add_file"
            };
            let allowed = deny && item != "file";
            let prior = prepare_in(&home, &path, Codex).unwrap();
            let fragment = config(Codex);
            let chmod = |args: &[&str]| {
                Command::new("/bin/chmod")
                    .args(args)
                    .arg(target)
                    .status()
                    .unwrap()
                    .success()
            };
            assert!(chmod(&["+a", rule]));
            let fresh = prepare_in(&home, &path, Codex);
            let prepared = fresh.is_ok();
            let written = if allowed {
                fresh.and_then(|plan| plan.apply(&fragment))
            } else {
                prior.apply(&fragment)
            };
            // Remove the temporary deletion guard before any assertions.
            assert!(chmod(&["-N"]));
            assert_eq!(prepared, allowed, "{item} {rule}");
            assert_eq!(written.is_ok(), allowed, "{item} {rule}");
            if !allowed {
                assert!(fs::read(&path).unwrap() == b"# original");
            }
            assert_eq!(dir.read_dir().unwrap().count(), 1);
        }
    }
}
