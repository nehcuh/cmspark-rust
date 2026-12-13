//! Unfocused GPUI panels carry only display coordinates. The selection panel
//! becomes a small cancel control while the user sets up a delayed screenshot.
use super::{
    AsyncApp, Context, DisplayId, Duration, NSPoint, NSRect, NSSize, Pixels, Point, Result, Screen,
    Selection, Sender, Shot, SystemTime, UNAVAILABLE, Window, WindowHandle, panel,
};
use gpui_kit::base::TestSupportExt;
use gpui_kit::{
    AppContext, Bounds, FocusHandle, InteractiveElement, IntoElement, KeyDownEvent, MouseButton,
    MouseDownEvent, MouseMoveEvent, MouseUpEvent, ParentElement, Render, Styled,
    WindowBackgroundAppearance, WindowBounds, WindowKind, WindowOptions, div, px, rgb, rgba, size,
};
use objc2_app_kit::{NSScreenSaverWindowLevel, NSWindowAnimationBehavior, NSWindowStyleMask};
use objc2_foundation::ns_string;

pub(super) struct Picker {
    tx: Sender<Selection>,
    focus: FocusHandle,
    screen: Screen,
    hint: String,
    start: Option<Point<Pixels>>,
    cursor: Point<Pixels>,
    pub(super) remaining: Option<u8>,
}

impl Picker {
    pub(super) async fn open(
        screen: Screen,
        purpose: Shot,
        delay: Duration,
        tx: Sender<Selection>,
        cx: &mut AsyncApp,
    ) -> Result<WindowHandle<Self>> {
        let frame = screen.bounds.size;
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(Bounds {
                origin: Point::default(),
                size: size(px(frame.width as f32), px(frame.height as f32)),
            })),
            display_id: Some(screen.id),
            titlebar: None,
            kind: WindowKind::PopUp,
            window_background: WindowBackgroundAppearance::Transparent,
            focus: false,
            show: false,
            is_movable: false,
            app_owns_titlebar_drag: true,
            is_resizable: false,
            is_minimizable: false,
            ..Default::default()
        };
        let action = match purpose {
            Shot::Copy => "复制截图",
            Shot::Ask => "截图提问",
            Shot::Translate => "截图翻译",
            Shot::Ocr => "识别文字",
            Shot::Todo => "截图待办",
        };
        let hint = if delay.is_zero() {
            format!("拖动框选 · {action}   /   Esc 取消")
        } else {
            format!("框选后 {} 秒{action}   /   Esc 取消", delay.as_secs())
        };
        cx.open_window(options, move |w, cx| {
            let close = tx.clone();
            w.on_window_should_close(cx, move |_, _| {
                close.close();
                true
            });
            let focus = cx.focus_handle();
            focus.focus(w, cx);
            cx.new(|_| Self {
                tx,
                focus,
                screen,
                hint,
                start: None,
                cursor: Point::default(),
                remaining: None,
            })
        })
        .await
        .map_err(|_| UNAVAILABLE)
    }

    pub(super) fn present(&self, w: &Window, preferred: DisplayId) -> Result<()> {
        let p = panel(w).ok_or(UNAVAILABLE)?;
        p.setTitle(ns_string!("CMspark Mini 选区"));
        p.setStyleMask(NSWindowStyleMask::NonactivatingPanel);
        p.setHidesOnDeactivate(false);
        p.setExcludedFromWindowsMenu(true);
        p.setHasShadow(false);
        p.setAnimationBehavior(NSWindowAnimationBehavior::None);
        p.setLevel(NSScreenSaverWindowLevel);
        let frame = Screen::cocoa_frame(self.screen.bounds);
        p.setFrame_display(frame, true);
        if p.frame() != frame {
            return Err(UNAVAILABLE);
        }
        p.orderFrontRegardless();
        if self.screen.id == preferred {
            p.makeKeyWindow();
        }
        Ok(())
    }

    pub(super) fn shrink(&mut self, w: &Window, chosen: Screen) -> Result<()> {
        let p = panel(w).ok_or(UNAVAILABLE)?;
        p.orderOut(None);
        if chosen == self.screen {
            let b = chosen.bounds;
            let rect = NSRect::new(
                NSPoint::new(b.origin.x + (b.size.width - 182.) / 2., b.origin.y + 48.),
                NSSize::new(182., 38.),
            );
            p.setTitle(ns_string!("CMspark Mini 取消截图"));
            p.setBecomesKeyOnlyIfNeeded(true);
            p.setFrame_display(Screen::cocoa_frame(rect), true);
            p.orderFrontRegardless();
        }
        Ok(())
    }

    fn finish(&mut self, event: &MouseUpEvent, w: &mut Window, cx: &mut Context<Self>) {
        let Some(start) = self.start.take() else {
            return;
        };
        if let Some(rect) = self.screen.select(start, event.position) {
            if w.viewport_size()
                != size(
                    px(self.screen.bounds.size.width as f32),
                    px(self.screen.bounds.size.height as f32),
                )
            {
                self.tx.close();
                return;
            }
            let _ = self.tx.try_send(Selection {
                screen: self.screen,
                rect,
                time: SystemTime::now(),
            });
        }
        cx.notify();
    }
}

impl Render for Picker {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let root = div()
            .id("mini-region")
            .test_support()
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
        if let Some(left) = self.remaining {
            return root
                .flex()
                .items_center()
                .justify_center()
                .rounded_full()
                .bg(rgba(0x171928f7))
                .text_color(rgb(0xffffff))
                .text_sm()
                .cursor_pointer()
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|s, _, _, _| {
                        s.tx.close();
                    }),
                )
                .child(format!("{left} 秒后截图   ·   取消"));
        }
        let mut surface = root
            .relative()
            .cursor_crosshair()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|s, e: &MouseDownEvent, _, cx| {
                    s.start = Some(e.position);
                    s.cursor = e.position;
                    cx.notify();
                }),
            )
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
            .on_mouse_up_out(MouseButton::Left, cx.listener(Self::finish));
        let dim = rgba(0x0b102845);
        if let Some(rect) = self.start.and_then(|a| self.screen.select(a, self.cursor)) {
            let x = px((rect.origin.x - self.screen.bounds.origin.x) as f32);
            let y = px((rect.origin.y - self.screen.bounds.origin.y) as f32);
            let width = px(rect.size.width as f32);
            let height = px(rect.size.height as f32);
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
                    .child(self.hint.clone()),
            );
        }
        surface
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::{TestAppContext, point, test::TestWindowExt};

    fn screen() -> Screen {
        Screen {
            id: DisplayId::new(2),
            bounds: NSRect::new(NSPoint::new(-800., -50.), NSSize::new(800., 600.)),
        }
    }

    #[test]
    fn crops_in_global_points_without_expanding_a_click_or_escaping_the_display() {
        let screen = screen();
        let start = point(px(210.5), px(260.5));
        assert_eq!(
            screen.select(start, point(px(-30.), px(-30.))),
            Some(NSRect::new(
                NSPoint::new(-800., -50.),
                NSSize::new(211., 261.)
            ))
        );
        assert_eq!(
            screen.select(start, point(px(1050.), px(890.))),
            Some(NSRect::new(
                NSPoint::new(-590., 210.),
                NSSize::new(590., 340.)
            ))
        );
        assert!(screen.select(start, start).is_none());
        assert!(
            screen
                .select(start, start + point(px(1.), px(1.)))
                .is_none()
        );
        assert!(screen.select(start, point(px(f32::NAN), px(80.))).is_none());
    }

    #[test]
    fn stale_time_changed_display_or_invalid_delay_require_a_new_gesture() {
        for seconds in [0, 3, 5, 10] {
            assert_eq!(
                super::super::validate_delay(seconds).unwrap().as_secs(),
                u64::from(seconds)
            );
        }
        for invalid in [1, 4, 9, 11, 255] {
            assert!(super::super::validate_delay(invalid).is_err());
        }
        let wait = Duration::from_secs(5);
        let old = screen();
        let mut selection = Selection {
            screen: old,
            rect: old.bounds,
            time: SystemTime::now(),
        };
        assert!(!selection.valid(wait, Some(old)));
        selection.time -= wait;
        assert!(selection.valid(wait, Some(old)));
        assert!(!selection.valid(wait, None));
        let mut moved = old;
        moved.bounds.origin.x += 2.;
        assert!(!selection.valid(wait, Some(moved)));
        selection.time -= Duration::from_secs(5);
        assert!(!selection.valid(wait, Some(old)));
    }

    #[gpui_kit::test]
    fn headless_picker_needs_a_drag_and_accepts_escape_right_click_and_countdown_cancel(
        cx: &mut TestAppContext,
    ) {
        cx.update(gpui_kit::init);
        for mode in 0..3 {
            let (tx, rx) = async_channel::bounded(1);
            let window = cx.open_window(size(px(800.), px(600.)), |w, cx| {
                let focus = cx.focus_handle();
                focus.focus(w, cx);
                Picker {
                    tx,
                    focus,
                    screen: screen(),
                    hint: "test".into(),
                    start: None,
                    cursor: Point::default(),
                    remaining: (mode == 2).then_some(3),
                }
            });
            cx.run_until_parked();
            cx.update_window(window.into(), |_, w, cx| {
                w.render_frame(cx);
                match mode {
                    0 => {
                        w.click("mini-region", cx);
                        assert!(rx.is_empty() && !rx.is_closed());
                        w.drag(point(px(340.), px(310.)), point(px(140.), px(142.)), cx);
                        let pick = rx.try_recv().unwrap();
                        assert_eq!(
                            pick.rect,
                            NSRect::new(NSPoint::new(-660., 92.), NSSize::new(200., 168.))
                        );
                        w.press("escape", cx);
                    }
                    1 => w.right_click("mini-region", cx),
                    _ => w.click("mini-region", cx),
                }
                assert!(rx.is_empty() && rx.is_closed());
                w.remove_window();
            })
            .unwrap();
        }
    }
}
