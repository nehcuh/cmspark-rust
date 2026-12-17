//! A single user-chosen frame, never a live screen or an input event.
use super::*;
use crate::{dexter, runtime::Model};
mod receiver;
use receiver::Receiver;
use std::{
    io::Cursor,
    path::PathBuf,
    sync::atomic::{AtomicBool, Ordering},
};

pub(crate) struct Preview {
    prompt: Entity<InputState>,
    open: bool,
    picker: Option<uuid::Uuid>,
    source: Option<(PathBuf, dexter::ImageId)>,
    receiver: Receiver,
    response: Option<(Arc<RenderImage>, String)>,
    notice: String,
    cancel: Option<Arc<AtomicBool>>,
    _change: Subscription,
}

impl Preview {
    pub(crate) fn new(db: Option<&Store>, w: &mut Window, cx: &mut Context<Workspace>) -> Self {
        let prompt = cx.new(|cx| InputState::new(w, cx).placeholder("例如 Click the Save button"));
        let change = cx.subscribe(&prompt, |s, _, e, cx| {
            if matches!(e, InputEvent::Change) {
                s.visual_preview.invalidate();
                cx.notify();
            }
        });
        Self {
            receiver: Receiver::new(db, w, cx),
            prompt,
            open: false,
            picker: None,
            source: None,
            response: None,
            notice: String::new(),
            cancel: None,
            _change: change,
        }
    }
    fn invalidate(&mut self) {
        // Do not overlap a cancelled in-flight request with its replacement.
        if let Some(cancel) = self.cancel.as_ref() {
            cancel.store(true, Ordering::Release)
        }
        self.response = None;
        self.notice.clear();
    }
    pub(crate) fn clear(&mut self) {
        self.invalidate();
        self.receiver.close();
        self.picker = None;
        self.open = false;
        self.source = None;
    }
}
impl Drop for Preview {
    fn drop(&mut self) {
        self.invalidate()
    }
}

fn marked(answer: dexter::Prediction) -> Result<(Vec<u8>, String)> {
    use ::image::{DynamicImage, ImageFormat, Rgba};
    let mut pixels = ::image::load_from_memory_with_format(&answer.preview_png, ImageFormat::Png)
        .map_err(|_| "无法显示所选图片。")?
        .to_rgba8();
    if pixels.dimensions() != (answer.width, answer.height)
        || answer.x >= answer.width
        || answer.y >= answer.height
    {
        return Err("图像坐标已失效。".into());
    }
    let r = (answer.width.min(answer.height) / 32).clamp(10, 48);
    for y in answer.y.saturating_sub(r)..=(answer.y + r).min(answer.height - 1) {
        for x in answer.x.saturating_sub(r)..=(answer.x + r).min(answer.width - 1) {
            let d = x.abs_diff(answer.x).pow(2) + y.abs_diff(answer.y).pow(2);
            if d <= r * r && (d >= r.saturating_sub(9).pow(2) || d <= 8 * 8) {
                let ink = if d > r.saturating_sub(2).pow(2)
                    || (d < r.saturating_sub(7).pow(2) && d > 6 * 6)
                {
                    [255, 255, 255, 255]
                } else {
                    [222, 56, 85, 255]
                };
                pixels.put_pixel(x, y, Rgba(ink));
            }
        }
    }
    let mut buf = Cursor::new(Vec::new());
    DynamicImage::ImageRgba8(pixels)
        .write_to(&mut buf, ImageFormat::Png)
        .map_err(|_| "预览生成失败。")?;
    Ok((
        buf.into_inner(),
        format!(
            "建议{} · 图中位置 ({}, {}) · {} × {} 像素",
            answer.intent, answer.x, answer.y, answer.width, answer.height
        ),
    ))
}

impl Workspace {
    // A visual handoff deliberately leaves App Mode. No control token,
    // application data or chat draft becomes part of the image request.
    #[cfg(target_os = "macos")]
    pub(super) fn app_visual_handoff(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if self.selected_app().is_some() {
            self.open_app_visual_preview(w, cx);
        }
    }

    #[cfg(target_os = "macos")]
    pub(crate) fn open_app_visual_preview(
        &mut self,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.sending()
            || self.live_app().is_some()
            || self.visual_preview.cancel.is_some()
            || self.visual_preview.picker.is_some()
            || self.studio.migration.busy()
            || self.studio.quitting
        {
            return false;
        }
        self.page(Page::Settings, w, cx);
        if self.page != Page::Settings {
            return false;
        }
        self.visual_preview.open = true;
        self.visual_preview.prompt.update(cx, |p, cx| {
            p.set_value("", w, cx);
            p.focus(w, cx);
        });
        self.notice = "视觉定位只处理你选择的图片。请核对下方接收模型再发送。".into();
        cx.notify();
        true
    }

    fn choose_visual_preview(&mut self, cx: &mut Context<Self>) {
        if self.visual_preview.picker.is_some() || self.visual_preview.cancel.is_some() {
            return;
        }
        self.visual_preview.invalidate();
        self.visual_preview.source = None;
        let id = uuid::Uuid::new_v4();
        self.visual_preview.picker = Some(id);
        let pick = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("选择本机 PNG".into()),
        });
        cx.spawn(async move |this, cx| {
            let selected = pick.await;
            let _ = this.update(cx, |s, cx| {
                let state = &mut s.visual_preview;
                if state.picker != Some(id) {
                    return;
                }
                state.picker = None;
                match selected {
                    Ok(Ok(Some(mut paths))) if paths.len() == 1 => {
                        if let Some(path) = paths.pop() {
                            match dexter::selected(&path) {
                                Ok(identity) => state.source = Some((path, identity)),
                                Err(e) => state.notice = e,
                            }
                        }
                    }
                    Ok(Ok(None)) => {}
                    _ => state.notice = "没有选中可用的图片。".into(),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn run_visual_preview(&mut self, shown: &Model, cx: &mut Context<Self>) {
        if !self
            .visual_target(cx)
            .is_ok_and(|now| now.same_target(shown))
            || self.studio.migration.busy()
            || self.host.pair_settings
            || self.task_models.is_some()
        {
            self.visual_preview.invalidate();
            self.visual_preview.notice = "接收方已变更，请重新核对本次发送。".into();
            cx.notify();
            return;
        }
        let endpoint = shown.endpoint.clone();
        let model = shown.name.clone();
        let state = &mut self.visual_preview;
        if self.page != Page::Settings
            || self.studio.quitting
            || !state.open
            || state.cancel.is_some()
        {
            return;
        }
        let Some((path, identity)) = state.source.clone() else {
            return;
        };
        let prompt = state.prompt.read(cx).value().trim().to_string();
        if let Err(error) = dexter::instruction(&prompt) {
            state.notice = error;
            cx.notify();
            return;
        }
        state.invalidate();
        let flag = Arc::new(AtomicBool::new(false));
        state.cancel = Some(flag.clone());
        cx.notify();
        cx.spawn(async move |this, cx| {
            let stop = flag.clone();
            let result = cx
                .background_executor()
                .spawn(async move {
                    dexter::predict(&path, identity, &prompt, stop, endpoint, &model)
                        .and_then(marked)
                })
                .await;
            let _ = this.update(cx, |s, cx| {
                let state = &mut s.visual_preview;
                if !state.cancel.as_ref().is_some_and(|c| Arc::ptr_eq(c, &flag)) {
                    return;
                }
                state.cancel = None;
                if flag.load(Ordering::Acquire)
                    || !state.open
                    || s.studio.quitting
                    || s.page != Page::Settings
                {
                    cx.notify();
                    return;
                }
                match result {
                    Ok((png, summary)) => {
                        if let Ok(bitmap) = Image::from_bytes(ImageFormat::Png, png)
                            .to_image_data(cx.svg_renderer())
                        {
                            state.response = Some((bitmap, summary));
                        } else {
                            state.notice = "标记图生成失败。".into()
                        }
                    }
                    Err(error) => state.notice = error,
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn visual_preview_card(&self, cx: &Context<Self>) -> Div {
        let state = &self.visual_preview;
        let busy = state.cancel.is_some();
        let stopping = state
            .cancel
            .as_ref()
            .is_some_and(|x| x.load(Ordering::Acquire));
        let mut card = studio::box_view(cx)
            .child(
                h_flex()
                    .justify_between()
                    .flex_wrap()
                    .gap_2()
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child("Computer Use · 视觉定位"),
                    )
                    .child(
                        Button::new("dexter-open")
                            .small()
                            .label(if state.open {
                                "关闭并清空图片"
                            } else {
                                "配置与预览"
                            })
                            .on_click(cx.listener(|s, _, w, cx| {
                                if s.visual_preview.open {
                                    s.visual_preview.receiver.reset_editor(w, cx);
                                    s.visual_preview.clear()
                                } else {
                                    s.visual_preview.open = true
                                }
                                cx.notify()
                            })),
                    ),
            )
            .child(muted(
                "用主模型或已部署的视觉服务在自选图片上预览位置。操作网页请在对话中使用「网页」。",
                cx,
            ));
        #[cfg(target_os = "macos")]
        {
            card = card.child(
                h_flex()
                    .flex_wrap()
                    .gap_2()
                    .child(muted(
                        "在对话中选择应用，可先预演步骤，或逐步确认读取控件、点按和输入搜索词。图片上的标记不会自动点击。",
                        cx,
                    ))
                    .child(
                        Button::new("settings-app-task")
                            .small()
                            .label("在对话中选择应用")
                            .icon(icon("app-window"))
                            .disabled(self.sending() || self.archived || self.unread_draft || busy)
                            .on_click(cx.listener(|s, _, w, cx| {
                                if s.sending()
                                    || s.archived
                                    || s.unread_draft
                                    || s.visual_preview.cancel.is_some()
                                {
                                    return;
                                }
                                s.page(Page::Chat, w, cx);
                                s.open_app_picker(w, cx);
                            })),
                    ),
            );
        }
        if !state.open {
            return card;
        }
        card = card.child(self.visual_receiver(cx));
        match self.visual_target(cx) {
            Err(e) => card = card.child(muted(e, cx)),
            Ok(shown) => {
                let local = shown.endpoint.provider() == inference::Provider::Local;
                let route = if state.receiver.is_main() {
                    "主模型"
                } else {
                    "专用模型"
                };
                card = card
                    .child(div().font_weight(FontWeight::MEDIUM).child(format!(
                        "{route} · {} · {}",
                        shown.endpoint.provider().label(),
                        shown.name
                    )))
                    .child(muted(shown.endpoint.base().to_string(), cx))
                    .child(muted(
                        if local {
                            "将发送所选图片和指令。本机服务也可能向外转发，请先核对。"
                        } else {
                            "将把所选图片和指令发给上述远程服务，不附带对话历史。"
                        },
                        cx,
                    ))
                    .child(muted("请选择不含敏感信息的不透明 PNG，最大 4 MiB。", cx))
                    .child(
                        h_flex()
                            .gap_2()
                            .flex_wrap()
                            .child(
                                Button::new("dexter-file")
                                    .small()
                                    .disabled(busy || state.picker.is_some())
                                    .label("选择图片")
                                    .on_click(
                                        cx.listener(|s, _, _, cx| s.choose_visual_preview(cx)),
                                    ),
                            )
                            .child(muted(
                                state
                                    .source
                                    .as_ref()
                                    .and_then(|(p, _)| p.file_name())
                                    .map(|p| {
                                        p.to_string_lossy().chars().take(48).collect::<String>()
                                    })
                                    .unwrap_or_else(|| "尚未选择".into()),
                                cx,
                            )),
                    )
                    .child(Input::new(&state.prompt).disabled(busy))
                    .child(
                        h_flex()
                            .gap_2()
                            .child(
                                Button::new("dexter-run")
                                    .primary()
                                    .small()
                                    .disabled(
                                        busy || state.source.is_none()
                                            || state.prompt.read(cx).value().trim().is_empty(),
                                    )
                                    .label(if stopping {
                                        "正在停止…"
                                    } else if busy {
                                        "正在定位…"
                                    } else if local {
                                        "本次发送并预览"
                                    } else {
                                        "本次发送至远程服务"
                                    })
                                    .on_click(cx.listener(move |s, _, _, cx| {
                                        s.run_visual_preview(&shown, cx)
                                    })),
                            )
                            .when(busy && !stopping, |row| {
                                row.child(
                                    Button::new("dexter-stop").small().label("停止").on_click(
                                        cx.listener(|s, _, _, cx| {
                                            s.visual_preview.invalidate();
                                            cx.notify()
                                        }),
                                    ),
                                )
                            }),
                    );
            }
        }
        if let Some((bitmap, summary)) = &state.response {
            card = card
                .child(
                    img(bitmap.clone())
                        .w_full()
                        .h(px(260.))
                        .object_fit(ObjectFit::Contain)
                        .rounded_lg(),
                )
                .child(muted(summary.clone(), cx))
                .child(muted("红圈为模型建议，请核对目标。未执行任何操作。", cx));
        }
        card.when(!state.notice.is_empty(), |c| {
            c.child(muted(state.notice.clone(), cx))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::{Arc, AtomicBool, Cursor, Ordering, dexter, marked};
    use gpui_kit::AppContext;
    #[test]
    fn marker_uses_original_pixel_geometry_even_at_an_edge() {
        let mut png = Cursor::new(Vec::new());
        ::image::DynamicImage::new_rgb8(1024, 768)
            .write_to(&mut png, ::image::ImageFormat::Png)
            .unwrap();
        let frame = |x, width| dexter::Prediction {
            x,
            y: 0,
            width,
            height: 768,
            intent: "点击".into(),
            preview_png: png.get_ref().clone(),
        };
        assert!(marked(frame(1024, 1024)).is_err());
        assert!(marked(frame(100, 1280)).is_err());
        let (bytes, caption) = marked(frame(1023, 1024)).unwrap();
        assert!(caption.contains("(1023, 0)"));
        let marked = ::image::load_from_memory(&bytes).unwrap().to_rgba8();
        assert_eq!(marked.dimensions(), (1024, 768));
        assert_eq!(marked.get_pixel(1023, 0).0, [222, 56, 85, 255]);
        assert_eq!(marked.get_pixel(0, 0).0, [0, 0, 0, 255]);
    }

    #[gpui_kit::test]
    fn closing_and_reopening_does_not_free_a_running_preview(cx: &mut gpui_kit::TestAppContext) {
        let (win, app) = crate::tests::fixture(cx, false);
        cx.update_window(win, |_, _, cx| {
            app.update(cx, |s, _| {
                let p = &mut s.visual_preview;
                let flag = Arc::new(AtomicBool::new(false));
                p.open = true;
                p.picker = Some(uuid::Uuid::new_v4());
                p.cancel = Some(flag.clone());
                p.clear();
                p.open = true;
                assert!(flag.load(Ordering::Acquire));
                assert!(p.source.is_none() && p.response.is_none() && p.picker.is_none());
                assert!(p.cancel.as_ref().is_some_and(|v| Arc::ptr_eq(v, &flag)));
            })
        })
        .unwrap();
    }
}
