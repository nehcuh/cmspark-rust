//! The same tools, review tickets and connection editor serve both entry points.
//! A Settings visit changes navigation only, never the execution surface.
use super::*;
use crate::execution::Mode;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Section {
    Model,
    Chrome,
    Mcp,
    Skill,
    Agent,
    General,
}

impl Workspace {
    pub(crate) fn mini_model_settings(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if self.studio.quitting || self.local.is_none() || self.linked() {
            return;
        }
        crate::menu::raise(w, cx);
        if self.studio.migration.busy() || self.host.book.busy {
            self.notice = "请等当前操作完成再设置模型，截图仍留在预览窗口。".into();
            cx.notify();
            return;
        }
        // A generic Settings command preserves the current subsection and
        // can leave the user on General or Chrome. Follow the Model tab.
        if self.page != Page::Settings {
            self.page(Page::Settings, w, cx);
        }
        self.open_settings_section(Section::Model, w, cx);
    }

    fn open_settings_section(&mut self, section: Section, w: &mut Window, cx: &mut Context<Self>) {
        if !(self.page == Page::Settings
            || self.page == Page::Resources && self.studio.tool_settings)
            || self.linked()
            || self.local.is_none()
            || self.studio.quitting
        {
            return;
        }
        let tools = matches!(section, Section::Mcp | Section::Skill | Section::Agent);
        if tools && !self.can_open_tool_settings() {
            self.notice = if self.studio.migration.busy() {
                "请等待导入完成后再管理工具。"
            } else {
                "请先在「能力 → 程序与工具」结束当前任务或取消待处理的确认。"
            }
            .into();
            cx.notify();
            return;
        }
        if self.page == Page::Resources && !tools {
            self.page(Page::Settings, w, cx);
            if self.page != Page::Settings {
                return;
            }
        }
        self.notice.clear();
        self.host.outbound.reset_setup();
        self.visual_preview.clear();
        self.task_models = None;
        self.host.pair_settings = section == Section::Chrome;
        self.host.review_legacy_grants = false;
        self.studio.general_settings = section == Section::General;
        match section {
            Section::Mcp | Section::Skill | Section::Agent => {
                self.page(Page::Resources, w, cx);
                if self.page != Page::Resources {
                    return;
                }
                if section == Section::Agent {
                    self.open_tool_mode(Mode::Agent, w, cx);
                } else {
                    self.open_hub_kind(section == Section::Skill, w, cx);
                }
                self.studio.tool_settings = self.studio.tools.hub.is_some()
                    || (section == Section::Agent
                        && self.studio.tools.show
                        && self.studio.tools.mode() == Mode::Agent);
            }
            _ => {}
        }
        cx.notify();
    }

    pub(super) fn settings_categories(&self, cx: &Context<Self>) -> Div {
        use Section::*;
        let active = if self.page == Page::Resources && self.studio.tool_settings {
            match self.studio.tools.hub.as_ref() {
                Some(h) if h.skill => Skill,
                Some(_) => Mcp,
                None if self.studio.tools.mode() == Mode::Agent => Agent,
                None => Mcp,
            }
        } else if self.host.pair_settings {
            Chrome
        } else if self.studio.general_settings {
            General
        } else {
            Model
        };
        let tabs = [
            (
                Model,
                "settings-model",
                "模型",
                "配置对话、任务和视觉定位模型",
            ),
            (
                Chrome,
                "pair-settings",
                "浏览器扩展",
                "配对 Chrome、设置网页权限和授权外部助手",
            ),
            (
                Mcp,
                "settings-mcp",
                "MCP",
                "添加可信服务、复用本机连接、管理已安装的 MCP",
            ),
            (
                Skill,
                "settings-skill",
                "Skill 技能",
                "预览推荐技能，导入本机已有的技能",
            ),
            (
                Agent,
                "settings-agent",
                "ACP 智能体",
                "发现本机智能体，设置启动程序和工作目录",
            ),
            (
                General,
                "settings-general",
                "通用",
                "发送键、字号、Mini、关窗、启动、外观、导入和更新",
            ),
        ];
        h_flex()
            .w_full()
            .gap_0p5()
            .flex_wrap()
            .rounded(px(12.))
            .bg(cx.theme().muted)
            .p_1()
            .children(tabs.into_iter().map(|(section, id, label, hint)| {
                Button::new(id)
                    .small()
                    .rounded(px(9.))
                    .label(label)
                    .tooltip(hint)
                    .when_else(section == active, |b| b.primary(), |b| b.ghost())
                    .on_click(cx.listener(move |s, _, w, cx| {
                        if section != active {
                            s.open_settings_section(section, w, cx)
                        }
                    }))
            }))
    }

    pub(super) fn resource_navigation(&self, cx: &Context<Self>) -> Div {
        if !self.studio.tool_settings {
            return self.tool_switch(cx);
        }
        self.settings_categories(cx)
    }
}

#[cfg(test)]
mod tests {
    use crate::{Page, execution::Mode, tests::fixture};
    use gpui_kit::{AppContext, TestAppContext, px, test::TestWindowExt};

    #[gpui_kit::test]
    fn unavailable_store_keeps_update_and_theme_controls(cx: &mut TestAppContext) {
        let (win, app) = fixture(cx, false);
        cx.update_window(win, |_, w, cx| {
            app.update(cx, |s, cx| {
                s.page(Page::Settings, w, cx);
                s.local = None;
                cx.notify();
            });
            w.render_frame(cx);
            for id in ["check-native-release", "switch-theme"] {
                assert!(w.try_find(id).is_some(), "{id}");
            }
            assert!(w.try_find("settings-mcp").is_none());
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn general_updates_both_preferences_without_losing_the_draft(cx: &mut TestAppContext) {
        for small in [false, true] {
            let (win, app) = fixture(cx, small);
            cx.update_window(win, |_, w, cx| {
                app.update(cx, |s, cx| {
                    s.set_input("草稿还在".into(), w, cx);
                    s.page(Page::Settings, w, cx)
                });
                w.render_frame(cx);
                w.click("settings-general", cx);
                w.render_frame(cx);
                let key = if cfg!(target_os = "macos") {
                    "Cmd+Enter"
                } else {
                    "Ctrl+Enter"
                };
                for id in [key, "large", "toggle-mini"] {
                    assert!(w.try_find(id).is_some(), "{id}");
                    if id != "toggle-mini" {
                        w.click(id, cx);
                        w.render_frame(cx);
                    }
                }
                let s = app.read(cx);
                assert!(!s.plain_enter);
                assert_eq!(s.client.conversation_font_size, "large");
                let prefs = s
                    .local
                    .as_ref()
                    .unwrap()
                    .host_config(&serde_json::json!({"type":"config.get"}))
                    .response;
                assert_eq!(prefs["config"]["summoner"]["send_shortcut"], key);
                assert_eq!(
                    prefs["config"]["summoner"]["conversation_font_size"],
                    "large"
                );
                assert_eq!(s.input.read(cx).value().as_str(), "草稿还在");
            })
            .unwrap();
        }
    }

    #[gpui_kit::test]
    fn settings_route_to_existing_managers_and_back(cx: &mut TestAppContext) {
        for small in [false, true] {
            let (window, app) = fixture(cx, small);
            cx.update_window(window, |_, w, cx| {
                app.update(cx, |s, cx| {
                    s.set_input("existing draft".into(), w, cx);
                    s.page(Page::Settings, w, cx)
                });
                w.render_frame(cx);
                for id in [
                    "settings-model",
                    "pair-settings",
                    "settings-mcp",
                    "settings-skill",
                    "settings-agent",
                    "settings-general",
                ] {
                    let el = w.find(id);
                    let b = el.bounds();
                    assert!(
                        el.visible() && b.left() >= px(0.) && b.right() <= w.viewport_size().width,
                        "{id} {b:?}"
                    );
                }
                for (id, skill) in [("settings-mcp", false), ("settings-skill", true)] {
                    w.click(id, cx);
                    w.render_frame(cx);
                    let s = app.read(cx);
                    assert!(s.page == Page::Resources && s.studio.tool_settings);
                    let hub = s.studio.tools.hub.as_ref().unwrap();
                    assert_eq!(hub.skill, skill);
                    assert!(hub.pending.is_none());
                    assert!(w.try_find("prepare-process").is_none());
                    w.click("back", cx);
                    w.render_frame(cx);
                    assert!(app.read(cx).studio.tools.hub.is_none());
                }
                w.click("settings-mcp", cx);
                w.render_frame(cx);
                let pending =
                    app.update(cx, |s, _| s.studio.tools.hub.as_mut().unwrap().begin_read());
                w.click("settings-skill", cx);
                w.render_frame(cx);
                assert!(pending.load(std::sync::atomic::Ordering::Acquire));
                assert!(app.read(cx).studio.tools.hub.as_ref().unwrap().skill);
                w.click("settings-agent", cx);
                w.render_frame(cx);
                assert_eq!(app.read(cx).studio.tools.mode(), Mode::Agent);
                assert!(app.read(cx).studio.tools.show && app.read(cx).studio.tool_settings);
                w.click("back", cx);
                w.render_frame(cx);
                assert!(app.read(cx).page == Page::Settings);
                w.click("settings-general", cx);
                w.render_frame(cx);
                assert!(w.try_find("switch-theme").is_some());
                assert!(w.try_find("save").is_none());
                app.update(cx, |s, cx| {
                    s.receive(crate::Event::MiniModelSettings, w, cx)
                });
                w.render_frame(cx);
                assert!(w.try_find("save").is_some());
                assert!(w.try_find("switch-theme").is_none());
                w.click("pair-settings", cx);
                w.render_frame(cx);
                assert!(app.read(cx).host.pair_settings);
                app.update(cx, |s, cx| {
                    s.receive(crate::Event::MiniModelSettings, w, cx)
                });
                w.render_frame(cx);
                assert!(w.try_find("save").is_some());
                assert!(!app.read(cx).host.pair_settings);
                app.update(cx, |s, cx| s.page(Page::Resources, w, cx));
                w.render_frame(cx);
                assert!(!app.read(cx).studio.tool_settings);
                assert!(w.try_find("capability-center").is_some());
                app.update(cx, |s, cx| s.page(Page::Settings, w, cx));
                w.render_frame(cx);
                w.click("settings-general", cx);
                app.update(cx, |s, cx| {
                    assert!(s.studio.general_settings);
                    s.page(Page::Chat, w, cx);
                    s.page(Page::Settings, w, cx);
                    assert!(!s.studio.general_settings);
                    s.studio.tools.pending = Some(
                        crate::execution::Prepared::http(
                            Mode::List,
                            "https://example.org/mcp",
                            "",
                            "",
                        )
                        .unwrap(),
                    );
                });
                w.render_frame(cx);
                for id in ["settings-mcp", "settings-skill", "settings-agent"] {
                    w.click(id, cx);
                    w.render_frame(cx);
                    let s = app.read(cx);
                    assert!(
                        s.page == Page::Settings
                            && !s.studio.tool_settings
                            && s.studio.tools.pending.is_some()
                            && !s.notice.is_empty()
                    );
                }
                app.update(cx, |s, _| {
                    s.studio.tools.pending = None;
                    s.studio.migration.simulate_active_import();
                });
                w.render_frame(cx);
                for id in ["settings-mcp", "settings-skill", "settings-agent"] {
                    w.click(id, cx);
                    w.render_frame(cx);
                    let s = app.read(cx);
                    assert!(
                        s.page == Page::Settings
                            && !s.studio.tool_settings
                            && s.notice.contains("导入")
                    );
                }
                assert_eq!(
                    app.read(cx).input.read(cx).value().as_str(),
                    "existing draft"
                );
            })
            .unwrap();
        }
    }
}
