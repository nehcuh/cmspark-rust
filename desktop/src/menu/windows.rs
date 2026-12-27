//! A real notification area icon, owned by its own message pump. The
//! workspace never interprets WM_COMMAND, window handles or external IDs.
use super::{Actions, COMMANDS, Command, portable::State};
use crate::Event;
use async_channel::Sender;
use gpui_kit::{Pixels, Point, Window};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use std::{
    ptr::{null, null_mut},
    sync::{
        Arc, Mutex,
        atomic::{AtomicU32, Ordering},
        mpsc,
    },
    time::Duration,
};
use windows_sys::{
    Win32::{
        Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM},
        System::LibraryLoader::GetModuleHandleW,
        UI::{Shell::*, WindowsAndMessaging::*},
    },
    core::w,
};

// Only the current GPUI window is used for these synchronous operations.
fn handle(w: &Window) -> Option<HWND> {
    if cfg!(test) {
        return None;
    }
    let RawWindowHandle::Win32(h) = HasWindowHandle::window_handle(w).ok()?.as_raw() else {
        return None;
    };
    Some(h.hwnd.get() as HWND)
}

pub(crate) fn nonactivating(w: &Window) -> Option<()> {
    let hwnd = handle(w)?;
    // SAFETY: GPUI lends a live window on this GUI thread.
    unsafe {
        let style = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
        let resting =
            (style | (WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW) as isize) & !(WS_EX_APPWINDOW as isize);
        SetWindowLongPtrW(hwnd, GWL_EXSTYLE, resting);
        (GetWindowLongPtrW(hwnd, GWL_EXSTYLE) & WS_EX_NOACTIVATE as isize != 0).then_some(())
    }
}

/// A passive mascot must never steal focus. Only the explicitly focused
/// mascot and its interactive surfaces participate in window navigation.
pub(crate) fn interactive_panel(w: &Window) -> Option<()> {
    let hwnd = handle(w)?;
    // SAFETY: only update extended styles on the borrowed GUI-thread window.
    unsafe {
        let flags = (WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE) as isize;
        let style = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
        SetWindowLongPtrW(
            hwnd,
            GWL_EXSTYLE,
            (style & !flags) | WS_EX_APPWINDOW as isize,
        );
        (GetWindowLongPtrW(hwnd, GWL_EXSTYLE) & flags == 0).then_some(())
    }
}

pub(crate) fn move_panel(w: &Window, anchor: Point<Pixels>) -> bool {
    let Some(hwnd) = handle(w) else { return false };
    let mut pos = POINT::default();
    // SAFETY: both the borrowed HWND and stack output pointer are valid
    // throughout the calls. Moving Mini cannot raise or activate it.
    unsafe {
        if GetCursorPos(&mut pos) == 0 {
            return false;
        }
        let offset = |a: Pixels| (f32::from(a) * w.scale_factor()).round() as i32;
        SetWindowPos(
            hwnd,
            null_mut(),
            pos.x - offset(anchor.x),
            pos.y - offset(anchor.y),
            0,
            0,
            SWP_NOACTIVATE | SWP_NOSIZE | SWP_NOZORDER,
        ) != 0
    }
}

pub(crate) fn panel_visible(w: &Window, show: bool) -> bool {
    let Some(hwnd) = handle(w) else { return false };
    // SAFETY: queue the visibility change on GPUI's own HWND without stealing focus.
    unsafe { ShowWindowAsync(hwnd, if show { SW_SHOWNOACTIVATE } else { SW_HIDE }) != 0 }
}

// Called on a later turn, after panel_visible(false). ShowWindowAsync
// only acknowledges queuing, so verify the live HWND after composition.
pub(crate) fn dismiss_countdown(w: &Window) -> bool {
    let Some(hwnd) = handle(w) else { return false };
    // SAFETY: the borrowed HWND is on the GPUI thread. No synchronous
    // visibility change here, which would reenter the window's callbacks.
    unsafe {
        ::windows::Win32::Graphics::Dwm::DwmFlush().is_ok()
            && IsWindow(hwnd) != 0
            && IsIconic(hwnd) == 0
            && IsWindowVisible(hwnd) == 0
    }
}

pub(super) fn hide(w: &Window) -> bool {
    let Some(hwnd) = handle(w) else {
        return false;
    };
    // SAFETY: asynchronous to avoid re-entering a GPUI close callback.
    unsafe { ShowWindowAsync(hwnd, SW_HIDE) != 0 }
}
// Wait for the actual show, and never steal focus back after an
// intervening switch to a third application.
fn request_focus(
    visible: bool,
    minimized: bool,
    before: usize,
    current: usize,
    owner: usize,
) -> bool {
    visible && !minimized && current != owner && (current == 0 || current == before)
}

pub(super) fn restore(w: &Window, cx: &gpui_kit::App) {
    let Some(hwnd) = handle(w) else { return };
    // SAFETY: only queue visibility changes here. Synchronous ShowWindow
    // can re-enter GPUI before the current window update has unwound.
    let before = unsafe {
        let before = GetForegroundWindow() as usize;
        let command = if IsIconic(hwnd) != 0 {
            SW_RESTORE
        } else {
            SW_SHOW
        };
        if ShowWindowAsync(hwnd, command) == 0 {
            w.request_attention();
            return;
        }
        before
    };
    // Reborrow the original GPUI window after dispatch, never a cached
    // HWND. Windows may refuse a foreground request. In that case use its
    // normal taskbar notification, never simulated keyboard input.
    w.spawn(cx, async move |cx| {
        for _ in 0..4 {
            cx.background_executor()
                .timer(Duration::from_millis(16))
                .await;
            let done = cx.update(|w, _| {
                let Some(hwnd) = handle(w) else { return true };
                // SAFETY: no handle outlives this main-thread borrow.
                unsafe {
                    let visible = IsWindowVisible(hwnd) != 0;
                    let minimized = IsIconic(hwnd) != 0;
                    let current = GetForegroundWindow() as usize;
                    if request_focus(visible, minimized, before, current, hwnd as usize)
                        && SetForegroundWindow(hwnd) == 0
                    {
                        w.request_attention();
                    }
                    visible && !minimized
                }
            });
            if done.unwrap_or(true) {
                break;
            }
        }
    })
    .detach();
}

#[cfg(test)]
#[test]
fn restoring_waits_for_visibility_and_respects_a_foreground_switch() {
    assert!(!request_focus(false, false, 1, 1, 2));
    assert!(!request_focus(true, true, 1, 1, 2));
    assert!(!request_focus(true, false, 1, 2, 2));
    assert!(!request_focus(true, false, 1, 3, 2));
    assert!(request_focus(true, false, 1, 1, 2));
    assert!(request_focus(true, false, 1, 0, 2));
}

#[derive(Default)]
struct Shared {
    window: usize,
    state: State,
    closed: bool,
}

const SIGNAL: u32 = WM_APP + 31;
const REFRESH: u32 = WM_APP + 32;
const SHELL_EVENT: u32 = WM_APP + 33;
static TASKBAR: AtomicU32 = AtomicU32::new(0);

pub(super) struct Tray {
    slot: Arc<Mutex<Shared>>,
    done: mpsc::Receiver<()>,
}

impl Tray {
    pub(super) fn new(tx: Sender<Event>) -> Option<Self> {
        let actions = Actions::try_new(tx)?;
        let slot = Arc::new(Mutex::new(Shared::default()));
        let (finish, done) = mpsc::channel();
        let copy = slot.clone();
        std::thread::Builder::new()
            .name("cmspark-status".into())
            .spawn(move || {
                run(actions, copy);
                let _ = finish.send(());
            })
            .ok()?;
        Some(Self { slot, done })
    }
    pub(super) fn update(&self, state: State) {
        if let Ok(mut slot) = self.slot.lock() {
            slot.state = state;
            slot.wake();
        }
    }
}

impl Shared {
    // The pump clears this handle under the same mutex before destruction.
    fn wake(&self) {
        if self.window != 0 {
            // SAFETY: post integer-only wakeups to our private queue.
            unsafe {
                if self.closed {
                    PostMessageW(self.window as HWND, WM_CANCELMODE, 0, 0);
                }
                PostMessageW(self.window as HWND, REFRESH, 0, 0);
            }
        }
    }
}

impl Drop for Tray {
    fn drop(&mut self) {
        if let Ok(mut slot) = self.slot.lock() {
            slot.closed = true;
            slot.wake();
        }
        // A wedged Explorer must not block shutdown indefinitely.
        let _ = self.done.recv_timeout(Duration::from_millis(300));
    }
}

unsafe extern "system" fn callback(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    // SAFETY: window procedure for our own class. Translate callbacks to a
    // private pump on this thread; no borrowed pointers survive a dispatch.
    unsafe {
        if msg != 0 && msg == TASKBAR.load(Ordering::Relaxed) {
            PostMessageW(hwnd, REFRESH, 0, 0);
            return 0;
        }
        if msg == SIGNAL && wp == 1 {
            PostMessageW(hwnd, SHELL_EVENT, 0, lp);
            return 0;
        }
        if msg == WM_CLOSE {
            return 0;
        }
        DefWindowProcW(hwnd, msg, wp, lp)
    }
}

fn publish(icon: &mut NOTIFYICONDATAW, state: State) {
    icon.szTip.fill(0);
    for (dst, unit) in icon
        .szTip
        .iter_mut()
        .take(127)
        .zip(state.title().encode_utf16())
    {
        *dst = unit;
    }
    // SAFETY: hIcon and hWnd stay alive until after NIM_DELETE.
    unsafe {
        if Shell_NotifyIconW(NIM_MODIFY, icon) == 0 {
            Shell_NotifyIconW(NIM_ADD, icon);
        }
    }
}

fn popup(hwnd: HWND, state: State) -> Option<Command> {
    // SAFETY: the menu and owner are used exclusively by this pump.
    // TPM_RETURNCMD ties the selection to this popup, never WM_COMMAND.
    unsafe {
        let mut p = POINT::default();
        if GetCursorPos(&mut p) == 0 {
            return None;
        }
        let menu = CreatePopupMenu();
        if menu.is_null() {
            return None;
        }
        for cmd in COMMANDS {
            if cmd == Command::StopRecording && !state.recording {
                continue;
            }
            if matches!(cmd, Command::Settings | Command::Quit) {
                AppendMenuW(menu, MF_SEPARATOR, 0, null());
            }
            let label: Vec<u16> = state.label(cmd).encode_utf16().chain([0]).collect();
            AppendMenuW(menu, MF_STRING, cmd as usize, label.as_ptr());
        }
        SetForegroundWindow(hwnd);
        let selected = TrackPopupMenu(
            menu,
            TPM_RETURNCMD | TPM_NONOTIFY | TPM_RIGHTBUTTON,
            p.x,
            p.y,
            0,
            hwnd,
            null(),
        );
        PostMessageW(hwnd, WM_NULL, 0, 0);
        DestroyMenu(menu);
        Command::from_item(selected as isize, true, false)
            .filter(|cmd| *cmd != Command::StopRecording || state.recording)
    }
}

fn run(actions: Actions, slot: Arc<Mutex<Shared>>) {
    let png = super::tray_png();
    // SAFETY: window class, icon, callback and message pump all have one
    // owner. The top-level window is never shown. It receives Explorer's
    // TaskbarCreated broadcast so the notification icon survives a restart.
    unsafe {
        let class = WNDCLASSW {
            hInstance: GetModuleHandleW(null()),
            lpszClassName: w!("CMspark.Native.Tray"),
            lpfnWndProc: Some(callback),
            ..Default::default()
        };
        if RegisterClassW(&class) == 0 {
            return;
        }
        TASKBAR.store(
            RegisterWindowMessageW(w!("TaskbarCreated")),
            Ordering::Relaxed,
        );
        let hwnd = CreateWindowExW(
            WS_EX_TOOLWINDOW,
            class.lpszClassName,
            null(),
            WS_POPUP,
            0,
            0,
            0,
            0,
            null_mut(),
            null_mut(),
            class.hInstance,
            null(),
        );
        if !hwnd.is_null() {
            let image =
                CreateIconFromResourceEx(png.as_ptr(), png.len() as u32, 1, 0x30000, 32, 32, 0);
            if !image.is_null() {
                let mut icon = NOTIFYICONDATAW {
                    cbSize: size_of::<NOTIFYICONDATAW>() as u32,
                    hWnd: hwnd,
                    uID: 1,
                    uFlags: NIF_MESSAGE | NIF_ICON | NIF_TIP,
                    uCallbackMessage: SIGNAL,
                    hIcon: image,
                    ..Default::default()
                };
                {
                    let mut shared = slot.lock().unwrap_or_else(|e| e.into_inner());
                    shared.window = hwnd as usize;
                    shared.wake();
                }
                let mut msg = MSG::default();
                while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
                    let state = {
                        let shared = slot.lock().unwrap_or_else(|e| e.into_inner());
                        if shared.closed {
                            break;
                        }
                        shared.state
                    };
                    match msg.message {
                        REFRESH => publish(&mut icon, state),
                        SHELL_EVENT => {
                            let selected = match msg.lParam as u32 {
                                WM_LBUTTONUP => Some(Command::Show),
                                WM_RBUTTONUP | WM_CONTEXTMENU => popup(hwnd, state),
                                _ => None,
                            };
                            if let Some(cmd) = selected {
                                actions.send(cmd);
                            }
                        }
                        _ => {
                            TranslateMessage(&msg);
                            DispatchMessageW(&msg);
                        }
                    }
                }
                slot.lock().unwrap_or_else(|e| e.into_inner()).window = 0;
                Shell_NotifyIconW(NIM_DELETE, &icon);
                DestroyIcon(image);
            }
            DestroyWindow(hwnd);
        }
        UnregisterClassW(class.lpszClassName, class.hInstance);
    }
}

#[cfg(test)]
#[test]
fn unknown_tray_command_is_ignored() {
    assert_eq!(Command::from_item(usize::MAX as isize, true, false), None);
}
