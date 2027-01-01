use super::{Mode, Page, nodes};
use crate::{
    execution::{fixture_project, profile},
    tests::fixture,
};
use gpui_kit::{AppContext, TestAppContext, px, test::TestWindowExt};
use std::{
    fs,
    path::{Path, PathBuf},
};

fn node(root: &Path) -> PathBuf {
    let path = root.join(format!("node{}", std::env::consts::EXE_SUFFIX));
    fs::write(&path, "#!/bin/sh\n: > \"$0.invoked\"\n").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).unwrap();
        // Discovery resolves directory aliases, including macOS /var -> /private/var.
        path.canonicalize().unwrap()
    }
    #[cfg(windows)]
    {
        path
    }
}

#[test]
fn npm_discovery_skips_missing_runtimes_and_wrappers_and_does_not_probe() {
    let temp = fixture_project();
    let root = temp.path().to_owned();
    let dirs = [root.clone(), root.clone()];
    fs::write(root.join("npx.cmd"), "ignored").unwrap();
    fs::write(root.join("node.cmd"), "ignored").unwrap();
    assert!(nodes(&dirs).is_empty());
    let program = node(&root);
    assert_eq!(nodes(&dirs), [program]);
    assert_eq!(fs::read_dir(root).unwrap().count(), 3);
}

#[cfg(unix)]
#[test]
fn npm_discovery_deduplicates_directory_aliases_and_checks_the_real_runtime() {
    use std::os::unix::fs::{PermissionsExt, symlink};
    let temp = fixture_project();
    let real = temp.path().join("bin");
    let alias = temp.path().join("alias");
    fs::create_dir(&real).unwrap();
    symlink(&real, &alias).unwrap();
    let program = node(&real);
    let dirs = [alias, real];
    assert_eq!(nodes(&dirs).as_slice(), std::slice::from_ref(&program));
    fs::set_permissions(&program, fs::Permissions::from_mode(0o600)).unwrap();
    assert!(nodes(&dirs).is_empty());
    assert_eq!(fs::read_dir(&dirs[1]).unwrap().count(), 1);
}

#[gpui_kit::test]
fn npm_local_setup_previews_the_selected_script_and_never_runs_or_saves_it(
    cx: &mut TestAppContext,
) {
    let temp = fixture_project();
    let dir = temp.path().to_owned();
    let program = node(&dir);
    let script = dir.join("本机 service.mjs");
    fs::write(&script, "throw new Error('preview must not run')").unwrap();
    let (win, app) = fixture(cx, false);
    cx.simulate_window_resize(win, gpui_kit::size(px(620.), px(1620.)));
    cx.run_until_parked();
    cx.update_window(win, |_, w, cx| {
        app.update(cx, |s, cx| {
            s.page(Page::Resources, w, cx);
            s.studio.tool_settings = true;
            s.open_hub_kind(false, w, cx);
        });
        w.render_frame(cx);
        w.click(("hub-tab", 3usize), cx);
        w.render_frame(cx);
        w.click("market-local-npm", cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(win, |_, w, cx| {
        app.update(cx, |s, cx| {
            let t = &mut s.studio.tools;
            let setup = t.npm.as_mut().unwrap();
            assert!(!setup.filesystem && !setup.read_only);
            assert!(t.program.is_none() && t.directory.is_none());
            assert!(setup.select_script(dir.join("bad.cmd")).is_err());
            setup.nodes = Some(nodes(std::slice::from_ref(&dir)));
            cx.notify();
        });
        w.render_frame(cx);
        w.click(("npm-node", 0usize), cx);
        assert_eq!(app.read(cx).studio.tools.program.as_ref(), Some(&program));
        w.render_frame(cx);
        w.click("pick-cwd", cx);
    })
    .unwrap();
    assert!(cx.did_prompt_for_paths());
    cx.simulate_path_prompt_response(|p| {
        assert!(p.directories);
        Some(vec![dir.clone()])
    });
    cx.run_until_parked();
    cx.update_window(win, |_, w, cx| {
        w.render_frame(cx);
        w.click("pick-npm-script", cx);
    })
    .unwrap();
    assert!(cx.did_prompt_for_paths());
    cx.simulate_path_prompt_response(|p| {
        assert!(p.files);
        Some(vec![script.clone()])
    });
    cx.run_until_parked();
    cx.update_window(win, |_, w, cx| {
        w.render_frame(cx);
        w.click("npm-add-directory", cx);
        let args = serde_json::to_string(&[&script, &dir]).unwrap();
        assert_eq!(
            app.read(cx).studio.tools.launch_arguments(cx).unwrap(),
            args
        );
        w.render_frame(cx);
        w.click("npm-advanced", cx);
        let t = &app.read(cx).studio.tools;
        assert_eq!(t.arguments.read(cx).value().as_ref(), args);
        let updated =
            serde_json::to_string(&[script.to_str().unwrap(), "--message", "two words"]).unwrap();
        t.arguments
            .clone()
            .update(cx, |a, cx| a.set_value(updated.clone(), w, cx));
        w.render_frame(cx);
        w.click("npm-advanced", cx);
        let t = &app.read(cx).studio.tools;
        assert!(!t.npm.as_ref().unwrap().advanced);
        assert_eq!(t.launch_arguments(cx).unwrap(), updated);
        w.render_frame(cx);
        w.click("prepare-process", cx);
        let s = app.read(cx);
        assert!(
            s.studio
                .tools
                .pending
                .as_ref()
                .is_some_and(|p| p.preview.contains(&updated)),
            "{}",
            s.notice
        );
        assert!(profile::list(s.local.as_ref().unwrap()).unwrap().is_empty());
        w.render_frame(cx);
        w.click("deny-process", cx);
        let t = &app.read(cx).studio.tools;
        assert!(t.pending.is_none());
        assert_eq!(t.launch_arguments(cx).unwrap(), updated);
        w.render_frame(cx);
        w.click(("mcp-transport", 1usize), cx);
        assert!(app.read(cx).studio.tools.npm.is_none());
    })
    .unwrap();
    assert_eq!(fs::read_dir(dir).unwrap().count(), 2);
}

#[gpui_kit::test]
fn npm_filesystem_requires_an_explicit_allowed_directory_and_preserves_advanced_edits(
    cx: &mut TestAppContext,
) {
    let temp = fixture_project();
    let root = temp.path();
    let script = root.join("entry.js");
    let (win, app) = fixture(cx, false);
    cx.update_window(win, |_, w, cx| {
        app.update(cx, |s, cx| {
            s.page(Page::Resources, w, cx);
            s.open_tool_mode(Mode::List, w, cx);
            s.begin_npm("Filesystem".into(), true, w, cx);
            let t = &mut s.studio.tools;
            t.directory = Some(root.to_owned());
            let form = t.npm.as_mut().unwrap();
            form.select_script(script.clone()).unwrap();
            assert!(form.json(cx, false).is_err());
            form.extra
                .update(cx, |v, cx| v.set_value(root.to_str().unwrap(), w, cx));
            let expected = serde_json::to_string(&[
                script.to_str().unwrap(),
                "--read-only",
                root.to_str().unwrap(),
            ])
            .unwrap();
            assert_eq!(form.json(cx, false).unwrap(), expected);
            form.switch(&t.arguments, w, cx).unwrap();
            t.arguments
                .update(cx, |v, cx| v.set_value("[invalid", w, cx));
            assert!(form.switch(&t.arguments, w, cx).is_err());
            assert!(form.advanced);
            assert_eq!(t.arguments.read(cx).value().as_ref(), "[invalid");
        });
    })
    .unwrap();
}
