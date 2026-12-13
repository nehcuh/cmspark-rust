//! Local-only review. No model, extension request, reminder or automation runs.
use crate::{Result, Workspace, store::host_activity::MiniTodo};
use gpui_kit::{
    component::{
        ActiveTheme,
        button::{Button, ButtonVariants},
        h_flex,
        input::{Input, InputState},
        v_flex,
    },
    prelude::FluentBuilder,
    *,
};
use std::sync::Arc;
use zeroize::Zeroizing;

struct Review {
    workspace: WeakEntity<Workspace>,
    title: Entity<InputState>,
    draft: Option<(MiniTodo, Arc<RenderImage>)>,
    error: String,
    saved: bool,
}

fn preview(draft: MiniTodo) -> Result<(MiniTodo, Arc<RenderImage>)> {
    let mut image = image::load_from_memory_with_format(draft.png(), image::ImageFormat::Png)
        .map_err(|_| "无法预览截图，请重新框选。")?
        .thumbnail(880, 300)
        .to_rgba8();
    for pixel in image.pixels_mut() {
        pixel.0.swap(0, 2);
    }
    Ok((
        draft,
        Arc::new(RenderImage::new([image::Frame::new(image)])),
    ))
}

fn suggestion(text: &str) -> String {
    text.lines()
        .map(str::trim)
        .find(|s| !s.is_empty())
        .unwrap_or_default()
        .chars()
        .filter(|c| !c.is_control())
        .take(100)
        .collect()
}

pub(super) fn open(s: &mut Workspace, png: Zeroizing<Vec<u8>>, cx: &mut Context<Workspace>) {
    if s.studio.quitting || s.studio.migration.busy() {
        return;
    }
    let Some((revision, _, language)) = s.local.as_ref().and_then(|db| db.window_settings()) else {
        s.notice = "本机待办暂不可用。".into();
        cx.notify();
        return;
    };
    let worker = s.mini_worker();
    let workspace = cx.weak_entity();
    let opts = WindowOptions {
        kind: WindowKind::Floating,
        titlebar: Some(TitlebarOptions {
            title: Some("CMspark · 提取待办".into()),
            ..Default::default()
        }),
        window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
            None,
            size(px(484.), px(558.)),
            cx,
        ))),
        window_min_size: Some(size(px(400.), px(430.))),
        ..Default::default()
    };
    let opened = gpui_kit::open_window(opts, cx, move |w, cx| {
        cx.new(|cx: &mut Context<Review>| {
            let view = Review::new(workspace, w, cx);
            cx.spawn_in(w, async move |this, cx| {
                let prepared = cx
                    .background_executor()
                    .spawn(async move {
                        // Keep the shared worker slot until Vision actually returns,
                        // even if the user has closed the review in the meantime.
                        let _worker = worker?;
                        preview(MiniTodo::prepare(png, revision, &language)?)
                    })
                    .await;
                let _ = this.update_in(cx, |view, w, cx| {
                    if !view.live(cx) {
                        w.remove_window();
                        return;
                    }
                    match prepared {
                        Ok(item) => view.display(item, w, cx),
                        Err(error) => view.error = error,
                    }
                    cx.notify();
                });
            })
            .detach();
            view
        })
    });
    cx.spawn(async move |this, cx| match opened.await {
        Ok((handle, view)) => {
            let _ = handle.update(cx, |_, w, cx| {
                if view.read(cx).live(cx) {
                    crate::menu::raise(w, cx)
                } else {
                    w.remove_window();
                }
            });
        }
        Err(_) => {
            let _ = this.update(cx, |s, cx| {
                s.notice = "无法打开待办核对窗口。".into();
                cx.notify();
            });
        }
    })
    .detach();
}

impl Review {
    fn new(workspace: WeakEntity<Workspace>, w: &mut Window, cx: &mut Context<Self>) -> Self {
        let title = cx.new(|cx| InputState::new(w, cx).placeholder("输入要完成的事项"));
        if let Some(owner) = workspace.upgrade() {
            cx.observe_in(&owner, w, |_, owner, w, cx| {
                if owner.read(cx).studio.quitting || owner.read(cx).studio.migration.busy() {
                    w.remove_window();
                }
            })
            .detach();
        }
        Self {
            workspace,
            title,
            draft: None,
            error: String::new(),
            saved: false,
        }
    }
    fn live(&self, cx: &App) -> bool {
        self.workspace.upgrade().is_some_and(|owner| {
            let s = owner.read(cx);
            !s.studio.quitting && !s.studio.migration.busy() && s.local.is_some()
        })
    }
    fn display(
        &mut self,
        item: (MiniTodo, Arc<RenderImage>),
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let value = suggestion(item.0.text());
        self.title.update(cx, |input, cx| {
            input.set_value(value, w, cx);
            input.focus(w, cx);
        });
        self.draft = Some(item);
    }
    fn save(&mut self, _: &ClickEvent, _: &mut Window, cx: &mut Context<Self>) {
        let Some((draft, _)) = &self.draft else {
            return;
        };
        let title = self.title.read(cx).value();
        let result = (|| -> Result<()> {
            if title.trim().is_empty()
                || title.encode_utf16().count() > 300
                || title.contains(char::is_control)
            {
                return Err("请填写不超过 300 个字符的单行标题。".into());
            }
            let owner = self
                .workspace
                .upgrade()
                .filter(|_| self.live(cx))
                .ok_or("工作区已关闭。")?;
            let db = owner.read(cx).local.as_ref().ok_or("本机待办不可用。")?;
            draft.save(db, title.trim())
        })();
        match result {
            Ok(()) => {
                self.draft = None;
                self.saved = true;
                self.error.clear();
            }
            Err(error) => self.error = error,
        }
        cx.notify();
    }
}

impl Render for Review {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let muted = theme.muted_foreground;
        let mut panel = v_flex()
            .size_full()
            .p_4()
            .gap_3()
            .bg(theme.background)
            .text_color(theme.foreground)
            .text_size(px(14.))
            .child(
                h_flex()
                    .justify_between()
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_size(px(17.))
                            .child("我的待办"),
                    )
                    .child(div().text_size(px(12.)).text_color(muted).child(
                        if cfg!(target_os = "macos") {
                            "仅在本机识别"
                        } else {
                            "手动核对 · 本机保存"
                        },
                    )),
            );
        #[cfg(target_os = "macos")]
        {
            panel = panel.on_action(|_: &crate::CloseWorkspace, w, _| w.remove_window());
        }
        if let Some((draft, image)) = &self.draft {
            let caption = || div().text_color(muted).text_size(px(12.));
            let text = if draft.text().is_empty() {
                "未识别到文字，可手动填写标题。"
            } else {
                draft.text()
            };
            let note = if cfg!(target_os = "macos") {
                "截图和识别文字会保存在本机，可从个人待办查看。不会自动执行或设置提醒。"
            } else {
                "确认后会在本机保存截图和待办标题。不会发送截图或自动执行。"
            };
            let content = v_flex()
                .flex_1()
                .min_h_0()
                .gap_2()
                .child(
                    div()
                        .w_full()
                        .h(px(140.))
                        .rounded(px(10.))
                        .bg(theme.muted)
                        .overflow_hidden()
                        .child(img(image.clone()).size_full()),
                )
                .child(caption().child("识别文字"))
                .child(
                    div()
                        .id("mini-todo-text")
                        .flex_1()
                        .min_h_0()
                        .overflow_y_scroll()
                        .child(text.to_owned()),
                );
            panel = panel
                .child(content)
                .child(
                    v_flex()
                        .gap_1()
                        .child("待办标题")
                        .child(Input::new(&self.title)),
                )
                .child(caption().child(note));
        } else if self.saved {
            panel = panel.child(
                v_flex()
                    .id("mini-todo-saved")
                    .test_support()
                    .flex_1()
                    .justify_center()
                    .gap_2()
                    .child(
                        div()
                            .text_color(theme.success)
                            .child("已保存到「我的待办」"),
                    )
                    .child(
                        div()
                            .font_weight(FontWeight::MEDIUM)
                            .child(self.title.read(cx).value().trim().to_owned()),
                    ),
            );
        } else {
            panel = panel.child(
                v_flex()
                    .flex_1()
                    .justify_center()
                    .items_center()
                    .gap_2()
                    .child(if self.error.is_empty() {
                        "正在识别截图…"
                    } else {
                        "未保存截图"
                    }),
            );
        }
        panel
            .when(!self.error.is_empty(), |p| {
                p.child(div().text_color(theme.danger).child(self.error.clone()))
            })
            .child(
                h_flex()
                    .justify_end()
                    .gap_2()
                    .child(
                        Button::new("mini-todo-close")
                            .ghost()
                            .label(if self.saved { "完成" } else { "取消" })
                            .on_click(cx.listener(|_, _, w, _| w.remove_window())),
                    )
                    .when(self.saved, |row| {
                        row.child(
                            Button::new("mini-todo-open")
                                .primary()
                                .label("查看待办")
                                .on_click(cx.listener(|s, _, w, cx| {
                                    if s.live(cx)
                                        && s.workspace.update(cx, super::tasks::show_saved).is_ok()
                                    {
                                        w.remove_window();
                                    }
                                })),
                        )
                    })
                    .when(self.draft.is_some(), |row| {
                        row.child(
                            Button::new("mini-todo-save")
                                .primary()
                                .label("保存待办")
                                .on_click(cx.listener(Self::save)),
                        )
                    }),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::{MiniTodo, Review, preview};
    use gpui_kit::{AppContext, TestAppContext, base::Root, px, size, test::TestWindowExt};
    use serde_json::json;

    #[cfg(target_os = "macos")]
    #[gpui_kit::test]
    #[ignore = "recognize a Rust-generated bitmap with local Vision"]
    fn synthetic_vision_mini_todo_opens_and_cancels_without_writing(cx: &mut TestAppContext) {
        let (main, app) = crate::tests::fixture(cx, false);
        let png = zeroize::Zeroizing::new(MiniTodo::fixture(0, "").png().to_vec());
        cx.update(|cx| {
            app.update(cx, |s, cx| {
                let config = json!({
                    "id":"language", "type":"activity.configure",
                    "expected_revision":0, "patch":{"ocr_language":"en-US"}
                });
                let configured = s.local.as_ref().unwrap().host_activity(&config, || true);
                assert_eq!(configured["ok"], true);
                super::open(s, png, cx);
            })
        });
        cx.run_until_parked();
        let review = cx.windows().into_iter().find(|h| *h != main).unwrap();
        review
            .update(cx, |_, w, cx| {
                w.render_frame(cx);
                assert!(w.find("mini-todo-save").visible());
                w.click("mini-todo-close", cx);
            })
            .unwrap();
        cx.run_until_parked();
        assert_eq!(cx.windows(), vec![main]);
        let state = app.read_with(cx, |s, _| {
            s.local
                .as_ref()
                .unwrap()
                .host_activity(&json!({"id":"preview","type":"activity.state"}), || true)
        });
        assert_eq!(state["state"]["sources"], json!([]));
        assert_eq!(state["state"]["todos"], json!([]));
    }

    #[gpui_kit::test]
    fn mini_todo_review_cancels_or_saves_the_edited_title_only_on_click(cx: &mut TestAppContext) {
        let (_main, app) = crate::tests::fixture(cx, true);
        let state = |cx: &TestAppContext| {
            app.read_with(cx, |s, _| {
                let req = json!({"id":"preview","type":"activity.state"});
                s.local.as_ref().unwrap().host_activity(&req, || true)["state"].clone()
            })
        };
        for save in [false, true] {
            let mut view = None;
            let owner = app.downgrade();
            let handle = cx.open_window(size(px(400.), px(430.)), |w, cx| {
                let app = cx.new(|cx| Review::new(owner, w, cx));
                view = Some(app.clone());
                Root::new(app, w, cx)
            });
            let view = view.unwrap();
            cx.run_until_parked();
            cx.update_window(handle.into(), |_, w, cx| {
                view.update(cx, |s, cx| {
                    s.display(
                        preview(MiniTodo::fixture(0, "  明天提交  \n完整的原文")).unwrap(),
                        w,
                        cx,
                    );
                    assert_eq!(s.title.read(cx).value().as_str(), "明天提交");
                    s.title
                        .update(cx, |input, cx| input.set_value("核对发票", w, cx));
                    cx.notify();
                });
            })
            .unwrap();
            cx.run_until_parked();
            assert_eq!(state(cx)["sources"], json!([]));
            cx.update_window(handle.into(), |_, w, cx| {
                w.render_frame(cx);
                for id in ["mini-todo-close", "mini-todo-save"] {
                    let button = w.find(id);
                    assert!(button.visible() && button.bounds().bottom() <= px(430.));
                }
                if save {
                    w.click("mini-todo-save", cx);
                    assert!(view.read(cx).saved && view.read(cx).draft.is_none());
                    w.render_frame(cx);
                    assert!(w.find("mini-todo-saved").visible());
                }
                w.click("mini-todo-close", cx);
            })
            .unwrap();
            cx.run_until_parked();
            if !save {
                assert_eq!(state(cx)["todos"], json!([]));
            }
        }
        assert_eq!(state(cx)["todos"][0]["title"], "核对发票");
    }
}
