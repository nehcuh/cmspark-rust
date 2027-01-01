//! Controls for desktop quick chat. The browser overlay owns a separate editor.
use super::*;

impl Overlay {
    pub(super) fn input_busy(&self) -> bool {
        self.import.is_some() || self.voice.is_some()
    }

    pub(super) fn has_files(&self, cx: &App) -> bool {
        self.workspace
            .upgrade()
            .is_some_and(|owner| owner.read(cx).studio.quick.files.is_some())
    }

    fn new_chat(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if self.waiting
            || self.running(cx)
            || !self.owns(cx)
            || self.input_busy()
            || self.projects.is_some()
            || self.input.read(cx).is_composing()
        {
            return;
        }
        let Some(owner) = self.workspace.upgrade() else {
            return;
        };
        let current = self.input.read(cx).value().to_string();
        match owner.update(cx, |app, _| {
            if app.studio.quick.draft != current {
                app.studio.quick.edit_draft(current);
            }
            app.switch_quick("", None)
        }) {
            Ok(draft) => self.input.update(cx, |i, cx| i.set_value(draft, w, cx)),
            Err(error) => {
                self.error = error;
                cx.notify();
                return;
            }
        }
        self.reset_agent();
        self.thread.clear();
        self.error.clear();
        self.history_limit = HISTORY_LIMIT;
        self.input.update(cx, |i, cx| i.focus(w, cx));
        cx.notify();
    }

    pub(super) fn header(
        &self,
        title: String,
        split: bool,
        running: bool,
        cx: &Context<Self>,
    ) -> Div {
        let locked = self.waiting || self.input_busy() || self.projects.is_some();
        let t = cx.theme();
        let has_other_draft = self.quick
            && self
                .workspace
                .upgrade()
                .is_some_and(|owner| owner.read(cx).studio.quick.parked(""));
        h_flex()
            .flex_none()
            .gap_2()
            .when(self.quick && !split, |v| {
                v.child(
                    Button::new("quick-recent")
                        .small()
                        .ghost()
                        .icon(icon("panel-left-open"))
                        .label("历史")
                        .tooltip("展开历史会话")
                        .disabled(locked)
                        .on_click(cx.listener(|s, _, w, cx| s.show_recent(w, cx))),
                )
            })
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_size(px(15.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .when(self.quick && !split && self.thread.is_empty(), |v| {
                        v.text_center()
                    })
                    .child(title),
            )
            .when(
                self.quick && (!self.thread.is_empty() || has_other_draft),
                |v| {
                    v.child(
                        Button::new("quick-new")
                            .small()
                            .ghost()
                            .icon(icon("square-pen"))
                            .label(if self.thread.is_empty() {
                                "切换草稿"
                            } else if has_other_draft {
                                "回到草稿"
                            } else {
                                "新对话"
                            })
                            .disabled(locked || running || self.input.read(cx).is_composing())
                            .on_click(cx.listener(|s, _, w, cx| s.new_chat(w, cx))),
                    )
                },
            )
            .child(
                Button::new("quick-expand")
                    .small()
                    .ghost()
                    .icon(icon("external-link"))
                    .accessibility_label("在主窗口继续")
                    .tooltip("在主窗口继续这段对话")
                    .disabled(locked || self.input.read(cx).is_composing())
                    .on_click(cx.listener(|s, _, w, cx| s.expand_into_main(w, cx))),
            )
            .child(
                Button::new("overlay-return")
                    .small()
                    .ghost()
                    .when_else(
                        self.quick,
                        |b| {
                            b.icon(icon("minus").text_color(t.muted_foreground))
                                .label("收起")
                                .tooltip(if self.voice.is_some() {
                                    "取消听写并收起"
                                } else {
                                    "收起快速对话"
                                })
                        },
                        |b| b.label("交还侧栏"),
                    )
                    .on_click(cx.listener(|_, _, w, _| w.remove_window())),
            )
    }

    fn send_button(&self, running: bool, cx: &Context<Self>) -> impl IntoElement + use<> {
        let ticket = self.running_ticket(cx);
        let key = gpui_kit::hash(&(&self.thread, ticket));
        let button = Button::new("overlay-send")
            .primary()
            .rounded(px(10.))
            .disabled(
                self.waiting
                    || !self.owns(cx)
                    || self.projects.is_some()
                    || self.input_busy()
                    || (!running && self.input.read(cx).is_composing()),
            )
            .when_else(
                self.quick,
                |b| {
                    b.icon(icon(if running { "square" } else { "arrow-up" }))
                        .accessibility_label(if running {
                            "停止生成"
                        } else {
                            "发送消息"
                        })
                        .tooltip(if running {
                            "停止生成"
                        } else {
                            "发送消息"
                        })
                },
                |b| b.label(if running { "停止" } else { "发送" }),
            )
            .on_click(cx.listener(move |s, _, w, cx| {
                if s.quick && running {
                    // Drain Enter queued for the running turn before stopping it.
                    cx.defer_in(w, move |s, w, cx| {
                        if ticket.is_some() && s.running_ticket(cx) == ticket {
                            s.submit(true, None, w, cx);
                        }
                    });
                } else if s.running_ticket(cx) == ticket {
                    s.submit(running, None, w, cx);
                }
            }));
        // Do not transfer the pressed state from Stop to Send or the next turn.
        div().id(("overlay-action", key as usize)).child(button)
    }

    fn actions(&self, running: bool, width: Pixels, cx: &Context<Self>) -> Div {
        let t = cx.theme();
        if let Some(session) = &self.voice {
            return h_flex()
                .w_full()
                .gap_2()
                .child(icon("audio-lines").text_color(t.primary))
                .child(
                    div()
                        .flex_1()
                        .text_size(px(13.))
                        .text_color(t.primary)
                        .child(session.label()),
                )
                .child(
                    Button::new("quick-voice-cancel")
                        .small()
                        .ghost()
                        .label("取消")
                        .on_click(cx.listener(|s, _, _, cx| s.cancel_voice(cx))),
                )
                .when(session.can_stop(), |v| {
                    v.child(
                        Button::new("quick-voice-finish")
                            .small()
                            .primary()
                            .label("完成")
                            .on_click(cx.listener(|s, _, _, cx| s.stop_voice(cx))),
                    )
                });
        }
        let locked = self.waiting || running || !self.owns(cx) || self.input_busy();
        let project = self.project_name(cx);
        let selected = project.is_some();
        let title = project.unwrap_or_else(|| "项目".into());
        let limit = if width >= px(490.) { 10 } else { 6 };
        let mut label = title.chars().take(limit).collect::<String>();
        if title.chars().count() > limit {
            label.push('…');
        }
        let show_labels = width >= px(400.) || !selected;
        let attached = self.has_files(cx);
        h_flex()
            .gap_1()
            .w_full()
            .child(
                Button::new("quick-attach")
                    .small()
                    .ghost()
                    .icon(icon("paperclip"))
                    .tooltip(if attached {
                        "重新选择本轮附件"
                    } else {
                        "添加本轮附件，可多选"
                    })
                    .accessibility_label("选择附件")
                    .when(show_labels, |b| {
                        b.label(if attached { "替换" } else { "附件" })
                    })
                    .disabled(locked || self.web.is_some() || self.app_selected())
                    .on_click(cx.listener(|s, _, _, cx| s.choose_files(cx))),
            )
            .child(
                Button::new("quick-voice")
                    .small()
                    .ghost()
                    .icon(icon("mic"))
                    .tooltip("使用本机语音模型听写")
                    .accessibility_label("语音输入")
                    .when(show_labels, |b| b.label("语音"))
                    .disabled(locked)
                    .on_click(cx.listener(|s, _, w, cx| s.start_voice(w, cx))),
            )
            .child(
                Button::new("quick-project")
                    .small()
                    .ghost()
                    .icon(icon("folder"))
                    .tooltip(if selected {
                        title
                    } else {
                        "选择或新建项目".into()
                    })
                    .label(label)
                    .accessibility_label("选择项目")
                    .when(selected, |b| b.text_color(t.primary).bg(t.accent))
                    .disabled(locked)
                    .on_click(cx.listener(|s, _, w, cx| s.show_projects(w, cx))),
            )
            .child(div().flex_1())
            .child(self.send_button(running, cx))
    }

    pub(super) fn composer(
        &self,
        running: bool,
        destination: String,
        width: Pixels,
        w: &Window,
        cx: &Context<Self>,
    ) -> Div {
        let t = cx.theme();
        let input = v_flex()
            .gap_1()
            .when(
                !self.quick
                    && !running
                    && super::super::desktop_web::suggests_web(&self.input.read(cx).value()),
                |v| {
                    v.child(div().text_size(px(12.)).text_color(t.primary).child(
                        "此浮窗由 Chrome 侧栏接管。请点右上角「在主窗口继续」或交还侧栏操作网页。",
                    ))
                },
            )
            .child(
                div().id("overlay-input").test_support().w_full().child(
                    Textarea::new(&self.input)
                        .appearance(!self.quick)
                        .bordered(!self.quick)
                        .aria_label("输入消息"),
                ),
            );
        let status = div()
            .flex_1()
            .min_w_0()
            .text_size(px(12.))
            .text_color(if self.error.is_empty() {
                t.muted_foreground
            } else {
                t.danger
            })
            .when(self.error.is_empty(), |v| v.truncate())
            .child(if self.error.is_empty() {
                destination
            } else {
                self.error.clone()
            });
        if !self.quick {
            return v_flex().gap_2().flex_none().child(input).child(
                h_flex()
                    .gap_2()
                    .child(status)
                    .child(self.send_button(running, cx)),
            );
        }
        let recovery_hint = self
            .workspace
            .upgrade()
            .and_then(|owner| owner.read(cx).studio.quick.recovery_hint());
        let files = self.workspace.upgrade().and_then(|owner| {
            owner
                .read(cx)
                .studio
                .quick
                .files
                .as_ref()
                .map(|batch| (batch.selection, batch.names.clone()))
        });
        let locked = self.waiting || self.input_busy() || self.projects.is_some();
        let dark = t.is_dark();
        let focused = self.input.focus_handle(cx).is_focused(w);
        let tray = v_flex()
            .id("mini-composer-focus-ring")
            .test_support()
            .flex_none()
            .p(px(2.))
            .rounded(px(22.))
            .border_2()
            .border_color(if focused {
                t.ring
            } else {
                gpui_kit::transparent_black()
            })
            .child(
                v_flex()
                    .flex_none()
                    .gap_2()
                    .p_2()
                    .border_1()
                    .border_color(crate::ui::border_control(dark))
                    .rounded(px(20.))
                    .bg(t.background)
                    .when_some(recovery_hint, |v, hint| {
                        v.child(
                            div()
                                .id("quick-draft-restored")
                                .test_support()
                                .px_2()
                                .text_size(px(12.))
                                .text_color(t.primary)
                                .child(hint),
                        )
                    })
                    .when(self.import.is_some(), |v| {
                        v.child(
                            div()
                                .px_2()
                                .text_size(px(12.))
                                .text_color(t.primary)
                                .child("正在读取附件…"),
                        )
                    })
                    .when(
                        self.workspace
                            .upgrade()
                            .is_some_and(|o| o.read(cx).studio.quick.has_missing()),
                        |v| {
                            v.child(
                                Button::new("quick-without-files")
                                    .small()
                                    .ghost()
                                    .label("不再附上这些文件")
                                    .on_click(cx.listener(|s, _, _, cx| {
                                        if s.owns(cx) {
                                            let _ = s.workspace.update(cx, |a, cx| {
                                                a.studio.quick.dismiss_missing();
                                                a.checkpoint_mini_later(cx);
                                            });
                                        }
                                        cx.notify();
                                    })),
                            )
                        },
                    )
                    .when_some(files, |v, (version, names)| {
                        let mut tray = v_flex()
                            .id("quick-file-names")
                            .max_h(px(96.))
                            .overflow_y_scroll();
                        for (index, name) in names.into_iter().enumerate() {
                            let text = format!("移除 {name}");
                            tray = tray.child(
                                h_flex()
                                    .gap_1()
                                    .flex_none()
                                    .px_1()
                                    .child(icon("paperclip"))
                                    .child(
                                        div()
                                            .min_w_0()
                                            .flex_1()
                                            .truncate()
                                            .text_size(px(12.))
                                            .child(name),
                                    )
                                    .child(
                                        Button::new(("quick-remove", index))
                                            .small()
                                            .ghost()
                                            .icon(icon("x"))
                                            .accessibility_label(text.clone())
                                            .tooltip(text)
                                            .disabled(locked || running)
                                            .on_click(cx.listener(move |s, _, _, cx| {
                                                s.remove_file(version, index, cx)
                                            })),
                                    ),
                            );
                        }
                        v.child(tray).child(
                            h_flex()
                                .justify_between()
                                .child(div().text_size(px(12.)).child("附件仅限本轮对话"))
                                .child(
                                    Button::new("quick-clear-files")
                                        .ghost()
                                        .small()
                                        .label("全部移除")
                                        .disabled(locked || running)
                                        .on_click(cx.listener(move |s, _, _, cx| {
                                            if s.workspace.upgrade().is_some_and(|o| {
                                                o.read(cx)
                                                    .studio
                                                    .quick
                                                    .files
                                                    .as_ref()
                                                    .is_some_and(|f| f.selection == version)
                                            }) {
                                                s.clear_files(cx)
                                            }
                                        })),
                                ),
                        )
                    })
                    .child(self.agent_bar(running, width, cx))
                    .child(div().px_2().pt_1().child(input))
                    .child(self.actions(running, width, cx)),
            );
        v_flex().gap_2().flex_none().child(tray).child(
            h_flex()
                .px_1()
                .gap_2()
                .child(
                    div()
                        .size(px(6.))
                        .rounded_full()
                        .bg(if self.error.is_empty() {
                            t.primary
                        } else {
                            t.danger
                        }),
                )
                .child(status)
                .child(
                    Button::new("quick-models")
                        .ghost()
                        .xsmall()
                        .label("模型与思考")
                        .icon(icon("chevron-down"))
                        .tooltip("选择对话模型和思考强度")
                        .disabled(locked || running)
                        .on_click(cx.listener(|s, _, w, cx| s.open_quick_models(w, cx))),
                ),
        )
    }
}
