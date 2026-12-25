//! The compact editor owns this picker; the desktop host owns execution.
use super::*;
use crate::ui::app_turn::{AppChooser, Picker, QuickReceiver};

impl AppChooser for Overlay {
    fn picker(&self) -> Option<&Picker> {
        self.app_picker
            .as_ref()
            .filter(|p| self.quick && p.belongs_to(&self.thread, self.token))
    }

    fn slot(&mut self) -> &mut Option<Picker> {
        &mut self.app_picker
    }

    fn can_choose(&self, cx: &App) -> bool {
        self.can_plan(cx)
            && self.models.is_none()
            && self.workspace.upgrade().is_some_and(|owner| {
                let app = owner.read(cx);
                self.picker().is_some_and(|p| p.current_for(app))
                    && app.check_quick_app_target(self.token).is_ok()
            })
    }

    fn focus_composer(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        self.input.update(cx, |i, cx| i.focus(w, cx));
        self.error.clear();
        cx.notify();
    }

    fn show_visual(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        let Some(owner) = self.workspace.upgrade() else {
            return;
        };
        let main = owner.read(cx).studio.main_handle;
        let opened = main
            .update(cx, |_, window, cx| {
                owner.update(cx, |s, cx| {
                    if !s.can_leave_main_page(cx) || !s.open_app_visual_preview(window, cx) {
                        return false;
                    }
                    menu::raise(window, cx);
                    true
                })
            })
            .unwrap_or(false);
        if opened {
            self.app_picker = None;
            self.error.clear();
        } else {
            self.error = "请先在主窗口完成当前任务，再打开视觉定位。".into();
        }
        cx.notify();
    }
}

impl Overlay {
    pub(super) fn open_quick_app_picker(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if !self.can_plan(cx) || self.models.is_some() {
            return;
        }
        let Some(owner) = self.workspace.upgrade() else {
            return;
        };
        let s = owner.read(cx);
        if s.studio.quick.thread != self.thread {
            return;
        }
        let receiver = match QuickReceiver::capture(s, self.token) {
            Ok(r) => r,
            Err(e) => {
                self.error = e;
                cx.notify();
                return;
            }
        };
        self.error.clear();
        self.scan_applications(
            self.thread.clone(),
            Some(receiver),
            self.input.clone(),
            w,
            cx,
        );
    }

    pub(super) fn quick_app_strip(&self, w: &Window, cx: &Context<Self>) -> Option<Div> {
        let picker = self.picker()?;
        let ready = picker.current_for(self.workspace.upgrade()?.read(cx));
        let id = picker.id;
        let title = picker
            .selection()
            .map_or("选择本轮应用", |app| &app.name)
            .to_owned();
        let header = h_flex()
            .w_full()
            .min_w_0()
            .gap_1()
            .flex_none()
            .child(icon("app-window"))
            .child(
                div()
                    .min_w_0()
                    .flex_1()
                    .truncate()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_size(px(13.))
                    .child(title),
            )
            .child(
                Button::new("quick-app-rescan")
                    .small()
                    .ghost()
                    .label(if picker.selection().is_some() {
                        "更换"
                    } else {
                        "重新查找"
                    })
                    .on_click(cx.listener(move |s, _, w, cx| {
                        if s.picker().is_some_and(|p| p.id == id) {
                            s.open_quick_app_picker(w, cx);
                        }
                    })),
            )
            .child(
                Button::new("quick-app-cancel")
                    .small()
                    .ghost()
                    .icon(icon("x"))
                    .tooltip("取消应用操作")
                    .accessibility_label("取消应用操作")
                    .on_click(cx.listener(move |s, _, w, cx| {
                        if !s.waiting && s.picker().is_some_and(|p| p.id == id) {
                            s.app_picker = None;
                            s.focus_composer(w, cx);
                        }
                    })),
            );
        let visible = if w.viewport_size().height < px(480.) {
            2
        } else {
            4
        };
        let content = if ready {
            self.picker_body(true, visible, cx)?
        } else {
            div()
                .text_size(px(13.))
                .child("接收模型或应用权限已变化，请重新查找应用。")
        }
        .flex_none();
        Some(
            v_flex()
                .flex_1()
                .min_h_0()
                .min_w_0()
                .w_full()
                .gap_1p5()
                .rounded(px(12.))
                .bg(cx.theme().accent)
                .px_2()
                .py_2()
                .child(header)
                .child(
                    v_flex()
                        .id((
                            "quick-app-content",
                            gpui_kit::hash(&(id, picker.selection().is_some())) as usize,
                        ))
                        .flex_1()
                        .min_h_0()
                        .overflow_y_scroll()
                        .child(content),
                ),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::{AppChooser, Event, Overlay, Workspace};
    use gpui_kit::{
        AnyWindowHandle, AppContext, Entity, TestAppContext, base::Root, test::TestWindowExt,
    };
    use serde_json::{Value, json};
    use std::{
        io::Write,
        sync::Arc,
        time::{Duration, Instant},
    };

    fn quick_window(
        cx: &mut TestAppContext,
        base: &str,
    ) -> (
        AnyWindowHandle,
        Entity<Workspace>,
        AnyWindowHandle,
        Entity<Overlay>,
    ) {
        let (main, app) = crate::tests::fixture(cx, false);
        cx.update_window(main, |_, w, cx| {
            app.update(cx, |s, cx| {
                s.base
                    .update(cx, |b, cx| b.set_value(base.to_owned(), w, cx));
                s.model.update(cx, |b, cx| b.set_value("quick-mac", w, cx));
                s.settings(true, w, cx);
                let receiver = s.current_receiver().unwrap();
                s.local
                    .as_ref()
                    .unwrap()
                    .grant_receiver_category(
                        &receiver,
                        crate::store::taints::DataCategory::LocalFilesDisclosure,
                    )
                    .unwrap();
                s.set_input("主窗口草稿".into(), w, cx);
                s.studio.quick.draft = "用 Computer Use 打开演示应用".into();
                crate::mini::chat::open(s, cx);
            })
        })
        .unwrap();
        cx.run_until_parked();
        let window = app.read_with(cx, |s, _| s.studio.quick.window.unwrap());
        let editor = cx
            .update_window(window, |_, w, cx| {
                w.render_frame(cx);
                let editor = Root::read(w, cx)
                    .view()
                    .clone()
                    .downcast::<Overlay>()
                    .unwrap();
                w.click("quick-app", cx);
                editor
            })
            .unwrap();
        cx.run_until_parked();
        cx.update_window(window, |_, w, cx| {
            editor.update(cx, |s, cx| {
                assert!(s.picker().is_some(), "{}", s.error);
                s.app_picker.as_mut().unwrap().fixture_rows();
                cx.notify();
            });
            w.render_frame(cx);
        })
        .unwrap();
        (main, app, window, editor)
    }

    #[gpui_kit::test]
    fn changed_model_cannot_inherit_quick_app_selection(cx: &mut TestAppContext) {
        let (_, app, window, editor) = quick_window(cx, "http://127.0.0.1:1");
        cx.update_window(window, |_, w, cx| {
            editor.update(cx, |s, cx| {
                let id = s.picker().unwrap().id;
                app.update(cx, |ws, _| ws.chosen = "other".into());
                s.choose_candidate(id, 0, w, cx);
                assert!(s.picker().unwrap().selection().is_none());
                app.update(cx, |ws, _| ws.chosen = "quick-mac".into());
                s.choose_candidate(id, 0, w, cx);
                assert!(s.picker().unwrap().selection().is_some());
                let picker = s.picker().unwrap();
                app.update(cx, |ws, _| {
                    let endpoint = ws.active_endpoint().unwrap();
                    assert!(ws.quick_app_plan(&endpoint, picker).is_ok());
                    ws.connection_state.generation = Arc::new(());
                    assert!(ws.quick_app_plan(&endpoint, picker).is_err());
                    assert!(!ws.app_open() && !ws.sending());
                })
            });
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn quick_application_turn_requires_its_own_approval_and_keeps_main_draft(
        cx: &mut TestAppContext,
    ) {
        let (base, server) = crate::inference::tests::serve(|socket, _, body| {
            let req: Value = serde_json::from_slice(&body).unwrap();
            assert_eq!(req["model"], "quick-mac");
            assert_eq!(req["tools"].as_array().unwrap().len(), 1);
            assert_eq!(req["tools"][0]["function"]["name"], "desktop_app");
            assert!(
                !req.to_string().contains("主窗口草稿") && !req.to_string().contains("/fixture/")
            );
            let call = json!({"type":"function","id":"open-1","function":{"name":"desktop_app","arguments":"{\"action\":\"open\"}"}});
            let response=json!({"choices":[{"finish_reason":"tool_calls","message":{"role":"assistant","content":"","tool_calls":[call]}}]}).to_string();
            write!(socket,"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{response}",response.len()).unwrap()
        });
        let (main, app, window, editor) = quick_window(cx, &base);
        let (tx, rx) = async_channel::bounded(16);
        cx.update_window(window, |_, w, cx| {
            app.update(cx, |ws, _| ws.tx = tx);
            w.click(("application-choice", 0usize), cx);
            w.render_frame(cx);
            assert!(editor.read(cx).picker().unwrap().selection().is_some());
            assert!(w.find("app-guide").visible());
            w.click("overlay-send", cx);
            assert!(
                editor.read(cx).error.is_empty(),
                "{}",
                editor.read(cx).error
            );
            let ws = app.read(cx);
            assert!(ws.live_app().is_some() && ws.studio.quick.running(ws.local.as_ref().unwrap()));
        })
        .unwrap();
        let next = || {
            let start = Instant::now();
            loop {
                if let Ok(e) = rx.try_recv() {
                    break e;
                }
                assert!(start.elapsed() < Duration::from_secs(4));
                std::thread::sleep(Duration::from_millis(1));
            }
        };
        let first = next();
        assert!(matches!(first, Event::App(_)));
        cx.update_window(main, |_, w, cx| {
            app.update(cx, |ws, cx| ws.receive(first, w, cx))
        })
        .unwrap();
        cx.run_until_parked();
        assert!(cx.pending_prompt().unwrap().1.contains("演示应用"));
        cx.simulate_prompt_answer("停止");
        cx.executor().advance_clock(Duration::from_millis(100));
        cx.run_until_parked();
        cx.update_window(main, |_, w, cx| {
            app.update(cx, |ws, cx| {
                let receipt = next();
                assert!(matches!(
                    receipt,
                    Event::ToolReceipt(_, _, crate::store::diagnostics::Outcome::Denied, _)
                ));
                ws.receive(receipt, w, cx);
                let result = next();
                assert!(matches!(result,Event::Done(_,Err(ref msg)) if msg.contains("未批准")));
                ws.receive(result, w, cx);
                assert!(ws.live_app().is_none() && ws.studio.mac.app_review.is_none());
                let db = ws.local.as_ref().unwrap();
                assert_eq!(db.selected, 0);
                assert!(!ws.studio.quick.running(db));
                assert_eq!(ws.input.read(cx).value().as_str(), "主窗口草稿");
            })
        })
        .unwrap();
        server.join().unwrap();
    }
}
