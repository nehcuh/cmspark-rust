//! A user-opened, nonactivating GPUI panel. Only an explicit click can raise chat.
use crate::{Event, menu::Command};
use async_channel::Sender;
use gpui_kit::base::TestSupportExt;
use gpui_kit::{
    AnyWindowHandle, App, AppContext, Bounds, Context, DisplayId, InteractiveElement, IntoElement,
    MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, ParentElement, Pixels, Point,
    Render, RenderImage, Styled, Task, Window, WindowBackgroundAppearance, WindowBounds,
    WindowKind, WindowOptions, div, img, point, px, size,
};
#[cfg(target_os = "macos")]
use objc2_app_kit::{NSAccessibility, NSFloatingWindowLevel, NSPanel, NSView};
#[cfg(target_os = "macos")]
use objc2_foundation::ns_string;
#[cfg(target_os = "macos")]
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use std::sync::Arc;

const EDGE: f32 = 58.;
const DRAG_THRESHOLD: f64 = 4.;
const OPEN_ERROR: &str = "无法打开 Mini 浮窗。";

fn options(visible: Bounds<Pixels>, display: DisplayId) -> WindowOptions {
    let offset = |available: Pixels, margin: f32| (available - px(EDGE + margin)).max(px(0.));
    let origin = visible.origin
        + point(
            offset(visible.size.width, 20.),
            offset(visible.size.height, 72.),
        );
    WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(Bounds {
            origin,
            size: size(px(EDGE), px(EDGE)),
        })),
        display_id: Some(display),
        titlebar: None,
        kind: WindowKind::PopUp,
        window_background: WindowBackgroundAppearance::Transparent,
        focus: false,
        show: !cfg!(target_os = "macos"), // AppKit needs manual NSPanel setup.
        is_movable: true,
        app_owns_titlebar_drag: true,
        is_resizable: false,
        is_minimizable: false,
        ..Default::default()
    }
}

#[cfg(target_os = "macos")]
fn present(window: &Window) -> Option<()> {
    let handle = HasWindowHandle::window_handle(window).ok()?;
    let RawWindowHandle::AppKit(native) = handle.as_raw() else {
        return None;
    };
    // SAFETY: GPUI lends this window's NSView through the AppKit handle. Only
    // borrow it on the main thread and never store the view or panel.
    let view = unsafe { native.ns_view.cast::<NSView>().as_ref() };
    let owner = view.window()?;
    let panel = owner.downcast_ref::<NSPanel>()?;
    // NSPanel otherwise disappears when switching to another app. Keep Mini
    // above document windows but below menus, and leave keyboard focus alone.
    panel.setHidesOnDeactivate(false);
    panel.setBecomesKeyOnlyIfNeeded(true);
    panel.setExcludedFromWindowsMenu(true);
    panel.setLevel(NSFloatingWindowLevel);
    panel.setHasShadow(false);
    view.setAccessibilityLabel(Some(ns_string!("CMspark Mini，打开快速对话")));
    view.setToolTip(Some(ns_string!("点按打开快速对话 · 拖动移位 · 右键隐藏")));
    panel.orderFront(None);
    Some(())
}

#[cfg(not(target_os = "macos"))]
fn present(window: &mut Window) -> Option<()> {
    window.set_window_title("CMspark Mini");
    #[cfg(windows)]
    if !cfg!(test) {
        crate::menu::nonactivating(window)?;
    }
    Some(())
}

pub fn open(
    cat: Arc<RenderImage>,
    tx: Sender<Event>,
    cx: &mut App,
) -> Task<Result<AnyWindowHandle, String>> {
    let Some(display) = cx.primary_display() else {
        return Task::ready(Err(OPEN_ERROR.into()));
    };
    let opened = cx.open_window(
        options(display.visible_bounds(), display.id()),
        move |_, cx| {
            cx.new(|_| Mini {
                cat,
                tx,
                press: Press::default(),
                #[cfg(not(target_os = "macos"))]
                drag: None,
                closing: false,
            })
        },
    );
    cx.spawn(async move |cx| {
        let handle: AnyWindowHandle = opened.await.map_err(|_| OPEN_ERROR)?.into();
        let shown = handle
            .update(cx, |_, window, _| {
                if present(window).is_none() {
                    window.remove_window();
                    return false;
                }
                true
            })
            .map_err(|_| OPEN_ERROR)?;
        if shown {
            Ok(handle)
        } else {
            Err(OPEN_ERROR.into())
        }
    })
}

pub fn close(handle: AnyWindowHandle, cx: &mut App) {
    if handle.downcast::<Mini>().is_some() {
        let _ = handle.update(cx, |_, window, _| window.remove_window());
    }
}

#[derive(Default)]
struct Press(Option<(MouseButton, Point<Pixels>)>);

impl Press {
    fn moved(&mut self, button: Option<MouseButton>, at: Point<Pixels>) -> bool {
        let Some((original, down)) = self.0 else {
            return false;
        };
        if button != Some(original) {
            self.0 = None;
            return false;
        }
        if (at - down).magnitude() < DRAG_THRESHOLD {
            return false;
        }
        // AppKit's drag loop may consume mouse-up. Clear before entering it,
        // so a later release can never activate chat or close this panel.
        self.0 = None;
        original == MouseButton::Left
    }

    fn release(&mut self, button: MouseButton, at: Point<Pixels>) -> Option<Command> {
        let (original, down) = self.0.take()?;
        if button != original || (at - down).magnitude() >= DRAG_THRESHOLD {
            return None;
        }
        match button {
            MouseButton::Left => Some(Command::Chat),
            MouseButton::Right => Some(Command::ToggleMini),
            _ => None,
        }
    }
}

struct Mini {
    cat: Arc<RenderImage>,
    tx: Sender<Event>,
    press: Press,
    #[cfg(not(target_os = "macos"))]
    drag: Option<Point<Pixels>>,
    closing: bool,
}

impl Mini {
    fn down(&mut self, event: &MouseDownEvent, _: &mut Window, _: &mut Context<Self>) {
        #[cfg(not(target_os = "macos"))]
        {
            self.drag = None;
        }
        self.press.0 = Some((event.button, event.position));
    }

    fn up(&mut self, event: &MouseUpEvent, _: &mut Window, cx: &mut Context<Self>) {
        #[cfg(not(target_os = "macos"))]
        {
            self.drag = None;
        }
        if !self.closing
            && let Some(command) = self.press.release(event.button, event.position)
        {
            self.closing = command == Command::ToggleMini;
            let tx = self.tx.clone();
            cx.spawn(async move |_, _| {
                let _ = tx.send(Event::Menu(command)).await;
            })
            .detach();
        }
    }
}

impl Render for Mini {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .id("mini")
            .test_support()
            .size_full()
            .cursor_pointer()
            .opacity(0.87)
            .hover(|s| s.opacity(1.))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::down))
            .on_mouse_down(MouseButton::Right, cx.listener(Self::down))
            .on_mouse_move(cx.listener(|s, e: &MouseMoveEvent, w, _| {
                if s.closing {
                    return;
                }
                #[cfg(not(target_os = "macos"))]
                if let (Some(position), Some(MouseButton::Left)) = (s.drag, e.pressed_button) {
                    crate::menu::move_panel(w, position);
                    return;
                }
                #[cfg(not(target_os = "macos"))]
                let start = s.press.0.map(|(_, at)| at);
                if s.press.moved(e.pressed_button, e.position) {
                    // X11 override-redirect windows bypass the window manager;
                    // Win32 GPUI has no native start_window_move callback.
                    #[cfg(not(target_os = "macos"))]
                    if let Some(at) = start
                        && crate::menu::move_panel(w, at)
                    {
                        s.drag = Some(at);
                        return;
                    }
                    w.start_window_move();
                }
            }))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::up))
            .on_mouse_up(MouseButton::Right, cx.listener(Self::up))
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|s, _, _, _| s.press.0 = None),
            )
            .on_mouse_up_out(
                MouseButton::Right,
                cx.listener(|s, _, _, _| s.press.0 = None),
            )
            .child(img(self.cat.clone()).size_full())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::{TestAppContext, test::TestWindowExt};

    #[test]
    fn position_respects_menu_bar_and_dock_without_taking_focus() {
        let screen = Bounds {
            origin: point(px(82.), px(35.)),
            size: size(px(1200.), px(730.)),
        };
        let config = options(screen, DisplayId::new(1));
        assert!(
            config.show == !cfg!(target_os = "macos")
                && !config.focus
                && !config.is_resizable
                && !config.is_minimizable
        );
        assert!(config.titlebar.is_none());
        assert_eq!(config.kind, WindowKind::PopUp);
        assert_eq!(
            config.window_background,
            WindowBackgroundAppearance::Transparent
        );
        let Some(WindowBounds::Windowed(bounds)) = config.window_bounds else {
            panic!()
        };
        assert_eq!(bounds.right(), screen.right() - px(20.));
        assert_eq!(bounds.bottom(), screen.bottom() - px(72.));
    }

    #[test]
    fn drag_or_missing_press_never_activates_chat() {
        use MouseButton::{Left, Right};
        let down = point(px(22.), px(31.));
        let jitter = down + point(px(1.), px(-2.));
        let moved = down + point(px(5.), px(0.));
        let mut press = Press(Some((Left, down)));
        assert!(!press.moved(Some(Left), jitter));
        assert!(press.moved(Some(Left), moved));
        assert!(!press.moved(Some(Left), moved));
        assert_eq!(press.release(Left, down), None);
        assert_eq!(Press(Some((Left, down))).release(Left, moved), None);
        assert_eq!(Press(Some((Right, down))).release(Left, down), None);
        assert_eq!(
            Press(Some((Left, down))).release(Left, jitter),
            Some(Command::Chat)
        );
        assert_eq!(
            Press(Some((Right, down))).release(Right, jitter),
            Some(Command::ToggleMini)
        );
    }

    #[gpui_kit::test]
    fn closing_workspace_with_mini_does_not_reenter_the_owner(cx: &mut TestAppContext) {
        let (workspace, app) = crate::tests::fixture(cx, false);
        let tx = app.read_with(cx, |s, _| s.tx.clone());
        let cat = app.read_with(cx, |s, _| s.cat.clone());
        let handle: AnyWindowHandle = cx
            .open_window(size(px(EDGE), px(EDGE)), |_, _| Mini {
                cat,
                tx,
                press: Press::default(),
                #[cfg(not(target_os = "macos"))]
                drag: None,
                closing: false,
            })
            .into();
        cx.run_until_parked();
        cx.update_window(workspace, |_, _, cx| {
            app.update(cx, |s, cx| {
                s.studio.mini = Some(handle);
                assert!(s.try_close(cx));
            });
        })
        .unwrap();
        cx.run_until_parked();
        assert!(!cx.windows().contains(&handle));
        assert!(app.read_with(cx, |s, _| s.studio.quitting && s.studio.mini.is_none()));
    }

    #[gpui_kit::test]
    fn real_mascot_receives_clicks_only_and_closes_independently(cx: &mut TestAppContext) {
        let (tx, rx) = async_channel::bounded(2);
        cx.update(gpui_kit::init);
        let handle = cx.open_window(size(px(EDGE), px(EDGE)), |_, cx| Mini {
            cat: crate::ui::mascot(cx),
            tx,
            press: Press::default(),
            #[cfg(not(target_os = "macos"))]
            drag: None,
            closing: false,
        });
        let handle: AnyWindowHandle = handle.into();
        cx.run_until_parked();
        assert!(rx.is_empty());
        handle
            .update(cx, |_, w, cx| {
                w.render_frame(cx);
                assert!(w.find("mini").visible());
                w.click("mini", cx);
            })
            .unwrap();
        cx.run_until_parked();
        assert!(matches!(rx.try_recv(), Ok(Event::Menu(Command::Chat))));
        handle
            .update(cx, |_, w, cx| {
                w.right_click("mini", cx);
                w.right_click("mini", cx);
            })
            .unwrap();
        cx.run_until_parked();
        assert!(matches!(
            rx.try_recv(),
            Ok(Event::Menu(Command::ToggleMini))
        ));
        assert!(rx.is_empty());
        cx.update(|cx| close(handle, cx));
        cx.run_until_parked();
        assert!(!cx.windows().contains(&handle));
    }
}
