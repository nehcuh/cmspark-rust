//! A local Mini click is the only entry to this path. No screen contents are
//! read while picking a rectangle. No image is staged on disk, even on cancel.
use super::native_panel as panel;
use super::{Mini, Shot};
use crate::meeting::{Permit, snapshot};
use async_channel::{Receiver, Sender};
use block2::RcBlock;
use gpui_kit::{
    AsyncApp, ClipboardItem, Context, DisplayId, Image, ImageFormat, Pixels, Point, Window,
    WindowHandle,
};
use objc2::rc::autoreleasepool;
use objc2_core_graphics::CGImage;
use objc2_foundation::{NSError, NSPoint, NSRect, NSSize};
use objc2_screen_capture_kit::SCScreenshotManager;
use std::time::{Duration, SystemTime};
use zeroize::Zeroizing;

mod picker;
use picker::Picker;

const UNAVAILABLE: &str = "无法打开选区，请重新点击截图。";
const PERMISSION: &str = "请在系统设置的隐私与安全性中允许屏幕录制。";
const FAILED: &str = "未取得截图，请确认权限或缩小选区后重试。";
const CHANGED: &str = "显示器或选区已变化，请重新框选。";
const MAX_EDGE: usize = 8192;
const MAX_AREA: usize = 16_000_000;

#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
    fn CGPreflightScreenCaptureAccess() -> bool;
    fn CGRequestScreenCaptureAccess() -> bool;
    fn CGDisplayBounds(display: u32) -> NSRect;
    fn CGMainDisplayID() -> u32;
}

type Result<T> = std::result::Result<T, &'static str>;

#[derive(Clone, Copy, Debug, PartialEq)]
struct Screen {
    id: DisplayId,
    bounds: NSRect,
}

impl Screen {
    fn current(id: DisplayId) -> Option<Self> {
        // SAFETY: GPUI's macOS DisplayId is a CGDirectDisplayID. GPUI exposes
        // local bounds, whereas ScreenCaptureKit needs global top-left points.
        let bounds = unsafe { CGDisplayBounds(u32::try_from(u64::from(id)).ok()?) };
        (bounds.size.width >= 2. && bounds.size.height >= 2.).then_some(Self { id, bounds })
    }

    fn cocoa_frame(rect: NSRect) -> NSRect {
        // SAFETY: CGMainDisplayID names the screen containing the global origin.
        let top = unsafe { CGDisplayBounds(CGMainDisplayID()) }.size.height;
        NSRect::new(
            NSPoint::new(rect.origin.x, top - rect.origin.y - rect.size.height),
            rect.size,
        )
    }

    fn select(self, from: Point<Pixels>, to: Point<Pixels>) -> Option<NSRect> {
        let (x, y, u, v) = (
            from.x.as_f32(),
            from.y.as_f32(),
            to.x.as_f32(),
            to.y.as_f32(),
        );
        if ![x, y, u, v].into_iter().all(f32::is_finite) || (x - u).abs() < 2. || (y - v).abs() < 2.
        {
            return None;
        }
        let left = f64::from(x.min(u)).max(0.).floor();
        let top = f64::from(y.min(v)).max(0.).floor();
        let right = f64::from(x.max(u)).min(self.bounds.size.width).ceil();
        let bottom = f64::from(y.max(v)).min(self.bounds.size.height).ceil();
        let (width, height) = (right - left, bottom - top);
        (width >= 2. && height >= 2.).then(|| {
            NSRect::new(
                NSPoint::new(self.bounds.origin.x + left, self.bounds.origin.y + top),
                NSSize::new(width, height),
            )
        })
    }
}

struct Selection {
    screen: Screen,
    rect: NSRect,
    time: SystemTime,
}

fn validate_delay(seconds: u8) -> Result<Duration> {
    if matches!(seconds, 0 | 3 | 5 | 10) {
        Ok(Duration::from_secs(seconds.into()))
    } else {
        Err("不支持这个截图延时。")
    }
}

pub(super) fn start(
    seconds: u8,
    purpose: Shot,
    w: &mut Window,
    cx: &mut Context<Mini>,
) -> std::result::Result<(), String> {
    let delay = validate_delay(seconds)?;
    if cfg!(any(test, feature = "snapshot")) || !snapshot::supported() {
        return Err("框选截图需要 macOS 15.2 或更高版本。".into());
    }
    let permit = Permit::reserve()?;
    let kitty = panel(w).ok_or(UNAVAILABLE)?;
    let handle = Window::window_handle(w)
        .downcast::<Mini>()
        .ok_or(UNAVAILABLE)?;
    // SAFETY: the only prompt follows the user's explicit Mini screenshot
    // choice. A denial never falls back to another capture mechanism.
    if !unsafe { CGPreflightScreenCaptureAccess() || CGRequestScreenCaptureAccess() } {
        return Err(PERMISSION.into());
    }
    let preferred = w.display(cx).ok_or(UNAVAILABLE)?.id();
    let screens = cx
        .displays()
        .iter()
        .map(|d| Screen::current(d.id()))
        .collect::<Option<Vec<_>>>()
        .ok_or(CHANGED)?;
    if !screens.iter().any(|s| s.id == preferred) {
        return Err(CHANGED.into());
    }
    kitty.orderOut(None);
    let (tx, rx) = async_channel::bounded(1);
    let release = {
        let tx = tx.clone();
        cx.on_release(move |_, _| {
            tx.close();
        })
    };
    cx.spawn(async move |_, cx| {
        let _release = release;
        let result = run(screens, preferred, purpose, delay, &tx, &rx, cx).await;
        drop(permit);
        let _ = handle.update(cx, |mini, w, cx| {
            if mini.closing {
                return;
            }
            if let Some(p) = panel(w) {
                p.orderFrontRegardless();
            }
            publish(mini, purpose, result, &tx, cx);
        });
    })
    .detach();
    Ok(())
}

fn publish(
    mini: &mut Mini,
    purpose: Shot,
    result: Result<Option<Zeroizing<Vec<u8>>>>,
    request: &Sender<Selection>,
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
                let image = Image::from_bytes(ImageFormat::Png, bytes);
                cx.write_to_clipboard(ClipboardItem::new_image(&image));
                mini.note("截图已复制", cx);
            } else {
                mini.captured(purpose, bytes, cx);
            }
        }
        Err(reason) => mini.note(reason, cx),
        Ok(None) => {}
    }
}

async fn run(
    screens: Vec<Screen>,
    preferred: DisplayId,
    purpose: Shot,
    delay: Duration,
    tx: &Sender<Selection>,
    rx: &Receiver<Selection>,
    cx: &mut AsyncApp,
) -> Result<Option<Zeroizing<Vec<u8>>>> {
    let mut windows: Vec<WindowHandle<Picker>> = vec![];
    let selection: Result<Option<Selection>> = async {
        for screen in screens {
            if tx.is_closed() {
                return Ok(None);
            }
            let handle = Picker::open(screen, purpose, delay, tx.clone(), cx).await?;
            windows.push(handle);
            handle
                .update(cx, |picker, w, _| picker.present(w, preferred))
                .map_err(|_| UNAVAILABLE)??;
        }
        let expire = tx.clone();
        let idle = cx.spawn(async move |cx| {
            cx.background_executor()
                .timer(Duration::from_secs(90))
                .await;
            expire.close();
        });
        let Ok(selection) = rx.recv().await else {
            return Ok(None);
        };
        drop(idle);
        if !delay.is_zero() {
            for handle in &windows {
                handle
                    .update(cx, |picker, w, _| picker.shrink(w, selection.screen))
                    .map_err(|_| UNAVAILABLE)??;
            }
            let mut last = 0;
            while !tx.is_closed() {
                let elapsed = selection.time.elapsed().map_err(|_| CHANGED)?;
                if elapsed >= delay {
                    break;
                }
                let left = (delay - elapsed).as_secs_f64().ceil() as u8;
                if last != left {
                    for handle in &windows {
                        handle
                            .update(cx, |picker, _, cx| {
                                picker.remaining = Some(left);
                                cx.notify();
                            })
                            .map_err(|_| UNAVAILABLE)?;
                    }
                    last = left;
                }
                cx.background_executor()
                    .timer(Duration::from_millis(50))
                    .await;
            }
        }
        Ok(Some(selection))
    }
    .await;
    // Removing the GPUI view alone does not synchronously hide its AppKit panel.
    for handle in windows {
        let _ = handle.update(cx, |_, w, _| {
            if let Some(p) = panel(w) {
                p.orderOut(None);
            }
            w.remove_window();
        });
    }
    let Some(selection) = selection? else {
        return Ok(None);
    };
    cx.background_executor()
        .timer(Duration::from_millis(90))
        .await;
    if tx.is_closed() {
        return Ok(None);
    }
    if !selection.valid(delay, Screen::current(selection.screen.id)) {
        return Err(CHANGED);
    }
    // SAFETY: read the grant again without prompting after a delay.
    if !unsafe { CGPreflightScreenCaptureAccess() } {
        return Err(PERMISSION);
    }
    let (send, done) = async_channel::bounded(1);
    let callback = RcBlock::new(move |image: *mut CGImage, err: *mut NSError| {
        let result = if !err.is_null() || image.is_null() {
            None
        } else {
            // SAFETY: ScreenCaptureKit owns image until the callback returns.
            autoreleasepool(|_| snapshot::encode_limited(unsafe { &*image }, MAX_EDGE, MAX_AREA))
        };
        let _ = send.try_send(result);
    });
    // SAFETY: gated on macOS 15.2. Only the user's final, bounded selection
    // reaches the OS. No full desktop buffer is requested or retained.
    unsafe {
        SCScreenshotManager::captureImageInRect_completionHandler(selection.rect, Some(&callback));
    }
    let timeout = done.clone();
    let _timer = cx.spawn(async move |cx| {
        cx.background_executor()
            .timer(Duration::from_secs(10))
            .await;
        timeout.close();
    });
    let (_, _, bytes) = done.recv().await.ok().flatten().ok_or(FAILED)?;
    if Screen::current(selection.screen.id) != Some(selection.screen) {
        return Err(CHANGED);
    }
    Ok(Some(bytes))
}

impl Selection {
    fn valid(&self, delay: Duration, current: Option<Screen>) -> bool {
        // A sleeping computer or a rearranged display requires new consent.
        current == Some(self.screen)
            && self
                .time
                .elapsed()
                .is_ok_and(|elapsed| elapsed >= delay && elapsed < delay + Duration::from_secs(2))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Event, mini::Action};
    use gpui_kit::{TestAppContext, px, size};

    #[gpui_kit::test]
    fn only_an_accepted_copy_updates_the_test_clipboard_once(cx: &mut TestAppContext) {
        // GPUI's test platform stores the clipboard in a test-local Mutex.
        let sample = include_bytes!("../../../../companion/assets/cmspark.png");
        let png = || Ok(Some(Zeroizing::new(sample.to_vec())));
        let (events, received) = async_channel::bounded(2);
        cx.update(gpui_kit::init);
        let handle = cx.open_window(size(px(58.), px(58.)), |w, cx| {
            Mini::new(crate::ui::mascot(cx), events, w, cx)
        });
        cx.run_until_parked();
        handle
            .update(cx, |mini, _, cx| {
                let old = ClipboardItem::new_string("kept".into());
                cx.write_to_clipboard(old.clone());
                let (aborted, _rx) = async_channel::bounded(1);
                aborted.close();
                publish(mini, Shot::Copy, png(), &aborted, cx);
                let (cancel, _rx) = async_channel::bounded(1);
                publish(mini, Shot::Copy, Ok(None), &cancel, cx);
                publish(mini, Shot::Copy, png(), &cancel, cx);
                let (ask, _rx) = async_channel::bounded(1);
                publish(mini, Shot::Ask, png(), &ask, cx);
                publish(mini, Shot::Ask, png(), &ask, cx);
                assert_eq!(cx.read_from_clipboard(), Some(old));
                let (copy, _rx) = async_channel::bounded(1);
                publish(mini, Shot::Copy, png(), &copy, cx);
                let expected = Image::from_bytes(ImageFormat::Png, sample.to_vec());
                assert_eq!(
                    cx.read_from_clipboard(),
                    Some(ClipboardItem::new_image(&expected))
                );
            })
            .unwrap();
        cx.run_until_parked();
        assert!(
            matches!(received.try_recv(), Ok(Event::Mini(id, Action::Image(Shot::Ask, image)))
            if id == handle.into() && image.as_slice() == sample)
        );
        assert!(received.is_empty());
    }
}
