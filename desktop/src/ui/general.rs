//! Desktop and extension write the same two composer preferences. Commit
//! only the changed field, then update the live input and connected panels.
use super::*;
use serde_json::json;

const MODIFIED_ENTER: &str = if cfg!(target_os = "macos") {
    "Cmd+Enter"
} else {
    "Ctrl+Enter"
};

impl Workspace {
    #[cfg(all(windows, feature = "standalone"))]
    fn open_setup_from_portable(&mut self, cx: &mut Context<Self>) {
        if self.page != Page::Settings
            || !self.studio.general_settings
            || self.studio.quitting
            || self.local.is_none()
            || crate::installer::portable_source().is_none()
        {
            return;
        }
        if self.has_active_model_work()
            || self.studio.migration.busy()
            || !self.studio.runtime.running().is_empty()
            || self.host.meetings.busy()
            || self.review_unsaved(cx)
            || self.needs_editor_prompt()
        {
            self.notice = "请先保存未完成的编辑并结束任务，再打开安装向导。".into();
            cx.notify();
            return;
        }
        // A vetoed exit never leaves an installation request armed.
        let ready = self.try_close(cx);
        if ready || self.studio.quitting {
            crate::installer::show_wizard();
            if ready {
                cx.quit();
            }
        }
    }
    pub(super) fn mini_controls(&self, row: Div, cx: &Context<Self>) -> Div {
        row.child(
            Button::new("toggle-mini")
                .small()
                .label(if self.studio.mini.is_some() {
                    "隐藏 Mini 小猫"
                } else {
                    "显示 Mini 小猫"
                })
                .disabled(self.studio.opening_mini)
                .on_click(
                    cx.listener(|s, _, w, cx| s.menu_command(menu::Command::ToggleMini, w, cx)),
                ),
        )
        .when(self.studio.mini.is_some() && cfg!(windows), |row| {
            #[cfg(windows)]
            let row = row.child(
                Button::new("focus-mini")
                    .small()
                    .label("定位小猫")
                    .tooltip("聚焦小猫后按 Enter 展开菜单，按 S 打开截图工具，按 O 框选识字")
                    .on_click(cx.listener(|s, _, _, cx| s.focus_mini(cx))),
            );
            row
        })
        .child(muted("点按小猫选操作，长按打开主窗口，拖动移位，右键隐藏。", cx).flex_1())
    }

    pub(super) fn window_preferences(&self, area: Div, cx: &Context<Self>) -> Div {
        #[cfg(target_os = "macos")]
        let area = area.child(self.quick_chat_shortcut(cx));
        area.when(self.can_background(), |v| {
            v.child(
                h_flex()
                    .gap_2()
                    .flex_wrap()
                    .child(
                        Button::new("stay-in-menu")
                            .small()
                            .label(if self.host.keep_running {
                                "改为关窗退出"
                            } else {
                                "改为关窗驻留"
                            })
                            .on_click(cx.listener(|s, _, _, cx| s.toggle_background(cx))),
                    )
                    .child(
                        Button::new("hide-workspace")
                            .small()
                            .label(if cfg!(target_os = "macos") && self.studio.menu.is_some() {
                                "隐藏到菜单栏"
                            } else {
                                "转入后台"
                            })
                            .on_click(cx.listener(|s, _, w, cx| s.background(w, cx))),
                    )
                    .child(
                        muted(
                            if !self.host.keep_running {
                                "关窗将退出。要保留任务，请先转入后台。"
                            } else if cfg!(target_os = "macos") && self.studio.menu.is_some() {
                                "关窗后继续运行。从菜单栏返回，按 ⌘Q 退出。"
                            } else if cfg!(target_os = "macos") {
                                "关窗后继续运行。重新打开应用返回，按 ⌘Q 退出。"
                            } else {
                                "关窗后继续运行。重新打开应用返回，按 Ctrl+Q 退出。"
                            },
                            cx,
                        )
                        .flex_1(),
                    ),
            )
        })
    }

    fn change_composer_preference(
        &mut self,
        key: &'static str,
        value: &'static str,
        cx: &mut Context<Self>,
    ) {
        if self.page != Page::Settings
            || !self.studio.general_settings
            || self.studio.quitting
            || self.studio.migration.busy()
            || self.linked()
        {
            return;
        }
        let Some(db) = &self.local else { return };
        let response = db
            .host_config(&json!({"type":"config.set","config":{"summoner":{(key):value}}}))
            .response;
        if response["type"] == "config.updated" && response["config"]["summoner"][key] == value {
            self.apply_composer_settings(&response["config"], cx);
            self.host_config_changed();
            self.notice.clear();
        } else {
            self.notice = "偏好没有保存，请检查本机工作区后重试。".into();
        }
        cx.notify();
    }

    fn preference_row(
        &self,
        label: &'static str,
        key: &'static str,
        values: &[(&'static str, &'static str)],
        active: &str,
        cx: &Context<Self>,
    ) -> Div {
        h_flex()
            .gap_2()
            .flex_wrap()
            .child(div().w(px(82.)).child(label))
            .children(values.iter().map(|&(value, title)| {
                let selected = value == active;
                Button::new(value)
                    .small()
                    .label(if selected {
                        format!("✓ {title}")
                    } else {
                        title.into()
                    })
                    .when(selected, |b| b.primary())
                    .disabled(self.studio.migration.busy() || self.studio.quitting)
                    .on_click(
                        cx.listener(move |s, _, _, cx| {
                            s.change_composer_preference(key, value, cx)
                        }),
                    )
            }))
    }

    pub(super) fn general_preferences(&self, form: Div, cx: &Context<Self>) -> Div {
        let active_font = match self.client.conversation_font_size.as_str() {
            "small" => "small",
            "large" => "large",
            _ => "standard",
        };
        #[cfg(all(windows,feature="standalone"))]
        let form = form.when(crate::installer::portable_source().is_some(), |v| v.child(
            v_flex().gap_2().child(h_flex().flex_wrap().gap_2()
                .child(div().font_weight(FontWeight::SEMIBOLD).child("正在使用便携版"))
                .child(Button::new("portable-setup").small().label("退出并打开安装向导")
                    .on_click(cx.listener(|s, _, _, cx| s.open_setup_from_portable(cx)))))
                .child(muted("可继续便携使用。向导会在你确认后安装到本机或修复现有安装，保留对话和设置。", cx))
        ));
        let form = form
            .child(self.preference_row(
                "发送键",
                "send_shortcut",
                &[("Enter", "Enter"), (MODIFIED_ENTER, MODIFIED_ENTER)],
                if self.plain_enter {
                    "Enter"
                } else {
                    MODIFIED_ENTER
                },
                cx,
            ))
            .child(muted(
                if self.plain_enter {
                    "Shift + Enter 换行。"
                } else {
                    "Enter 换行，组合键发送。"
                },
                cx,
            ))
            .child(self.preference_row(
                "对话字号",
                "conversation_font_size",
                &[("small", "小"), ("standard", "标准"), ("large", "大")],
                active_font,
                cx,
            ))
            .child(div().bg(cx.theme().border).h_px().my_1())
            .child(div().font_weight(FontWeight::SEMIBOLD).child("启动与窗口"))
            .child(self.mini_controls(h_flex().gap_2().flex_wrap(), cx));
        let form = self
            .window_preferences(form, cx)
            .when(!self.can_background(), |v| {
                v.child(muted("后台入口不可用，关闭主窗口时将退出。", cx))
            });
        #[cfg(any(target_os = "macos", feature = "standalone"))]
        let form = form.child(login::Login);
        self.appearance_settings(form, cx)
    }
}
