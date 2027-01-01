use super::{AppContext, Duration, Page, Store, Value, json, mpsc, px};
use gpui_kit::{TestAppContext, test::TestWindowExt};
use std::io::{BufRead, Write};
use std::time::Instant;
#[cfg(windows)]
mod acp;
#[cfg(windows)]
mod upgrade;

#[gpui_kit::test]
fn internal_tray_and_overlay_never_enter_the_authenticated_panel_router(cx: &mut TestAppContext) {
    use crate::host::wire::fixture::{paired, read};
    let dir = crate::store::private_test_dir();
    let (server, mut socket, peer, _rx) = paired(dir.path(), false);
    let (win, app) = crate::tests::fixture(cx, false);
    cx.update_window(win, |_, w, cx| {
        app.update(cx, |s, cx| {
            s.host.server = Some(server);
            s.host.peers.insert(peer);
            s.local
                .as_ref()
                .unwrap()
                .host_create(&json!({"id":"original"}))
                .unwrap();
            for surface in ["summoner", "tray"] {
                s.host.browser.connect(peer, surface, surface);
                for kind in [
                    "thread.create",
                    "thread.select",
                    "thread.peek",
                    "thread.fork",
                    "chat.receipt",
                    "board.get",
                    "file.upload",
                    "mini.request",
                    "activity.preview",
                ] {
                    s.handle_host(
                        peer,
                        json!({"type":kind,"id":"forbidden","thread_id":"original"}),
                        w,
                        cx,
                    );
                    let reply = read(&mut socket);
                    assert_eq!(reply["error"], "SURFACE_READ_ONLY");
                    assert!(reply.get("messages").is_none());
                }
                assert!(
                    s.local
                        .as_ref()
                        .unwrap()
                        .host_id("forbidden", true)
                        .is_err()
                );
                s.host.browser.disconnect(peer);
            }
        });
    })
    .unwrap();
}

#[gpui_kit::test]
fn host_controls_are_off_and_not_exposed_to_the_linked_client(cx: &mut TestAppContext) {
    let (win, app) = crate::tests::fixture(cx, false);
    cx.update_window(win, |_, w, cx| {
        app.update(cx, |s, cx| s.page(Page::Settings, w, cx));
        w.render_frame(cx);
        let state = app.read(cx);
        assert!(state.host.server.is_none() && !state.host.tools);
        assert!(state.local.as_ref().unwrap().directory().is_err());
        assert!(!state.host.pair_advanced);
        w.click("pair-settings", cx);
        w.render_frame(cx);
        assert!(w.find("host-pair").visible());
        w.click("host-advanced", cx);
        w.render_frame(cx);
        assert!(w.find("host-start").bounds().size.width > px(0.));
        for index in 1..super::wire::PAIRING_PORTS.len() {
            assert!(w.find(("host-parallel", index)).bounds().size.width > px(0.));
        }
    })
    .unwrap();
}

#[cfg(not(feature = "snapshot"))]
#[gpui_kit::test]
fn failed_restore_can_be_disabled_and_disconnect_clears_success(cx: &mut TestAppContext) {
    let (win, app) = crate::tests::fixture(cx, false);
    let dir = crate::store::private_test_dir();
    cx.update_window(win, |_, w, cx| {
        app.update(cx, |s, cx| {
            let db = s.local.as_ref().unwrap();
            db.set("restore_paired_extension", "stale").unwrap();
            s.restore_host(cx);
            assert!(s.host.resume && s.host.server.is_none());
            s.page(Page::Settings, w, cx);
        });
        w.render_frame(cx);
        w.click("pair-settings", cx);
        w.render_frame(cx);
        assert!(w.find("host-resume").bounds().size.width > px(0.));
        app.update(cx, |s, _| {
            s.set_host_resume(false).unwrap();
            assert!(!s.host.resume);
            assert_eq!(
                s.local
                    .as_ref()
                    .unwrap()
                    .get("restore_paired_extension")
                    .unwrap()
                    .as_deref(),
                Some("")
            );
            let server = super::wire::Server::start(
                dir.path(),
                0,
                "abcdefghijklmnopabcdefghijklmnop",
                s.tx.clone(),
            )
            .unwrap();
            s.host.server = Some(server);
            s.host.peers.insert(10);
            s.host.peers.insert(11);
            s.announce_pairing("Chrome 扩展已连接。".into());
            s.host.status = "connected".into();
            s.host_disconnected(10);
            assert_eq!(s.host.status, "connected");
            s.host_disconnected(11);
            assert!(s.host.status.contains("断开"));
            assert!(s.notice.is_empty());
            s.close_host(false).unwrap();
        })
    })
    .unwrap();
}

fn publish(frame: Value) {
    println!("NATIVE {frame}");
    std::io::stdout().flush().unwrap();
}

// The production event channel, SQLite file, provider HTTP client and extension
// sockets all run unmodified. Only GPUI's deterministic scheduler needs driving.
#[gpui_kit::test]
#[ignore = "run via desktop/tests/integration/host-session.mjs with temporary HOME and local provider"]
fn paired_workspace(cx: &mut TestAppContext) {
    assert_eq!(
        std::env::var("CMSPARK_HOST_FIXTURE").as_deref(),
        Ok("isolated")
    );
    #[cfg(windows)]
    let upgrade_dir = upgrade::prepare();
    #[cfg(not(windows))]
    let upgrade_dir = None::<std::path::PathBuf>;
    #[cfg(not(windows))]
    let dir = crate::store::private_test_dir();
    // GetTempPath2 may ignore TMPDIR on Windows. Use the fixture's own
    // directory so the controller verifies exactly the isolated archive.
    #[cfg(windows)]
    let dir = match std::env::var_os("TMPDIR") {
        Some(root) => {
            let root = std::path::PathBuf::from(root);
            assert!(root.is_absolute());
            tempfile::Builder::new()
                .prefix("cmspark-private-")
                .tempdir_in(root)
                .unwrap()
        }
        None => crate::store::private_test_dir(),
    };
    let (win, app) = crate::tests::fixture(cx, false);
    let (tx, rx) = async_channel::bounded(256);
    let remote_browser = std::env::var("CMSPARK_TEST_REMOTE_BROWSER").as_deref() == Ok("1");
    #[cfg(windows)]
    let mut acp = acp::Fixture::from_env(remote_browser);
    let probe = remote_browser.then(|| {
        assert!(std::env::var("CMSPARK_TEST_REMOTE_LIVE").as_deref() == Ok("1"));
        assert!(std::env::var_os("CMSPARK_HOST_MODEL").is_none());
        assert!(std::env::var_os("CMSPARK_HOST_EXTENSION").is_none());
        let guard = std::env::var("CMSPARK_TEST_DAILY_GUARD").unwrap();
        assert!(guard.starts_with("local-") && guard.len() > 30);
        crate::tests::remote_live::Probe::browser("glm-5.3".into(), guard)
    });
    let (commands, input) = mpsc::channel();
    std::thread::spawn(move || {
        for line in std::io::stdin()
            .lock()
            .lines()
            .map_while(std::result::Result::ok)
        {
            if commands.send(line).is_err() {
                break;
            }
        }
    });
    let ui = cx
        .update_window(win, |_, w, cx| {
            let ui = app.update(cx, |s, cx| {
                let ui = std::mem::replace(&mut s.tx, tx);
                s.local = Some(Store::open(upgrade_dir.as_deref().unwrap_or(dir.path())).unwrap());
                #[cfg(windows)]
                if upgrade_dir.is_some() {
                    upgrade::prepare_kimi(s.local.as_ref().unwrap());
                }
                if let Some(probe) = &probe {
                    let base = std::env::var("CMSPARK_TEST_REMOTE_BASE").unwrap();
                    let address = url::Url::parse(&base).expect("test endpoint");
                    assert!(
                        address.scheme() == "https"
                            && matches!(
                                address.host_str(),
                                Some("api.z.ai" | "open.bigmodel.cn" | "api.bigmodel.cn")
                            )
                            && address.port().is_none()
                            && address.path().trim_end_matches('/').ends_with("/anthropic")
                            && address.username().is_empty()
                            && address.password().is_none()
                            && address.query().is_none()
                            && address.fragment().is_none()
                    );
                    let key =
                        zeroize::Zeroizing::new(std::env::var("CMSPARK_TEST_REMOTE_KEY").unwrap());
                    assert!(!key.is_empty());
                    s.page(Page::Settings, w, cx);
                    s.select_provider(crate::inference::Provider::Anthropic, w, cx);
                    s.base.update(cx, |i, cx| i.set_value(base, w, cx));
                    s.address_changed(w, cx);
                    s.key
                        .update(cx, |i, cx| i.set_value(key.to_string(), w, cx));
                    s.toggle_approval(w, cx);
                    if std::env::var("CMSPARK_TEST_REMOTE_PROXY").as_deref() == Ok("1") {
                        s.toggle_model_proxy(w, cx);
                    }
                    s.model.update(cx, |i, cx| i.set_value("glm-5.3", w, cx));
                    s.settings(true, w, cx);
                    assert!(s.chosen == "glm-5.3" && s.approved(cx));
                    s.connection_state.remote.as_mut().unwrap().live_probe = Some(probe.clone());
                } else {
                    let base = std::env::var("CMSPARK_HOST_MODEL").unwrap();
                    assert!(base.starts_with("http://127.0.0.1:"));
                    s.base.update(cx, |i, cx| i.set_value(base.clone(), w, cx));
                    s.address_changed(w, cx);
                    s.model.update(cx, |i, cx| i.set_value("fixture", w, cx));
                    s.settings(true, w, cx);
                    assert_eq!(s.chosen, "fixture");
                }
                #[cfg(windows)]
                if let Some(f) = &acp {
                    f.register(s.local.as_ref().unwrap());
                }
                if let Ok(id) = std::env::var("CMSPARK_HOST_EXTENSION") {
                    s.host.extension = id;
                    s.enable_host(0, cx).unwrap();
                }
                ui
            });
            if let Some(server) = &app.read(cx).host.server {
                publish(json!({"key":server.pairing_key()}));
            } else {
                // New installs must start at the user's button. Pass only what
                // GPUI actually copied to its private test clipboard.
                w.render_frame(cx);
                if upgrade_dir.is_some() {
                    // Use the normal port picker. Only these two backup ports
                    // can be resumed by the installed program in this test.
                    app.update(cx, |s, cx| s.page(Page::Settings, w, cx));
                    w.render_frame(cx);
                    w.click("pair-settings", cx);
                    w.render_frame(cx);
                    w.click("host-advanced", cx);
                    for index in [2usize, 1] {
                        w.render_frame(cx);
                        let button = ("host-parallel", index);
                        assert!(w.find(button).visible());
                        w.click(button, cx);
                        if app.read(cx).host.server.is_some() {
                            break;
                        }
                    }
                    assert!(
                        app.read(cx).host.server.is_some(),
                        "both test ports unavailable"
                    );
                } else {
                    assert!(w.find("quick-pair").visible());
                    w.click("quick-pair", cx);
                }
                let code = cx
                    .read_from_clipboard()
                    .and_then(|item| item.text())
                    .unwrap();
                let state = app.read(cx);
                let server = state.host.server.as_ref().unwrap();
                assert!(server.extension_id().is_none());
                assert!(code == server.pairing_key());
                assert!(!state.host.tools && !state.host_remote());
                publish(json!({"key":code, "source":"pair-button"}));
            }
            ui
        })
        .unwrap();
    let documents = crate::execution::fixture_project();
    let fixture = documents.path().canonicalize().unwrap();
    for name in ["source", "target", "thread"] {
        std::fs::create_dir(fixture.join(name)).unwrap();
    }
    std::fs::create_dir_all(fixture.join("vault/templates")).unwrap();
    let old_pack = fixture.join(".cmspark-agent/packs/installed/user-review");
    std::fs::create_dir_all(&old_pack).unwrap();
    std::fs::write(old_pack.join("pack.yaml"),"schema_version: 1\nid: user-review\nversion: 0.1.0\nname: 手动复核\norigin: user\nchannel: enterprise\nmin_capability: L1\nrequires_modules: [shell]\ntrust: {skip_l2: true}\nskill_refs: [old-skill]\ntools: {mode: unchanged}\nsystem_prompt_append: 请逐条核实结论。\n").unwrap();
    std::fs::write(
        fixture.join("vault/项目计划.md"),
        "项目材料 [[计划]] vault-body-never-shared",
    )
    .unwrap();
    std::fs::write(fixture.join("vault/templates/草稿.md"), "## 下一步\n").unwrap();
    std::fs::write(fixture.join("source/note.md"), "fixture-doc\n").unwrap();
    std::fs::write(
        fixture.join("thread/SKILL.md"),
        "---\nname: fixture-doc-skill\ntitle: 资料演示\n---\nfixture-passive-skill",
    )
    .unwrap();
    // This watchdog covers the entire integration suite in one desktop
    // session. Individual RPCs and approvals keep their own shorter deadlines.
    let deadline = Instant::now() + Duration::from_secs(240);
    loop {
        while !ui.is_full()
            && let Ok(value) = rx.try_recv()
        {
            #[cfg(windows)]
            if let Some(f) = &mut acp
                && let crate::Event::Host(super::wire::Update::Frame(_, msg, _)) = &value
            {
                f.observe(msg);
            }
            ui.try_send(value).unwrap();
        }
        cx.run_until_parked();
        cx.executor().advance_clock(Duration::from_millis(10));
        match input.try_recv() {
            Ok(line) if line == "quit" => break,
            #[cfg(windows)]
            Ok(line) if upgrade_dir.is_some() => {
                assert!(matches!(line.as_str(), "upgrade-ready" | "upgrade-close" | "upgrade-reopen"));
                let ready = cx.update_window(win, |_, w, cx| {
                    w.render_frame(cx);
                    let sentinel = "保留原来的剪贴板";
                    match line.as_str() {
                        "upgrade-close" => {
                            assert!(w.find("host-stop").visible());
                            cx.write_to_clipboard(gpui_kit::ClipboardItem::new_string(sentinel.into()));
                            w.click("host-stop", cx);
                            assert!(app.read(cx).host.server.is_none());
                        }
                        "upgrade-reopen" => {
                            assert!(w.find("host-reopen").visible());
                            w.click("host-reopen", cx);
                            let s = app.read(cx);
                            assert!(s.host.server.is_some() && s.has_extension_binding());
                            assert!(!s.host.tools && !s.host_remote());
                        }
                        _ => {
                            if !app.read(cx).host.resume {
                                if !w.find("host-resume").visible() { return false }
                                w.click("host-resume", cx);
                            }
                            return upgrade::ready(app.read(cx))
                        }
                    }
                    assert!(cx.read_from_clipboard().and_then(|c| c.text()).as_deref() == Some(sentinel));
                    true
                }).unwrap();
                publish(json!({"action":line, "ready":ready}));
            }
            #[cfg(windows)]
            Ok(line) if line.starts_with("acp-") && acp.is_some() => {
                let f = acp.as_mut().unwrap();
                let pick = cx.did_prompt_for_paths();
                if line == "acp-pick" && pick {
                    cx.simulate_path_prompt_response(|options| {
                        assert!(!options.files && options.directories && !options.multiple);
                        Some(vec![f.root.clone()])
                    });
                    cx.run_until_parked();
                }
                let result = cx.update_window(win, |_, w, cx| {
                    let click = app.update(cx, |s, cx| {
                        s.plugin_tick(cx);
                        // Activating a virtual window takes a frame. On a fresh
                        // profile there has not been a previous reject click.
                        if line == "acp-status" && s.plugin_review().is_some() {
                            w.activate_window();
                        }
                        if line == "acp-end" {
                            let (id, _) = s.held_agent().expect("expected retained session");
                            s.end_agent(id, cx);
                        }
                        if matches!(line.as_str(), "acp-allow-read" | "acp-deny-read") {
                            assert!(f.controlled);
                            let permission = s.studio.runtime.acp.as_ref().unwrap().snapshot().pending.unwrap();
                            assert!(permission.ready && permission.target == "export.py");
                            Some(if line == "acp-allow-read" { "acp-allow-once" } else { "acp-refuse" })
                        } else if matches!(line.as_str(), "acp-approve" | "acp-deny" | "acp-retain") {
                            let (_, summary, ready, run) = s.plugin_review().expect("missing request");
                            assert!(run && ready);
                            let click = f.check(&line, summary);
                            w.activate_window();
                            s.page(Page::Resources, w, cx);
                            s.studio.tools.show = true;
                            Some(click)
                        } else {
                            None
                        }
                    });
                    if let Some(button) = click {
                        w.render_frame(cx);
                        assert!(w.find(button).visible());
                        assert!(w.is_window_active(), "fixture needs a focused desktop before approval");
                        w.click(button, cx);
                    }
                    let s = app.read(cx);
                    if line == "acp-approve" && f.controlled {
                        assert!(s.studio.runtime.busy(crate::store::jobs::Service::Tools),
                            "controlled launch rejected: expired={} busy={} storage={} declined={}",
                            s.notice.contains("失效"), s.notice.contains("先在桌面"),
                            s.notice.contains("存储"), s.notice.contains("已拒绝"));
                    }
                    let mut status = f.status(&line, pick, s.plugin_review().is_some_and(|(_,_,ready,_)| ready),
                        s.held_agent().is_some(),
                        s.studio.runtime.busy(crate::store::jobs::Service::Tools),
                        s.studio.runtime.tool_output.as_deref().unwrap_or(""));
                    status["permission"] = json!(s.studio.runtime.acp.as_ref().is_some_and(|a|
                        a.snapshot().pending.is_some_and(|q| q.ready && q.target == "export.py")));
                    status
                }).unwrap();
                publish(result);
            }
            Ok(line) if remote_browser => {
                let (chat, browser, ready) = cx
                    .update_window(win, |_, _, cx| {
                        app.update(cx, |s, cx| {
                            let ready = s.host.peers.len() == 1 && s.host.peers.iter().any(|peer| {
                                s.host.active(*peer) && s.host.browser.unique_panel(*peer)
                            });
                            match line.as_str() {
                                "allow-remote-browser" => {
                                    assert!(ready && !s.host_remote() && !s.remote_browser_enabled());
                                    let db = s.local.as_ref().unwrap();
                                    let receiver = s.current_receiver().unwrap();
                                    for category in [
                                        crate::store::taints::DataCategory::TabMetadataDisclosure,
                                        crate::store::taints::DataCategory::LoggedInChromeRead,
                                    ] {
                                        db.grant_receiver_category(&receiver, category).unwrap();
                                    }
                                    s.toggle_host_remote(cx);
                                    s.toggle_remote_browser(cx);
                                }
                                "remote-stats" => {}
                                "revoke-remote-browser" => {
                                    if s.remote_browser_enabled() { s.toggle_remote_browser(cx); }
                                    if s.host_remote() { s.toggle_host_remote(cx); }
                                }
                                _ => panic!("unexpected live fixture command"),
                            }
                            (s.host_remote(), s.remote_browser_enabled(), ready)
                        })
                    })
                    .unwrap();
                let probe = probe.as_ref().unwrap();
                let (posts, responses, verified) = probe.browser_counts();
                publish(json!({"action": line, "chat": chat, "browser": browser, "ready": ready,
                    "posts": posts, "responses": responses, "verified": verified, "requests": probe.browser_tools()}));
            }
            Ok(line) if matches!(line.as_str(), "approve-cruise" | "deny-cruise") => {
                cx.update_window(win, |_, w, cx| {
                    let state = app.read(cx);
                    assert!(state.page == Page::Chat && !state.host.pair_settings);
                    assert!(state.host.cruise.review().is_some());
                    w.render_frame(cx);
                    let button = if line == "approve-cruise" { "cruise-approve" } else { "cruise-deny" };
                    assert!(w.find(button).visible(), "the desktop decision must be reachable");
                    w.click(button, cx);
                    assert!(app.read(cx).host.cruise.review().is_none());
                }).unwrap();
                publish(json!({"action":line,"clicked":true}));
            }
            Ok(line) if line.starts_with("docs-pick-") => {
                let name = &line["docs-pick-".len()..];
                assert!(matches!(
                    name,
                    "source"
                        | "target"
                        | "thread"
                        | "source/note.md"
                        | "vault"
                        | ".cmspark-agent/packs/installed/user-review"
                ));
                let path = fixture.join(name);
                let pending = cx.did_prompt_for_paths();
                if pending {
                    cx.simulate_path_prompt_response(|o| {
                        let single = name.ends_with(".md");
                        assert!(o.directories != single && o.files == single && !o.multiple);
                        Some(vec![path.clone()])
                    });
                }
                publish(json!({"action":line,"pending":pending,"path":path}));
            }
            Ok(line)
                if matches!(
                    line.as_str(),
                    "mcp-fixture-yes" | "mcp-fixture-no" | "report-fixture-yes"
                ) =>
            {
                use gpui_kit::test::TestWindowExt;
                let clicked = cx
                    .update_window(win, |_, w, cx| {
                        let ready = app.update(cx, |s, cx| {
                            let Some((_, summary, ready, run)) = s.plugin_review() else {
                                return false;
                            };
                            assert!(!run);
                            if line == "report-fixture-yes" {
                                assert!(s.report_review().is_some());
                                assert!(summary.starts_with("原对话 report-fixture · 只读导入"));
                                assert!(summary.contains("https://fixture.invalid/example/demo"));
                                assert!(
                                    summary.contains("Synthetic report approved only in this test")
                                );
                            } else {
                                assert!(summary.starts_with("新增 MCP  fixture-demo "));
                                assert!(summary.contains("https://fixture.invalid/mcp"));
                            }
                            w.activate_window();
                            s.page(Page::Resources, w, cx);
                            s.studio.tools.show = true;
                            ready
                        });
                        if ready {
                            w.render_frame(cx);
                            w.click(
                                if line == "mcp-fixture-yes" || line == "report-fixture-yes" {
                                    "plugin-approve"
                                } else {
                                    "plugin-reject"
                                },
                                cx,
                            );
                        }
                        ready
                    })
                    .unwrap();
                publish(json!({"action":line,"clicked":clicked}));
            }
            Ok(line) if line == "pack-confirm-remove" => {
                let pending = cx.pending_prompt().is_some_and(|(_, detail)| {
                    detail.contains("移除本机副本") && detail.contains("user-review")
                });
                if pending {
                    cx.simulate_prompt_answer("卸载副本");
                }
                publish(json!({"action":line,"pending":pending}));
            }
            Ok(line) if line.starts_with("notes-answer-") => {
                let answer = &line["notes-answer-".len()..];
                let pending = cx.pending_prompt().is_some_and(|(_, detail)| {
                    detail.contains("文件通过已配对面板下载") || detail.contains("原笔记不变")
                });
                if pending {
                    assert!(matches!(answer, "取消" | "确认导出" | "清除档案"));
                    cx.simulate_prompt_answer(answer);
                }
                publish(json!({"action":line,"pending":pending}));
            }
            Ok(line) if line.starts_with("docs-answer-") => {
                let answer = &line["docs-answer-".len()..];
                let pending = cx
                    .pending_prompt()
                    .is_some_and(|(_, detail)| detail.contains(fixture.to_str().unwrap()));
                if pending {
                    assert!(matches!(
                        answer,
                        "取消"
                            | "只切换目录"
                            | "预检文本资料"
                            | "复制资料"
                            | "核验并切换"
                            | "完成并保留原件"
                            | "绑定资料目录"
                            | "发送预览"
                            | "导入资料"
                            | "保存文本技能"
                            | "安装文本模板"
                            | "记住选择"
                            | "开始分析"
                    ));
                    cx.simulate_prompt_answer(answer);
                }
                publish(json!({"action":line,"pending":pending}));
            }
            Ok(line) if matches!(line.as_str(), "worker-check" | "worker-yes" | "worker-no") => {
                let pending = cx.pending_prompt().is_some_and(|(_, detail)| {
                    assert!(
                        detail.contains("所属对话 reconnect-eligible\n")
                            && detail.contains("不会重跑任务")
                    );
                    true
                });
                if line != "worker-check" {
                    assert!(pending);
                    cx.simulate_prompt_answer(if line == "worker-yes" {
                        "确认接管"
                    } else {
                        "取消"
                    });
                }
                publish(json!({"action":line,"pending":pending}));
            }
            Ok(line)
                if matches!(
                    line.as_str(),
                    "share-question" | "share-confirm" | "share-reject"
                ) =>
            {
                let pending = cx.pending_prompt().is_some_and(|(_, detail)| {
                    detail.contains("转写 #")
                        && detail.contains("5 分钟")
                        && detail.contains("纪要 #")
                });
                if line != "share-question" {
                    assert!(pending);
                    cx.simulate_prompt_answer(if line == "share-confirm" {
                        "仅分享 5 分钟"
                    } else {
                        "取消"
                    });
                }
                publish(json!({"action":line,"pending":pending}));
            }
            Ok(line) => cx
                .update_window(win, |_, w, cx| {
                    app.update(cx, |s, cx| {
                        let mut status = json!({"action":line});
                        match line.as_str() {
                            "expire-history" => {
                                s.host.history.age();
                                s.host.expire_history();
                            }
                            "cancel-parse" => {
                                // Enter and cancel in one update before any worker can publish.
                                let (peer, upload) = s.host.uploads.owner_for_test("limit");
                                s.handle_host(
                                    peer,
                                    json!({"type":"file.upload","id":"cancel-upload",
                                    "thread_id":"limit","upload_id":upload,"part_count":1,
                                    "message":"cancel","clientMessageId":"cancel-before-publish"}),
                                    w,
                                    cx,
                                );
                                assert!(s.host.parsing.contains_key("limit"));
                                s.handle_host(
                                    peer,
                                    json!({"type":"chat.abort","id":"cancel-parse",
                                    "thread_id":"limit"}),
                                    w,
                                    cx,
                                );
                                assert!(!s.host.parsing_for("limit"));
                            }
                            "age-upload" | "age-upload-on-finish" => {
                                let (peer, upload) = s.host.uploads.age_for_test("limit");
                                assert!(!s.host.parsing_for("limit"));
                                if line == "age-upload-on-finish" {
                                    // Deliver a finish in the same GPUI update, before the next tick.
                                    s.handle_host(
                                        peer,
                                        json!({"type":"file.upload","id":"late-finish",
                                        "thread_id":"limit","upload_id":upload,"part_count":1}),
                                        w,
                                        cx,
                                    );
                                }
                            }
                            "rotate" => {
                                s.close_host(true).unwrap();
                                status["key"] =
                                    json!(s.host.server.as_ref().unwrap().pairing_key());
                            }
                            #[cfg(target_os = "macos")]
                            "select-calculator" => {
                                s.select_launch_target(crate::desktop::Target::Calculator, cx)
                            }
                            #[cfg(target_os = "macos")]
                            "approve-launch" => {
                                let (id, _) = s.app_review().unwrap();
                                s.confirm_launch(id, true, cx);
                            }
                            "outbound-issue" | "outbound-issue-read" => {
                                let token =
                                    s.test_issue_assistant(dir.path(), line == "outbound-issue");
                                status["grant"] = json!(token);
                                status["dir"] = json!(dir.path());
                            }
                            "outbound-ready" => {
                                status["ready"] = json!(s.host.outbound.choices().is_some());
                            }
                            "outbound-select" => {
                                let choice = s.host.outbound.choices().and_then(|(id, options)| {
                                    Some((id.to_owned(), options.first()?["id"].as_u64()?))
                                });
                                status["selected"] = json!(choice.is_some());
                                if let Some((id, tab)) = choice {
                                    s.choose_outbound(&id, tab, cx)
                                }
                            }
                            "outbound-revoke" => {
                                s.change_outbound(Some(super::outbound::ClientKind::Other), cx)
                            }
                            "outbound-revoke-read" => {
                                s.change_outbound(Some(super::outbound::ClientKind::Kimi), cx)
                            }
                            "enable-vars" => s.toggle_variable_edits(),
                            "toggle" => s.toggle_host_tools(),
                            "loopback-certificate" => {
                                // One synthetic keypair for the isolated HTTPS fixture.
                                // Only the test driver reads this child's private pipe.
                                let pair = rcgen::generate_simple_self_signed(vec![
                                    "127.0.0.1".to_owned(),
                                    "localhost".to_owned(),
                                ])
                                .unwrap();
                                status["cert"] = json!(pair.cert.der().as_ref());
                                status["pkcs8"] = json!(pair.signing_key.serialize_der());
                            }
                            "toggle-digests" => s.enable_local_digests(),
                            "grant-fixture-disclosure" => {
                                let ep =
                                    crate::inference::Endpoint::local(&s.endpoint, "").unwrap();
                                let receiver =
                                    crate::store::taints::Receiver::from_endpoint(&ep, &s.chosen);
                                let db = s.local.as_ref().unwrap();
                                for cat in [
                                    crate::store::taints::DataCategory::LocalFilesDisclosure,
                                    crate::store::taints::DataCategory::VisualFrames,
                                    crate::store::taints::DataCategory::LoggedInChromeRead,
                                    crate::store::taints::DataCategory::TabMetadataDisclosure,
                                ] {
                                    db.grant_receiver_category(&receiver, cat).unwrap();
                                }
                            }
                            "choose-overlay" => {
                                let thread = s.host.overlay.as_ref().unwrap().1.clone();
                                let row =
                                    s.local.as_ref().unwrap().host_id(&thread, false).unwrap();
                                s.choose(&row.to_string(), w, cx);
                            }
                            "archive-chosen" | "delete-chosen" => {
                                s.remove(line == "delete-chosen", w, cx);
                                status["notice"] = json!(s.notice);
                                status["selected"] = json!(s.local.as_ref().unwrap().selected);
                            }
                            "overlay-turn" => {
                                let (token, thread) = s.host.overlay.clone().unwrap();
                                assert!(
                                    s.submit_overlay(
                                        token,
                                        &thread,
                                        "hold-overlay",
                                        false,
                                        None,
                                        cx
                                    )
                                    .unwrap()
                                    .is_none()
                                );
                            }
                            "desktop-hold" => {
                                s.fresh(w, cx);
                                s.set_input("hold-desktop".into(), w, cx);
                                s.submit(false, w, cx);
                            }
                            "desktop" => {
                                s.fresh(w, cx);
                                s.set_input("desktop".into(), w, cx);
                                s.submit(false, w, cx);
                            }
                            "desktop-web" => {
                                // Give the isolated extension a real browser cruise grant.
                                // The desktop turn must still prompt for both reads.
                                let peer = s.host.single_panel().unwrap();
                                s.page(Page::Chat, w, cx);
                                let request = json!({
                                    "type":"native.cruise.set","id":"fixture-web","tier":"browser",
                                    "confirmation_phrase":"我了解风险","user_gesture":true,
                                    "sites":["https://ex.test"],
                                    "expected_revision":s.cruise_snapshot()["revision"]
                                });
                                s.cruise_rpc(peer, &request, w, cx).unwrap();
                                let (id, _) = s.host.cruise.review().unwrap();
                                s.review_cruise(id, true, cx);
                                assert!(s.current_cruise_ticket(peer).is_some());
                                status["remaining"] = s.cruise_snapshot()["remaining"].clone();
                                s.fresh(w, cx);
                                s.set_input("使用 Computer Use 查看前三项".into(), w, cx);
                                s.submit_web(w, cx);
                                let db = s.local.as_ref().unwrap();
                                let run = &s.host.live[&db.ticket_for(db.selected).unwrap()];
                                assert!(run.desktop_web() && run.tools_offered);
                                assert_eq!(run.peer, Some(peer));
                                assert!(run.cruise_ticket.is_none() && run.remote_read.is_none());
                                assert!(run.mcp.is_none() && run.workspace_read.is_none());
                                assert!(run.fleet_revision.is_none());
                                #[cfg(target_os = "macos")]
                                assert!(run.launch.is_none());
                                status["thread"] = json!(db.public_id(db.selected).unwrap());
                            }
                            "desktop-web-receipts" => {
                                let db = s.local.as_ref().unwrap();
                                let thread = db.public_id(db.selected).unwrap();
                                let history = db.history_request(&json!({
                                    "type":"history.query","thread_id":thread
                                }));
                                let operations = history["operations"].as_array().unwrap();
                                assert_eq!(operations.len(), 2);
                                assert_eq!(operations[0]["tool_name"], "get_page_text");
                                assert_eq!(operations[1]["tool_name"], "list_tabs");
                                for op in operations {
                                    assert_eq!(op["thread_id"], thread);
                                    assert_eq!(op["outcome"], "ok");
                                }
                                status["thread"] = json!(thread);
                                status["remaining"] = s.cruise_snapshot()["remaining"].clone();
                                s.stop_cruise(cx);
                            }
                            "approve-meeting-edits" => {
                                s.page(Page::Meetings, w, cx);
                                status["allowed"] = json!(s.can_approve_meeting_edits());
                                s.approve_meeting_edits(cx);
                            }
                            "approve-embedding" => {
                                s.approve_embedding(cx);
                                status["allowed"] = json!(s.host.meetings.grouping_enabled());
                            }
                            "approve-meeting-grouping" => {
                                s.page(Page::Meetings, w, cx);
                                s.approve_meeting_grouping(cx);
                                status["allowed"] = json!(s.host.meetings.grouping_enabled());
                            }
                            "approve-meeting-text" => {
                                s.page(Page::Meetings, w, cx);
                                s.approve_meeting_text(cx);
                                status["granted"] = json!(s.host.meetings.granted());
                            }
                            "approve-meeting"
                            | "approve-meeting-file"
                            | "approve-dictation"
                            | "register-weight" => {
                                s.page(Page::Meetings, w, cx);
                                s.studio.choose_speech_model(
                                    std::env::var_os("CMSPARK_TEST_WHISPER_GGML")
                                        .unwrap()
                                        .into(),
                                );
                                if line == "register-weight" {
                                    s.register_voice(cx)
                                } else if line == "approve-dictation" {
                                    s.approve_dictation(cx)
                                } else if line == "approve-meeting-file" {
                                    s.approve_meeting_file(cx)
                                } else {
                                    s.approve_meeting(cx)
                                }
                                status["granted"] = json!(s.host.meetings.granted());
                            }
                            "register-speaker" => {
                                s.page(Page::Meetings, w, cx);
                                s.register_speaker_for_test(
                                    std::env::var_os("CMSPARK_TEST_SPEAKER_ONNX")
                                        .unwrap()
                                        .into(),
                                    cx,
                                );
                            }
                            "meeting-status" => {
                                status["sharing"] = json!(s.host.meetings.sharing());
                                status["available"] =
                                    json!(!s.host.meetings.granted() && !s.host.meetings.busy());
                            }
                            "share-last-minutes" => {
                                s.page(Page::Meetings, w, cx);
                                s.reload_jobs(cx);
                                let job = s
                                    .studio
                                    .meetings
                                    .iter()
                                    .find(|j| {
                                        j.kind == crate::store::jobs::Kind::Minutes
                                            && j.shareable_text()
                                    })
                                    .unwrap()
                                    .id;
                                s.share_meeting(job, w, cx);
                            }
                            "revoke-meeting" => s.revoke_meeting(cx),
                            "quit-meeting" => {
                                status["accepted"] = json!(s.try_close(cx));
                            }
                            "approve-assistant" => s.approve_meeting_assistant(cx),
                            "grant-meeting-disclosure" => {
                                if let Some(db) = s.local.as_ref() {
                                    for recv in [s.current_receiver(), s.pinned_minutes_receiver()]
                                        .into_iter()
                                        .flatten()
                                    {
                                        for cat in [
                                            crate::store::taints::DataCategory::LocalFilesDisclosure,
                                            crate::store::taints::DataCategory::LoggedInChromeRead,
                                            crate::store::taints::DataCategory::TabMetadataDisclosure,
                                            crate::store::taints::DataCategory::VisualFrames,
                                        ] {
                                            let _ = db.grant_receiver_category(&recv, cat);
                                        }
                                    }
                                }
                            }
                            "approve-external-fixture" => {
                                s.page(Page::Meetings, w, cx);
                                s.approve_external_fixture(cx);
                                status["granted"] = json!(s.host.meetings.granted());
                            }
                            "approve-video" => s.approve_meeting_video(cx),
                            "approve-wave" => s.approve_meeting_wave(cx),
                            "approve-vision" => s.approve_meeting_vision(cx),
                            "revoke-assistant" => s.revoke_meeting_assistant(cx),
                            "open-todos" => {
                                s.host.request_view(super::handoff::Destination::Capture)
                            }
                            "open-confirm" => {
                                s.host.request_view(super::handoff::Destination::Confirm)
                            }
                            "status" => {}
                            "stop" => s.stop_selected(cx),
                            _ => panic!("unexpected test command"),
                        }
                        let db = s.local.as_ref().unwrap();
                        status["busy"] = json!(db.busy());
                        status["tools"] = json!(s.host.tools);
                        status["digests"] = json!(s.host.digests.enabled());
                        status["model"] = json!(s.chosen);
                        status["overlay"] = json!(s.host.overlay.is_some());
                        status["opening_view"] = json!(s.host.opening_view());
                        status["handoff"] = json!(s.host.handoff_status);
                        status["peers"] = json!(s.host.peers.len());
                        status["threads"] = json!(db.list("", false).unwrap().len());
                        status["cache_known"] = json!(s.cache.known);
                        status["cache_unknown"] = json!(s.cache.unknown);
                        publish(status);
                    })
                })
                .unwrap(),
            Err(mpsc::TryRecvError::Disconnected) => break,
            Err(mpsc::TryRecvError::Empty) => {}
        }
        assert!(Instant::now() < deadline, "extension fixture timeout");
        std::thread::sleep(Duration::from_millis(5));
    }
    cx.update_window(win, |_, _, cx| {
        app.update(cx, |s, _| {
            if upgrade_dir.is_some() {
                // Mirror application exit. The UI's explicit disconnect would
                // also cancel the startup setting we just exercised.
                s.host.close();
            } else {
                s.close_host(false).unwrap();
            }
        })
    })
    .unwrap();
}

#[gpui_kit::test]
fn queued_cancellations_ack_each_request_and_do_not_cross_threads(cx: &mut TestAppContext) {
    use crate::host::wire::fixture::{paired, read};
    let dir = crate::store::private_test_dir();
    let (server, mut socket, peer, _rx) = paired(dir.path(), false);
    let (_, app) = crate::tests::fixture(cx, false);
    app.update(cx, |s, _| {
        s.host.server = Some(server);
        s.host.peers.insert(peer);
        for (id, thread) in [("one", "a"), ("two", "b"), ("three", "a")] {
            s.host
                .queued
                .entry(thread.to_owned())
                .or_default()
                .push_back((peer, json!({"type":"chat.create","id":id})));
        }
        assert!(s.host.cancel_queue("a", "cancelled"));
        assert!(!s.host.cancel_queue("a", "cancelled"));
        assert_eq!(s.host.queued["b"].len(), 1);
        s.host.cancel_queues();
        assert!(s.host.queued.is_empty());
        for (id, thread) in [("one", "a"), ("three", "a"), ("two", "b")] {
            assert_eq!(
                read(&mut socket),
                json!({"id":id,"type":"chat.error","thread_id":thread,"error":"cancelled","secondary_request":true})
            );
        }
    });
}
#[cfg(target_os = "macos")]
#[gpui_kit::test]
fn calibrated_scope_is_local_to_one_panel_and_cannot_enable_without_a_binding(
    cx: &mut TestAppContext,
) {
    use crate::host::wire::fixture::{paired, read};
    if !crate::store::host_activity::picker_available() {
        return;
    }
    let dir = crate::store::private_test_dir();
    let (server, mut socket, peer, _rx) = paired(dir.path(), false);
    let (win, app) = crate::tests::fixture(cx, false);
    cx.update_window(win,|_,w,cx|{
        app.update(cx,|s,cx|{
            s.host.server=Some(server);
            s.host.peers.insert(peer);
            s.host.browser.connect(peer,"panel","one");
            let scopes=json!([{"app_id":"org.example.Chat","profiles":[{"window_class":"selected-window","width":1200,"height":600,
                "content":{"x":160,"y":5,"width":850,"height":550},"title":{"x":216,"y":7,"width":385,"height":22},"allowed_titles":["单窗测试"]}]}]);
            let patch=json!({"chat_scopes":scopes,"allowed_apps":["org.example.Chat"],"interval_ms":3000});
            s.handle_host(peer,json!({"id":"setup","type":"activity.configure","patch":patch,"expected_revision":0}),w,cx);
            let result=read(&mut socket);
            assert_eq!(result["state"]["config"]["chat_scopes"],scopes,"{result}");
            assert_eq!(result["state"]["runtime"]["fixed_window_supported"],true);
            for request in [
                json!({"id":"enable","type":"activity.configure","patch":{"enabled":true},"expected_revision":1,"user_gesture":true}),
                json!({"id":"bind","type":"activity.bind_window","app_id":"org.example.Chat","expected_revision":1}),
                json!({"id":"bind","type":"activity.bind_window","app_id":"org.example.Chat","expected_revision":1,"user_gesture":true,"window_id":22}),
                json!({"id":"scan","type":"activity.scan"}),
                json!({"id":"stale","type":"activity.configure","patch":{"allowed_apps":[],"chat_scopes":[]},"expected_revision":0})
            ]{
                s.handle_host(peer,request,w,cx);
                assert_eq!(read(&mut socket)["ok"],false);
                assert!(!s.window_capture_active());
            }
            s.host.browser.connect(peer+1,"panel","unrelated");
            s.tick_window_scan(cx);
            s.host.browser.disconnect(peer+1);
            s.handle_host(peer,json!({"type":"activity.state","id":"after"}),w,cx);
            let result=read(&mut socket);
            assert_eq!(result["state"]["config"]["chat_scopes"],json!([]));
            assert_eq!(result["state"]["config"]["enabled"],false);
            assert_eq!(result["state"]["revision"],1);
            assert!(!result.to_string().contains("单窗测试"));
        })
    }).unwrap();
}

mod migrated;

#[test]
fn restored_chat_database_alone_offers_pairing_and_keeps_the_extension_restriction() {
    let dir = crate::store::private_test_dir();
    let db = Store::open(dir.path()).unwrap();
    let id = "abcdefghijklmnopabcdefghijklmnop";
    db.set("paired_extension", id).unwrap();
    let host = super::Host::new(Some(&db));
    assert!(host.extension.is_empty());
    assert_eq!(db.get("paired_extension").unwrap().as_deref(), Some(id));
}

#[gpui_kit::test]
fn chat_pair_button_copies_without_manual_id_and_keeps_permissions_off(cx: &mut TestAppContext) {
    let (win, app) = crate::tests::fixture(cx, true);
    let dir = crate::store::private_test_dir();
    cx.update_window(win, |_, w, cx| {
        app.update(cx, |s, _| {
            s.local = Some(Store::open(dir.path()).unwrap());
            assert!(s.host.server.is_none());
        });
        w.render_frame(cx);
        assert!(w.find("quick-pair").visible());
        w.click("quick-pair", cx);
        let code = cx.read_from_clipboard().and_then(|c| c.text()).unwrap();
        let s = app.read(cx);
        assert!(s.host.server.as_ref().unwrap().pairing_key() == code);
        assert!(s.notice.starts_with("配对码已复制"));
        assert_eq!(s.connection_action_label(), "重新复制配对码");
        assert!(s.host.extension.is_empty());
        assert!(!s.host.tools && !s.host.resume && !s.host_remote());
        assert!(!dir.path().join("extension-pairing-v1").exists());
        app.update(cx, |s, _| {
            assert!(s.set_host_resume(true).is_err());
            s.close_host(false).unwrap();
            assert!(s.notice.is_empty());
        });
    })
    .unwrap();
}

#[gpui_kit::test]
fn failed_rotation_cancels_restart_and_stops_every_connection(cx: &mut TestAppContext) {
    let (win, app) = crate::tests::fixture(cx, false);
    let dir = crate::store::private_test_dir();
    cx.update_window(win, |_, _, cx| {
        app.update(cx, |s, cx| {
            s.local = Some(Store::open(dir.path()).unwrap());
            let service = super::wire::Server::start(
                dir.path(),
                0,
                "abcdefghijklmnopabcdefghijklmnop",
                s.tx.clone(),
            )
            .unwrap();
            s.start_host(service, cx).unwrap();
            s.local
                .as_ref()
                .unwrap()
                .set(
                    "restore_paired_extension",
                    "abcdefghijklmnopabcdefghijklmnop:23401",
                )
                .unwrap();
            s.host.resume = true;
            s.host.tools = true;
            s.host.peers.insert(777);
            std::fs::write(dir.path().join("extension-pairing-v1"), b"broken").unwrap();
            assert!(s.close_host(true).is_err());
            assert!(
                !s.host.resume
                    && !s.host.tools
                    && s.host.peers.is_empty()
                    && s.host.server.is_none()
            );
            assert_eq!(
                s.local
                    .as_ref()
                    .unwrap()
                    .get("restore_paired_extension")
                    .unwrap()
                    .as_deref(),
                Some("")
            );
            assert_eq!(
                std::fs::read(dir.path().join("extension-pairing-v1")).unwrap(),
                b"broken"
            );
        })
    })
    .unwrap();
}

#[gpui_kit::test]
fn enrollment_receipt_repairs_id_without_rpc_and_rejects_a_stale_receipt(cx: &mut TestAppContext) {
    let (win, app) = crate::tests::fixture(cx, false);
    let dir = crate::store::private_test_dir();
    let id = "abcdefghijklmnopabcdefghijklmnop";
    cx.update_window(win, |_, w, cx| {
        app.update(cx, |s, cx| {
            s.local = Some(Store::open(dir.path()).unwrap());
            let (server, _socket, peer, _rx) = super::wire::fixture::paired(dir.path(), false);
            s.host.server = Some(server);
            s.announce_pairing("配对码已复制。".into());
            s.host_event(super::wire::Update::Enrolled("a".repeat(32)), w, cx);
            assert!(
                s.local
                    .as_ref()
                    .unwrap()
                    .get("paired_extension")
                    .unwrap()
                    .is_none()
            );
            s.host_event(super::wire::Update::Enrolled(id.into()), w, cx);
            assert_eq!(
                s.local
                    .as_ref()
                    .unwrap()
                    .get("paired_extension")
                    .unwrap()
                    .as_deref(),
                Some(id)
            );
            assert_eq!(s.host.extension, id);
            assert!(s.host.peers.is_empty() && !s.host.resume && !s.host.tools);
            assert!(s.host.status.contains("再次粘贴"));
            assert_eq!(s.notice, s.host.status);
            let connect = || super::wire::Update::Connect {
                peer,
                surface: "panel",
                client_instance_id: "panel".into(),
            };
            s.host_event(connect(), w, cx);
            assert_eq!(s.notice, "Chrome 扩展已连接。");
            s.host_event(super::wire::Update::Enrolled(id.into()), w, cx);
            assert_eq!(s.notice, "Chrome 扩展已连接。");
            s.notice = "保留其他操作的提示".into();
            s.host_event(connect(), w, cx);
            s.host_event(super::wire::Update::Disconnect(peer), w, cx);
            assert_eq!(s.notice, "保留其他操作的提示");
            s.close_host(false).unwrap();
            assert_eq!(s.notice, "保留其他操作的提示");
        });
    })
    .unwrap();
}

#[gpui_kit::test]
fn idle_extension_pairing_from_chat_keeps_the_old_binding_until_verified(cx: &mut TestAppContext) {
    let (win, app) = crate::tests::fixture(cx, false);
    let dir = crate::store::private_test_dir();
    let id = "abcdefghijklmnopabcdefghijklmnop";
    cx.update_window(win, |_, w, cx| {
        app.update(cx, |s, cx| {
            s.local = Some(Store::open(dir.path()).unwrap());
            s.host.extension = id.into();
            s.enable_host(0, cx).unwrap();
            s.page(Page::Chat, w, cx);
        });
        w.render_frame(cx);
        assert!(w.find("quick-pair").visible());
        assert!(w.find("quick-change-extension").visible());
        w.click("quick-change-extension", cx);
        let saved = super::wire::key::remembered(dir.path()).unwrap().unwrap();
        assert_eq!(saved.0, id);
        let clipboard = cx.read_from_clipboard().and_then(|c| c.text()).unwrap();
        let server = app.read(cx).host.server.as_ref().unwrap();
        assert!(server.extension_id().is_none());
        assert!(clipboard == server.pairing_key() && clipboard != saved.2.as_str());
        app.update(cx, |s, cx| s.page(Page::Settings, w, cx));
        w.render_frame(cx);
        w.click("pair-settings", cx);
        w.render_frame(cx);
        assert!(w.find("host-advanced").visible());
        assert!(w.find("host-copy").visible());
        w.click("host-stop", cx);
        w.render_frame(cx);
        assert!(w.find("host-advanced").visible());
        assert!(w.find("host-reopen").visible());
        assert!(w.find("host-change-extension").visible());
        assert!(super::wire::key::remembered(dir.path()).unwrap().unwrap() == saved);
    })
    .unwrap();
}

#[gpui_kit::test]
fn settings_change_extension_with_startup_preference_requires_confirmation(
    cx: &mut TestAppContext,
) {
    let (win, app) = crate::tests::fixture(cx, false);
    let dir = crate::store::private_test_dir();
    let id = "abcdefghijklmnopabcdefghijklmnop";
    cx.update_window(win, |_, w, cx| {
        app.update(cx, |s, cx| {
            s.local = Some(Store::open(dir.path()).unwrap());
            s.host.extension = id.into();
            s.enable_host(0, cx).unwrap();
            s.host.resume = true;
            s.page(Page::Settings, w, cx);
        });
        w.render_frame(cx);
        w.click("pair-settings", cx);
        cx.write_to_clipboard(gpui_kit::ClipboardItem::new_string("保留".into()));
    })
    .unwrap();
    for answer in ["取消", "更换并复制配对码"] {
        cx.update_window(win, |_, w, cx| {
            w.render_frame(cx);
            assert!(w.find("host-change-extension").visible());
            w.click("host-change-extension", cx);
        })
        .unwrap();
        cx.run_until_parked();
        cx.simulate_prompt_answer(answer);
        cx.run_until_parked();
        cx.update_window(win, |_, w, cx| {
            let state = app.read(cx);
            let server = state.host.server.as_ref().unwrap();
            let clipboard = cx.read_from_clipboard().and_then(|c| c.text()).unwrap();
            if answer == "取消" {
                assert_eq!(server.extension_id(), Some(id));
                assert!(clipboard == "保留");
            } else {
                assert!(clipboard == server.pairing_key());
                assert!(server.extension_id().is_none());
                assert!(!state.host.tools && !state.host_remote());
                w.render_frame(cx);
                w.click("host-stop", cx);
                w.render_frame(cx);
                assert!(w.find("host-reopen").visible());
                assert!(app.read(cx).host.server.is_none());
            }
            let saved = super::wire::key::remembered(dir.path()).unwrap().unwrap();
            assert_eq!(saved.0, id);
            assert!(clipboard != saved.2.as_str());
        })
        .unwrap();
    }
}

#[gpui_kit::test]
fn close_and_rotate_clear_enrollment_before_panel_connects(cx: &mut TestAppContext) {
    let (win, app) = crate::tests::fixture(cx, true);
    let dir = crate::store::private_test_dir();
    let id = "abcdefghijklmnopabcdefghijklmnop";
    cx.update_window(win, |_, w, cx| {
        app.update(cx, |s, _| {
            s.local = Some(Store::open(dir.path()).unwrap());
            s.host.server =
                Some(super::wire::Server::start(dir.path(), 0, id, s.tx.clone()).unwrap());
        });
        for rotate in [true, false] {
            cx.write_to_clipboard(gpui_kit::ClipboardItem::new_string("用户的剪贴板".into()));
            w.render_frame(cx);
            w.click("quick-pair", cx);
            assert!(
                cx.read_from_clipboard().and_then(|c| c.text()).as_deref() == Some("用户的剪贴板"),
                "已绑定但侧栏离线时不得重新复制配对码"
            );
            app.update(cx, |s, cx| {
                s.host_event(super::wire::Update::Enrolled(id.into()), w, cx);
                assert!(s.notice.contains("再次粘贴"));
                assert!(s.host.peers.is_empty());
                s.close_host(rotate).unwrap();
                assert!(s.notice.is_empty());
                assert_eq!(s.host.server.is_some(), rotate);
            });
        }
    })
    .unwrap();
}
