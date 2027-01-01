//! Mini owns only its gesture and transient palette. Workspace owns user actions.
use crate::{Event, Workspace};
use std::time::Duration;
mod actions;
#[cfg(feature = "snapshot")]
pub use actions::preview;
#[cfg(target_os = "macos")]
mod capture;
pub(crate) mod chat;
mod meeting;
mod panel;
#[cfg(any(not(target_os = "macos"), test))]
mod region;
mod shot;
pub(crate) mod tasks;
mod todo;
pub(crate) mod tools;

const HOLD: Duration = Duration::from_millis(450);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Shot {
    Copy,
    Todo,
    Ask,
    Translate,
    Ocr,
}

pub(crate) enum Action {
    Workspace,
    Chat,
    Meetings,
    Tasks,
    Search,
    Translate,
    Hide,
    Image(Shot, zeroize::Zeroizing<Vec<u8>>),
}

#[derive(Debug, Eq, PartialEq)]
enum Gesture {
    Menu,
    Hide,
}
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
        show: !cfg!(any(feature = "snapshot", target_os = "macos")), // AppKit needs manual NSPanel setup.
        is_movable: true,
        app_owns_titlebar_drag: true,
        is_resizable: false,
        is_minimizable: false,
        ..Default::default()
    }
}

#[cfg(target_os = "macos")]
fn native_panel(window: &Window) -> Option<objc2::rc::Retained<NSPanel>> {
    let handle = HasWindowHandle::window_handle(window).ok()?;
    let RawWindowHandle::AppKit(native) = handle.as_raw() else {
        return None;
    };
    // SAFETY: GPUI lends this window's NSView through the AppKit handle. Only
    // borrow it on the main thread and never store the view or panel.
    let view = unsafe { native.ns_view.cast::<NSView>().as_ref() };
    view.window()?.downcast::<NSPanel>().ok()
}
#[cfg(target_os = "macos")]
fn present(window: &Window) -> Option<()> {
    let panel = native_panel(window)?;
    let view = panel.contentView()?;
    // NSPanel otherwise disappears when switching to another app. Keep Mini
    // above document windows but below menus, and leave keyboard focus alone.
    panel.setHidesOnDeactivate(false);
    panel.setCanHide(false);
    panel.setBecomesKeyOnlyIfNeeded(true);
    panel.setExcludedFromWindowsMenu(true);
    panel.setLevel(NSFloatingWindowLevel);
    panel.setHasShadow(false);
    view.setAccessibilityLabel(Some(ns_string!("CMspark Mini，快捷操作")));
    view.setToolTip(Some(ns_string!(
        "点按选择操作 · 长按打开主窗口 · 拖动移位 · 右键隐藏"
    )));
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
    workspace: Option<gpui_kit::WeakEntity<Workspace>>,
    cx: &mut App,
) -> Task<Result<AnyWindowHandle, String>> {
    let Some(display) = cx.primary_display() else {
        return Task::ready(Err(OPEN_ERROR.into()));
    };
    let opened = cx.open_window(
        options(display.visible_bounds(), display.id()),
        move |w, cx| {
            cx.new(|cx| {
                let mut mini = Mini::new(cat, tx, w, cx);
                mini.workspace = workspace;
                mini
            })
        },
    );
    cx.spawn(async move |cx| {
        let handle: AnyWindowHandle = opened.await.map_err(|_| OPEN_ERROR)?.into();
        let shown = handle
            .update(cx, |_, window, _| {
                if !cfg!(feature = "snapshot") && present(window).is_none() {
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

    fn release(&mut self, button: MouseButton, at: Point<Pixels>) -> Option<Gesture> {
        let (original, down) = self.0.take()?;
        if button != original || (at - down).magnitude() >= DRAG_THRESHOLD {
            return None;
        }
        match button {
            MouseButton::Left => Some(Gesture::Menu),
            MouseButton::Right => Some(Gesture::Hide),
            _ => None,
        }
    }
}

struct Mini {
    #[cfg(windows)]
    keyboard: Option<gpui_kit::FocusHandle>,
    cat: Arc<RenderImage>,
    tx: Sender<Event>,
    press: Press,
    #[cfg(not(target_os = "macos"))]
    drag: Option<Point<Pixels>>,
    closing: bool,
    window: AnyWindowHandle,
    palette: actions::State,
    workspace: Option<gpui_kit::WeakEntity<Workspace>>,
    hold: Option<Task<()>>,
    dismiss_on_release: bool,
}

impl Mini {
    fn new(
        cat: Arc<RenderImage>,
        tx: Sender<Event>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        w.set_window_title("CMspark Mini");
        #[cfg(windows)]
        cx.observe_window_activation(w, |s, w, cx| {
            if !w.is_window_active() && s.keyboard.take().is_some() {
                crate::menu::nonactivating(w);
                cx.notify();
            }
        })
        .detach();
        cx.on_release(|s, cx| {
            s.palette.close(cx);
        })
        .detach();
        Self {
            #[cfg(windows)]
            keyboard: None,
            cat,
            tx,
            press: Press::default(),
            window: Window::window_handle(w),
            #[cfg(not(target_os = "macos"))]
            drag: None,
            closing: false,
            palette: Default::default(),
            workspace: None,
            hold: None,
            dismiss_on_release: false,
        }
    }

    fn cancel_press(&mut self) {
        self.press.0 = None;
        self.hold = None;
        #[cfg(not(target_os = "macos"))]
        {
            self.drag = None;
        }
    }

    fn down(&mut self, event: &MouseDownEvent, w: &mut Window, cx: &mut Context<Self>) {
        self.cancel_press();
        if self.closing {
            return;
        }
        self.press.0 = Some((event.button, event.position));
        if event.button == MouseButton::Left {
            self.dismiss_on_release = self.palette.dismiss_on_press(cx);
            self.hold = Some(cx.spawn_in(w, async move |this, cx| {
                cx.background_executor().timer(HOLD).await;
                let _ = this.update_in(cx, |s, _, cx| {
                    // Captured move/up events own the gesture. An inactive panel's
                    // cached cursor position can predate this mouse-down.
                    if let Some((MouseButton::Left, _)) = s.press.0.take()
                        && !s.closing
                    {
                        s.palette.close(cx);
                        s.send(Action::Workspace, cx);
                    }
                });
            }));
        }
    }
    fn motion(&mut self, e: &MouseMoveEvent, w: &mut Window, cx: &mut Context<Self>) {
        if self.closing {
            return;
        }
        #[cfg(not(target_os = "macos"))]
        if let Some(position) = self.drag {
            if e.pressed_button == Some(MouseButton::Left) {
                crate::menu::move_panel(w, position);
            } else {
                self.cancel_press();
            }
            return;
        }
        #[cfg(not(target_os = "macos"))]
        let start = self.press.0.map(|(_, at)| at);
        if self.press.moved(e.pressed_button, e.position) {
            self.hold = None;
            self.palette.close(cx);
            // X11 override-redirect windows bypass the window manager;
            // Win32 GPUI has no native start_window_move callback.
            #[cfg(not(target_os = "macos"))]
            if let Some(at) = start
                && crate::menu::move_panel(w, at)
            {
                self.drag = Some(at);
                return;
            }
            // The GPUI test platform has no OS window manager.
            if !cfg!(test) {
                w.start_window_move();
            }
        }
    }
    fn up(&mut self, event: &MouseUpEvent, w: &mut Window, cx: &mut Context<Self>) {
        self.hold = None;
        #[cfg(not(target_os = "macos"))]
        {
            self.drag = None;
        }
        if self.closing {
            return;
        }
        match self.press.release(event.button, event.position) {
            Some(Gesture::Menu) if !self.dismiss_on_release => self.toggle_palette(w, cx),
            Some(Gesture::Menu) => (),
            Some(Gesture::Hide) => {
                self.palette.close(cx);
                self.send(Action::Hide, cx);
            }
            None => (),
        }
    }

    fn send(&mut self, action: Action, cx: &mut Context<Self>) {
        if self.closing {
            return;
        }
        self.closing = matches!(action, Action::Hide);
        let tx = self.tx.clone();
        let window = self.window;
        cx.spawn(async move |_, _| {
            let _ = tx.send(Event::Mini(window, action)).await;
        })
        .detach();
    }

    fn captured(&mut self, purpose: Shot, png: Vec<u8>, cx: &mut Context<Self>) {
        self.send(Action::Image(purpose, zeroize::Zeroizing::new(png)), cx);
    }
}

impl Render for Mini {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let cat = div();
        #[cfg(windows)]
        let cat = if let Some(focus) = &self.keyboard {
            cat.track_focus(focus)
                .rounded_full()
                .bg(gpui_kit::rgb(0xddeaff))
                .on_key_down(cx.listener(|s, event: &gpui_kit::KeyDownEvent, w, cx| {
                    match event.keystroke.key.as_str() {
                        "enter" | "space" if !s.closing => s.toggle_palette(w, cx),
                        "escape" => s.send(Action::Workspace, cx),
                        _ => return,
                    }
                    cx.stop_propagation();
                }))
        } else {
            cat
        };
        cat.id("mini")
            .test_support()
            .size_full()
            .cursor_pointer()
            .opacity(0.87)
            .hover(|s| s.opacity(1.))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::down))
            .on_mouse_down(MouseButton::Right, cx.listener(Self::down))
            // Drag events outside the 58 px panel do not hit the cat. Listen
            // to this window's captured moves, without a global input monitor.
            .child(
                gpui_kit::canvas(|_, _, _| (), {
                    let owner = cx.weak_entity();
                    move |_, _, w, _| {
                        w.on_mouse_event::<MouseMoveEvent>(move |e, phase, w, cx| {
                            if phase == gpui_kit::DispatchPhase::Capture {
                                let _ = owner.update(cx, |s, cx| s.motion(e, w, cx));
                            }
                        });
                    }
                })
                .absolute()
                .size_full(),
            )
            .on_mouse_up(MouseButton::Left, cx.listener(Self::up))
            .on_mouse_up(MouseButton::Right, cx.listener(Self::up))
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|s, _, _, _| s.cancel_press()),
            )
            .on_mouse_up_out(
                MouseButton::Right,
                cx.listener(|s, _, _, _| s.cancel_press()),
            )
            .child(img(self.cat.clone()).size_full())
    }
}

impl crate::Workspace {
    #[cfg(windows)]
    pub(crate) fn focus_mini(&mut self, cx: &mut Context<Self>) {
        let Some(owner) = self.studio.mini.and_then(|h| h.downcast::<Mini>()) else {
            return;
        };
        // Opening the palette reads the workspace. Release our mutable borrow
        // before activating the floating window.
        cx.defer(move |cx| {
            let _ = owner.update(cx, |s, w, cx| {
                if s.closing || crate::menu::interactive_panel(w).is_none() {
                    return;
                }
                let focus = cx.focus_handle();
                focus.focus(w, cx);
                s.keyboard = Some(focus);
                w.activate_window();
                cx.notify();
            });
        });
    }
    pub(crate) fn remember_mini(&mut self, visible: bool) {
        let value = if visible { "1" } else { "0" };
        if let Some(db) = &self.local
            && db.get("mini_visible").ok().flatten().as_deref() != Some(value)
            && db.set("mini_visible", value).is_err()
        {
            self.notice = "小猫的显示偏好未保存，下次启动请重新选择。".into();
        }
    }
    #[cfg(not(feature = "snapshot"))]
    pub(crate) fn restore_mini(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if self.studio.mini.is_none()
            && self
                .local
                .as_ref()
                .and_then(|db| db.get("mini_visible").ok().flatten())
                .as_deref()
                == Some("1")
        {
            self.menu_command(crate::menu::Command::ToggleMini, w, cx);
        }
    }
    pub(crate) fn mini_action(
        &mut self,
        owner: AnyWindowHandle,
        action: Action,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.studio.mini != Some(owner) || self.studio.quitting || self.local.is_none() {
            return;
        }
        use crate::menu::Command;
        match action {
            Action::Workspace => self.menu_command(Command::Show, w, cx),
            Action::Hide => self.menu_command(Command::ToggleMini, w, cx),
            Action::Chat => self.menu_command(Command::Chat, w, cx),
            Action::Meetings => meeting::open(self, cx),
            Action::Tasks => tasks::open(self, cx),
            Action::Translate => tools::open(tools::Kind::Translate, None, cx),
            Action::Search => tools::open(tools::Kind::Search, None, cx),
            Action::Image(shot, png) => match shot {
                Shot::Ocr => tools::open(tools::Kind::Ocr, Some(png), cx),
                Shot::Ask => tools::open(tools::Kind::Ask, Some(png), cx),
                Shot::Translate => tools::open(tools::Kind::ImageTranslation, Some(png), cx),
                Shot::Todo => todo::open(self, png, cx),
                Shot::Copy => (),
            },
        }
        cx.notify();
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
            Some(Gesture::Menu)
        );
        assert_eq!(
            Press(Some((Right, down))).release(Right, jitter),
            Some(Gesture::Hide)
        );
    }

    #[gpui_kit::test]
    fn closing_workspace_with_mini_does_not_reenter_the_owner(cx: &mut TestAppContext) {
        let (workspace, app) = crate::tests::fixture(cx, false);
        let tx = app.read_with(cx, |s, _| s.tx.clone());
        let cat = app.read_with(cx, |s, _| s.cat.clone());
        let handle: AnyWindowHandle = cx
            .open_window(size(px(EDGE), px(EDGE)), |w, cx| Mini::new(cat, tx, w, cx))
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
    fn closed_or_replaced_cat_cannot_post_a_late_action(cx: &mut TestAppContext) {
        let (window, app) = crate::tests::fixture(cx, false);
        let (tx, _rx) = async_channel::bounded(2);
        let h = cx.open_window(size(px(EDGE), px(EDGE)), |w, cx| {
            Mini::new(crate::ui::mascot(cx), tx, w, cx)
        });
        let cat: AnyWindowHandle = h.into();
        window
            .update(cx, |_, w, cx| {
                app.update(cx, |s, cx| {
                    s.studio.mini = Some(cat);
                    s.remember_mini(true);
                    assert_eq!(
                        s.local
                            .as_ref()
                            .unwrap()
                            .get("mini_visible")
                            .unwrap()
                            .as_deref(),
                        Some("1")
                    );
                    s.mini_action(window, Action::Hide, w, cx);
                    assert_eq!(s.studio.mini, Some(cat));
                    s.mini_action(cat, Action::Hide, w, cx);
                    assert_eq!(
                        s.local
                            .as_ref()
                            .unwrap()
                            .get("mini_visible")
                            .unwrap()
                            .as_deref(),
                        Some("0")
                    );
                    s.mini_action(cat, Action::Chat, w, cx);
                })
            })
            .unwrap();
        cx.run_until_parked();
        assert_eq!(cx.windows(), vec![window]);
    }

    #[gpui_kit::test]
    fn toast_never_swallows_first_click(cx: &mut TestAppContext) {
        let (tx, rx) = async_channel::bounded(2);
        cx.update(gpui_kit::init);
        let mini = cx.open_window(size(px(EDGE), px(EDGE)), |w, cx| {
            Mini::new(crate::ui::mascot(cx), tx, w, cx)
        });
        cx.run_until_parked();
        mini.update(cx, |s, _, cx| s.note("截图已复制", cx))
            .unwrap();
        cx.run_until_parked();
        let first = mini
            .read_with(cx, |s, _| s.palette.handle.unwrap())
            .unwrap();
        mini.update(cx, |s, _, cx| s.note("屏幕已变化", cx))
            .unwrap();
        cx.run_until_parked();
        let toast = mini
            .read_with(cx, |s, _| s.palette.handle.unwrap())
            .unwrap();
        assert_ne!(first, toast);
        assert!(!cx.windows().contains(&first));
        let h: AnyWindowHandle = mini.into();
        h.update(cx, |_, w, cx| {
            w.render_frame(cx);
            w.click("mini", cx);
        })
        .unwrap();
        cx.run_until_parked();
        let menu = mini
            .read_with(cx, |s, _| s.palette.handle.unwrap())
            .unwrap();
        assert_ne!(toast, menu);
        assert!(!cx.windows().contains(&toast));
        cx.executor().advance_clock(Duration::from_secs(5));
        cx.run_until_parked();
        menu.update(cx, |_, w, cx| {
            w.render_frame(cx);
            assert!(w.find("mini-chat").visible());
            w.press("escape", cx)
        })
        .unwrap();
        cx.run_until_parked();
        assert!(!cx.windows().contains(&menu));
        assert!(rx.is_empty());
    }

    #[gpui_kit::test]
    fn release_cannot_reopen_a_palette_lost_during_press(cx: &mut TestAppContext) {
        let (tx, rx) = async_channel::bounded(4);
        cx.update(gpui_kit::init);
        let mini = cx.open_window(size(px(EDGE), px(EDGE)), |w, cx| {
            Mini::new(crate::ui::mascot(cx), tx, w, cx)
        });
        let id: AnyWindowHandle = mini.into();
        let mut v = gpui_kit::VisualTestContext::from_window(id, cx);
        v.update(|w, cx| w.render_frame(cx));
        let p = point(px(20.), px(20.));
        for blur_first in [false, true] {
            v.update(|w, cx| w.click("mini", cx));
            cx.run_until_parked();
            let menu = mini
                .read_with(cx, |s, _| s.palette.handle.unwrap())
                .unwrap();
            if blur_first {
                menu.downcast::<actions::Palette>()
                    .unwrap()
                    .update(cx, |s, w, _| {
                        s.blur(w);
                    })
                    .unwrap();
                cx.run_until_parked();
            }
            v.simulate_mouse_down(p, MouseButton::Left, Default::default());
            if !blur_first {
                let _ = menu.update(cx, |_, w, _| w.remove_window());
            }
            cx.run_until_parked();
            v.simulate_mouse_up(p, MouseButton::Left, Default::default());
            cx.run_until_parked();
            assert_eq!(cx.windows(), vec![id]);
            assert!(rx.is_empty());
        }
    }
    #[cfg(not(target_os = "macos"))]
    #[gpui_kit::test]
    fn releasing_outside_the_cat_also_retires_the_drag_anchor(cx: &mut TestAppContext) {
        let (tx, rx) = async_channel::bounded(1);
        cx.update(gpui_kit::init);
        let mini = cx.open_window(size(px(EDGE), px(EDGE)), |w, cx| {
            Mini::new(crate::ui::mascot(cx), tx, w, cx)
        });
        let id: AnyWindowHandle = mini.into();
        let mut v = gpui_kit::VisualTestContext::from_window(id, cx);
        v.update(|w, cx| w.render_frame(cx));
        let p = point(px(20.), px(20.));
        v.simulate_mouse_down(p, MouseButton::Left, Default::default());
        mini.update(cx, |s, _, _| s.drag = Some(p)).unwrap();
        v.simulate_mouse_up(
            point(px(80.), px(35.)),
            MouseButton::Left,
            Default::default(),
        );
        cx.run_until_parked();
        assert!(
            mini.read_with(cx, |s, _| s.drag.is_none()
                && s.press.0.is_none()
                && s.hold.is_none())
                .unwrap()
        );
        assert!(rx.is_empty());
    }

    #[gpui_kit::test]
    fn hold_is_one_shot_and_motion_cancels_it(cx: &mut TestAppContext) {
        let (tx, rx) = async_channel::bounded(4);
        cx.update(gpui_kit::init);
        let mini = cx.open_window(size(px(EDGE), px(EDGE)), |w, cx| {
            Mini::new(crate::ui::mascot(cx), tx, w, cx)
        });
        let id: AnyWindowHandle = mini.into();
        let mut v = gpui_kit::VisualTestContext::from_window(id, cx);
        v.update(|w, cx| w.render_frame(cx));
        let p = point(px(20.), px(20.));
        v.simulate_mouse_down(p, MouseButton::Left, Default::default());
        cx.run_until_parked();
        cx.executor().advance_clock(HOLD - Duration::from_millis(1));
        cx.run_until_parked();
        assert!(rx.is_empty());
        cx.executor().advance_clock(Duration::from_millis(2));
        cx.run_until_parked();
        assert!(matches!(rx.try_recv(),Ok(Event::Mini(owner,Action::Workspace)) if owner==id));
        v.simulate_mouse_up(p, MouseButton::Left, Default::default());
        v.simulate_mouse_down(p, MouseButton::Left, Default::default());
        v.simulate_mouse_move(
            p + point(px(78.), px(2.)),
            MouseButton::Left,
            Default::default(),
        );
        cx.executor().advance_clock(HOLD * 2);
        v.simulate_mouse_up(p, MouseButton::Left, Default::default());
        cx.run_until_parked();
        assert!(
            rx.is_empty()
                && mini
                    .read_with(cx, |s, _| s.palette.handle.is_none())
                    .unwrap()
        );
    }
    #[gpui_kit::test]
    fn real_mascot_receives_clicks_only_and_closes_independently(cx: &mut TestAppContext) {
        let (tx, rx) = async_channel::bounded(3);
        cx.update(gpui_kit::init);
        let mini = cx.open_window(size(px(EDGE), px(EDGE)), |w, cx| {
            Mini::new(crate::ui::mascot(cx), tx, w, cx)
        });
        let handle: AnyWindowHandle = mini.into();
        cx.run_until_parked();
        let click = |cx: &mut TestAppContext| {
            handle
                .update(cx, |_, w, cx| {
                    w.render_frame(cx);
                    w.click("mini", cx);
                })
                .unwrap();
            cx.run_until_parked();
        };
        click(cx);
        assert!(rx.is_empty(), "single click must not raise the workspace");
        let popup = mini
            .read_with(cx, |s, _| s.palette.handle.unwrap())
            .unwrap();
        popup
            .update(cx, |_, w, cx| {
                w.render_frame(cx);
                w.click("mini-screen", cx);
                w.render_frame(cx);
                assert!(w.find("mini-ocr").visible());
                w.click("mini-back", cx);
                w.render_frame(cx);
                w.click("mini-meetings", cx);
            })
            .unwrap();
        cx.run_until_parked();
        assert!(matches!(rx.try_recv(),Ok(Event::Mini(id,Action::Meetings)) if id==handle));
        assert!(!cx.windows().contains(&popup));
        click(cx);
        let popup = mini
            .read_with(cx, |s, _| s.palette.handle.unwrap())
            .unwrap();
        popup
            .update(cx, |_, w, cx| {
                w.render_frame(cx);
                w.click("mini-workspace", cx);
            })
            .unwrap();
        cx.run_until_parked();
        assert!(matches!(rx.try_recv(),Ok(Event::Mini(id,Action::Workspace)) if id==handle));
        handle
            .update(cx, |_, w, cx| {
                w.right_click("mini", cx);
                w.right_click("mini", cx);
            })
            .unwrap();
        cx.run_until_parked();
        assert!(matches!(rx.try_recv(),Ok(Event::Mini(id,Action::Hide)) if id==handle));
        assert!(rx.is_empty());
        cx.update(|cx| close(handle, cx));
        cx.run_until_parked();
        assert!(!cx.windows().contains(&handle));
    }
}
