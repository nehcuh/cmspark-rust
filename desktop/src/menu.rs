//! Menu actions share the same GPUI navigation, recording and shutdown gates.
#[cfg(target_os = "macos")]
pub(crate) mod hotkey;
#[cfg(target_os = "macos")]
pub(crate) mod login;
#[cfg(all(feature = "standalone", not(target_os = "macos")))]
pub(crate) use crate::installer::login;
#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "macos")]
pub(crate) mod termination;
#[cfg(target_os = "macos")]
pub use macos::Menu;
#[cfg(not(target_os = "macos"))]
mod portable;
#[cfg(not(target_os = "macos"))]
pub use portable::Menu;
#[cfg(target_os = "linux")]
mod linux;
#[cfg(windows)]
mod windows;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(isize)]
pub enum Command {
    Chat = 1,
    Meetings,
    Web,
    Tasks,
    Files,
    ToggleMini,
    Settings,
    StopRecording,
    Quit,
    CaptureTodo,
    Show,
}

const COMMANDS: [Command; 11] = [
    Command::Show,
    Command::Chat,
    Command::Meetings,
    Command::StopRecording,
    Command::Web,
    Command::CaptureTodo,
    Command::Tasks,
    Command::Files,
    Command::ToggleMini,
    Command::Settings,
    Command::Quit,
];

impl Command {
    fn row(self) -> (&'static str, &'static str) {
        match self {
            Self::Show => ("打开主窗口", "macwindow"),
            Self::Chat => ("快速对话", "bubble.left.and.bubble.right"),
            Self::Meetings => ("会议记录", "waveform"),
            Self::StopRecording => ("停止录制", "stop.circle"),
            Self::CaptureTodo => ("截图待办…", "rectangle.dashed"),
            Self::Web => ("浏览器", "globe"),
            Self::ToggleMini => ("显示 Mini 小猫", "pawprint"),
            Self::Files => ("工作资源", "folder"),
            Self::Tasks => ("后台任务", "checklist"),
            Self::Settings => ("设置…", "gearshape"),
            Self::Quit => ("退出 CMspark", "power"),
        }
    }

    #[cfg(not(target_os = "linux"))]
    fn from_item(tag: isize, enabled: bool, hidden: bool) -> Option<Self> {
        if !enabled || hidden {
            return None;
        }
        COMMANDS.into_iter().find(|cmd| *cmd as isize == tag)
    }
}

fn tasks_title(count: usize) -> String {
    let title = Command::Tasks.row().0;
    if count == 0 {
        title.into()
    } else {
        format!("{title}（{count}）")
    }
}

use gpui_kit::{App, Window};

pub(crate) fn raise(w: &mut Window, cx: &mut App) {
    #[cfg(target_os = "linux")]
    linux::map(w, true);
    #[cfg(windows)]
    if !cfg!(test) {
        windows::restore(w, cx);
        return;
    }
    cx.activate(true);
    w.activate_window();
}

pub(crate) fn hide(w: &mut Window) {
    if cfg!(test) {
        // GPUI's headless windows do not expose native handles or minimize.
        return;
    }
    #[cfg(target_os = "macos")]
    if macos::hide_workspace(w).is_none() {
        w.minimize_window();
    }
    #[cfg(target_os = "linux")]
    if !linux::map(w, false) {
        // Wayland leaves minimization and focus under compositor control.
        w.minimize_window();
    }
    #[cfg(windows)]
    if !windows::hide(w) {
        w.minimize_window();
    }
}

#[cfg(target_os = "linux")]
pub(crate) use linux::move_panel;
#[cfg(windows)]
pub(crate) use windows::{move_panel, nonactivating};

#[cfg(target_os = "linux")]
pub(crate) fn panel_visible(w: &Window, show: bool) -> bool {
    linux::map(w, show)
}
#[cfg(target_os = "linux")]
pub(crate) use linux::dismiss_countdown;
#[cfg(windows)]
pub(crate) use windows::{dismiss_countdown, panel_visible};
