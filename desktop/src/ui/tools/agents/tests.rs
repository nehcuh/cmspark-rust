use super::{Discovery, locations, scan};
use crate::{
    Page,
    execution::{Mode, fixture_project, inspect_agent_path},
    tests::fixture,
};
use gpui_kit::{AppContext, ScrollDelta, TestAppContext, point, px, test::TestWindowExt};
use std::{
    fs,
    path::{Path, PathBuf},
};
use uuid::Uuid;

fn fake(root: &Path, name: &str) -> PathBuf {
    let file = root.join(format!("{name}{}", std::env::consts::EXE_SUFFIX));
    fs::write(&file, b"#!/bin/sh\n: > \"$0.started\"\n").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&file, fs::Permissions::from_mode(0o700)).unwrap();
    }
    file
}

#[test]
fn discovery_is_bounded_and_works_without_a_shell_path() {
    let dir = fixture_project();
    let home = dir.path();
    let cargo = home.join(".cargo/bin");
    let kimi = home.join(".kimi-code/bin");
    fs::create_dir_all(&cargo).unwrap();
    fs::create_dir_all(&kimi).unwrap();
    fake(&cargo, "codex-acp");
    fake(&kimi, "kimi");
    let dirs = locations(std::iter::empty(), Some(home));
    assert!(dirs.contains(&cargo) && dirs.contains(&kimi));
    let local = dirs
        .into_iter()
        .filter(|d| d.starts_with(home))
        .collect::<Vec<_>>();
    assert_eq!(scan(&local).candidates.len(), 2);
    let path = [
        PathBuf::from("."),
        home.join("bin/../bin"),
        cargo.clone(),
        cargo.clone(),
    ];
    let dirs = locations(
        path.into_iter()
            .chain((0..80).map(|i| home.join(i.to_string()))),
        Some(home),
    );
    assert!(dirs.len() <= 64);
    assert!(!dirs.contains(&home.join("bin/../bin")));
    assert!(!dirs.contains(&home.join("79")));
    assert_eq!(dirs.iter().filter(|p| **p == cargo).count(), 1);
}

#[test]
fn only_explicit_acp_commands_are_candidates_and_cli_names_are_hints() {
    let dir = fixture_project();
    let root = dir.path();
    let dirs = [root.to_owned(), root.to_owned()];
    for name in ["codex", "claude", "other-acp"] {
        fake(root, name);
    }
    let result = scan(&dirs);
    assert!(result.candidates.is_empty());
    assert_eq!(result.need_adapter.len(), 2);
    for name in [
        "codex-acp",
        "claude-agent-acp",
        "kimi",
        "agy",
        "opencode",
        "gemini",
        "copilot",
    ] {
        fake(root, name);
    }
    let result = scan(&dirs);
    assert!(result.need_adapter.is_empty());
    let actual = result
        .candidates
        .iter()
        .map(|item| item.invocation())
        .collect::<Vec<_>>();
    assert_eq!(
        actual,
        [
            "codex-acp",
            "claude-agent-acp",
            "kimi acp",
            "agy acp",
            "opencode acp",
            "gemini --acp",
            "copilot --acp --stdio"
        ]
    );
    assert_eq!(fs::read_dir(root).unwrap().count(), 10);
}

#[test]
fn invalid_paths_and_wrappers_are_not_candidates() {
    let dir = fixture_project();
    let root = dir.path();
    fs::write(root.join("kimi.cmd"), "echo test").unwrap();
    fs::write(root.join("copilot.bat"), "echo test").unwrap();
    fs::create_dir(root.join(format!("agy{}", std::env::consts::EXE_SUFFIX))).unwrap();
    assert!(inspect_agent_path(Path::new("codex-acp")).is_none());
    assert!(inspect_agent_path(&root.join("nonexistent")).is_none());
    assert!(scan(&[root.to_owned()]).candidates.is_empty());
    let unsafe_program = fake(root, "opencode\u{202e}");
    assert!(inspect_agent_path(&unsafe_program).is_none());
}

#[cfg(unix)]
#[test]
fn terminal_aliases_require_an_executable_target_without_unsafe_permissions() {
    use std::os::unix::fs::{PermissionsExt, symlink};
    let dir = fixture_project();
    let root = dir.path();
    let real = fake(root, "adapter");
    let alias = root.join("opencode");
    symlink("adapter", &alias).unwrap();
    for mode in [0o600, 0o777, 0o4700] {
        fs::set_permissions(&real, fs::Permissions::from_mode(mode)).unwrap();
        assert!(inspect_agent_path(&alias).is_none());
    }
    fs::set_permissions(&real, fs::Permissions::from_mode(0o700)).unwrap();
    let found = scan(&[root.to_owned()]);
    assert_eq!(found.candidates[0].program, alias);
    assert_eq!(found.candidates[0].resolved, real.canonicalize().unwrap());
    fs::remove_file(real).unwrap();
    assert!(inspect_agent_path(&alias).is_none());
}

#[cfg(windows)]
#[test]
fn windows_uses_the_launchers_fixed_drive_and_exe_validation() {
    let dir = fixture_project();
    let root = dir.path();
    let cmd = root.join("gemini.cmd");
    fs::write(&cmd, "@echo off").unwrap();
    assert!(inspect_agent_path(&cmd).is_none());
    assert!(inspect_agent_path(Path::new(r"\\network.invalid\share\opencode.exe")).is_none());
    let program = fake(root, "gemini");
    assert_eq!(inspect_agent_path(&program).unwrap(), program);
}

#[gpui_kit::test]
fn picking_a_recipe_retires_old_form_and_requires_a_fresh_directory_and_review(
    cx: &mut TestAppContext,
) {
    let dir = fixture_project();
    let expected = fake(dir.path(), "kimi");
    let revision = Uuid::new_v4();
    let (win, app) = fixture(cx, true);
    cx.update_window(win, |_, w, cx| {
        app.update(cx, |s, cx| {
            s.page(Page::Resources, w, cx);
            let t = &mut s.studio.tools;
            t.show = true;
            t.mode = Mode::Agent;
            t.picker = Some(Uuid::new_v4());
            t.http = true;
            t.directory = Some(dir.path().to_owned());
            t.target.update(cx, |v, cx| v.set_value("旧任务", w, cx));
            t.agents = Discovery {
                revision,
                loading: false,
                results: Some(scan(&[dir.path().to_owned()])),
            };
            s.fill_agent(Uuid::new_v4(), 0, w, cx);
            assert!(s.studio.tools.program.is_none());
            cx.notify();
        });
        w.render_frame(cx);
        let id = ("agent-fill", gpui_kit::hash(&(revision, 0usize)) as usize);
        let page = w.find("resources-scroll").bounds();
        let target = w.find(id).bounds();
        if !page.contains(&target.center()) {
            w.scroll(
                "resources-scroll",
                ScrollDelta::Pixels(point(px(0.), page.center().y - target.center().y)),
                cx,
            );
            w.render_frame(cx);
        }
        let target = w.find(id).bounds();
        assert!(
            page.contains(&target.center()) && target.right() <= page.right(),
            "{target:?} {page:?}"
        );
        w.click(id, cx);
        app.update(cx, |s, cx| {
            let t = &mut s.studio.tools;
            assert!(t.picker.is_none() && t.directory.is_none() && !t.http);
            assert_eq!(t.program.as_ref(), Some(&expected));
            assert_eq!(t.arguments.read(cx).value().as_str(), r#"["acp"]"#);
            assert!(t.target.read(cx).value().is_empty());
            assert!(t.pending.is_none() && t.profiles.selected.is_none());
            assert!(t.prepare(cx).is_err());
            t.directory = Some(dir.path().to_owned());
            t.target.update(cx, |v, cx| v.set_value("新任务", w, cx));
            t.pending = Some(t.prepare(cx).unwrap());
            let ticket = t.pending.as_ref().unwrap().ticket;
            s.fill_agent(revision, 0, w, cx);
            assert_eq!(s.studio.tools.pending.as_ref().unwrap().ticket, ticket);
        });
    })
    .unwrap();
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
}
