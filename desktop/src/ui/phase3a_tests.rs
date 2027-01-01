//! Phase 3A GPUI UI/UX verification suite (`docs/ROADMAP.md` §4 Phase 3A, `DESIGN.md`):
//! - WCAG 2.2 AA Light & Dark token parity
//! - 3-destination visible sidebar + hideable `会议` Settings toggle + clean history rows
//! - Responsive Wide (`1280x800`), Medium (`960x700` auto-collapse >= 460px), Narrow (`440x460`)
//! - Inline tool step timeline + amber `OutcomeUnknown` notice + `320px` right Evidence Drawer
//! - Draft preservation across navigation & approval cards + focus return on Escape/close
//! - Mini Quick Chat 4-mode sync & mirrored unified inline approval card (single-winner)

use crate::{
    Page,
    host::{
        coordinator::{TaskMode, TrustDomain, VerificationState},
        research::ResearchSurface,
        wire::fixture::{paired, read},
    },
    store::taints::TaintSet,
    tests::fixture,
    ui::{
        border_control, semantic_danger, semantic_success, semantic_warning, surface_elevated,
        theme,
    },
};
use gpui_kit::{
    AppContext, Focusable, Hsla, Pixels, TestAppContext, component::ActiveTheme, px, rgb, size,
    test::TestWindowExt,
};

fn hsla_to_srgb(c: Hsla) -> (f64, f64, f64) {
    let h = ((c.h as f64) % 1.0 + 1.0) % 1.0;
    let s = (c.s as f64).clamp(0.0, 1.0);
    let l = (c.l as f64).clamp(0.0, 1.0);
    if s == 0.0 {
        return (l, l, l);
    }
    let q = if l < 0.5 {
        l * (1.0 + s)
    } else {
        l + s - l * s
    };
    let p = 2.0 * l - q;
    let hue_to_rgb = |mut t: f64| -> f64 {
        if t < 0.0 {
            t += 1.0;
        }
        if t > 1.0 {
            t -= 1.0;
        }
        if t < 1.0 / 6.0 {
            p + (q - p) * 6.0 * t
        } else if t < 0.5 {
            q
        } else if t < 2.0 / 3.0 {
            p + (q - p) * (2.0 / 3.0 - t) * 6.0
        } else {
            p
        }
    };
    (
        hue_to_rgb(h + 1.0 / 3.0),
        hue_to_rgb(h),
        hue_to_rgb(h - 1.0 / 3.0),
    )
}

fn srgb_luminance((r, g, b): (f64, f64, f64)) -> f64 {
    let lin = |ch: f64| {
        if ch <= 0.03928 {
            ch / 12.92
        } else {
            ((ch + 0.055) / 1.055).powf(2.4)
        }
    };
    0.2126 * lin(r) + 0.7152 * lin(g) + 0.0722 * lin(b)
}

/// Computes exact WCAG 2.2 contrast ratio with sRGB alpha compositing of `fg` over `bg` (`P1-06`).
fn contrast_ratio(fg: Hsla, bg: Hsla) -> f64 {
    let (fr, fg_c, fb) = hsla_to_srgb(fg);
    let (br, bg_c, bb) = hsla_to_srgb(bg);
    let a = (fg.a as f64).clamp(0.0, 1.0);
    let comp = (
        fr * a + br * (1.0 - a),
        fg_c * a + bg_c * (1.0 - a),
        fb * a + bb * (1.0 - a),
    );
    let l1 = srgb_luminance(comp);
    let l2 = srgb_luminance((br, bg_c, bb));
    let (hi, lo) = if l1 >= l2 { (l1, l2) } else { (l2, l1) };
    (hi + 0.05) / (lo + 0.05)
}

fn assert_contrast_at_least(fg: Hsla, bg: Hsla, min_ratio: f64, label: &str) {
    let ratio = contrast_ratio(fg, bg);
    assert!(
        ratio >= min_ratio,
        "WCAG contrast failure for {label}: got {ratio:.2}:1, required >= {min_ratio:.2}:1"
    );
}

fn minimal_valid_png_bytes() -> Vec<u8> {
    let mut out = Vec::new();
    {
        let mut encoder = png::Encoder::new(&mut out, 2, 2);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        let mut writer = encoder.write_header().unwrap();
        let pixels = [255u8; 2 * 2 * 4];
        writer.write_image_data(&pixels).unwrap();
    }
    out
}

fn assert_hsla_matches_hex(actual: Hsla, hex: u32, label: &str) {
    let expected = Hsla::from(rgb(hex));
    assert!(
        (actual.h - expected.h).abs() < 0.01
            && (actual.s - expected.s).abs() < 0.01
            && (actual.l - expected.l).abs() < 0.01
            && (actual.a - expected.a).abs() < 0.01,
        "{label}: actual={actual:?} expected={expected:?} (0x{hex:06x})"
    );
}

#[gpui_kit::test]
fn phase3a_wcag_dual_theme_tokens_match_design_md(cx: &mut TestAppContext) {
    cx.update(|cx| {
        gpui_kit::init(cx);
        theme(false, cx);
        let light = cx.theme();
        assert_hsla_matches_hex(light.background, 0xffffff, "light.canvas");
        assert_hsla_matches_hex(light.muted, 0xf4f3ee, "light.surface_muted");
        assert_hsla_matches_hex(light.secondary, 0xffffff, "light.surface_elevated");
        assert_hsla_matches_hex(light.foreground, 0x181920, "light.ink_primary");
        assert_hsla_matches_hex(light.secondary_foreground, 0x4e5160, "light.ink_secondary");
        assert_hsla_matches_hex(light.muted_foreground, 0x565968, "light.ink_muted");
        assert_hsla_matches_hex(light.primary, 0x4338ca, "light.accent_text");
        assert_hsla_matches_hex(light.accent, 0xeef0ff, "light.accent_soft");
        assert_hsla_matches_hex(light.button_primary, 0x4f46e5, "light.button_primary_bg");
        assert_hsla_matches_hex(
            light.button_primary_foreground,
            0xffffff,
            "light.button_primary_fg",
        );
        assert_hsla_matches_hex(light.border, 0xe6e4dd, "light.border_hairline");
        assert_hsla_matches_hex(light.ring, 0x4f46e5, "light.focus_ring");
        assert_hsla_matches_hex(light.danger, 0xc81e3a, "light.semantic_danger");
        assert_hsla_matches_hex(border_control(false), 0x8b8980, "light.border_control");
        assert_hsla_matches_hex(surface_elevated(false), 0xffffff, "light.elevated_helper");
        assert_hsla_matches_hex(semantic_success(false), 0x157347, "light.semantic_success");
        assert_hsla_matches_hex(semantic_warning(false), 0x9a5b00, "light.semantic_warning");
        assert_hsla_matches_hex(
            semantic_danger(false),
            0xc81e3a,
            "light.semantic_danger_helper",
        );
        // WCAG 2.2 effective contrast checks for Light palette & approval risk badges (`P1-06`).
        assert_contrast_at_least(light.foreground, light.background, 4.5, "light.fg/canvas");
        assert_contrast_at_least(
            light.secondary_foreground,
            light.background,
            4.5,
            "light.secondary/canvas",
        );
        assert_contrast_at_least(
            light.muted_foreground,
            light.background,
            4.5,
            "light.muted/canvas",
        );
        assert_contrast_at_least(
            light.muted_foreground,
            light.muted,
            4.5,
            "light.muted/surface_muted",
        );
        assert_contrast_at_least(light.primary, light.background, 4.5, "light.accent/canvas");
        assert_contrast_at_least(
            light.button_primary_foreground,
            light.button_primary,
            4.5,
            "light.btn_primary",
        );
        assert_contrast_at_least(
            semantic_success(false),
            light.background,
            4.5,
            "light.success/canvas",
        );
        assert_contrast_at_least(
            semantic_warning(false),
            light.background,
            4.5,
            "light.approval_badge_warning",
        );
        assert_contrast_at_least(
            semantic_danger(false),
            light.background,
            4.5,
            "light.approval_badge_danger",
        );
        assert_contrast_at_least(
            border_control(false),
            light.background,
            3.0,
            "light.border_control/canvas",
        );
        assert_contrast_at_least(light.ring, light.background, 3.0, "light.focus_ring/canvas");

        theme(true, cx);
        let dark = cx.theme();
        assert_hsla_matches_hex(dark.background, 0x131418, "dark.canvas");
        assert_hsla_matches_hex(dark.muted, 0x1a1c23, "dark.surface_muted");
        assert_hsla_matches_hex(dark.secondary, 0x222530, "dark.surface_elevated");
        assert_hsla_matches_hex(dark.foreground, 0xf2f3f7, "dark.ink_primary");
        assert_hsla_matches_hex(dark.secondary_foreground, 0xa8acbd, "dark.ink_secondary");
        assert_hsla_matches_hex(dark.muted_foreground, 0x9fa4b6, "dark.ink_muted");
        assert_hsla_matches_hex(dark.primary, 0x8c95ff, "dark.accent_text");
        assert_hsla_matches_hex(dark.accent, 0x282a45, "dark.accent_soft");
        assert_hsla_matches_hex(dark.button_primary, 0x98a0ff, "dark.button_primary_bg");
        assert_hsla_matches_hex(
            dark.button_primary_foreground,
            0x111226,
            "dark.button_primary_fg",
        );
        assert_hsla_matches_hex(dark.border, 0x2b2e3a, "dark.border_hairline");
        assert_hsla_matches_hex(dark.ring, 0x8c95ff, "dark.focus_ring");
        assert_hsla_matches_hex(dark.danger, 0xfb7185, "dark.semantic_danger");
        assert_hsla_matches_hex(border_control(true), 0x6b7085, "dark.border_control");
        assert_hsla_matches_hex(surface_elevated(true), 0x222530, "dark.elevated_helper");
        assert_hsla_matches_hex(semantic_success(true), 0x4ade80, "dark.semantic_success");
        assert_hsla_matches_hex(semantic_warning(true), 0xfbbf24, "dark.semantic_warning");
        assert_hsla_matches_hex(
            semantic_danger(true),
            0xfb7185,
            "dark.semantic_danger_helper",
        );
        // WCAG 2.2 effective contrast checks for Dark palette & approval risk badges (`P1-06`).
        assert_contrast_at_least(dark.foreground, dark.background, 4.5, "dark.fg/canvas");
        assert_contrast_at_least(
            dark.secondary_foreground,
            dark.background,
            4.5,
            "dark.secondary/canvas",
        );
        assert_contrast_at_least(
            dark.muted_foreground,
            dark.background,
            4.5,
            "dark.muted/canvas",
        );
        assert_contrast_at_least(
            dark.muted_foreground,
            dark.muted,
            4.5,
            "dark.muted/surface_muted",
        );
        assert_contrast_at_least(dark.primary, dark.background, 4.5, "dark.accent/canvas");
        assert_contrast_at_least(
            dark.button_primary_foreground,
            dark.button_primary,
            4.5,
            "dark.btn_primary",
        );
        assert_contrast_at_least(
            semantic_success(true),
            dark.background,
            4.5,
            "dark.success/canvas",
        );
        assert_contrast_at_least(
            semantic_warning(true),
            dark.background,
            4.5,
            "dark.approval_badge_warning",
        );
        assert_contrast_at_least(
            semantic_danger(true),
            dark.background,
            4.5,
            "dark.approval_badge_danger",
        );
        assert_contrast_at_least(
            border_control(true),
            dark.background,
            3.0,
            "dark.border_control/canvas",
        );
        assert_contrast_at_least(dark.ring, dark.background, 3.0, "dark.focus_ring/canvas");
    });
}

#[gpui_kit::test]
fn phase3a_sidebar_reorg_hideable_meetings_clean_history_and_draft_preservation(
    cx: &mut TestAppContext,
) {
    let (win, app) = fixture(cx, false);
    cx.update_window(win, |_, w, cx| {
        app.update(cx, |s, cx| {
            let db = s.local.as_mut().unwrap();
            let req = db.begin("今日股市公开检索", false).unwrap();
            db.delta(req.ticket, "已查证公开行情。");
            db.finish(req.ticket, Ok(())).unwrap();
            db.select(0).unwrap();
            s.refresh(cx);
            s.set_input("跨页面保留草稿".into(), w, cx);
        });
        w.render_frame(cx);

        // Welcome promise + 3 visible destinations ONLY + always-visible footer anchors.
        assert!(w.find("welcome-promise").visible());
        assert!(w.find("nav-chat").visible());
        assert!(w.find("meetings").visible());
        assert!(w.find("resources").visible());
        assert!(w.find("sidebar-live-status").visible());
        assert!(w.find("sidebar-connection-pill").visible());
        assert!(w.find("preferences").visible());
        // Legacy sidebar clutter removed from primary nav.
        assert!(w.try_find("web").is_none());
        assert!(w.try_find("tasks").is_none());
        assert!(w.try_find("prompts").is_none());
        // Clean history row without noisy inline `#id` badge.
        assert!(w.find("thread-1").visible());
        let public_id = app
            .read(cx)
            .rows
            .first()
            .map(|r| r.public_id.clone())
            .unwrap();
        assert!(
            w.try_find(gpui_kit::SharedString::from(format!(
                "thread-id-{public_id}"
            )))
            .is_none()
        );

        // Navigate across unified Capabilities Hub & Settings while preserving draft.
        w.click("resources", cx);
        w.render_frame(cx);
        assert!(app.read(cx).page == Page::Resources);
        assert!(w.find("capability-hub-bar").visible());
        // Legacy manual Web form is no longer exposed in visible nav (`P2-09`).
        assert!(w.try_find("hub-tab-web").is_none());
        w.click("hub-tab-library", cx);
        w.render_frame(cx);
        assert!(app.read(cx).page == Page::Library);
        w.click("hub-tab-tasks", cx);
        w.render_frame(cx);
        assert!(app.read(cx).page == Page::Tasks);
        w.click("preferences", cx);
        w.render_frame(cx);
        w.click("settings-general", cx);
        w.render_frame(cx);

        // Toggle "隐藏会议" in Settings -> General and verify persistence + immediate hide/show.
        assert!(w.find("toggle-hide-meetings").visible());
        w.click("toggle-hide-meetings", cx);
        w.render_frame(cx);
        assert!(app.read(cx).hide_meetings_sidebar);
        assert_eq!(
            app.read(cx)
                .local
                .as_ref()
                .unwrap()
                .get("hide_meetings_sidebar")
                .unwrap()
                .as_deref(),
            Some("on")
        );
        assert!(w.try_find("meetings").is_none());

        // Restore "会议" visibility.
        w.click("toggle-hide-meetings", cx);
        w.render_frame(cx);
        assert!(!app.read(cx).hide_meetings_sidebar);
        assert!(w.find("meetings").visible());

        // Return to chat -> unsent draft strictly preserved.
        w.click("nav-chat", cx);
        w.render_frame(cx);
        assert!(app.read(cx).page == Page::Chat);
        assert_eq!(
            app.read(cx).input.read(cx).value().as_ref(),
            "跨页面保留草稿"
        );
    })
    .unwrap();
}

fn open_sized_workspace(
    cx: &mut TestAppContext,
    width: Pixels,
    height: Pixels,
) -> (
    gpui_kit::AnyWindowHandle,
    gpui_kit::Entity<crate::Workspace>,
) {
    cx.update(gpui_kit::init);
    let mut view = None;
    let win = cx.open_window(size(width, height), |w, cx| {
        let app = cx.new(|cx| {
            crate::Workspace::new(crate::Mode::Local(Box::new(crate::Store::memory())), w, cx)
        });
        view = Some(app.clone());
        gpui_kit::component::Root::new(app, w, cx)
    });
    cx.run_until_parked();
    (win.into(), view.unwrap())
}

#[gpui_kit::test]
fn collaboration_steps_and_receipts_use_the_actual_actions_in_both_views(cx: &mut TestAppContext) {
    let (win, app) = open_sized_workspace(cx, px(1120.), px(780.));
    cx.update_window(win, |_, w, cx| {
        // A side panel may offer Chrome tools even when no page was touched.
        let (task_id, steps, receipts) = app.update(cx, |s, cx| {
            let db = s.local.as_mut().unwrap();
            let req = db.begin("核对协作材料", false).unwrap();
            db.delta(req.ticket, "本轮已核对指定资料。");
            db.finish(req.ticket, Ok(())).unwrap();
            let thread = db.selected_public_id_cached().unwrap().to_owned();
            let message = db.lines.last().unwrap().id;
            let task = s.host.coordinator.start_task(
                &thread,
                ResearchSurface::Main,
                TaskMode::Auto,
                TrustDomain::LoggedInChrome,
                &TaintSet::public(),
                None,
            );
            s.host.bind_coordinator_task_for_message(
                req.ticket,
                &thread,
                Some(message),
                task.task_id.clone(),
            );
            let mut steps = vec![];
            let mut receipts = vec![];
            for tool in [
                "fleet_suggest_propose",
                "cooperation_plan",
                "board_claim_intent",
            ] {
                let step = s
                    .host
                    .coordinator
                    .begin_step(&task.task_id, tool, tool, None)
                    .unwrap();
                s.host.coordinator.complete_step(
                    &task.task_id,
                    step,
                    VerificationState::Verified,
                    330,
                    None,
                );
                let receipt = s
                    .host
                    .coordinator
                    .record_evidence(
                        &task.task_id,
                        TrustDomain::LocalTools,
                        tool,
                        &format!("local-tool/{tool}"),
                        tool,
                        &format!("工具 {tool} 执行已核验"),
                        VerificationState::Verified,
                        None,
                        TaintSet::public(),
                    )
                    .unwrap();
                steps.push(step);
                receipts.push(receipt.id);
            }
            s.refresh(cx);
            s.sync_list(true, cx);
            cx.notify();
            (task.task_id, steps, receipts)
        });
        w.render_frame(cx);
        assert_eq!(
            w.find("inline-timeline-open-drawer").label(),
            Some("协作记录")
        );
        assert_eq!(w.find("evidence-drawer-heading").label(), Some("协作记录"));
        for (idx, caption) in ["建议任务分工", "核对协作计划", "领取并启动子任务"]
            .into_iter()
            .enumerate()
        {
            for place in ["inline", "drawer"] {
                assert_eq!(
                    w.find(gpui_kit::SharedString::from(format!(
                        "{place}-step-{}",
                        steps[idx]
                    )))
                    .label(),
                    Some(caption)
                );
            }
            assert_eq!(
                w.find(gpui_kit::SharedString::from(format!(
                    "receipt-title-{}",
                    receipts[idx]
                )))
                .label(),
                Some(caption)
            );
        }
        w.click("evidence-drawer-close", cx);
        w.render_frame(cx);
        w.click("inline-timeline-open-drawer", cx);
        w.render_frame(cx);
        assert_eq!(w.find("evidence-drawer-heading").label(), Some("协作记录"));
        // The same turn can later acquire a real browser source.
        app.update(cx, |s, cx| {
            s.host
                .coordinator
                .begin_step(&task_id, "get_page_text", "get_page_text", None);
            s.host.coordinator.record_evidence(
                &task_id,
                TrustDomain::LoggedInChrome,
                "get_page_text",
                "https://example.org/reference",
                "公告",
                "已读取的摘录",
                VerificationState::Verified,
                None,
                TaintSet::public(),
            );
            cx.notify();
        });
        w.render_frame(cx);
        assert_eq!(w.find("evidence-drawer-heading").label(), Some("任务记录"));
    })
    .unwrap();
}

#[gpui_kit::test]
fn public_query_status_matches_the_read_receipt_and_links(cx: &mut TestAppContext) {
    use crate::host::coordinator::TaskStatus;

    for (prompt, read, receipt, expected) in [
        ("你好", false, None, None),
        (
            "请联网查公开资料",
            false,
            Some("本轮没有已核实的网页正文"),
            Some("未核实网页正文"),
        ),
        (
            "请联网查公开资料",
            true,
            Some("本轮已读 2 个公开来源"),
            Some("已完成"),
        ),
    ] {
        let (win, app) = open_sized_workspace(cx, px(1120.), px(780.));
        cx.update_window(win, |_, w, cx| {
            let ids = app.update(cx, |s, cx| {
                let db = s.local.as_mut().unwrap();
                s.host.task_mode = TaskMode::Auto;
                let req = db.begin_public_research(prompt).unwrap();
                s.host
                    .remember_public_route(db, req.ticket, ResearchSurface::Main, None);
                db.delta(req.ticket, "同一条模型回复");
                db.finish(req.ticket, Ok(())).unwrap();
                let thread = db.selected_public_id_cached().unwrap().to_owned();
                let message = db.lines.last().unwrap().id;
                let task = s.host.coordinator.start_task(
                    &thread,
                    ResearchSurface::Main,
                    TaskMode::Auto,
                    TrustDomain::PublicResearch,
                    &TaintSet::public(),
                    None,
                );
                s.host.bind_coordinator_task_for_message(
                    req.ticket,
                    &thread,
                    Some(message),
                    task.task_id.clone(),
                );
                let coord = &s.host.coordinator;
                if expected.is_some() {
                    let step = coord
                        .begin_step(&task.task_id, "web_search", "搜索公开资料", None)
                        .unwrap();
                    coord.complete_step(&task.task_id, step, VerificationState::Observed, 5, None);
                }
                let mut ids = vec![];
                if read {
                    for url in [
                        "https://example.org/news",
                        "https://example.org/[redacted]/index",
                    ] {
                        let entry = coord
                            .record_evidence(
                                &task.task_id,
                                TrustDomain::PublicResearch,
                                "web_read",
                                url,
                                "来源",
                                "合成正文",
                                VerificationState::Verified,
                                None,
                                TaintSet::public(),
                            )
                            .unwrap();
                        ids.push(entry.id as usize);
                    }
                }
                coord.finish_task(&task.task_id, TaskStatus::Completed, "同一条模型回复");
                assert_eq!(
                    s.host
                        .public_receipt(&thread, Some(message), None)
                        .as_deref(),
                    receipt
                );
                s.refresh(cx);
                s.sync_list(true, cx);
                cx.notify();
                ids
            });
            w.render_frame(cx);
            let Some(label) = expected else {
                assert!(w.try_find("inline-tool-timeline").is_none());
                return;
            };
            assert!(
                w.find("inline-tool-timeline")
                    .label()
                    .unwrap()
                    .contains(label)
            );
            if w.try_find("evidence-drawer-status").is_none() {
                w.click("inline-timeline-open-drawer", cx);
                w.render_frame(cx);
            }
            assert_eq!(w.find("evidence-drawer-status").label(), Some(label));
            if read {
                assert!(w.try_find(("open-evidence-url", ids[0])).is_some());
                assert!(w.try_find(("open-evidence-url", ids[1])).is_none());
            }
        })
        .unwrap();
    }
}

#[gpui_kit::test]
fn phase3a_responsive_evidence_drawer_inline_timeline_and_focus_return(cx: &mut TestAppContext) {
    // 1. Medium viewport (960x700): opening 320px Evidence Drawer auto-collapses left sidebar
    // so reading width stays >= 460px (`DESIGN.md:128`).
    let (med_win, med_app) = open_sized_workspace(cx, px(960.), px(700.));
    cx.update_window(med_win, |_, w, cx| {
        let task_id = med_app.update(cx, |s, cx| {
            let db = s.local.as_mut().unwrap();
            let req = db.begin("查询公开公告", false).unwrap();
            db.delta(req.ticket, "已检索并核验两条来源。");
            db.finish(req.ticket, Ok(())).unwrap();
            let thread_public_id = db.selected_public_id_cached().unwrap().to_owned();
            let assistant_line_id = db.lines.last().unwrap().id;
            let task = s.host.coordinator.start_task(
                &thread_public_id,
                ResearchSurface::Main,
                TaskMode::PublicBrowse,
                TrustDomain::IsolatedCdp,
                &TaintSet::public(),
                None,
            );
            s.host.bind_coordinator_task_for_message(
                req.ticket,
                &thread_public_id,
                Some(assistant_line_id),
                task.task_id.clone(),
            );
            let step1 = s
                .host
                .coordinator
                .begin_step(
                    &task.task_id,
                    "browser_navigate",
                    "打开公开页面",
                    Some("https://example.org/news?secret=redact_me".to_owned()),
                )
                .unwrap();
            s.host.coordinator.complete_step(
                &task.task_id,
                step1,
                VerificationState::Verified,
                840,
                None,
            );
            s.host.coordinator.record_evidence(
                &task.task_id,
                TrustDomain::IsolatedCdp,
                "browser_read",
                "https://example.org/news?secret=redact_me",
                "官方公开公告",
                "核心数据摘要",
                VerificationState::Verified,
                Some("2026-12-25".into()),
                TaintSet::public(),
            );
            s.host.coordinator.latch_outcome_unknown(
                &task.task_id,
                task.task_generation,
                "提交后连接中断，结果未确认",
            );
            s.refresh(cx);
            s.sync_list(true, cx);
            cx.notify();
            task.task_id
        });
        w.render_frame(cx);

        // Inline tool timeline + amber OutcomeUnknown notice rendered inside chat stream!
        assert!(w.find("inline-tool-timeline").visible());
        assert!(w.find("inline-outcome-unknown-notice").visible());
        // Right Evidence Drawer auto-opened + displays OutcomeUnknown warning!
        let drawer_bounds = w.find("browser-evidence-drawer").bounds();
        assert_eq!(
            w.find("evidence-drawer-heading").label(),
            Some("网页任务证据")
        );
        assert!(drawer_bounds.size.width >= px(318.) && drawer_bounds.size.width <= px(322.));
        assert!(w.find("drawer-outcome-unknown-banner").visible());
        // Medium breakpoint auto-collapsed left sidebar so reading width >= 460px!
        assert!(w.try_find("workspace-sidebar").is_none());
        let reading_bounds = w.find("chat-reading-surface").bounds();
        assert!(
            reading_bounds.size.width >= px(460.),
            "medium inner reading width at 960px must be >= 460px, got {:?}",
            reading_bounds.size.width
        );

        // Clicking expand while auto-collapsed opens the overlay sidebar (`P1-04`)!
        w.click("expand", cx);
        w.render_frame(cx);
        assert!(med_app.read(cx).drawer);
        assert!(w.find("workspace-sidebar").visible());
        w.press("escape", cx);
        w.render_frame(cx);
        assert!(!med_app.read(cx).drawer);
        assert!(w.try_find("workspace-sidebar").is_none());
        assert!(med_app.read(cx).input.focus_handle(cx).is_focused(w));

        // Close Evidence Drawer -> left sidebar returns AND focus returns to composer input!
        w.click("evidence-drawer-close", cx);
        w.render_frame(cx);
        assert!(w.try_find("browser-evidence-drawer").is_none());
        assert!(w.find("workspace-sidebar").visible());
        assert!(med_app.read(cx).input.focus_handle(cx).is_focused(w));

        // Clicking inline timeline "证据抽屉" reopens it cleanly.
        w.click("inline-timeline-open-drawer", cx);
        w.render_frame(cx);
        assert!(w.find("browser-evidence-drawer").visible());

        // Verify sanitized evidence never leaked query secret.
        let view = med_app
            .read(cx)
            .host
            .coordinator
            .task_view(&task_id)
            .unwrap();
        assert!(
            view.evidence
                .iter()
                .all(|e| !e.display_url.contains("redact_me"))
        );
    })
    .unwrap();

    // 2. Wide viewport (1280x800): persistent 248px sidebar + center column + 320px right drawer
    // coexist side-by-side without overlapping!
    let (wide_win, wide_app) = open_sized_workspace(cx, px(1280.), px(800.));
    cx.update_window(wide_win, |_, w, cx| {
        wide_app.update(cx, |s, cx| {
            let db = s.local.as_mut().unwrap();
            let req = db.begin("宽屏调研", false).unwrap();
            db.finish(req.ticket, Ok(())).unwrap();
            let thread_id = db.selected_public_id_cached().unwrap().to_owned();
            let task = s.host.coordinator.start_task(
                &thread_id,
                ResearchSurface::Main,
                TaskMode::Auto,
                TrustDomain::IsolatedCdp,
                &TaintSet::public(),
                None,
            );
            s.host
                .coordinator
                .begin_step(&task.task_id, "web_search", "搜索公开资料", None);
            s.refresh(cx);
            s.sync_list(true, cx);
            cx.notify();
        });
        w.render_frame(cx);
        let side = w.find("workspace-sidebar").bounds();
        let main = w.find("workspace-main").bounds();
        let drawer = w.find("browser-evidence-drawer").bounds();
        assert!(side.size.width >= px(246.) && side.size.width <= px(250.));
        assert!(drawer.size.width >= px(318.) && drawer.size.width <= px(322.));
        assert!(main.size.width >= px(460.));
        assert!(side.right() <= main.left() + px(1.));
        assert!(main.right() <= drawer.left() + px(1.));
    })
    .unwrap();

    // 3. Exact medium boundary viewports (`820x700` & `1119x700`, `P1-04`):
    // actual inner `chat-reading-surface` MUST stay >= 460px with 320px drawer open!
    for width_px in [820.0_f32, 1119.0_f32] {
        let (b_win, b_app) = open_sized_workspace(cx, px(width_px), px(700.));
        cx.update_window(b_win, |_, w, cx| {
            b_app.update(cx, |s, cx| {
                let db = s.local.as_mut().unwrap();
                let req = db.begin("中屏边界测试", false).unwrap();
                db.delta(req.ticket, "正文宽度必须至少 460px。");
                db.finish(req.ticket, Ok(())).unwrap();
                let thread_id = db.selected_public_id_cached().unwrap().to_owned();
                let line_id = db.lines.last().unwrap().id;
                let task = s.host.coordinator.start_task(
                    &thread_id,
                    ResearchSurface::Main,
                    TaskMode::PublicBrowse,
                    TrustDomain::IsolatedCdp,
                    &TaintSet::public(),
                    None,
                );
                s.host.bind_coordinator_task_for_message(
                    req.ticket,
                    &thread_id,
                    Some(line_id),
                    task.task_id.clone(),
                );
                s.host
                    .coordinator
                    .begin_step(&task.task_id, "browser_read", "读取页面", None);
                s.refresh(cx);
                s.sync_list(true, cx);
                cx.notify();
            });
            w.render_frame(cx);
            assert!(w.find("browser-evidence-drawer").visible());
            assert!(
                w.try_find("workspace-sidebar").is_none(),
                "sidebar must auto-collapse at width {width_px}"
            );
            let reading = w.find("chat-reading-surface").bounds();
            assert!(
                reading.size.width >= px(460.),
                "inner chat-reading-surface width at {width_px}px must be >= 460px, got {:?}",
                reading.size.width
            );
            // Ctrl/Cmd+K (`FindChat`) opens overlay sidebar even while auto-collapsed!
            b_app.update(cx, |s, cx| s.find(w, cx));
            w.render_frame(cx);
            assert!(b_app.read(cx).drawer);
            assert!(w.find("workspace-sidebar").visible());
        })
        .unwrap();
    }
}

#[gpui_kit::test]
fn phase3a_mini_quick_chat_independent_mode_and_unified_inline_approval_card(
    cx: &mut TestAppContext,
) {
    let dir = crate::store::private_test_dir();
    let (server, mut socket, peer, _events) = paired(dir.path(), false);
    let (main_win, app) = fixture(cx, false);
    let mut confirmation_id = String::new();
    let mut _pending_rx = None;
    cx.update_window(main_win, |_, w, cx| {
        app.update(cx, |s, cx| {
            s.chosen = "local-model".into();
            s.models = vec!["local-model".into()];
            s.set_input("待发送的草稿不能丢失".into(), w, cx);
            s.host.server = Some(server);
            s.host_event(
                crate::host::wire::Update::Connect {
                    peer,
                    surface: "panel",
                    client_instance_id: "paired".into(),
                },
                w,
                cx,
            );
            s.toggle_host_tools();
            let db = s.local.as_mut().unwrap();
            db.host_create(&serde_json::json!({"id": "t-mini-card"}))
                .unwrap();
            let row = db.host_id("t-mini-card", false).unwrap();
            db.select(row).unwrap();
            s.studio.quick.thread = "t-mini-card".into();
            let req = db.host_begin(row, "列出标签页", None, None).unwrap();
            let _ = db.start_operation(req.ticket, "list_tabs").unwrap();
            s.host.track(db, req.ticket, Some(peer), false);
            let (prompts, rx) = s
                .host
                .browser_dispatch_for_test(peer, "t-mini-card", "list_tabs", serde_json::json!({}))
                .unwrap();
            confirmation_id = prompts[0].1["confirmation_id"].as_str().unwrap().to_owned();
            _pending_rx = Some(rx);
            crate::mini::chat::open(s, cx);
            cx.notify();
        });
        w.render_frame(cx);
        // Main window displays unified inline approval card + footer live badge!
        assert!(w.find("desktop-approval-card").visible());
        assert!(w.find("desktop-confirm-allow").visible());
        assert!(w.find("sidebar-live-status").visible());
        // Unsent draft stays untouched while approval card is active.
        assert_eq!(
            app.read(cx).input.read(cx).value().as_ref(),
            "待发送的草稿不能丢失"
        );
    })
    .unwrap();
    cx.run_until_parked();

    let quick_win = app.read_with(cx, |s, _| s.studio.quick.window.unwrap());
    cx.update_window(quick_win, |_, w, cx| {
        w.render_frame(cx);
        // Approval decisions are shared across both windows, draft intent is local.
        assert!(w.find("mini-approval-card").visible());
        assert!(w.find("mini-confirm-allow").visible());
        assert!(w.find("mini-confirm-deny").visible());
        assert!(w.find("mini-confirm-stop").visible());

        let previous_main = app.read(cx).host.task_mode;
        w.click("quick-mode-public", cx);
        w.render_frame(cx);
        assert_eq!(
            app.read(cx).host.task_mode,
            previous_main,
            "Mini 不应改变主窗口的发送范围"
        );
        assert!(w.try_find("quick-mode-chrome").is_none());
        assert_eq!(app.read(cx).host.quick_task_mode, TaskMode::PublicBrowse);

        // Clicking allow in Mini settles the single-winner confirmation for BOTH Mini and Main!
        w.click("mini-confirm-allow", cx);
        w.render_frame(cx);
        assert!(w.try_find("mini-approval-card").is_none());
        assert!(app.read(cx).host.pending_confirmations(None).is_empty());
    })
    .unwrap();

    // Verify wire protocol actually received `security.confirmation.resolved` + `tool.execute`!
    let mut first = read(&mut socket);
    while first["type"] != "security.confirmation.resolved" {
        first = read(&mut socket);
    }
    let second = read(&mut socket);
    assert_eq!(first["confirmation_id"], confirmation_id);
    assert_eq!(first["approved"], true);
    assert_eq!(second["type"], "tool.execute");
    assert_eq!(second["tool_name"], "list_tabs");

    // Main window immediately reflects settled confirmation and still holds intact draft!
    cx.update_window(main_win, |_, w, cx| {
        w.render_frame(cx);
        assert!(w.try_find("desktop-approval-card").is_none());
        assert_eq!(
            app.read(cx).input.read(cx).value().as_ref(),
            "待发送的草稿不能丢失"
        );
    })
    .unwrap();
}

#[gpui_kit::test]
fn phase3a_approval_inbox_routes_two_requests_and_rejects_stale_or_missing_origins(
    cx: &mut TestAppContext,
) {
    let dir = crate::store::private_test_dir();
    let (server, _socket, peer, _events) = paired(dir.path(), false);
    let (win, app) = fixture(cx, false);
    let mut replies = Vec::new();
    let mut ids = Vec::new();
    let a = "shared-prefix-a";
    let b = "shared-prefix-b";
    cx.update_window(win, |_, w, cx| {
        app.update(cx, |s, cx| {
            s.chosen = "local-model".into();
            s.models = vec![s.chosen.clone()];
            s.host.server = Some(server);
            s.host_event(
                crate::host::wire::Update::Connect {
                    peer,
                    surface: "panel",
                    client_instance_id: "paired".into(),
                },
                w,
                cx,
            );
            s.toggle_host_tools();
            let db = s.local.as_mut().unwrap();
            for (thread, title) in [(a, "核对订单"), (b, "查看日程")] {
                db.host_create(&serde_json::json!({"id":thread,"alias":title}))
                    .unwrap();
                let row = db.host_id(thread, false).unwrap();
                let req = db.host_begin(row, title, None, None).unwrap();
                db.start_operation(req.ticket, "list_tabs").unwrap();
                s.host.track(db, req.ticket, Some(peer), false);
                let (frames, rx) = s
                    .host
                    .browser_dispatch_for_test(peer, thread, "list_tabs", serde_json::json!({}))
                    .unwrap();
                ids.push(frames[0].1["confirmation_id"].as_str().unwrap().to_owned());
                replies.push(rx);
            }
            db.select(db.host_id(a, false).unwrap()).unwrap();
            s.refresh(cx);
            s.set_input("订单草稿保留".into(), w, cx);
            let inbox = s
                .confirmation_inbox(s.desktop_confirmation_thread())
                .unwrap();
            assert_eq!(inbox.current.unwrap().thread, a);
            assert_eq!(inbox.others.len(), 1);
            assert_eq!(inbox.others[0].thread, b);
            assert!(inbox.others[0].effect().contains("标签页标题和网站"));
            assert!(s.confirmation_title(b).contains("查看日程"));
            // The original row can be absent from a filtered sidebar.
            s.rows.retain(|r| r.public_id != b);
            assert!(s.confirmation_title(b).contains("查看日程"));
            crate::mini::chat::open(s, cx);
            cx.notify();
        });
        w.render_frame(cx);
        assert!(w.find("desktop-confirm-allow").visible());
        assert!(w.find("desktop-confirm-open-shared-prefix-b").visible());
        assert!(w.try_find("desktop-confirm-open-shared-prefix-a").is_none());
    })
    .unwrap();
    cx.run_until_parked();
    let quick = app.read_with(cx, |s, _| s.studio.quick.window.unwrap());
    cx.update_window(quick, |_, w, cx| {
        w.render_frame(cx);
        assert!(w.try_find("mini-confirm-allow").is_none());
        assert!(w.try_find("mini-confirm-deny").is_none());
        assert!(w.try_find("mini-confirm-stop").is_none());
        w.click("mini-confirm-open-shared-prefix-b", cx);
    })
    .unwrap();
    cx.update_window(win, |_, w, cx| {
        w.render_frame(cx);
        assert_eq!(app.read(cx).desktop_confirmation_thread(), Some(b));
        assert!(w.find("desktop-confirm-open-shared-prefix-a").visible());
        app.update(cx, |s, cx| {
            // A queued callback from the previous card must not settle either request.
            s.resolve_selected_confirmation(&ids[0], true, false, cx);
            assert_eq!(s.host.pending_confirmations(None).len(), 2);
        });
        w.render_frame(cx);
        w.click("desktop-confirm-deny", cx);
        w.render_frame(cx);
        assert!(app.read(cx).host.pending_confirmations(Some(b)).is_empty());
        assert_eq!(app.read(cx).host.pending_confirmations(Some(a)).len(), 1);
        assert!(w.try_find("desktop-confirm-allow").is_none());
        w.click("desktop-confirm-open-shared-prefix-a", cx);
        w.render_frame(cx);
        assert_eq!(app.read(cx).desktop_confirmation_thread(), Some(a));
        assert_eq!(app.read(cx).input.read(cx).value().as_ref(), "订单草稿保留");
        app.update(cx, |s, cx| {
            s.open_confirmation_origin(&ids[1], w, cx);
            assert_eq!(s.desktop_confirmation_thread(), Some(a));
            assert!(s.notice.contains("已处理或已过期"));
            let (_, rx) = s
                .host
                .browser_dispatch_for_test(
                    peer,
                    "missing-origin",
                    "list_tabs",
                    serde_json::json!({}),
                )
                .unwrap();
            replies.push(rx);
            cx.notify();
        });
        w.render_frame(cx);
        w.click("desktop-confirm-open-missing-origin", cx);
        w.render_frame(cx);
        assert_eq!(app.read(cx).desktop_confirmation_thread(), Some(a));
        assert!(app.read(cx).notice.contains("无法打开原对话"));
        assert_eq!(app.read(cx).host.pending_confirmations(None).len(), 2);
    })
    .unwrap();
}

#[gpui_kit::test]
fn phase3a_narrow_drawer_approval_bounds_escape_focus_and_persisted_hide_meetings(
    cx: &mut TestAppContext,
) {
    let dir = crate::store::private_test_dir();
    let (server, _socket, peer, _events) = paired(dir.path(), false);
    let (win, app) = fixture(cx, true);
    let mut _pending_rx = None;
    cx.update_window(win, |_, w, cx| {
        app.update(cx, |s, cx| {
            s.chosen = "local-model".into();
            s.models = vec!["local-model".into()];
            s.host.research_enabled = true;
            s.host.server = Some(server);
            s.host_event(
                crate::host::wire::Update::Connect {
                    peer,
                    surface: "panel",
                    client_instance_id: "paired".into(),
                },
                w,
                cx,
            );
            s.toggle_host_tools();
            let db = s.local.as_mut().unwrap();
            db.host_create(&serde_json::json!({"id": "t-narrow-card"}))
                .unwrap();
            let row = db.host_id("t-narrow-card", false).unwrap();
            db.select(row).unwrap();
            let req = db.host_begin(row, "列出标签页", None, None).unwrap();
            let _ = db.start_operation(req.ticket, "list_tabs").unwrap();
            s.host.track(db, req.ticket, Some(peer), false);
            let (_, rx) = s
                .host
                .browser_dispatch_for_test(
                    peer,
                    "t-narrow-card",
                    "list_tabs",
                    serde_json::json!({}),
                )
                .unwrap();
            _pending_rx = Some(rx);
            cx.notify();
        });
        w.render_frame(cx);

        // 1. The owning conversation is running. It must show Stop rather
        // than a second Send while approval and the composer share 440x460.
        let card = w.find("desktop-approval-card").bounds();
        assert!(
            card.left() >= px(0.)
                && card.right() <= px(440.)
                && card.top() >= px(0.)
                && card.bottom() <= px(460.),
            "narrow approval card clipped: {card:?}"
        );
        assert!(w.try_find("submit").is_none());
        for id in [
            "choose",
            "web-turn",
            "use-prompt",
            "research-toggle",
            "stop",
            "desktop-confirm-allow",
            "desktop-confirm-deny",
            "desktop-confirm-stop",
        ] {
            let b = w.find(id).bounds();
            assert!(
                b.left() >= px(0.)
                    && b.right() <= px(440.)
                    && b.top() >= px(0.)
                    && b.bottom() <= px(460.),
                "narrow composer control {id} clipped: {b:?}"
            );
        }

        // A fresh chat can send. Only a link back to the other chat remains.
        app.update(cx, |s, cx| s.choose("", w, cx));
        w.render_frame(cx);
        assert!(w.try_find("desktop-confirm-allow").is_none());
        for id in ["submit", "desktop-confirm-open-t-narrow-card"] {
            let button = w.find(id);
            let b = button.bounds();
            assert!(
                button.visible()
                    && b.left() >= px(0.)
                    && b.right() <= px(440.)
                    && b.top() >= px(0.)
                    && b.bottom() <= px(460.),
                "narrow inactive conversation control {id} clipped: {b:?}"
            );
        }

        // 2. Narrow sidebar overlay drawer fits all 3 destinations + live footer anchors within 460px!
        w.click("expand", cx);
        w.render_frame(cx);
        for id in [
            "nav-chat",
            "meetings",
            "resources",
            "sidebar-live-status",
            "sidebar-connection-pill",
            "archives",
            "preferences",
        ] {
            let el = w.find(id);
            let b = el.bounds();
            assert!(
                el.visible() && b.top() >= px(0.) && b.bottom() <= px(460.),
                "narrow drawer item {id} out of bounds: {b:?}"
            );
        }

        // 3. Pressing Escape dismisses narrow sidebar drawer and returns focus cleanly to composer!
        w.press("escape", cx);
        w.render_frame(cx);
        assert!(!app.read(cx).drawer);
        assert!(app.read(cx).input.focus_handle(cx).is_focused(w));
    })
    .unwrap();

    // 4. Verify `hide_meetings_sidebar = "on"` persists across reopening a fresh Workspace!
    let persist_dir = crate::store::private_test_dir();
    {
        let db = crate::Store::open(persist_dir.path()).unwrap();
        db.set("hide_meetings_sidebar", "on").unwrap();
    }
    let reopened_store = crate::Store::open(persist_dir.path()).unwrap();
    let mut reopened_view = None;
    let reopened_win = cx.open_window(size(px(1280.), px(800.)), |w, cx| {
        let app =
            cx.new(|cx| crate::Workspace::new(crate::Mode::Local(Box::new(reopened_store)), w, cx));
        reopened_view = Some(app.clone());
        gpui_kit::component::Root::new(app, w, cx)
    });
    let reopened_app = reopened_view.unwrap();
    cx.run_until_parked();
    cx.update_window(reopened_win.into(), |_, w, cx| {
        w.render_frame(cx);
        assert!(reopened_app.read(cx).hide_meetings_sidebar);
        assert!(w.try_find("meetings").is_none());
        assert!(w.find("nav-chat").visible());
        assert!(w.find("resources").visible());
    })
    .unwrap();
}

#[gpui_kit::test]
fn phase3a_p1_cross_thread_drawer_isolation_provenance_and_counts(cx: &mut TestAppContext) {
    let (win, app) = open_sized_workspace(cx, px(1280.), px(800.));
    cx.update_window(win, |_, w, cx| {
        let (thread_a_id, task_a_id, task_a_gen, row_b_id) = app.update(cx, |s, cx| {
            let db = s.local.as_mut().unwrap();
            // Turn 1 in Thread A: PublicResearch task with Verified + Observed + OutcomeUnknown + >8 sources.
            let req1 = db.begin("查公司财报", false).unwrap();
            db.delta(req1.ticket, "已查证公开公告。");
            db.finish(req1.ticket, Ok(())).unwrap();
            let thread_a = db.selected_public_id_cached().unwrap().to_owned();
            let line1_id = db.lines.last().unwrap().id;
            let task_a = s.host.coordinator.start_task(
                &thread_a,
                ResearchSurface::Main,
                TaskMode::Auto,
                TrustDomain::PublicResearch,
                &TaintSet::public(),
                None,
            );
            s.host.bind_coordinator_task_for_message(
                req1.ticket,
                &thread_a,
                Some(line1_id),
                task_a.task_id.clone(),
            );
            s.host
                .coordinator
                .begin_step(&task_a.task_id, "web_search", "检索公开财报", None);
            s.host.coordinator.record_evidence(
                &task_a.task_id,
                TrustDomain::PublicResearch,
                "web_search",
                "https://example.org/verified?token=secret",
                "已核验公告",
                "摘要 1",
                VerificationState::Verified,
                None,
                TaintSet::public(),
            );
            s.host.coordinator.record_evidence(
                &task_a.task_id,
                TrustDomain::PublicResearch,
                "web_search",
                "https://example.org/observed",
                "已观察来源",
                "摘要 2",
                VerificationState::Observed,
                None,
                TaintSet::public(),
            );
            s.host.coordinator.record_evidence(
                &task_a.task_id,
                TrustDomain::PublicResearch,
                "web_search",
                "https://example.org/unknown",
                "未确认来源",
                "摘要 3",
                VerificationState::OutcomeUnknown,
                None,
                TaintSet::public(),
            );
            for i in 4..=10 {
                s.host.coordinator.record_evidence(
                    &task_a.task_id,
                    TrustDomain::PublicResearch,
                    "web_search",
                    &format!("https://example.org/source-{i}"),
                    &format!("补充来源 {i}"),
                    "摘要",
                    VerificationState::Verified,
                    None,
                    TaintSet::public(),
                );
            }
            // Turn 2 in Thread A: pure text-only reply (NO coordinator task bound!).
            let req2 = db.begin("把刚才的话翻译成英文", false).unwrap();
            db.delta(req2.ticket, "Public report verified.");
            db.finish(req2.ticket, Ok(())).unwrap();
            let line2_id = db.lines.last().unwrap().id;
            assert!(s.host.task_id_for_message(&thread_a, line1_id).is_some());
            assert!(s.host.task_id_for_message(&thread_a, line2_id).is_none());

            // Create Thread B (pure text-only, unrelated conversation).
            db.select(0).unwrap();
            let req_b = db.begin("闲聊一下", false).unwrap();
            db.delta(req_b.ticket, "你好！");
            db.finish(req_b.ticket, Ok(())).unwrap();
            let row_b_id = db.selected.to_string();

            // Select Thread A again so we inspect Thread A first.
            s.refresh(cx);
            let row_a_id = s
                .rows
                .iter()
                .find(|r| r.public_id == thread_a)
                .unwrap()
                .id
                .to_string();
            s.choose(&row_a_id, w, cx);
            s.sync_list(true, cx);
            cx.notify();
            (thread_a, task_a.task_id, task_a.task_generation, row_b_id)
        });
        w.render_frame(cx);

        // PublicResearch auto-opens drawer (`P2-02`) and shows >8 source expansion (`P2-05`).
        assert!(w.find("browser-evidence-drawer").visible());
        assert!(w.find("evidence-show-all").visible());
        w.click("evidence-show-all", cx);
        w.render_frame(cx);
        assert_eq!(
            app.read(cx).evidence_sources_expanded.as_deref(),
            Some(task_a_id.as_str())
        );

        // Turn 1 keeps its inline timeline (`P1-02`); Turn 2 gets NO stale timeline!
        let timeline_id = gpui_kit::SharedString::from(format!("inline-tool-timeline-{task_a_id}"));
        assert!(w.find(timeline_id.clone()).visible());

        // Switch to Thread B -> Evidence Drawer MUST clear & NEVER leak Thread A's task (`P1-01`)!
        app.update(cx, |s, cx| s.choose(&row_b_id, w, cx));
        w.render_frame(cx);
        assert!(w.try_find("browser-evidence-drawer").is_none());
        assert!(w.try_find(timeline_id).is_none());
        assert!(app.read(cx).evidence_drawer_target.is_none());

        // Collapse sidebar while Thread A task is running -> `header-live-status` stays reachable (`P2-07`)!
        app.update(cx, |s, cx| {
            s.collapsed = true;
            cx.notify();
        });
        w.render_frame(cx);
        assert!(w.find("header-live-status").visible());

        // Verify live_status_counts deduplicates 1 active coordinator task + busy ticket (`P2-07`).
        let (_, running_count) = app.read(cx).live_status_counts();
        assert_eq!(running_count, 1);

        // Clicking `header-live-status` navigates explicitly to Thread A and opens Thread A's drawer (`P1-01`)!
        w.click("header-live-status", cx);
        w.render_frame(cx);
        assert_eq!(
            app.read(cx)
                .local
                .as_ref()
                .unwrap()
                .selected_public_id_cached(),
            Some(thread_a_id.as_str())
        );
        assert!(w.find("browser-evidence-drawer").visible());

        // Stale-generation stop_and_destroy MUST be rejected (`P2-03`).
        app.update(cx, |s, cx| {
            s.stop_and_destroy_task_with_generation(
                task_a_id.clone(),
                Some(task_a_gen.saturating_add(99)),
                cx,
            );
        });
        assert!(
            app.read(cx)
                .host
                .coordinator
                .task_view(&task_a_id)
                .unwrap()
                .status
                .is_active(),
            "stale-generation stop_and_destroy must NOT terminate the active task"
        );

        // Half-open letterbox upper bounds MUST reject exact right/bottom boundaries (`P2-04`).
        // 272x180 box containing 1280x800 image: disp_w=272, disp_h=170, offset_x=0, offset_y=5 -> valid y in [5, 175).
        assert!(
            crate::ui::map_takeover_viewport_click(0.0, 5.0, 272.0, 180.0, 1280, 800).is_some()
        );
        assert!(
            crate::ui::map_takeover_viewport_click(272.0, 50.0, 272.0, 180.0, 1280, 800).is_none()
        );
        assert!(
            crate::ui::map_takeover_viewport_click(100.0, 175.0, 272.0, 180.0, 1280, 800).is_none()
        );
        assert!(
            crate::ui::map_takeover_viewport_click(100.0, 174.9, 272.0, 180.0, 1280, 800).is_some()
        );
    })
    .unwrap();
}

#[gpui_kit::test]
fn phase3a_p1_approval_priority_over_secondary_panels_and_mini_resize(cx: &mut TestAppContext) {
    let dir = crate::store::private_test_dir();
    let (server, _socket, peer, _events) = paired(dir.path(), false);
    let (main_win, app) = fixture(cx, false);
    let mut _pending_rx = None;
    cx.update_window(main_win, |_, w, cx| {
        app.update(cx, |s, cx| {
            s.chosen = "local-model".into();
            s.models = vec!["local-model".into()];
            s.set_input("不能被二级面板冲掉的草稿".into(), w, cx);
            s.host.server = Some(server);
            s.host_event(
                crate::host::wire::Update::Connect {
                    peer,
                    surface: "panel",
                    client_instance_id: "paired".into(),
                },
                w,
                cx,
            );
            s.toggle_host_tools();
            let db = s.local.as_mut().unwrap();
            db.host_create(&serde_json::json!({"id": "t-priority-card"}))
                .unwrap();
            let row = db.host_id("t-priority-card", false).unwrap();
            let req = db.host_begin(row, "列出标签页", None, None).unwrap();
            let _ = db.start_operation(req.ticket, "list_tabs").unwrap();
            s.host.track(db, req.ticket, Some(peer), false);
            db.select(row).unwrap();
            let (_, rx) = s
                .host
                .browser_dispatch_for_test(
                    peer,
                    "t-priority-card",
                    "list_tabs",
                    serde_json::json!({}),
                )
                .unwrap();
            _pending_rx = Some(rx);
            s.refresh(cx);
            s.set_input("不能被二级面板冲掉的草稿".into(), w, cx);
            crate::mini::chat::open(s, cx);
            cx.notify();
        });
        w.render_frame(cx);
        assert!(w.find("desktop-approval-card").visible());

        // 1. Main viewing archives (`archived == true`): approval card STILL visible (`P1-03`)!
        app.update(cx, |s, cx| {
            s.archived = true;
            s.refresh(cx);
            cx.notify();
        });
        w.render_frame(cx);
        assert!(w.find("desktop-approval-card").visible());
        assert!(w.try_find("desktop-confirm-allow").is_none());
        assert!(w.find("desktop-confirm-open-t-priority-card").visible());

        // Clicking `sidebar-live-status` while in archives exits archives cleanly (`P1-03`)!
        w.click("sidebar-live-status", cx);
        w.render_frame(cx);
        assert!(!app.read(cx).archived);
        assert!(w.find("desktop-approval-card").visible());
        assert!(w.find("desktop-confirm-allow").visible());

        // 2. Main on `Page::Settings`: approval card STILL visible above Settings (`P1-03`)!
        w.click("preferences", cx);
        w.render_frame(cx);
        assert!(app.read(cx).page == Page::Settings);
        assert!(w.find("desktop-approval-card").visible());
        assert!(w.try_find("desktop-confirm-allow").is_none());
        assert_eq!(
            app.read(cx).input.read(cx).value().as_ref(),
            "不能被二级面板冲掉的草稿"
        );
    })
    .unwrap();
    cx.run_until_parked();

    // 3. Mini Quick Chat: opening secondary panels (`tools`, `models`, `recent`) MUST NOT hide approval card (`P1-03`)!
    let quick_win = app.read_with(cx, |s, _| s.studio.quick.window.unwrap());
    cx.update_window(quick_win, |_, w, cx| {
        w.render_frame(cx);
        assert!(w.find("mini-approval-card").visible());
        assert!(w.find("mini-composer-focus-ring").visible());

        // Open Mini tools view (`quick-mcp`) -> approval card stays visible!
        w.click("quick-mcp", cx);
        w.render_frame(cx);
        assert!(w.find("mini-approval-card").visible());
        w.click("quick-tool-back", cx);
        w.render_frame(cx);

        // Open Mini model picker (`quick-models`) -> approval card stays visible!
        w.click("quick-models", cx);
        w.render_frame(cx);
        assert!(w.find("mini-approval-card").visible());
        w.click("quick-model-back", cx);
        w.render_frame(cx);
    })
    .unwrap();

    // Split history resize below `SPLIT_WIDTH` while approval is pending MUST auto-close `recent`
    // so approval & stop controls are never hidden (`P1-03`)!
    cx.simulate_window_resize(quick_win, size(px(816.), px(586.)));
    cx.run_until_parked();
    cx.update_window(quick_win, |_, w, cx| {
        w.render_frame(cx);
        w.click("quick-recent", cx);
        w.render_frame(cx);
        assert!(w.find("quick-recent-list").visible());
        assert!(w.find("mini-approval-card").visible());
    })
    .unwrap();
    cx.simulate_window_resize(quick_win, size(px(460.), px(520.)));
    cx.run_until_parked();
    cx.update_window(quick_win, |_, w, cx| {
        w.render_frame(cx);
        assert!(w.try_find("quick-recent-list").is_none());
        assert!(w.find("mini-approval-card").visible());
    })
    .unwrap();
}

#[gpui_kit::test]
fn phase3a_p1_keyboard_focus_rings_short_starters_and_opt_in_readonly_preview(
    cx: &mut TestAppContext,
) {
    // 1. Wide workspace: verify offset composer focus ring, keyboard focus/Tab/Shift-Tab + Enter activation (`P1-05`).
    let (win, app) = open_sized_workspace(cx, px(1280.), px(800.));
    cx.update_window(win, |_, w, cx| {
        w.render_frame(cx);
        assert!(w.find("composer-focus-ring").visible());
        // Real keyboard Tab / Shift+Tab focus traversal + Enter activation across sidebar nav (`P1-05`)!
        // Locate search by keyboard. The controls before it include Quick Chat and
        // the window controls. Probing them with Enter can open a new window or quit.
        w.focus(&app.read(cx).focus_handle.clone(), cx);
        w.render_frame(cx);
        let search = app.read(cx).search.focus_handle(cx);
        for _ in 0..10 {
            w.press("tab", cx);
            w.render_frame(cx);
            if search.is_focused(w) {
                break;
            }
        }
        assert!(search.is_focused(w), "Tab must reach sidebar search");
        // Search -> Chat -> Meetings
        for _ in 0..2 {
            w.press("tab", cx);
            w.render_frame(cx);
        }
        let focus_meetings = w.focused(cx).expect("meetings must be focused");
        w.press("enter", cx);
        w.render_frame(cx);
        assert!(
            app.read(cx).page == Page::Meetings,
            "Tab + Enter traversal must reach and activate meetings"
        );

        // Tab from `meetings` -> `resources`, then Enter opens `Page::Resources`!
        w.press("tab", cx);
        w.render_frame(cx);
        let focus_resources = w.focused(cx);
        assert_ne!(
            focus_resources,
            Some(focus_meetings.clone()),
            "Tab must advance focus from meetings to resources"
        );
        w.press("enter", cx);
        w.render_frame(cx);
        assert!(
            app.read(cx).page == Page::Resources,
            "Enter on Tab-focused resources button must navigate to Page::Resources"
        );

        // Shift+Tab steps backward from `resources` -> `meetings`, then Enter opens `Page::Meetings`!
        w.press("shift-tab", cx);
        w.render_frame(cx);
        assert_eq!(
            w.focused(cx),
            Some(focus_meetings),
            "Shift+Tab must step focus backward to meetings"
        );
        w.press("enter", cx);
        w.render_frame(cx);
        assert!(
            app.read(cx).page == Page::Meetings,
            "Enter after Shift+Tab back to meetings must navigate to Page::Meetings"
        );

        // Shift+Tab steps backward from `meetings` -> `nav-chat`, then Enter returns to `Page::Chat`!
        w.press("shift-tab", cx);
        w.render_frame(cx);
        w.press("enter", cx);
        w.render_frame(cx);
        assert!(
            app.read(cx).page == Page::Chat,
            "Enter on Shift+Tab-focused nav-chat button must navigate back to Page::Chat"
        );

        // 2. Opt-in read-only page preview (`P1-07`): hidden by default, real PNG when toggled,
        // auto-suspended on sensitive redaction, and generation-scoped on reset!
        let (task_id, png_bytes) = app.update(cx, |s, cx| {
            let db = s.local.as_mut().unwrap();
            let req = db.begin("测试只读预览", false).unwrap();
            db.delta(req.ticket, "已打开目标页。");
            db.finish(req.ticket, Ok(())).unwrap();
            let thread_id = db.selected_public_id_cached().unwrap().to_owned();
            let line_id = db.lines.last().unwrap().id;
            let task = s.host.coordinator.start_task(
                &thread_id,
                ResearchSurface::Main,
                TaskMode::PublicBrowse,
                TrustDomain::IsolatedCdp,
                &TaintSet::public(),
                None,
            );
            s.host.bind_coordinator_task_for_message(
                req.ticket,
                &thread_id,
                Some(line_id),
                task.task_id.clone(),
            );
            let bytes = minimal_valid_png_bytes();
            s.host.coordinator.set_human_view_for_test(
                &task.task_id,
                Some(crate::browser::HumanTargetView {
                    chrome_pid: 1234,
                    context_id: "ctx-1".into(),
                    target_id: "tgt-1".into(),
                    full_url: Some("https://example.org/docs".into()),
                    display_url: "https://example.org/docs".into(),
                    title: "Example Docs".into(),
                    viewport_width: 1280,
                    viewport_height: 800,
                    scroll_x: 0,
                    scroll_y: 0,
                    png_bytes: bytes.clone(),
                    preview_verified: true,
                    screenshot_redacted: false,
                    login_wall_detected: false,
                }),
                false,
            );
            s.refresh(cx);
            s.sync_list(true, cx);
            cx.notify();
            (task.task_id, bytes)
        });
        w.render_frame(cx);
        assert!(w.find("browser-evidence-drawer").visible());
        // Preview MUST be hidden by default (evidence-first).
        assert!(w.try_find("evidence-readonly-preview").is_none());
        // Opt in -> renders actual read-only PNG preview!
        w.click("evidence-preview-toggle", cx);
        w.render_frame(cx);
        assert!(w.find("evidence-readonly-preview").visible());

        // Sensitive input / redaction -> automatically suspends bitmap & shows redaction banner!
        app.update(cx, |s, cx| {
            s.host.coordinator.set_human_view_for_test(
                &task_id,
                Some(crate::browser::HumanTargetView {
                    chrome_pid: 1234,
                    context_id: "ctx-1".into(),
                    target_id: "tgt-1".into(),
                    full_url: Some("https://example.org/login".into()),
                    display_url: "https://example.org/login".into(),
                    title: "Sign In".into(),
                    viewport_width: 1280,
                    viewport_height: 800,
                    scroll_x: 0,
                    scroll_y: 0,
                    png_bytes: png_bytes.clone(),
                    preview_verified: true,
                    screenshot_redacted: true,
                    login_wall_detected: true,
                }),
                false,
            );
            cx.notify();
        });
        w.render_frame(cx);
        assert!(w.try_find("evidence-readonly-preview").is_none());
        assert!(w.find("evidence-preview-redacted").visible());

        // Advancing task_generation resets generation-scoped preview opt-in cleanly!
        app.update(cx, |s, cx| {
            s.host.coordinator.set_human_view_for_test(
                &task_id,
                Some(crate::browser::HumanTargetView {
                    chrome_pid: 1234,
                    context_id: "ctx-1".into(),
                    target_id: "tgt-1".into(),
                    full_url: Some("https://example.org/after".into()),
                    display_url: "https://example.org/after".into(),
                    title: "After".into(),
                    viewport_width: 1280,
                    viewport_height: 800,
                    scroll_x: 0,
                    scroll_y: 0,
                    png_bytes,
                    preview_verified: true,
                    screenshot_redacted: false,
                    login_wall_detected: false,
                }),
                true,
            );
            cx.notify();
        });
        w.render_frame(cx);
        assert!(w.try_find("evidence-readonly-preview").is_none());
        assert!(w.try_find("evidence-preview-redacted").is_none());
    })
    .unwrap();

    // 3. Narrow & short viewport (`440x460`, `P2-08`): all 3 starters render within viewport bounds!
    let (narrow_win, _narrow_app) = fixture(cx, true);
    cx.update_window(narrow_win, |_, w, cx| {
        w.render_frame(cx);
        for i in 0..3usize {
            let el = w.find(("prompt", i));
            let b = el.bounds();
            assert!(
                el.visible()
                    && b.left() >= px(0.)
                    && b.right() <= px(440.)
                    && b.top() >= px(0.)
                    && b.bottom() <= px(460.),
                "narrow/short starter {i} clipped: {b:?}"
            );
        }
    })
    .unwrap();
}

#[gpui_kit::test]
fn phase3a_r3_receiver_provenance_live_capture_archived_focus_and_mini_kbd(
    cx: &mut TestAppContext,
) {
    // 1. `P1-A` & `P2-D` & `P1-C` (Mini): immutable confirmation receiver provenance +
    //    Mini secondary-panel keyboard Tab/Shift+Tab + long-content button reachability at 345x332!
    let dir = crate::store::private_test_dir();
    let (server, _socket, peer, _events) = paired(dir.path(), false);
    let (main_win, app) = fixture(cx, false);
    let mut _pending_rx = None;
    let origin_receiver = crate::store::taints::Receiver::new(
        crate::inference::Provider::OpenAi,
        &format!(
            "https://api.origin.example/v1/{}",
            "nested-gateway/".repeat(18)
        ),
        "origin-model-v1-with-very-long-deployment-identifier-for-wrap-check",
    );
    let expected_receiver_label = origin_receiver.display_label();
    cx.update_window(main_win, |_, w, cx| {
        app.update(cx, |s, cx| {
            // Workspace switches to a DIFFERENT model (or even empty) while pending confirmation
            // belongs to `origin-model-v1` -> card MUST render the immutable origin receiver!
            s.chosen = "unrelated-workspace-model".into();
            s.models = vec!["unrelated-workspace-model".into()];
            s.host.server = Some(server);
            s.host_event(
                crate::host::wire::Update::Connect {
                    peer,
                    surface: "panel",
                    client_instance_id: "paired".into(),
                },
                w,
                cx,
            );
            s.toggle_host_tools();
            let db = s.local.as_mut().unwrap();
            db.host_create(&serde_json::json!({"id": "t-r3-receiver"}))
                .unwrap();
            let row = db.host_id("t-r3-receiver", false).unwrap();
            db.select(row).unwrap();
            s.studio.quick.thread = "t-r3-receiver".into();
            let req = db.host_begin(row, "打开超长网址", None, None).unwrap();
            let _ = db.start_operation(req.ticket, "list_tabs").unwrap();
            s.host.track(db, req.ticket, Some(peer), false);
            let long_url = format!(
                "https://example.org/very/long/path/{}",
                "segment/".repeat(30),
            );
            let long_preview = format!(
                "超长审批预览内容：{}",
                "核对操作明细与目标字段。".repeat(24)
            );
            let (_, rx) = s
                .host
                .browser_dispatch_for_test(
                    peer,
                    "t-r3-receiver",
                    "list_tabs",
                    serde_json::json!({}),
                )
                .unwrap();
            s.host.set_pending_confirmation_receiver_for_test(
                "t-r3-receiver",
                origin_receiver,
                Some(long_url),
                Some(long_preview),
            );
            _pending_rx = Some(rx);
            crate::mini::chat::open(s, cx);
            cx.notify();
        });
        w.render_frame(cx);
        // Verify immutable receiver provenance (`P1-A`) even when workspace `chosen` is cleared!
        let pending = app
            .read(cx)
            .host
            .pending_confirmations(Some("t-r3-receiver"));
        assert_eq!(pending.len(), 1);
        assert_eq!(
            pending[0].receiver_label.as_deref(),
            Some(expected_receiver_label.as_str())
        );
        assert!(w.find("desktop-confirm-receiver").visible());
        app.update(cx, |s, cx| {
            s.chosen.clear();
            cx.notify();
        });
        w.render_frame(cx);
        assert!(w.find("desktop-confirm-receiver").visible());
        assert_eq!(
            app.read(cx)
                .host
                .pending_confirmations(Some("t-r3-receiver"))[0]
                .receiver_label
                .as_deref(),
            Some(expected_receiver_label.as_str())
        );
    })
    .unwrap();
    cx.run_until_parked();

    let quick_win = app.read_with(cx, |s, _| s.studio.quick.window.unwrap());
    // Resize Mini to minimum supported size `345x332` (`P2-D`): even with long URL + receiver,
    // all 3 decision buttons MUST stay visible and strictly inside the 345x332 viewport!
    cx.simulate_window_resize(quick_win, size(px(345.), px(332.)));
    cx.run_until_parked();
    cx.update_window(quick_win, |_, w, cx| {
        w.render_frame(cx);
        assert!(w.find("mini-confirm-receiver").visible());
        for id in [
            "mini-confirm-allow",
            "mini-confirm-deny",
            "mini-confirm-stop",
        ] {
            let el = w.find(id);
            let b = el.bounds();
            assert!(
                el.visible()
                    && b.left() >= px(0.)
                    && b.right() <= px(345.)
                    && b.top() >= px(0.)
                    && b.bottom() <= px(332.),
                "Mini approval button {id} clipped at 345x332: {b:?}"
            );
        }
    })
    .unwrap();

    // Mini keyboard Tab / Shift+Tab across secondary tools & models panels (`P1-C`)!
    cx.simulate_window_resize(quick_win, size(px(520.), px(560.)));
    cx.run_until_parked();
    cx.update_window(quick_win, |_, w, cx| {
        w.render_frame(cx);
        w.click("quick-mcp", cx);
        w.render_frame(cx);
        assert!(w.find("mini-approval-card").visible());
        assert!(w.find("quick-tool-back").visible());
        w.press("tab", cx);
        w.render_frame(cx);
        let f1 = w.focused(cx);
        w.press("tab", cx);
        w.render_frame(cx);
        let f2 = w.focused(cx);
        assert!(
            f1.is_some() && f2.is_some() && f1 != f2,
            "Mini tools panel must support Tab traversal"
        );
        w.press("shift-tab", cx);
        w.render_frame(cx);
        assert_eq!(
            w.focused(cx),
            f1,
            "Mini tools panel must support Shift+Tab traversal"
        );
        w.click("quick-tool-back", cx);
        w.render_frame(cx);

        w.click("quick-models", cx);
        w.render_frame(cx);
        assert!(w.find("mini-approval-card").visible());
        assert!(w.find("quick-model-back").visible());
        w.press("tab", cx);
        w.render_frame(cx);
        let m1 = w.focused(cx);
        w.press("tab", cx);
        w.render_frame(cx);
        let m2 = w.focused(cx);
        assert!(
            m1.is_some() && m2.is_some() && m1 != m2,
            "Mini models panel must support Tab traversal"
        );
        w.click("quick-model-back", cx);
        w.render_frame(cx);
    })
    .unwrap();

    // 2. Main narrow archived view Escape focus rescue (`P1-C`):
    //    Escape dismisses drawer and focuses mounted `focus_handle` (NEVER unmounted `self.input`)!
    let (arch_win, arch_app) = fixture(cx, true);
    cx.update_window(arch_win, |_, w, cx| {
        w.render_frame(cx);
        w.click("expand", cx);
        w.render_frame(cx);
        w.click("archives", cx);
        w.render_frame(cx);
        assert!(arch_app.read(cx).archived);
        assert!(arch_app.read(cx).drawer);
        w.press("escape", cx);
        w.render_frame(cx);
        assert!(!arch_app.read(cx).drawer);
        let expected_mounted = arch_app.read(cx).focus_handle.clone();
        assert_eq!(
            w.focused(cx),
            Some(expected_mounted),
            "Escape on archived Chat must restore focus to mounted workspace focus_handle, not unmounted input"
        );
        // Tab from mounted focus_handle advances cleanly to visible controls!
        w.press("tab", cx);
        w.render_frame(cx);
        assert_ne!(w.focused(cx), Some(arch_app.read(cx).focus_handle.clone()));

        // `P2-04`: FindChat focuses `search` inside narrow drawer, then Ctrl/Cmd+B (`toggle`)
        // hides drawer and MUST restore focus to a mounted control (`focus_handle` in archive mode)!
        arch_app.update(cx, |s, cx| s.find(w, cx));
        w.render_frame(cx);
        assert!(arch_app.read(cx).drawer);
        assert!(arch_app.read(cx).search.focus_handle(cx).is_focused(w));
        arch_app.update(cx, |s, cx| s.toggle(w, cx));
        w.render_frame(cx);
        assert!(!arch_app.read(cx).drawer);
        assert_eq!(
            w.focused(cx),
            Some(arch_app.read(cx).focus_handle.clone()),
            "P2-04: toggling sidebar closed while search is focused must restore mounted focus"
        );
    })
    .unwrap();

    // 3. `P1-B` + `P1-01` Production Read-Only Preview Capture & Mid-Capture Pause/Resume Interleaving:
    //    Drives the ACTUAL production `drain_readonly_preview_requests` + `wait_while_human_controlled`
    //    with a mock `IsolatedBrowserEngine` that triggers `pause_with_generation` AND enqueues a real
    //    `ControlCmd::Resume` onto `control_rx` DURING preview capture — verifying BOTH:
    //    (a) empty-cache running task acquires and renders real PNG preview via opt-in toggle, AND
    //    (b) `drain_readonly_preview_requests` NEVER consumes or drops `ControlCmd::Resume` on `control_rx`!
    struct InterleavingPreviewEngine {
        controller: crate::browser::BrowserController,
        coordinator: crate::host::coordinator::TaskCoordinator,
        task_id: String,
        png: Vec<u8>,
        resumed: std::sync::Arc<std::sync::atomic::AtomicBool>,
    }
    impl crate::host::coordinator::runtime::IsolatedBrowserEngine for InterleavingPreviewEngine {
        fn controller(&self) -> crate::browser::BrowserController {
            self.controller.clone()
        }
        fn current_full_url(&self) -> Option<String> {
            Some("https://example.org/running-live".into())
        }
        fn execute_settled(
            &mut self,
            _action: crate::browser::Action,
            _cancel: &std::sync::atomic::AtomicBool,
        ) -> Result<crate::browser::Snapshot, crate::browser::ActionError> {
            Err(crate::browser::ActionError::FailedBeforeDispatch(
                "unused".into(),
            ))
        }
        fn resume_after_takeover(
            &mut self,
            _cancel: &std::sync::atomic::AtomicBool,
            acknowledge_outcome_unknown: bool,
        ) -> Result<crate::browser::Snapshot, String> {
            self.controller
                .resume_for_test(acknowledge_outcome_unknown)?;
            self.resumed
                .store(true, std::sync::atomic::Ordering::Release);
            Ok(crate::browser::Snapshot {
                url: "https://example.org/after-resume".into(),
                title: "Resumed Page".into(),
                text: "resumed".into(),
                elements: Vec::new(),
                truncated: false,
                login_wall_detected: false,
            })
        }
        fn capture_readonly_preview_with_deadline(
            &mut self,
            expected_generation: u64,
            _deadline: std::time::Instant,
            _cancel: &std::sync::atomic::AtomicBool,
        ) -> Result<crate::browser::HumanTargetView, crate::browser::HumanInteractError> {
            // Simulate user pausing & immediately issuing a valid Resume MID-CAPTURE (`P1-01`)!
            let paused_gen = self
                .coordinator
                .pause_with_generation(&self.task_id, Some(expected_generation))
                .expect("mid-capture pause must succeed");
            let _ = self
                .coordinator
                .begin_resume_attempt(
                    &self.task_id,
                    Some(paused_gen),
                    false,
                    std::time::Duration::from_secs(5),
                )
                .expect("mid-capture resume must enqueue cleanly onto control_rx");
            Ok(crate::browser::HumanTargetView {
                chrome_pid: 4321,
                context_id: "ctx-live".into(),
                target_id: "tgt-live".into(),
                full_url: Some("https://example.org/running-live".into()),
                display_url: "https://example.org/running-live".into(),
                title: "Live Automated Page".into(),
                viewport_width: 1280,
                viewport_height: 800,
                scroll_x: 0,
                scroll_y: 0,
                png_bytes: self.png.clone(),
                preview_verified: true,
                screenshot_redacted: false,
                login_wall_detected: false,
            })
        }
        fn shutdown_verified(
            self: Box<Self>,
        ) -> Result<
            crate::browser::handshake::DestructionReceipt,
            crate::browser::handshake::DestructionError,
        > {
            Ok(crate::browser::handshake::DestructionReceipt {
                task_id: self.task_id,
                profile: crate::browser::handshake::IsolationProfile::PublicHeadless,
                chrome_pid: 4321,
                chrome_exited: true,
                worker_completed: true,
                proxy_closed: true,
                cdp_closed: true,
                profile_removed: true,
                popups_blocked: 0,
                proxy_requests_allowed: 0,
                proxy_requests_denied: 0,
                fetch_requests_denied: 0,
            })
        }
    }

    let (prev_win, prev_app) = open_sized_workspace(cx, px(1280.), px(800.));
    let (control_tx, control_rx) = std::sync::mpsc::channel();
    let resumed_flag = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let cancel_prev = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let (task_id_prev, coord_prev, ctrl_prev) = prev_app.update(cx, |s, cx| {
        let db = s.local.as_mut().unwrap();
        let req = db.begin("运行中自动采集只读预览", false).unwrap();
        let thread_id = db.selected_public_id_cached().unwrap().to_owned();
        let line_id = db.lines.last().unwrap().id;
        let task = s.host.coordinator.start_task(
            &thread_id,
            ResearchSurface::Main,
            TaskMode::PublicBrowse,
            TrustDomain::IsolatedCdp,
            &TaintSet::public(),
            None,
        );
        s.host.bind_coordinator_task_for_message(
            req.ticket,
            &thread_id,
            Some(line_id),
            task.task_id.clone(),
        );
        let ctrl = crate::browser::BrowserController::new_for_test();
        let _teardown = s
            .host
            .coordinator
            .register_worker_channels(&task.task_id, control_tx)
            .unwrap();
        s.host
            .coordinator
            .attach_isolated_controller(
                &task.task_id,
                ctrl.clone(),
                Some("https://example.org/running-live".into()),
            )
            .unwrap();
        s.refresh(cx);
        s.sync_list(true, cx);
        cx.notify();
        (task.task_id, s.host.coordinator.clone(), ctrl)
    });
    let (stx, srx) = async_channel::bounded(16);
    let ui_stx = prev_app.update(cx, |s, _| std::mem::replace(&mut s.settlement_tx, stx));
    cx.update_window(prev_win, |_, w, cx| {
        w.render_frame(cx);
        assert!(w.find("browser-evidence-drawer").visible());
        assert!(
            prev_app
                .read(cx)
                .host
                .coordinator
                .task_view(&task_id_prev)
                .unwrap()
                .human_view
                .is_none()
        );
        assert!(w.try_find("evidence-readonly-preview").is_none());
        w.click("evidence-preview-toggle", cx);
        w.render_frame(cx);
    })
    .unwrap();
    struct SimplePreviewEngine {
        controller: crate::browser::BrowserController,
        task_id: String,
        png: Vec<u8>,
    }
    impl crate::host::coordinator::runtime::IsolatedBrowserEngine for SimplePreviewEngine {
        fn controller(&self) -> crate::browser::BrowserController {
            self.controller.clone()
        }
        fn execute_settled(
            &mut self,
            _action: crate::browser::Action,
            _cancel: &std::sync::atomic::AtomicBool,
        ) -> Result<crate::browser::Snapshot, crate::browser::ActionError> {
            Err(crate::browser::ActionError::FailedBeforeDispatch(
                "unused".into(),
            ))
        }
        fn resume_after_takeover(
            &mut self,
            _cancel: &std::sync::atomic::AtomicBool,
            _ack: bool,
        ) -> Result<crate::browser::Snapshot, String> {
            Err("unused".into())
        }
        fn capture_readonly_preview_with_deadline(
            &mut self,
            _expected_generation: u64,
            _deadline: std::time::Instant,
            _cancel: &std::sync::atomic::AtomicBool,
        ) -> Result<crate::browser::HumanTargetView, crate::browser::HumanInteractError> {
            Ok(crate::browser::HumanTargetView {
                chrome_pid: 4321,
                context_id: "ctx-live".into(),
                target_id: "tgt-live".into(),
                full_url: Some("https://example.org/running-live".into()),
                display_url: "https://example.org/running-live".into(),
                title: "Live Automated Page".into(),
                viewport_width: 1280,
                viewport_height: 800,
                scroll_x: 0,
                scroll_y: 0,
                png_bytes: self.png.clone(),
                preview_verified: true,
                screenshot_redacted: false,
                login_wall_detected: false,
            })
        }
        fn shutdown_verified(
            self: Box<Self>,
        ) -> Result<
            crate::browser::handshake::DestructionReceipt,
            crate::browser::handshake::DestructionError,
        > {
            Err(crate::browser::handshake::DestructionError::CleanupFailed {
                reason: "unused".into(),
                receipt: crate::browser::handshake::DestructionReceipt {
                    task_id: self.task_id,
                    profile: crate::browser::handshake::IsolationProfile::PublicHeadless,
                    chrome_pid: 0,
                    chrome_exited: true,
                    worker_completed: true,
                    proxy_closed: true,
                    cdp_closed: true,
                    profile_removed: true,
                    popups_blocked: 0,
                    proxy_requests_allowed: 0,
                    proxy_requests_denied: 0,
                    fetch_requests_denied: 0,
                },
            })
        }
    }
    let mut simple_engine = SimplePreviewEngine {
        controller: ctrl_prev.clone(),
        task_id: task_id_prev.clone(),
        png: minimal_valid_png_bytes(),
    };
    crate::host::coordinator::runtime::drain_readonly_preview_requests(
        &mut simple_engine,
        &coord_prev,
        &task_id_prev,
        &cancel_prev,
    );
    let env = srx
        .recv_blocking()
        .expect("capture_readonly_preview_by_id must emit Event::HumanViewUpdated");
    assert!(matches!(env.event, crate::Event::HumanViewUpdated));
    ui_stx.try_send(env).unwrap();
    cx.run_until_parked();
    cx.update_window(prev_win, |_, w, cx| {
        w.render_frame(cx);
        assert!(
            w.find("evidence-readonly-preview").visible(),
            "P1-B: opt-in on a running AgentControlled task must acquire & render real PNG preview"
        );
    })
    .unwrap();

    // Exact `P1-01` interleaving regression: pause + Resume enqueued DURING preview capture
    // inside production `drain_readonly_preview_requests` MUST remain intact on `control_rx`
    // and complete cleanly inside production `wait_while_human_controlled`!
    let gen_before_interleave = coord_prev.task_view(&task_id_prev).unwrap().task_generation;
    let rx_interleave = coord_prev
        .enqueue_readonly_preview(
            &task_id_prev,
            gen_before_interleave,
            std::time::Duration::from_secs(5),
        )
        .unwrap();
    let mut interleave_engine: Box<dyn crate::host::coordinator::runtime::IsolatedBrowserEngine> =
        Box::new(InterleavingPreviewEngine {
            controller: ctrl_prev,
            coordinator: coord_prev.clone(),
            task_id: task_id_prev.clone(),
            png: minimal_valid_png_bytes(),
            resumed: resumed_flag.clone(),
        });
    crate::host::coordinator::runtime::drain_readonly_preview_requests(
        interleave_engine.as_mut(),
        &coord_prev,
        &task_id_prev,
        &cancel_prev,
    );
    // `R4-P2-2`: generation changed mid-capture -> publication rejected -> reply MUST report `Err`!
    assert!(
        rx_interleave
            .recv_timeout(std::time::Duration::from_secs(1))
            .unwrap()
            .is_err(),
        "R4-P2-2: stale preview whose publication was rejected must return Err, not Ok"
    );
    let mut ou = false;
    let (resumed_snap, _) = crate::host::coordinator::runtime::wait_while_human_controlled(
        &mut interleave_engine,
        &coord_prev,
        &task_id_prev,
        &cancel_prev,
        &control_rx,
        std::time::Duration::from_secs(3),
        &None,
        &mut ou,
    )
    .expect("P1-01: Resume enqueued during preview capture MUST NOT be dropped or rejected!");
    assert!(resumed_flag.load(std::sync::atomic::Ordering::Acquire));
    assert_eq!(resumed_snap.url, "https://example.org/after-resume");
}

#[gpui_kit::test]
fn phase3a_r3_live_nav_priority_exact_counts_atomic_stop_and_per_task_collapse(
    cx: &mut TestAppContext,
) {
    let (win, app) = open_sized_workspace(cx, px(1280.), px(800.));
    cx.update_window(win, |_, w, cx| {
        let (thread_a, thread_b, task_a1, task_a2, task_b, row_a_id) = app.update(cx, |s, cx| {
            let db = s.local.as_mut().unwrap();
            // Thread A: TWO completed historical turns (`task_a1`, `task_a2`) with steps (tests `P2-A` & `P2-F`).
            let req_a1 = db.begin("历史调研一", false).unwrap();
            db.delta(req_a1.ticket, "已完成历史调研一。");
            db.finish(req_a1.ticket, Ok(())).unwrap();
            let thread_a = db.selected_public_id_cached().unwrap().to_owned();
            let line_a1 = db.lines.last().unwrap().id;
            let t_a1 = s.host.coordinator.start_task(
                &thread_a,
                ResearchSurface::Main,
                TaskMode::Auto,
                TrustDomain::PublicResearch,
                &TaintSet::public(),
                None,
            );
            s.host
                .bind_coordinator_task_for_message(req_a1.ticket, &thread_a, Some(line_a1), t_a1.task_id.clone());
            let s1 = s
                .host
                .coordinator
                .begin_step(&t_a1.task_id, "web_search", "历史步骤一", None)
                .unwrap();
            s.host
                .coordinator
                .complete_step(&t_a1.task_id, s1, VerificationState::Verified, 200, None);
            s.host.coordinator.finish_task(
                &t_a1.task_id,
                crate::host::coordinator::TaskStatus::Completed,
                "完成",
            );

            let req_a2 = db.begin("历史调研二", false).unwrap();
            db.delta(req_a2.ticket, "已完成历史调研二。");
            db.finish(req_a2.ticket, Ok(())).unwrap();
            let line_a2 = db.lines.last().unwrap().id;
            let t_a2 = s.host.coordinator.start_task(
                &thread_a,
                ResearchSurface::Main,
                TaskMode::Auto,
                TrustDomain::PublicResearch,
                &TaintSet::public(),
                None,
            );
            s.host
                .bind_coordinator_task_for_message(req_a2.ticket, &thread_a, Some(line_a2), t_a2.task_id.clone());
            let s2 = s
                .host
                .coordinator
                .begin_step(&t_a2.task_id, "web_search", "历史步骤二", None)
                .unwrap();
            s.host
                .coordinator
                .complete_step(&t_a2.task_id, s2, VerificationState::Verified, 300, None);
            s.host.coordinator.finish_task(
                &t_a2.task_id,
                crate::host::coordinator::TaskStatus::Completed,
                "完成",
            );
            let row_a_id = db.selected.to_string();

            // Thread B: ACTIVE running `PublicResearch` task WITH an active SQLite ticket!
            db.select(0).unwrap();
            let req_b = db.begin("正在执行的调研 B", false).unwrap();
            let thread_b = db.selected_public_id_cached().unwrap().to_owned();
            let line_b = db.lines.last().unwrap().id;
            let t_b = s.host.coordinator.start_task(
                &thread_b,
                ResearchSurface::Main,
                TaskMode::Auto,
                TrustDomain::PublicResearch,
                &TaintSet::public(),
                None,
            );
            s.host
                .bind_coordinator_task_for_message(req_b.ticket, &thread_b, Some(line_b), t_b.task_id.clone());
            s.host
                .coordinator
                .begin_step(&t_b.task_id, "web_search", "实时搜索 B", None);

            // `P2-C` part 1: 1 active SQLite turn BOUND to 1 active coordinator task -> running == 1 (exact dedup!).
            assert_eq!(s.live_status_counts().1, 1);

            // Thread C: INDEPENDENT text-only active SQLite turn (no coordinator task) -> running == 2 (`P2-C` part 2)!
            {
                let db = s.local.as_mut().unwrap();
                db.select(0).unwrap();
                let _req_c = db.begin("独立纯文本流式回复 C", false).unwrap();
            }
            assert_eq!(
                s.live_status_counts().1,
                2,
                "P2-C: independent text turn + separate coordinator task must count as 2"
            );

            // Return to Thread A (which has historical evidence!).
            s.refresh(cx);
            s.choose(&row_a_id, w, cx);
            s.sync_list(true, cx);
            cx.notify();
            (thread_a, thread_b, t_a1.task_id, t_a2.task_id, t_b.task_id, row_a_id)
        });
        w.render_frame(cx);
        assert_eq!(
            app.read(cx)
                .local
                .as_ref()
                .unwrap()
                .selected_public_id_cached(),
            Some(thread_a.as_str())
        );

        // 1. `P2-F` Per-task inline collapse isolation: collapsing `task_a1` MUST NOT collapse `task_a2`!
        let toggle_a1 = gpui_kit::SharedString::from(format!("inline-timeline-toggle-{task_a1}"));
        let steps_a1 = gpui_kit::SharedString::from(format!("inline-timeline-steps-{task_a1}"));
        let steps_a2 = gpui_kit::SharedString::from(format!("inline-timeline-steps-{task_a2}"));
        // Message actions add a row below each turn. Bring the first
        // timeline header into view, then check the other turn independently.
        assert!(w.find(steps_a2.clone()).visible());
        app.read(cx).list.clone().update(cx, |list, cx| list.scroll_to_item(1, cx));
        w.render_frame(cx);
        assert!(w.find(steps_a1.clone()).visible());
        w.click(toggle_a1, cx);
        w.render_frame(cx);
        assert!(w.try_find(steps_a1).is_none());
        app.read(cx).list.clone().update(cx, |list, cx| list.scroll_to_item(3, cx));
        w.render_frame(cx);
        assert!(
            w.find(steps_a2).visible(),
            "P2-F: collapsing Turn 1 timeline must NOT collapse Turn 2 timeline"
        );

        // 2. `P2-A` Live status navigation while viewing Thread A (historical evidence) MUST jump to running Thread B!
        w.click("sidebar-live-status", cx);
        w.render_frame(cx);
        assert_eq!(
            app.read(cx)
                .local
                .as_ref()
                .unwrap()
                .selected_public_id_cached(),
            Some(thread_b.as_str()),
            "P2-A: live status click must prioritize active Thread B over historical Thread A evidence"
        );
        assert!(w.find("browser-evidence-drawer").visible());

        // 3. `P2-B` Task-bound non-isolated Stop: switch selection back to Thread A, then invoke
        //    `stop_task_by_id(&task_b, gen)` -> cancels Thread B's task WITHOUT affecting unrelated selection,
        //    and rejects stale generation atomically!
        let gen_b = app
            .read(cx)
            .host
            .coordinator
            .task_view(&task_b)
            .unwrap()
            .task_generation;
        app.update(cx, |s, cx| {
            s.choose(&row_a_id, w, cx);
            // Stale generation MUST fail atomically without setting stop_requested!
            assert!(
                s.host
                    .coordinator
                    .claim_cancel_for_generation(&task_b, Some(gen_b + 7))
                    .is_err()
            );
            assert!(
                s.host
                    .coordinator
                    .task_view(&task_b)
                    .unwrap()
                    .status
                    .is_active()
            );
            // Exact generation cancels Thread B cleanly!
            s.stop_task_by_id(&task_b, gen_b, cx);
            assert!(s.host.coordinator.is_cancelled(&task_b));
        });

        // 4. `P2-G` Live takeover replaces ineffective Close button with `evidence-drawer-takeover-pinned`!
        app.update(cx, |s, cx| {
            let db = s.local.as_mut().unwrap();
            db.select(0).unwrap();
            let req = db.begin("接管抽屉按钮测试", false).unwrap();
            let tid = db.selected_public_id_cached().unwrap().to_owned();
            let t_iso = s.host.coordinator.start_task(
                &tid,
                ResearchSurface::Main,
                TaskMode::PublicBrowse,
                TrustDomain::IsolatedCdp,
                &TaintSet::public(),
                None,
            );
            let _ = req;
            let (tx_takeover, _rx_takeover) = std::sync::mpsc::channel();
            let _teardown = s
                .host
                .coordinator
                .register_worker_channels(&t_iso.task_id, tx_takeover)
                .unwrap();
            s.host
                .coordinator
                .attach_isolated_controller(
                    &t_iso.task_id,
                    crate::browser::BrowserController::new_for_test(),
                    Some("https://example.org/takeover".into()),
                )
                .unwrap();
            s.host
                .coordinator
                .take_over_same_target(&t_iso.task_id)
                .unwrap();
            s.refresh(cx);
            s.sync_list(true, cx);
            cx.notify();
        });
        w.render_frame(cx);
        assert!(w.find("browser-evidence-drawer").visible());
        assert!(
            w.try_find("evidence-drawer-close").is_none(),
            "P2-G: ineffective Close button must not render during active takeover"
        );
        assert!(w.find("evidence-drawer-takeover-pinned").visible());

        // 5. `P2-06`: Completed isolated task with NO cached frame MUST NOT show broken preview toggle!
        app.update(cx, |s, cx| {
            let db = s.local.as_mut().unwrap();
            db.select(0).unwrap();
            let req = db.begin("已完成无预览任务", false).unwrap();
            db.finish(req.ticket, Ok(())).unwrap();
            let tid = db.selected_public_id_cached().unwrap().to_owned();
            let t_done = s.host.coordinator.start_task(
                &tid,
                ResearchSurface::Main,
                TaskMode::PublicBrowse,
                TrustDomain::IsolatedCdp,
                &TaintSet::public(),
                None,
            );
            s.host
                .coordinator
                .begin_step(&t_done.task_id, "browser_read", "已读", None);
            s.host.coordinator.finish_task(
                &t_done.task_id,
                crate::host::coordinator::TaskStatus::Completed,
                "完成",
            );
            let view_done = s.host.coordinator.task_view(&t_done.task_id).unwrap();
            s.open_evidence_drawer_for(&view_done, cx);
            s.refresh(cx);
            s.sync_list(true, cx);
            cx.notify();
        });
        w.render_frame(cx);
        assert!(w.find("browser-evidence-drawer").visible());
        assert!(
            w.try_find("evidence-preview-toggle").is_none(),
            "P2-06: completed isolated task with no cached frame must not render broken preview toggle"
        );

        // 6. `R4-P2-4` + Phase 3B: Stopped `OutcomeUnknown` isolated task with no cached frame
        //    must NOT offer preview toggle, AND `Settings -> 浏览器扩展` hosts `tab-pair` +
        //    decoupled `revoke_transient_approvals()` clears transient state independently of `Page`!
        let ou_task_id = app.update(cx, |s, cx| {
            let db = s.local.as_mut().unwrap();
            db.select(0).unwrap();
            let req = db.begin("停止后结果未知任务", false).unwrap();
            db.finish(req.ticket, Ok(())).unwrap();
            let tid = db.selected_public_id_cached().unwrap().to_owned();
            let t_ou = s.host.coordinator.start_task(
                &tid,
                ResearchSurface::Main,
                TaskMode::PublicBrowse,
                TrustDomain::IsolatedCdp,
                &TaintSet::public(),
                None,
            );
            s.host.coordinator.latch_outcome_unknown(
                &t_ou.task_id,
                t_ou.task_generation,
                "停止前写入未确认",
            );
            assert!(
                s.host
                    .coordinator
                    .claim_cancel_for_generation(&t_ou.task_id, Some(t_ou.task_generation))
                    .is_ok(),
                "R4-P2-4: cancel claim for exact generation must succeed"
            );
            s.host.coordinator.finish_task(
                &t_ou.task_id,
                crate::host::coordinator::TaskStatus::OutcomeUnknown,
                "已停止且结果待核对",
            );
            let view_ou = s.host.coordinator.task_view(&t_ou.task_id).unwrap();
            assert_eq!(
                view_ou.status,
                crate::host::coordinator::TaskStatus::OutcomeUnknown
            );
            assert!(view_ou.outcome_unknown);
            assert!(!view_ou.status.is_active());
            assert!(view_ou.human_view.is_none());
            s.open_evidence_drawer_for(&view_ou, cx);
            s.refresh(cx);
            s.sync_list(true, cx);
            cx.notify();
            t_ou.task_id
        });
        w.render_frame(cx);
        assert!(w.find("browser-evidence-drawer").visible());
        assert_eq!(
            app.read(cx)
                .evidence_drawer_target
                .as_ref()
                .map(|t| t.task_id.as_str()),
            Some(ou_task_id.as_str()),
            "R4-P2-4: drawer must display the exact stopped OutcomeUnknown task"
        );
        assert!(
            w.try_find("evidence-preview-toggle").is_none(),
            "R4-P2-4: stopped OutcomeUnknown task with no cached frame must not expose broken preview toggle"
        );

        // Phase 3B: `Settings -> 浏览器扩展` (`pair-settings`) hosts single-document pairing (`tab-pair`),
        // and `revoke_transient_approvals()` clears transient state cleanly without requiring a Page change!
        w.click("preferences", cx);
        w.render_frame(cx);
        w.click("pair-settings", cx);
        w.render_frame(cx);
        assert!(app.read(cx).host.pair_settings);
        assert!(w.find("tab-pair").visible());
        app.update(cx, |s, cx| {
            s.revoke_transient_approvals();
            cx.notify();
        });
        assert!(!app.read(cx).host.pair_settings);
    })
    .unwrap();
}

#[gpui_kit::test]
fn phase3b_linux_lifecycle_button_bounds(cx: &mut TestAppContext) {
    let dir = crate::store::private_test_dir();
    let db = crate::Store::open(dir.path()).unwrap();
    let (win, app) = crate::tests::fixture_with_store(cx, db, false);
    cx.update_window(win, |_, w, cx| {
        app.update(cx, |s, cx| {
            s.start_control();
            s.page(Page::Tasks, w, cx);
            cx.notify();
        });
        w.render_frame(cx);
        let sidebar = w.find("workspace-sidebar").bounds();
        let top_chrome = f32::from(sidebar.origin.y);
        let sidebar_h = f32::from(sidebar.size.height);
        let assert_hit = |id: &'static str, lx: f32, ly: f32| {
            let b = w.find(id).bounds();
            let x0 = f32::from(b.origin.x);
            let y0 = f32::from(b.origin.y) - top_chrome;
            let x1 = x0 + f32::from(b.size.width);
            let y1 = y0 + f32::from(b.size.height);
            assert!(
                lx >= x0 && lx <= x1 && ly >= y0 && ly <= y1,
                "lifecycle-linux.sh target ({lx}, {ly}) must fall inside `{id}` bounds x=[{x0:.1}..{x1:.1}] y=[{y0:.1}..{y1:.1}]"
            );
        };
        assert_hit("personal-todos", 365.0, 199.0);
        assert_hit("open-screenshot", 438.0, 199.0);
        assert_hit("toggle-mini", 535.0, 199.0);
        #[cfg(not(target_os = "macos"))]
        assert_hit("hide-workspace", 455.0, 239.0);
        assert_hit("sidebar-live-status", 120.0, sidebar_h - 97.0);
        // Explicitly stop controller before temp dir drops.
        app.update(cx, |s, _| {
            s.host.controller = None;
        });
    })
    .unwrap();
}
