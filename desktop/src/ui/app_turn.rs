//! A single desktop target per turn. Discovery is local. Only an explicit row
//! selection can supply the candidate to the host's independent approval path.
use super::*;
use crate::desktop::control::{Candidate, discover};
use crate::host::apps::control::Mode as AppMode;
use uuid::Uuid;

pub(crate) struct Picker {
    owner: String,
    quick: Option<QuickReceiver>,
    mode: AppMode,
    pub(crate) id: Uuid,
    query: Entity<InputState>,
    _edit: Subscription,
    found: Option<Result<Vec<Candidate>>>,
    selected: Option<Candidate>,
}

// Choosing a different model invalidates an outstanding compact-window
// selection, even when the new model uses the same display name.
pub(crate) struct QuickReceiver {
    token: Uuid,
    endpoint: inference::Endpoint,
    generation: Arc<()>,
    model: String,
}

impl QuickReceiver {
    pub(crate) fn capture(app: &Workspace, token: Uuid) -> Result<Self> {
        app.check_quick_app_target(token)?;
        Ok(Self {
            token,
            endpoint: app.active_endpoint()?,
            generation: app.connection_state.generation.clone(),
            model: app.chosen.clone(),
        })
    }
}

// Names are ranking hints only. The row identity and the review always use
// the exact installed path, even if two applications advertise the same name.
fn system_name(row: &Candidate) -> Option<&'static str> {
    crate::desktop::Target::ALL
        .into_iter()
        .find(|t| t.bundle().eq_ignore_ascii_case(&row.bundle))
        .map(|t| t.label())
}

fn rank_mentions(rows: &mut [Candidate], question: &str) {
    let text = question
        .chars()
        .take(512)
        .collect::<String>()
        .to_lowercase();
    if text.is_empty() {
        return;
    }
    rows.sort_by_cached_key(|app| {
        let name = app.name.to_lowercase();
        let mentioned = (name.chars().count() >= 2 && text.contains(&name))
            || system_name(app).is_some_and(|label| text.contains(label));
        !mentioned
    });
}

impl Picker {
    pub(crate) fn selected_for(&self, app: &Workspace) -> Result<(&Candidate, AppMode)> {
        if !self.current_for(app) {
            return Err("会话、模型或权限已变化，请重新查找应用。".into());
        }
        self.selected
            .as_ref()
            .map(|app| (app, self.mode))
            .ok_or_else(|| "请先选择本轮要操作的应用。".into())
    }

    pub(crate) fn belongs_to(&self, thread: &str, token: Uuid) -> bool {
        self.owner == thread && self.quick.as_ref().is_some_and(|r| r.token == token)
    }

    pub(crate) fn current_for(&self, app: &Workspace) -> bool {
        self.quick.as_ref().is_some_and(|r| {
            self.owner == app.studio.quick.thread
                && app.chosen == r.model
                && app.studio.quick.token == Some(r.token)
                && Arc::ptr_eq(&app.connection_state.generation, &r.generation)
                && app
                    .active_endpoint()
                    .is_ok_and(|ep| r.endpoint.same_connection(&ep))
        })
    }

    pub(crate) fn selection(&self) -> Option<&Candidate> {
        self.selected.as_ref()
    }

    #[cfg(test)]
    pub(crate) fn fixture_rows(&mut self) {
        self.found = Some(Ok(vec![crate::desktop::control::fixture()]));
    }

    fn matches(&self, cx: &App) -> Vec<usize> {
        let Some(Ok(rows)) = &self.found else {
            return Vec::new();
        };
        let q = self.query.read(cx).value().trim().to_lowercase();
        rows.iter()
            .enumerate()
            .filter_map(|(index, row)| {
                (q.is_empty()
                    || row.name.to_lowercase().contains(&q)
                    || system_name(row).is_some_and(|label| label.contains(&q))
                    || row.bundle.to_ascii_lowercase().contains(&q)
                    || row.path.to_lowercase().contains(&q))
                .then_some(index)
            })
            .collect()
    }
}

impl Workspace {
    fn active_picker(&self) -> Option<&Picker> {
        self.studio.mac.app_picker.as_ref().filter(|p| {
            self.page == Page::Chat
                && self.local.is_some()
                && !self.linked()
                && p.owner == self.id()
        })
    }

    pub(crate) fn app_open(&self) -> bool {
        self.picker().is_some()
    }

    pub(crate) fn app_mode(&self) -> AppMode {
        self.picker().map(|p| p.mode).unwrap_or_default()
    }

    pub(crate) fn selected_app(&self) -> Option<&Candidate> {
        self.picker()?.selected.as_ref()
    }

    pub(crate) fn app_model_ready(&self) -> bool {
        self.local_host_tools() && self.launch_model_ready()
    }

    pub(crate) fn open_app_picker(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if self.page != Page::Chat
            || self.sending()
            || self.linked()
            || self.local.is_none()
            || self.archived
            || self.unread_draft
            || self.studio.quitting
        {
            return;
        }
        self.host.web_draft = None;
        self.notice.clear();
        self.scan_applications(self.id(), None, self.input.clone(), w, cx);
    }

    pub(super) fn app_button(&self, narrow: bool, cx: &Context<Self>) -> Button {
        tool(
            "application-turn",
            "app-window",
            "Computer Use · 本轮使用一个 Mac 应用",
        )
        .small()
        .rounded(px(10.))
        .h(px(33.))
        .when(!narrow, |b| b.label("应用"))
        .when(self.app_open() || self.app_active(), |b| b.primary())
        .disabled(self.sending() || self.unread_draft)
        .on_click(cx.listener(|s, _, w, cx| {
            if s.app_open() {
                s.studio.mac.app_picker = None;
                s.input.update(cx, |i, cx| i.focus(w, cx));
                s.notice.clear();
                cx.notify();
            } else {
                s.open_app_picker(w, cx);
            }
        }))
    }

    pub(super) fn app_strip(&self, w: &Window, cx: &Context<Self>) -> Option<Div> {
        let area = v_flex()
            .w_full()
            .min_w_0()
            .gap_1p5()
            .rounded(px(12.))
            .bg(cx.theme().accent)
            .px_3()
            .py_2();
        if let Some(active) = self.live_app() {
            let ticket = active.ticket;
            return Some(
                area.child(
                    h_flex()
                        .gap_2()
                        .child(
                            muted(
                                format!("{} · {} · 应用任务", active.name, active.mode.tag()),
                                cx,
                            )
                            .min_w_0()
                            .flex_1()
                            .truncate(),
                        )
                        .child(
                            Button::new("app-stop-now")
                                .small()
                                .label("立即停止")
                                .on_click(cx.listener(move |s, _, _, cx| s.stop_app(ticket, cx))),
                        ),
                )
                .child(
                    muted("停止不会撤回已执行的动作。也可从 Mini 菜单停止。", cx)
                        .text_size(px(12.)),
                ),
            );
        }
        let picker = self.picker()?;
        let id = picker.id;
        let selected = picker.selected.as_ref();
        let ready = self.app_model_ready();
        let title = selected
            .map_or("选择本轮应用", |c| c.name.as_str())
            .to_owned();
        let header = h_flex()
            .w_full()
            .gap_1()
            .min_w_0()
            .child(
                icon("app-window")
                    .size(px(15.))
                    .text_color(cx.theme().primary),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_size(px(13.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(title),
            )
            .when(!self.input.read(cx).value().trim().is_empty(), |r| {
                r.child(
                    Button::new("app-text-only")
                        .small()
                        .ghost()
                        .label("仅发文字")
                        .on_click(cx.listener(move |s, _, w, cx| {
                            if s.picker().is_some_and(|p| p.id == id) && !s.sending() {
                                s.submit_reviewed(false, w, cx, None, Delivery::Text);
                            }
                        })),
                )
            })
            .when(selected.is_some() && !ready, |r| {
                r.child(
                    Button::new("app-model")
                        .small()
                        .label("选择本机模型")
                        .on_click(cx.listener(|s, _, w, cx| s.open_model_picker(w, cx))),
                )
            })
            .child(
                tool(
                    "app-rescan",
                    if selected.is_some() {
                        "chevron-down"
                    } else {
                        "rotate-cw"
                    },
                    if selected.is_some() {
                        "更换应用"
                    } else {
                        "重新查找"
                    },
                )
                .small()
                .on_click(cx.listener(move |s, _, w, cx| {
                    if s.picker().is_some_and(|p| p.id == id) {
                        s.open_app_picker(w, cx);
                    }
                })),
            );
        let visible = if w.viewport_size().height < px(620.) {
            2
        } else {
            4
        };
        Some(
            area.child(header)
                .child(self.picker_body(ready, visible, cx)?),
        )
    }
}

impl AppChooser for Workspace {
    fn picker(&self) -> Option<&Picker> {
        self.active_picker()
    }
    fn slot(&mut self) -> &mut Option<Picker> {
        &mut self.studio.mac.app_picker
    }
    fn can_choose(&self, _: &App) -> bool {
        !self.sending()
    }
    fn focus_composer(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        self.input.update(cx, |i, cx| i.focus(w, cx));
        self.notice.clear();
        cx.notify();
    }
    fn show_visual(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        self.app_visual_handoff(w, cx);
    }
}

// Both composers use the same local discovery, exact candidate identities,
// search, mode policy and review hints. The query and selection are per window.
pub(crate) trait AppChooser: Sized + 'static {
    fn picker(&self) -> Option<&Picker>;
    fn slot(&mut self) -> &mut Option<Picker>;
    fn can_choose(&self, cx: &App) -> bool;
    fn focus_composer(&mut self, w: &mut Window, cx: &mut Context<Self>);
    fn show_visual(&mut self, w: &mut Window, cx: &mut Context<Self>);

    fn scan_applications(
        &mut self,
        owner: String,
        quick: Option<QuickReceiver>,
        input: Entity<TextareaState>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let id = Uuid::new_v4();
        let query = cx.new(|cx| InputState::new(w, cx).placeholder("搜索应用名称或标识符"));
        let edit = cx.subscribe(&query, |_, _, event, cx| {
            if matches!(event, InputEvent::Change) {
                cx.notify();
            }
        });
        query.update(cx, |q, cx| q.focus(w, cx));
        *self.slot() = Some(Picker {
            owner,
            quick,
            mode: AppMode::default(),
            id,
            query,
            _edit: edit,
            found: None,
            selected: None,
        });
        let work = cx.background_spawn(async move { discover() });
        cx.spawn(async move |this, cx| {
            let mut rows = work.await;
            let _ = this.update(cx, |s, cx| {
                if let Some(p) = s.slot().as_mut()
                    && p.id == id
                {
                    if let Ok(rows) = &mut rows {
                        rank_mentions(rows, &input.read(cx).value());
                    }
                    p.found = Some(rows);
                    cx.notify();
                }
            });
        })
        .detach();
        cx.notify();
    }

    fn choose_candidate(&mut self, id: Uuid, index: usize, w: &mut Window, cx: &mut Context<Self>) {
        let Some(p) = self.picker() else { return };
        if !self.can_choose(cx)
            || p.id != id
            || p.selected.is_some()
            || !p.matches(cx).contains(&index)
        {
            return;
        }
        let Some(Ok(rows)) = &p.found else { return };
        let Some(target) = rows.get(index).cloned() else {
            return;
        };
        if let Some(picker) = self.slot().as_mut() {
            picker.selected = Some(target);
            self.focus_composer(w, cx);
        }
    }

    fn picker_body(&self, ready: bool, visible: usize, cx: &Context<Self>) -> Option<Div> {
        let picker = self.picker()?;
        let id = picker.id;
        let area = v_flex().w_full().min_w_0().gap_1p5();
        let selected = picker.selected.as_ref();
        if let Some(target) = selected {
            let mode = picker.mode;
            let switches = h_flex()
                .gap_1()
                .flex_wrap()
                .children(AppMode::ALL.into_iter().map(|choice| {
                    Button::new(match choice {
                        AppMode::Guide => "app-guide",
                        AppMode::Preview => "app-preview",
                        AppMode::Background => "app-background",
                        AppMode::Assisted => "app-assisted",
                    })
                    .small()
                    .label(choice.tag())
                    .when(mode == choice, |b| b.primary())
                    .on_click(cx.listener(move |s, _, w, cx| {
                        if s.can_choose(cx)
                            && s.picker()
                                .is_some_and(|p| p.id == id && p.selected.is_some())
                            && let Some(p) = s.slot().as_mut()
                        {
                            p.mode = choice;
                            s.focus_composer(w, cx);
                        }
                    }))
                }))
                .child(
                    Button::new("app-visual-handoff")
                        .small()
                        .ghost()
                        .label("看图定位")
                        .tooltip("切换到视觉定位，仅预览你选择的图片")
                        .on_click(cx.listener(move |s, _, w, cx| {
                            if s.can_choose(cx)
                                && s.picker()
                                    .is_some_and(|p| p.id == id && p.selected.is_some())
                            {
                                s.show_visual(w, cx);
                            }
                        })),
                );
            let ax = mode == AppMode::Guide || crate::desktop::control::accessibility_enabled();
            let area = area
                .child(muted(target.path.clone(), cx).truncate().text_size(px(12.)))
                .child(switches)
                .child(muted(mode.hint(), cx).text_size(px(12.)));
            let hint = if !ready {
                Some("请先选择本机模型。操作应用需要支持工具调用。")
            } else if !ax {
                Some(
                    "读取或操作控件需在「系统设置 → 隐私与安全性 → 辅助功能」允许 CMspark Native。",
                )
            } else {
                None
            };
            return Some(area.children(hint.map(|text| muted(text, cx).text_size(px(12.)))));
        }
        let area = area.child(
            Input::new(&picker.query)
                .small()
                .cleanable(true)
                .aria_label("搜索本机应用"),
        );
        let indices = picker.matches(cx);
        match &picker.found {
            None => return Some(area.child(muted("正在查找已安装的应用…", cx))),
            Some(Err(err)) => return Some(area.child(muted(err.clone(), cx))),
            Some(Ok(rows)) if rows.is_empty() => {
                return Some(area.child(muted("未发现可用的应用，请检查应用程序目录。", cx)));
            }
            Some(Ok(_)) => {}
        };
        if indices.is_empty() {
            return Some(area.child(muted("没有匹配的应用，试试英文名称或标识符。", cx)));
        }
        let count = indices.len();
        let list = uniform_list(
            "application-results",
            count,
            cx.processor(move |s, range: std::ops::Range<usize>, _, cx| {
                let Some(Picker {
                    id: current,
                    found: Some(Ok(rows)),
                    ..
                }) = s.picker()
                else {
                    return Vec::new();
                };
                if *current != id {
                    return Vec::new();
                }
                range
                    .filter_map(|n| {
                        let index = *indices.get(n)?;
                        let row = rows.get(index)?;
                        let label = format!("{} · {}", row.name, row.path);
                        Some(
                            Button::new(("application-choice", index))
                                .small()
                                .ghost()
                                .flex_none()
                                .w_full()
                                .h(px(36.))
                                .justify_start()
                                .accessibility_label(label.clone())
                                .tooltip(label)
                                .child(
                                    div()
                                        .min_w_0()
                                        .truncate()
                                        .text_size(px(13.))
                                        .child(row.name.clone()),
                                )
                                .child(
                                    muted(row.bundle.clone(), cx)
                                        .flex_1()
                                        .min_w_0()
                                        .truncate()
                                        .text_size(px(11.)),
                                )
                                .on_click(cx.listener(move |s, _, w, cx| {
                                    s.choose_candidate(id, index, w, cx)
                                })),
                        )
                    })
                    .collect()
            }),
        )
        .w_full()
        .h(px(visible.min(count) as f32 * 36.));
        Some(area.child(list))
    }
}

#[cfg(test)]
mod tests {
    use super::AppChooser;
    use crate::{Store, store::private_test_dir, tests::fixture};
    use gpui_kit::{AppContext, TestAppContext, test::TestWindowExt};
    use uuid::Uuid;

    #[test]
    fn chinese_system_name_surfaces_the_candidate_without_selecting_it() {
        let mut rows = [
            crate::desktop::control::fixture(),
            crate::desktop::control::fixture(),
        ];
        rows[1].name = "Calculator".into();
        rows[1].bundle = "com.apple.calculator".into();
        super::rank_mentions(&mut rows, "打开计算器");
        assert_eq!(rows[0].name, "Calculator");
    }

    #[gpui_kit::test]
    fn application_is_explicit_and_does_not_survive_a_change_of_mode_or_thread(
        cx: &mut TestAppContext,
    ) {
        for small in [true, false] {
            let (win, app) = fixture(cx, small);
            cx.update_window(win, |_, w, cx| {
                app.update(cx, |s, cx| {
                    s.set_input("用 Computer Use 打开计算器".to_owned(), w, cx);
                    s.submit(false, w, cx);
                    assert!(s.app_open() && !s.sending() && !s.web_open());
                    assert_eq!(s.count(), 0);
                    assert!(s.selected_app().is_none());
                    let id = s.picker().unwrap().id;
                    let row = crate::desktop::control::fixture();
                    let p = s.studio.mac.app_picker.as_mut().unwrap();
                    p.found = Some(Ok(vec![row.clone()]));
                    p.query
                        .update(cx, |q, cx| q.set_value("不会匹配的应用", w, cx));
                    s.choose_candidate(id, 0, w, cx);
                    assert!(s.selected_app().is_none());
                    s.picker()
                        .unwrap()
                        .query
                        .clone()
                        .update(cx, |q, cx| q.set_value("演示", w, cx));
                    s.choose_candidate(Uuid::new_v4(), 0, w, cx);
                    assert!(s.selected_app().is_none());
                    s.choose_candidate(id, 0, w, cx);
                    assert_eq!(s.selected_app(), Some(&row));
                    assert!(!s.host.tools);
                    cx.notify();
                });
                w.render_frame(cx);
                for (id, mode) in [
                    ("app-guide", super::AppMode::Guide),
                    ("app-preview", super::AppMode::Preview),
                    ("app-background", super::AppMode::Background),
                    ("app-assisted", super::AppMode::Assisted),
                ] {
                    assert!(w.find(id).visible());
                    w.click(id, cx);
                    w.render_frame(cx);
                    assert_eq!(app.read(cx).app_mode(), mode);
                }
                w.click("web-turn", cx);
                assert!(app.read(cx).web_open());
                assert!(!app.read(cx).app_open());
                w.render_frame(cx);
                w.click("application-turn", cx);
                assert!(!app.read(cx).web_open());
                assert!(app.read(cx).app_open());
                assert!(app.read(cx).selected_app().is_none());
                app.update(cx, |s, cx| {
                    assert_eq!(
                        s.input.read(cx).value().as_str(),
                        "用 Computer Use 打开计算器"
                    );
                    s.studio.mac.app_review = Some(Uuid::new_v4());
                    s.fresh(w, cx);
                    assert!(s.studio.mac.app_review.is_none() && !s.app_open());
                    assert!(!s.sending());
                });
            })
            .unwrap();
        }
    }

    #[gpui_kit::test]
    fn app_visual_handoff_clears_control_selection_and_does_not_send_the_chat(
        cx: &mut TestAppContext,
    ) {
        let (win, app) = fixture(cx, true);
        cx.update_window(win, |_, w, cx| {
            app.update(cx, |s, cx| {
                s.set_input("仅原对话保留的文字".into(), w, cx);
                s.open_app_picker(w, cx);
                s.studio.mac.app_picker.as_mut().unwrap().selected =
                    Some(crate::desktop::control::fixture());
            });
            w.render_frame(cx);
            w.click("app-visual-handoff", cx);
            w.render_frame(cx);
            let s = app.read(cx);
            assert!(s.page == crate::Page::Settings && !s.app_open() && !s.sending());
            assert_eq!(s.input.read(cx).value().as_str(), "仅原对话保留的文字");
            assert_eq!(w.find("dexter-open").label(), Some("关闭并清空图片"));
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn retry_recovers_only_the_request_never_the_app_or_actions(cx: &mut TestAppContext) {
        let (win, app) = fixture(cx, false);
        let dir = private_test_dir();
        let body = "查看可用的按钮";
        let thread = {
            let mut db = Store::open(dir.path()).unwrap();
            let req = db.begin_app(body).unwrap();
            assert!(db.stop_thread(db.selected).unwrap());
            assert!(req.cancel.load(std::sync::atomic::Ordering::Acquire));
            db.selected
        };
        cx.update_window(win, |_, w, cx| {
            app.update(cx, |s, cx| {
                let mut db = Store::open(dir.path()).unwrap();
                db.select(thread).unwrap();
                assert!(db.lines.last().unwrap().desktop_app);
                assert!(db.begin(body, true).is_err());
                s.local = Some(db);
                s.choose(&thread.to_string(), w, cx);
            });
            w.render_frame(cx);
            assert_eq!(w.find("retry").label(), Some("重新编辑应用任务"));
            w.click("retry", cx);
            w.render_frame(cx);
            let s = app.read(cx);
            assert_eq!(s.input.read(cx).value().as_str(), body);
            assert!(s.app_open() && !s.sending() && !s.web_open());
            assert!(s.selected_app().is_none());
            assert_eq!(s.count(), 2);
        })
        .unwrap();
    }
}
