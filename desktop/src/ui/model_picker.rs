//! The composer and Settings use the same connection, approval and model catalog.
//! The picker has its own input so cancelling never saves a model or edits a draft.
use super::*;

#[derive(PartialEq, Eq)]
enum PickerTarget {
    Model(String),
    #[cfg(feature = "native-runtime")]
    Saved(crate::host::book::Label),
    Manual,
    Ambiguous,
    Waiting,
}

impl Workspace {
    pub(crate) fn can_pick_model(&self) -> bool {
        #[cfg(feature = "native-runtime")]
        if self.has_active_model_work()
            || self.studio.migration.busy()
            || self.studio.quitting
            || self.studio.text_review.is_some()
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
        if let Err(reason) = self.stash(cx) {
            self.notice = reason;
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
        if self.connection_state.discover_on_open
            && self.connection_state.provider == inference::Provider::Local
            && self.models.is_empty()
            && self.key.read(cx).value().is_empty()
            && self.base.read(cx).value().as_ref() == self.endpoint
            && self.connection_state.request.is_none()
        {
            self.connection_state.discover_on_open = false;
            self.settings(false, w, cx);
        }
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
        if self.picker_ready(generation, cx) && !self.model_query.read(cx).is_composing() {
            self.switch_chat_model(&model, true, w, cx);
        }
    }

    fn model_hits(&self, query: &str) -> Vec<usize> {
        let mut hits: Vec<_> = self
            .models
            .iter()
            .enumerate()
            .filter_map(|(idx, id)| {
                (query.is_empty() || id.to_lowercase().contains(query)).then_some(idx)
            })
            .collect();
        // Keep the catalog index attached to the actual ID even after filtering.
        hits.sort_by_key(|&idx| {
            let name = &self.models[idx];
            let recent = self.connection_state.recent.iter().position(|m| m == name);
            (
                !query.is_empty() && name.to_lowercase() != query,
                *name == self.chosen,
                recent.unwrap_or(usize::MAX),
            )
        });
        hits
    }

    // Keyboard and button must resolve the same visible results. A saved
    // connection can match on its address or protocol, not just its model ID.
    fn picker_target(&self, name: &str, hits: &[usize]) -> PickerTarget {
        if name.is_empty() || self.connection_state.request.is_some() {
            return PickerTarget::Waiting;
        }
        #[cfg(feature = "native-runtime")]
        {
            let book = &self.host.book;
            if book.busy {
                return PickerTarget::Waiting;
            }
            let query = name.to_lowercase();
            let mut saved = book.labels.iter().filter(|label| label.matches(&query));
            if let Some(label) = saved.next() {
                if !book.picker_message.is_empty() || !hits.is_empty() || saved.next().is_some() {
                    return PickerTarget::Ambiguous;
                }
                return PickerTarget::Saved(label.clone());
            }
        }
        if let Some(&idx) = hits.iter().find(|&&idx| self.models[idx] == name) {
            PickerTarget::Model(self.models[idx].clone())
        } else if let [idx] = hits {
            PickerTarget::Model(self.models[*idx].clone())
        } else if hits.is_empty() {
            PickerTarget::Manual
        } else {
            PickerTarget::Ambiguous
        }
    }

    pub(crate) fn confirm_model_query(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        self.apply_model_query(None, w, cx)
    }

    fn apply_model_query(
        &mut self,
        expected: Option<&PickerTarget>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let value = self.model_query.read(cx).value();
        let name = value.trim();
        if name.is_empty() || self.model_query.read(cx).is_composing() {
            return;
        }
        let hits = self.model_hits(&name.to_lowercase());
        let target = self.picker_target(name, &hits);
        if expected.is_some_and(|previous| *previous != target) {
            return;
        }
        let generation = self.connection_state.generation.clone();
        match target {
            PickerTarget::Model(model) => self.use_model(model, &generation, w, cx),
            PickerTarget::Manual => self.use_model(name.to_owned(), &generation, w, cx),
            #[cfg(feature = "native-runtime")]
            PickerTarget::Saved(label) => {
                self.choose_stored_connection(label, self.picker_visit(), w, cx);
            }
            PickerTarget::Ambiguous | PickerTarget::Waiting => {}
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
                                .when(name.chars().count() > 32, |b| b.tooltip(name.clone()))
                                .child(div().flex_1().min_w_0().truncate().child(name.clone()))
                                .when(quick && current, |b| b.child(muted("当前", cx)))
                                .when(
                                    quick && !current && s.connection_state.recent.contains(&name),
                                    |b| b.child(muted("最近", cx)),
                                )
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
            .max_h(px(if narrow { 48. } else { 90. }))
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
        area.child(muted("已存连接 · 选择后核对接收方", cx))
            .child(rows)
    }

    pub(super) fn model_picker(&self, short: bool, cx: &Context<Self>) -> Div {
        let t = cx.theme();
        let provider = self.connection_state.provider;
        let loading = self.connection_state.request.is_some();
        let generation = self.connection_state.generation.clone();
        let ready = self.picker_ready(&generation, cx);
        let query = self.model_query.read(cx).value();
        let search = query.trim().to_lowercase();
        let hits = self.model_hits(&search);
        let partial = !search.is_empty()
            && !hits.is_empty()
            && !hits.iter().any(|i| self.models[*i] == query.trim());
        let typed = query.trim().to_owned();
        let target = self.picker_target(&typed, &hits);
        let (apply_label, tip, enabled) = match &target {
            PickerTarget::Waiting => ("切换", "请先选择型号或连接", false),
            PickerTarget::Ambiguous => ("切换", "请点选具体型号或连接", false),
            PickerTarget::Manual => ("使用此 ID", "在当前服务使用输入的完整模型 ID", ready),
            PickerTarget::Model(_) => ("切换", "使用匹配的完整型号 · Enter", ready),
            #[cfg(feature = "native-runtime")]
            PickerTarget::Saved(_) => (
                "核对连接",
                "确认已存连接的接收方 · Enter",
                self.can_pick_model(),
            ),
        };
        let ambiguous = target == PickerTarget::Ambiguous;
        let manual = partial
            || (hits.is_empty() && !matches!(target, PickerTarget::Manual | PickerTarget::Waiting));
        let show_hint = hits.is_empty() && !loading && !manual;
        let base = self.base.read(cx).value();
        let key = self.key.read(cx).value();
        let address = if inference::validate_endpoint(provider, base.trim()).is_ok()
            && (key.is_empty() || !base.contains(key.as_ref()))
        {
            base.trim()
        } else {
            "请核对服务地址"
        };
        let scope = if self.connection_state.temporary {
            "工作区 · 仅本次运行"
        } else {
            "工作区 · 下次启动沿用"
        };
        let hint = if !self.can_pick_model() {
            "请在当前任务结束后切换模型。"
        } else if !ready && !loading {
            "请在配置服务中核对地址、密钥和授权。"
        } else if self.models.is_empty() {
            "获取模型列表，或输入完整模型 ID。"
        } else {
            "没有匹配项。确认完整 ID 后也可直接使用。"
        };
        let area = v_flex()
            .w_full()
            .max_w(px(464.))
            .max_h_full()
            .min_h_0()
            .bg(t.popover)
            .border_1()
            .border_color(t.border)
            .rounded(px(15.))
            .shadow_lg()
            .occlude()
            .p_3()
            .gap_2()
            .child(
                h_flex()
                    .gap_1()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child("切换对话模型"),
                    )
                    .child(
                        Button::new("picker-settings")
                            .small()
                            .ghost()
                            .label("配置服务")
                            .on_click(cx.listener(|s, _, w, cx| s.page(Page::Settings, w, cx))),
                    )
                    .map(|row| {
                        #[cfg(feature = "native-runtime")]
                        let row = row.child(
                            Button::new("picker-book")
                                .small()
                                .ghost()
                                .label("已存连接")
                                .tooltip("管理已存连接")
                                .disabled(self.host.book.busy)
                                .on_click(cx.listener(|s, _, w, cx| {
                                    s.page(Page::Settings, w, cx);
                                    if !s.host.book.loaded && !s.host.book.busy {
                                        s.model_book_list(w, cx)
                                    }
                                })),
                        );
                        row
                    })
                    .child(
                        Button::new("model-picker-close")
                            .small()
                            .ghost()
                            .icon(icon("x"))
                            .accessibility_label("返回对话")
                            .tooltip("返回对话 · Esc")
                            .on_click(cx.listener(|s, _, w, cx| s.page(Page::Chat, w, cx))),
                    ),
            )
            .child(muted(format!("{scope}  ·  {}  {address}", provider.label()), cx).truncate())
            .when(!self.chosen.is_empty(), |v| {
                v.child(
                    h_flex()
                        .gap_1()
                        .child(icon("check").size(px(14.)).text_color(t.primary))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .child(format!("当前 · {}", self.chosen)),
                        ),
                )
            })
            .child(
                h_flex()
                    .gap_1()
                    .child(
                        div()
                            .id("model-filter")
                            .test_support()
                            .flex_1()
                            .min_w_0()
                            .child(Input::new(&self.model_query)),
                    )
                    .child(
                        Button::new("picker-refresh")
                            .small()
                            .ghost()
                            .label(if loading {
                                "读取中"
                            } else if self.models.is_empty() {
                                "获取模型"
                            } else {
                                "刷新"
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
                        Button::new("picker-apply")
                            .small()
                            .primary()
                            .label(apply_label)
                            .tooltip(tip)
                            .disabled(!enabled)
                            .on_click(cx.listener({
                                let typed = typed.clone();
                                move |s, _, w, cx| {
                                    if Arc::ptr_eq(&generation, &s.connection_state.generation)
                                        && s.model_query.read(cx).value().trim() == typed
                                    {
                                        s.apply_model_query(Some(&target), w, cx)
                                    }
                                }
                            })),
                    ),
            )
            .when(!self.connection.is_empty(), |v| {
                v.child(muted(self.connection.clone(), cx))
            })
            .when(ambiguous, |v| {
                v.child(muted("有多个匹配项，请点选具体型号或连接。", cx))
            })
            .when(!hits.is_empty(), |v| {
                v.child(
                    div()
                        .w_full()
                        .min_h_0()
                        .h(px(hits.len().min(if short { 3 } else { 6 }) as f32 * 38.))
                        .child(self.model_rows(hits.clone(), true, cx)),
                )
            })
            .when(show_hint, |v| v.child(muted(hint, cx)))
            .when(manual, |v| {
                let token = self.connection_state.generation.clone();
                v.child(
                    Button::new("picker-manual")
                        .small()
                        .ghost()
                        .disabled(!ready)
                        .label("在当前服务使用输入的完整 ID")
                        .on_click(cx.listener(move |s, _, w, cx| {
                            if s.model_query.read(cx).value().trim() == typed {
                                s.use_model(typed.clone(), &token, w, cx)
                            }
                        })),
                )
            });
        #[cfg(feature = "native-runtime")]
        let area = self.picker_profiles(area, &search, short, cx);
        area
    }
}
