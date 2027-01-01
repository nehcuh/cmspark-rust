//! The gesture, its cancel token and its destination stay together across platforms.
use super::{Mini, Shot};
use async_channel::Sender;
use gpui_kit::{Bounds, Context, Div, ParentElement, Pixels, Styled, div, px, rgb, rgba};
use std::time::Duration;
use zeroize::Zeroizing;

// Only a preview with a resize action may keep a larger PNG locally.
// Clipboard, todo storage and the Vision decoder still require <= 6 MiB.
pub(super) const PREVIEW_LIMIT: usize = 64 * 1024 * 1024;
pub(super) const PNG_LIMIT: usize = 6 * 1024 * 1024;

#[cfg(any(target_os = "macos", test))]
pub(super) fn capture_limit(purpose: Shot) -> usize {
    match purpose {
        Shot::Ask | Shot::Translate | Shot::Ocr => PREVIEW_LIMIT,
        Shot::Copy | Shot::Todo => PNG_LIMIT,
    }
}

pub(super) fn validate_delay(seconds: u8) -> Result<Duration, &'static str> {
    if matches!(seconds, 0 | 3 | 5 | 10) {
        Ok(Duration::from_secs(seconds.into()))
    } else {
        Err("不支持这个截图延时。")
    }
}

pub(super) fn hint(purpose: Shot, delay: Duration) -> String {
    let action = match purpose {
        Shot::Copy => "复制截图",
        Shot::Ask => "截图提问 · 需本机图片模型",
        Shot::Translate if cfg!(target_os = "macos") => "系统识字 · 翻译需本机模型",
        Shot::Translate => "截图翻译 · 需本机图片模型",
        Shot::Ocr if cfg!(target_os = "macos") => "系统识别文字",
        Shot::Ocr => "识别文字 · 需本机图片模型，可先预览",
        Shot::Todo => "截图待办",
    };
    if delay.is_zero() {
        format!("拖动框选 · {action}   /   Esc 取消")
    } else {
        format!("框选后 {} 秒{action}   /   Esc 取消", delay.as_secs())
    }
}

pub(super) fn mask(selection: Option<Bounds<Pixels>>, hint: &str) -> Div {
    let mut surface = div().absolute().size_full();
    let dim = rgba(0x0b102845);
    if let Some(rect) = selection {
        let (x, y, width, height) = (rect.left(), rect.top(), rect.size.width, rect.size.height);
        let shade = || div().absolute().bg(dim);
        surface = surface
            .child(shade().top_0().left_0().right_0().h(y))
            .child(shade().bottom_0().top(y + height).left_0().right_0())
            .child(shade().top(y).h(height).left_0().w(x))
            .child(shade().top(y).h(height).left(x + width).right_0())
            .child(
                div()
                    .absolute()
                    .top(y)
                    .left(x)
                    .w(width)
                    .h(height)
                    .border_1()
                    .border_color(rgb(0xffffff)),
            );
    } else {
        surface = surface.bg(dim).child(
            div()
                .absolute()
                .top(px(48.))
                .left(px(28.))
                .rounded_full()
                .px_4()
                .py_2()
                .bg(rgba(0x171928f7))
                .text_sm()
                .text_color(rgb(0xffffff))
                .child(hint.to_owned()),
        );
    }

    surface
}

pub(super) fn publish<T>(
    mini: &mut Mini,
    purpose: Shot,
    result: Result<Option<Zeroizing<Vec<u8>>>, &str>,
    request: &Sender<T>,
    cx: &mut Context<Mini>,
) {
    // One commit per gesture, including cancellation. A late reply must not
    // replace a newer clipboard entry or send an image to another Mini action.
    if !request.close() {
        return;
    }
    match result {
        Ok(Some(mut png)) => {
            let bytes = std::mem::take(&mut *png);
            if purpose == Shot::Copy {
                #[cfg(target_os = "linux")]
                if let Err(e) = super::region::linux::copy_png(bytes) {
                    mini.note(&e, cx);
                    return;
                }
                #[cfg(not(target_os = "linux"))]
                {
                    use gpui_kit::{ClipboardItem, Image, ImageFormat};
                    let image = Image::from_bytes(ImageFormat::Png, bytes);
                    cx.write_to_clipboard(ClipboardItem::new_image(&image));
                    #[cfg(windows)]
                    if !cx.read_from_clipboard().is_some_and(|item| {
                        item.entries().iter().any(|entry| matches!(entry,
                            gpui_kit::ClipboardEntry::Image(actual) if actual.bytes() == image.bytes()
                        ))
                    }) {
                        mini.note("无法确认截图已复制，请稍后重试。", cx);
                        return;
                    }
                }
                mini.note("截图已复制", cx);
            } else {
                mini.captured(purpose, bytes, cx);
            }
        }
        Err(reason) => mini.note(reason, cx),
        Ok(None) => {}
    }
}
