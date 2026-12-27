//! The composer and Settings use the same connection, approval and model catalog.
//! The picker has its own input so cancelling never saves a model or edits a draft.
use super::*;

impl Workspace {
    pub(crate) fn can_pick_model(&self) -> bool {
        #[cfg(feature = "native-runtime")]
        if self.studio.migration.busy() || self.studio.quitting || self.studio.text_review.is_some()
        {
            return false;
        }
        self.local.is_some() && !self.busy() && !self.disconnected
    }

    pub(super) fn open_model_picker(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if self.linked() {
            self.page(Page::Settings, w, cx);
            return;
        }
        if !self.can_pick_model() {
            self.notice = "请在当前任务结束后切换模型".into();
            cx.notify();
            return;
        }
        self.panel = Panel::Models;
        self.notice.clear();
        #[cfg(feature = "native-runtime")]
        self.load_picker_connections(w, cx);
        self.model_query.update(cx, |i, cx| {
            i.set_value("", w, cx);
            i.focus(w, cx);
        });
        cx.notify();
    }

    fn picker_ready(&self, generation: &Arc<()>, cx: &App) -> bool {
        self.page == Page::Chat
            && self.panel == Panel::Models
            && self.can_pick_model()
            && Arc::ptr_eq(generation, &self.connection_state.generation)
            && self.connection_state.request.is_none()
            && self.form_provider() == self.connection_state.provider
            && (self.connection_state.provider == inference::Provider::Local || self.approved(cx))
    }

    fn use_model(
        &mut self,
        model: String,
        generation: &Arc<()>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.picker_ready(generation, cx) {
            self.model.update(cx, |i, cx| i.set_value(model, w, cx));
            self.settings(true, w, cx);
        }
    }

    fn model_rows(
        &self,
        indices: Vec<usize>,
        quick: bool,
        cx: &Context<Self>,
    ) -> impl IntoElement + use<> {
        let generation = if quick {
            self.connection_state.generation.clone()
        } else {
            self.connection_state.edit_generation.clone()
        };
        let list_id = if quick {
            "chat-models"
        } else {
            "settings-models"
        };
        uniform_list(
            list_id,
            indices.len(),
            cx.processor(move |s, range: std::ops::Range<usize>, _, cx| {
                let selected = if quick {
                    s.chosen.clone()
                } else {
                    s.model.read(cx).value().to_string()
                };
                range
                    .filter_map(|n| {
                        let idx = *indices.get(n)?;
                        let name = s.models.get(idx)?.clone();
                        let current = selected == name;
                        let token = generation.clone();
                        Some(
                            div().h(px(38.)).w_full().child(
                                Button::new((
                                    if quick {
                                        "chat-pick-model"
                                    } else {
                                        "pick-model"
                                    },
                                    idx,
                                ))
                                .ghost()
                                .w_full()
                                .justify_start()
                                .h(px(36.))
                                .icon(icon(if current { "check" } else { "cpu" }).size(px(15.)))
                                .accessibility_label(name.clone())
                                .tooltip(name.clone())
                                .child(div().flex_1().min_w_0().truncate().child(name.clone()))
                                .disabled(if quick {
                                    !s.picker_ready(&token, cx)
                                } else {
                                    s.connection_state.request.is_some()
                                })
                                .on_click(cx.listener(
                                    move |s, _, w, cx| {
                                        let current = if quick {
                                            &s.connection_state.generation
                                        } else {
                                            &s.connection_state.edit_generation
                                        };
                                        if !Arc::ptr_eq(&token, current)
                                            || s.models.get(idx) != Some(&name)
                                        {
                                            return;
                                        }
                                        if quick {
                                            s.use_model(name.clone(), &token, w, cx);
                                        } else if s.page == Page::Settings
                                            && s.connection_state.request.is_none()
                                        {
                                            s.model.update(cx, |i, cx| {
                                                i.set_value(name.clone(), w, cx)
                                            });
                                            cx.notify();
                                        }
                                    },
                                )),
                            ),
                        )
                    })
                    .collect::<Vec<_>>()
            }),
        )
        .w_full()
        .h_full()
    }

    pub(super) fn settings_model_list(&self, cx: &Context<Self>) -> Div {
        v_flex()
            .gap_1()
            .w_full()
            .child(muted("点击填入模型名称，应用后才会切换连接", cx))
            .child(
                div()
                    .w_full()
                    .h(px(self.models.len().min(5) as f32 * 38.))
                    .child(self.model_rows((0..self.models.len()).collect(), false, cx)),
            )
    }

    #[cfg(feature = "native-runtime")]
    fn picker_profiles(&self, area: Div, search: &str, narrow: bool, cx: &Context<Self>) -> Div {
        let book = &self.host.book;
        if !book.picker_message.is_empty() {
            return area.child(
                h_flex()
                    .gap_2()
                    .child(muted(book.picker_message.clone(), cx).flex_1())
                    .child(
                        Button::new("retry-picker-book")
                            .small()
                            .label("重新载入")
                            .disabled(book.busy)
                            .on_click(cx.listener(|s, _, w, cx| s.load_picker_connections(w, cx))),
                    ),
            );
        }
        let labels = book.recent_labels();
        if !labels.iter().any(|label| label.matches(search)) {
            return area;
        }
        let mut rows = v_flex()
            .id("picker-connections")
            .max_h(px(if narrow { 88. } else { 176. }))
            .w_full()
            .overflow_y_scroll();
        for (idx, label) in labels
            .into_iter()
            .enumerate()
            .filter(|(_, l)| l.matches(search))
        {
            let visit = self.picker_visit();
            let saved = label.clone();
            let summary = label.summary();
            rows = rows.child(
                Button::new(("picker-saved", idx))
                    .ghost()
                    .w_full()
                    .h(px(44.))
                    .flex_shrink_0()
                    .justify_start()
                    .accessibility_label(format!("使用已存连接 {summary}"))
                    .tooltip(summary)
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .child(div().truncate().child(label.title()))
                            .child(muted(label.address().to_owned(), cx).truncate()),
                    )
                    .child(icon("chevron-right").size(px(15.)))
                    .disabled(
                        book.busy
                            || self.connection_state.request.is_some()
                            || !self.can_pick_model(),
                    )
                    .on_click(cx.listener(move |s, _, w, cx| {
                        s.choose_stored_connection(saved.clone(), visit.clone(), w, cx)
                    })),
            );
        }
        area.child(muted("已存连接 · 选择后核对本次接收方", cx))
            .child(rows)
    }

    pub(super) fn model_picker(&self, narrow: bool, cx: &Context<Self>) -> Div {
        let provider = self.connection_state.provider;
        let local = provider == inference::Provider::Local;
        let allowed = self.form_provider() == provider && (local || self.approved(cx));
        let loading = self.connection_state.request.is_some();
        let generation = self.connection_state.generation.clone();
        let ready = self.picker_ready(&generation, cx);
        let query = self.model_query.read(cx).value();
        let search = query.trim().to_lowercase();
        let hits = self
            .models
            .iter()
            .enumerate()
            .filter_map(|(idx, name)| {
                (search.is_empty() || name.to_lowercase().contains(&search)).then_some(idx)
            })
            .collect::<Vec<_>>();
        let base = self.base.read(cx).value();
        let key = self.key.read(cx).value();
        let address = if inference::validate_endpoint(provider, base.trim()).is_ok()
            && (key.is_empty() || !base.contains(key.as_ref()))
        {
            base.trim()
        } else {
            "请核对服务地址"
        };
        let hint = if !allowed {
            "在「配置服务」核对地址和密钥，并确认本次联网授权。"
        } else if self.models.is_empty() {
            "获取服务的模型列表，或直接输入完整模型 ID。"
        } else {
            "当前服务没有匹配项，可直接使用完整模型 ID。"
        };
        let area = v_flex()
            .flex_1()
            .min_h_0()
            .w_full()
            .max_w(px(680.))
            .mx_auto()
            .px(if narrow { px(14.) } else { px(26.) })
            .py_3()
            .gap_2()
            .child(
                h_flex()
                    .justify_between()
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child("选择对话模型"),
                    )
                    .child(
                        Button::new("model-picker-close")
                            .small()
                            .ghost()
                            .label("返回对话")
                            .on_click(cx.listener(|s, _, w, cx| s.page(Page::Chat, w, cx))),
                    ),
            )
            .child(muted(format!("{} · {address}", provider.label()), cx).truncate())
            .when(!self.chosen.is_empty(), |v| {
                v.child(muted(format!("当前模型 · {}", self.chosen), cx).truncate())
            })
            .child(
                h_flex()
                    .gap_2()
                    .flex_wrap()
                    .child(
                        Button::new("picker-refresh")
                            .small()
                            .label(if loading {
                                "读取中…"
                            } else {
                                "获取模型"
                            })
                            .icon(icon("refresh-cw"))
                            .disabled(!ready)
                            .on_click(cx.listener({
                                let token = generation.clone();
                                move |s, _, w, cx| {
                                    if s.picker_ready(&token, cx) {
                                        s.settings(false, w, cx)
                                    }
                                }
                            })),
                    )
                    .child(
                        Button::new("picker-settings")
                            .small()
                            .label("配置服务")
                            .on_click(cx.listener(|s, _, w, cx| s.page(Page::Settings, w, cx))),
                    )
                    .map(|row| {
                        #[cfg(feature = "native-runtime")]
                        let row = row.child(
                            Button::new("picker-book")
                                .small()
                                .ghost()
                                .label(if self.host.book.busy {
                                    "正在载入…"
                                } else {
                                    "管理已存连接"
                                })
                                .disabled(self.host.book.busy)
                                .on_click(cx.listener(|s, _, w, cx| {
                                    s.page(Page::Settings, w, cx);
                                    if !s.host.book.loaded && !s.host.book.busy {
                                        s.model_book_list(w, cx)
                                    }
                                })),
                        );
                        row
                    }),
            )
            .child(
                h_flex()
                    .gap_2()
                    .child(
                        div()
                            .id("model-filter")
                            .test_support()
                            .flex_1()
                            .min_w_0()
                            .child(Input::new(&self.model_query)),
                    )
                    .child(
                        Button::new("picker-apply")
                            .primary()
                            .label("使用此 ID")
                            .disabled(!ready || search.is_empty())
                            .on_click(cx.listener(move |s, _, w, cx| {
                                let name = s.model_query.read(cx).value().trim().to_owned();
                                if !name.is_empty() {
                                    s.use_model(name, &generation, w, cx)
                                }
                            })),
                    ),
            )
            .when(!self.connection.is_empty(), |v| {
                v.child(muted(self.connection.clone(), cx))
            });
        #[cfg(feature = "native-runtime")]
        let area = self.picker_profiles(area, &search, narrow, cx);
        if hits.is_empty() {
            area.child(muted(hint, cx).mt_2())
        } else {
            area.child(
                div()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .child(self.model_rows(hits, true, cx)),
            )
        }
    }
}
