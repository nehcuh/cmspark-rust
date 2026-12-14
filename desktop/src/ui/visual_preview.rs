//! A single user-chosen frame, never a live screen or an input event.
use super::*;
use crate::dexter;
use std::{
    io::Cursor,
    path::PathBuf,
    sync::atomic::{AtomicBool, Ordering},
};

pub(crate) struct Preview {
    prompt: Entity<InputState>,
    open: bool,
    picker: Option<uuid::Uuid>,
    source: Option<PathBuf>,
    response: Option<(Arc<RenderImage>, String)>,
    notice: String,
    cancel: Option<Arc<AtomicBool>>,
    _change: Subscription,
}

impl Preview {
    pub(crate) fn new(w: &mut Window, cx: &mut Context<Workspace>) -> Self {
        let prompt = cx.new(|cx| InputState::new(w, cx).placeholder("例如 Click the Save button"));
        let change = cx.subscribe(&prompt, |s, _, e, cx| {
            if matches!(e, InputEvent::Change) {
                s.visual_preview.invalidate();
                cx.notify();
            }
        });
        Self {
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
        // Keep the slot occupied until the worker has reaped the child.
        if let Some(cancel) = self.cancel.as_ref() {
            cancel.store(true, Ordering::Release)
        }
        self.response = None;
        self.notice.clear();
    }
    pub(crate) fn clear(&mut self) {
        self.invalidate();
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
    let r = answer.width / 42;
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
                    Ok(Ok(Some(mut paths))) if paths.len() == 1 => state.source = paths.pop(),
                    Ok(Ok(None)) => {}
                    _ => state.notice = "没有选中可用的图片。".into(),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn run_visual_preview(&mut self, cx: &mut Context<Self>) {
        let state = &mut self.visual_preview;
        if self.page != Page::Settings
            || self.studio.quitting
            || !state.open
            || state.cancel.is_some()
        {
            return;
        }
        let Some(path) = state.source.clone() else {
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
                .spawn(async move { dexter::predict(&path, &prompt, &stop).and_then(marked) })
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
                            .child("桌面视觉定位 · 实验"),
                    )
                    .child(
                        Button::new("dexter-open")
                            .small()
                            .label(if state.open {
                                "关闭并清空图片"
                            } else {
                                "Dexter-1 预览"
                            })
                            .on_click(cx.listener(|s, _, _, cx| {
                                if s.visual_preview.open {
                                    s.visual_preview.clear()
                                } else {
                                    s.visual_preview.open = true
                                }
                                cx.notify()
                            })),
                    ),
            )
            .child(muted(
                "在你选择的 PNG 上标出建议点击或滚动的位置。只在本机预览，不捕获屏幕、不控制鼠标。",
                cx,
            ));
        if !state.open {
            return card;
        }
        let Some(root) = dexter::root() else {
            return card.child(muted("请按项目使用指南的「桌面视觉定位」安装本机环境。默认目录 ~/CMsparkModels/Dexter-1，权重约 4.43 GB。",cx));
        };
        card=card.child(muted(format!("仅使用你信任的本机环境。确认预览后将在以下目录启动模型程序。\n{}",root.display()),cx))
            .child(muted("选择不含敏感信息的不透明 PNG，最多 6 MiB。支持 1024×768、1366×768、1280×800 或 1512×982。",cx))
            .child(h_flex().gap_2().flex_wrap()
                .child(Button::new("dexter-file").small().disabled(busy||state.picker.is_some()).label("选择图片")
                    .on_click(cx.listener(|s,_,_,cx|s.choose_visual_preview(cx))))
                .child(muted(state.source.as_ref().and_then(|p|p.file_name()).map(|p|p.to_string_lossy().chars().take(48).collect::<String>()).unwrap_or_else(||"尚未选择".into()),cx)))
            .child(Input::new(&state.prompt).disabled(busy))
            .child(h_flex().gap_2()
                .child(Button::new("dexter-run").primary().small().disabled(busy||state.source.is_none()||state.prompt.read(cx).value().trim().is_empty())
                    .label(if stopping{"正在停止…"}else if busy{"正在本机定位…"}else{"确认并预览位置"})
                    .on_click(cx.listener(|s,_,_,cx|s.run_visual_preview(cx))))
                .when(busy && !stopping,|row|row.child(Button::new("dexter-stop").small().label("停止")
                    .on_click(cx.listener(|s,_,_,cx|{s.visual_preview.invalidate();cx.notify()})))));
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
    use super::{Arc, AtomicBool, Cursor, Ordering, PathBuf, dexter, marked};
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
                p.source = Some(PathBuf::from("screen.png"));
                p.cancel = Some(flag.clone());
                p.clear();
                p.open = true;
                assert!(flag.load(Ordering::Acquire));
                assert!(p.source.is_none() && p.response.is_none());
                assert!(p.cancel.as_ref().is_some_and(|v| Arc::ptr_eq(v, &flag)));
            })
        })
        .unwrap();
    }
}
