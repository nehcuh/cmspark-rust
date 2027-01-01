#[cfg(target_os = "linux")]
use super::linux as platform;
#[cfg(windows)]
use super::windows as platform;
use super::{CHANGED, Geometry, Rect, checked_len, encode};
use crate::{
    meeting::Permit,
    menu::panel_visible,
    mini::{Mini, Shot, shot},
};
use async_channel::{Receiver, Sender};
use gpui_kit::base::TestSupportExt;
use gpui_kit::{
    AppContext, AsyncApp, Bounds, Context, FocusHandle, InteractiveElement, IntoElement,
    KeyDownEvent, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, ParentElement, Pixels,
    Point, Render, Styled, Window, WindowBackgroundAppearance, WindowBounds, WindowHandle,
    WindowKind, WindowOptions, div, point, px, rgb, rgba, size,
};
use std::time::{Duration, Instant, SystemTime};
use zeroize::Zeroizing;

#[cfg(target_os = "linux")]
const UNAVAILABLE: &str = "无法打开选区，请使用支持透明窗口的本机 X11 桌面。";
#[cfg(windows)]
const UNAVAILABLE: &str = "无法在当前桌面打开选区，请检查缩放和显示设置。";

struct Selection {
    rect: Rect,
    screen: Geometry,
    time: Instant,
    wall: SystemTime,
}

struct Picker {
    tx: Sender<Result<Selection, String>>,
    focus: FocusHandle,
    hint: String,
    start: Option<(Point<Pixels>, Geometry)>,
    cursor: Point<Pixels>,
    hidden: bool,
    activated: bool,
}

pub(in crate::mini) fn start(
    seconds: u8,
    purpose: Shot,
    w: &mut Window,
    cx: &mut Context<Mini>,
) -> Result<(), String> {
    let delay = shot::validate_delay(seconds)?;
    if cfg!(any(test, feature = "snapshot")) {
        return Err(UNAVAILABLE.into());
    }
    #[cfg(target_os = "linux")]
    platform::available(w)?;
    let permit = Permit::reserve()?;
    let owner = Window::window_handle(w)
        .downcast::<Mini>()
        .ok_or(UNAVAILABLE)?;
    let display = w.display(cx).ok_or(UNAVAILABLE)?;
    let opts = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(display.bounds())),
        display_id: Some(display.id()),
        titlebar: None,
        kind: WindowKind::PopUp,
        window_background: WindowBackgroundAppearance::Transparent,
        focus: true,
        show: true,
        is_movable: false,
        is_resizable: false,
        is_minimizable: false,
        app_owns_titlebar_drag: true,
        ..Default::default()
    };
    if !panel_visible(w, false) {
        return Err(UNAVAILABLE.into());
    }
    let (tx, rx) = async_channel::bounded(1);
    let release = {
        let tx = tx.clone();
        cx.on_release(move |_, _| {
            tx.close();
        })
    };
    let send = tx.clone();
    let opened = cx.open_window(opts, move |w, cx| {
        w.set_window_title("CMspark Region");
        #[cfg(windows)]
        crate::menu::interactive_panel(w);
        let cancel = send.clone();
        w.on_window_should_close(cx, move |_, _| {
            cancel.close();
            true
        });
        let focus = cx.focus_handle();
        focus.focus(w, cx);
        cx.new(|cx: &mut Context<Picker>| {
            cx.observe_window_activation(w, |s, w, _| {
                // On X11 the initial unmapped window reports inactive before
                // the compositor grants the picker keyboard focus.
                if w.is_window_active() {
                    s.activated = true;
                } else if s.activated && !s.hidden {
                    s.tx.close();
                }
            })
            .detach();
            Picker {
                tx: send,
                focus,
                hint: shot::hint(purpose, delay),
                start: None,
                cursor: Point::default(),
                hidden: false,
                activated: w.is_window_active(),
            }
        })
    });
    cx.spawn(async move |_, cx| {
        let _release = release;
        let result = match opened.await {
            Ok(handle) => {
                let preview = matches!(purpose, Shot::Ask | Shot::Translate | Shot::Ocr);
                let result = run(handle, delay, preview, &tx, &rx, cx).await;
                let _ = handle.update(cx, |_, w, _| w.remove_window());
                result
            }
            Err(_) => Err(UNAVAILABLE.to_owned()),
        };
        drop(permit);
        let _ = owner.update(cx, |s, w, cx| {
            if s.closing {
                return;
            }
            panel_visible(w, true);
            match result {
                Ok(image) => shot::publish(s, purpose, Ok(image), &tx, cx),
                Err(message) => shot::publish(s, purpose, Err(&message), &tx, cx),
            }
        });
    })
    .detach();
    Ok(())
}

async fn run(
    handle: WindowHandle<Picker>,
    delay: Duration,
    preview: bool,
    tx: &Sender<Result<Selection, String>>,
    rx: &Receiver<Result<Selection, String>>,
    cx: &mut AsyncApp,
) -> Result<Option<Zeroizing<Vec<u8>>>, String> {
    #[cfg(target_os = "linux")]
    handle
        .update(cx, |_, w, _| platform::activate(w))
        .map_err(|_| CHANGED)??;
    let unfocused = tx.clone();
    let focus_check = cx.spawn(async move |cx| {
        cx.background_executor().timer(Duration::from_secs(3)).await;
        if !handle
            .update(cx, |s, w, _| s.activated || w.is_window_active())
            .unwrap_or(false)
        {
            let _ = unfocused.try_send(Err(UNAVAILABLE.to_owned()));
        }
    });
    let expire = tx.clone();
    let idle = cx.spawn(async move |cx| {
        cx.background_executor()
            .timer(Duration::from_secs(90))
            .await;
        expire.close();
    });
    let Ok(selected) = rx.recv().await else {
        return Ok(None);
    };
    drop(idle);
    drop(focus_check);
    let selected = selected?;
    if tx.is_closed() {
        return Ok(None);
    }
    let (display, visible) = handle
        .update(cx, |s, w, cx| {
            let display = w.display(cx)?;
            if platform::geometry(w) != Some(selected.screen) {
                return None;
            }
            s.hidden = true;
            #[cfg(windows)]
            let hidden = platform::hide_picker(w);
            #[cfg(target_os = "linux")]
            let hidden = panel_visible(w, false);
            hidden.then_some((display.id(), display.visible_bounds()))
        })
        .ok()
        .flatten()
        .ok_or(CHANGED)?;
    if !delay.is_zero() {
        let y = if (selected.rect.y - selected.screen.area.y) as f32 / selected.screen.scale < 96. {
            visible.bottom() - px(66.)
        } else {
            visible.top() + px(28.)
        };
        let bounds = Bounds::new(point(visible.left() + px(18.), y), size(px(188.), px(42.)));
        countdown(tx, delay, selected.time, display, bounds, cx).await?;
        if tx.is_closed() {
            return Ok(None);
        }
    }
    // Let the compositor unmap the picker. The native backend independently
    // verifies the hidden window, its display and the selected bounds.
    cx.background_executor()
        .timer(Duration::from_millis(100))
        .await;
    if tx.is_closed() {
        return Ok(None);
    }
    // Use a monotonic countdown. A wall-clock jump (or suspend on a
    // platform that pauses Instant) invalidates the original selection.
    let elapsed = selected.time.elapsed();
    let wall = selected.wall.elapsed().map_err(|_| CHANGED)?;
    if elapsed < delay
        || elapsed >= delay + Duration::from_secs(2)
        || elapsed.abs_diff(wall) > Duration::from_secs(1)
    {
        return Err(CHANGED.into());
    }
    let pixels = handle
        .update(cx, |_, w, _| {
            platform::capture(selected.rect, selected.screen, w).map(Zeroizing::new)
        })
        .map_err(|_| CHANGED)??;
    cx.background_executor()
        .spawn(async move { encode(selected.rect, selected.screen, pixels, preview).map(Some) })
        .await
}

impl Picker {
    fn begin(&mut self, e: &MouseDownEvent, w: &mut Window, cx: &mut Context<Self>) {
        let Some(g) = platform::geometry(w) else {
            let _ = self.tx.try_send(Err(UNAVAILABLE.into()));
            return;
        };
        self.start = Some((e.position, g));
        self.cursor = e.position;
        cx.notify();
    }
    fn finish(&mut self, e: &MouseUpEvent, w: &mut Window, cx: &mut Context<Self>) {
        let Some((a, screen)) = self.start.take() else {
            return;
        };
        cx.notify();
        let Some(rect) = screen.select_event(a, e.position) else {
            return;
        };
        let result = if Some(screen) != platform::geometry(w) {
            Err(CHANGED.into())
        } else {
            checked_len(rect, screen).map(|_| Selection {
                rect,
                screen,
                time: Instant::now(),
                wall: SystemTime::now(),
            })
        };
        let _ = self.tx.try_send(result);
    }
    fn preview(&self) -> Option<Bounds<Pixels>> {
        let (a, g) = self.start?;
        let r = g.select_event(a, self.cursor)?;
        let logical = |n: f32| px(n / g.scale);
        Some(Bounds::new(
            point(
                logical((r.x - g.area.x) as f32),
                logical((r.y - g.area.y) as f32),
            ),
            size(logical(r.width as f32), logical(r.height as f32)),
        ))
    }
}
impl Render for Picker {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let root = div()
            .id("mini-region")
            .test_support()
            .relative()
            .size_full()
            .track_focus(&self.focus)
            .capture_key_down(cx.listener(|s, e: &KeyDownEvent, _, cx| {
                if e.keystroke.key == "escape" {
                    cx.stop_propagation();
                    s.tx.close();
                }
            }))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(|s, _, _, _| {
                    s.tx.close();
                }),
            );
        root.cursor_crosshair()
            .on_mouse_down(MouseButton::Left, cx.listener(Self::begin))
            .on_mouse_move(cx.listener(|s, e: &MouseMoveEvent, _, cx| {
                if s.start.is_some() {
                    if e.pressed_button != Some(MouseButton::Left) {
                        s.start = None;
                    }
                    s.cursor = e.position;
                    cx.notify();
                }
            }))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::finish))
            .on_mouse_up_out(MouseButton::Left, cx.listener(Self::finish))
            .child(shot::mask(self.preview(), &self.hint))
    }
}

// The full-screen picker is hidden before this small control opens so users
// can still interact with the underlying app during the delay.
struct Cancel {
    tx: Sender<Result<Selection, String>>,
    seconds: u8,
}
impl Render for Cancel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .flex()
            .justify_center()
            .items_center()
            .cursor_pointer()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|s, _, _, _| {
                    s.tx.close();
                }),
            )
            .rounded_full()
            .bg(rgba(0x171928f7))
            .text_color(rgb(0xffffff))
            .text_sm()
            .child(format!("{} 秒后截图   ·   取消", self.seconds))
    }
}

async fn countdown(
    tx: &Sender<Result<Selection, String>>,
    delay: Duration,
    start: Instant,
    display: gpui_kit::DisplayId,
    bounds: Bounds<Pixels>,
    cx: &mut AsyncApp,
) -> Result<(), String> {
    let send = tx.clone();
    let opts = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        display_id: Some(display),
        titlebar: None,
        kind: WindowKind::PopUp,
        window_background: WindowBackgroundAppearance::Transparent,
        focus: false,
        show: true,
        is_movable: false,
        is_resizable: false,
        is_minimizable: false,
        ..Default::default()
    };
    let h = cx
        .open_window(opts, move |w, cx| {
            w.set_window_title("CMspark Countdown");
            let cancel = send.clone();
            w.on_window_should_close(cx, move |_, _| {
                cancel.close();
                true
            });
            #[cfg(windows)]
            if crate::menu::nonactivating(w).is_none() {
                send.close();
            }
            cx.new(|_| Cancel {
                tx: send,
                seconds: delay.as_secs() as u8,
            })
        })
        .await
        .map_err(|_| UNAVAILABLE)?;
    while !tx.is_closed() {
        let elapsed = start.elapsed();
        if elapsed >= delay {
            break;
        }
        let left = (delay - elapsed).as_secs_f64().ceil() as u8;
        if h.update(cx, |s, _, cx| {
            if left != s.seconds {
                s.seconds = left;
                cx.notify();
            }
        })
        .is_err()
        {
            tx.close();
            break;
        }
        cx.background_executor()
            .timer(Duration::from_millis(50))
            .await;
    }
    if tx.is_closed() {
        let _ = h.update(cx, |_, w, _| w.remove_window());
        return Ok(());
    }
    let queued = h
        .update(cx, |_, w, _| panel_visible(w, false))
        .unwrap_or(false);
    cx.background_executor()
        .timer(Duration::from_millis(75))
        .await;
    if !h
        .update(cx, |_, w, _| {
            let hidden = queued && crate::menu::dismiss_countdown(w);
            w.remove_window();
            hidden
        })
        .unwrap_or(false)
    {
        return Err(CHANGED.into());
    }
    Ok(())
}
