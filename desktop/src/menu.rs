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

use crate::Event;
use async_channel::Sender;

// One 32px Mini raster for every tray. Win32's CreateIconFromResourceEx
// needs DWORD alignment, which a PNG at an offset in an ICO need not have.
fn tray_png() -> &'static [u8] {
    #[repr(C, align(4))]
    struct Aligned<T: ?Sized>(T);
    static ICON: &Aligned<[u8]> =
        &Aligned(*include_bytes!("../assets/CMspark.iconset/icon_32x32.png"));
    &ICON.0
}

// A full workspace channel must not block a native callback or drop a
// command. Always go through the same FIFO, even when there is room now,
// so that a later click cannot overtake a pending stop.
struct Actions {
    #[cfg(target_os = "macos")]
    tx: Sender<Event>,
    #[cfg(target_os = "macos")]
    queue: dispatch2::DispatchRetained<dispatch2::DispatchQueue>,
    #[cfg(not(target_os = "macos"))]
    queue: std::sync::mpsc::Sender<Command>,
}

impl Actions {
    #[cfg(target_os = "macos")]
    fn new(tx: Sender<Event>) -> Self {
        Self {
            tx,
            queue: dispatch2::DispatchQueue::new("io.cmspark.native.status-actions", None),
        }
    }

    #[cfg(not(target_os = "macos"))]
    fn try_new(tx: Sender<Event>) -> Option<Self> {
        let (queue, commands) = std::sync::mpsc::channel();
        std::thread::Builder::new()
            .name("cmspark-status-actions".into())
            .spawn(move || {
                for command in commands {
                    if tx.send_blocking(Event::Menu(command)).is_err() {
                        break;
                    }
                }
            })
            .ok()?;
        Some(Self { queue })
    }

    fn send(&self, command: Command) {
        #[cfg(target_os = "macos")]
        {
            let tx = self.tx.clone();
            self.queue.exec_async(move || {
                let _ = tx.send_blocking(Event::Menu(command));
            });
        }
        #[cfg(not(target_os = "macos"))]
        let _ = self.queue.send(command);
    }
}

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
pub(crate) use windows::{interactive_panel, move_panel, nonactivating};

#[cfg(target_os = "linux")]
pub(crate) fn panel_visible(w: &Window, show: bool) -> bool {
    linux::map(w, show)
}
#[cfg(target_os = "linux")]
pub(crate) use linux::dismiss_countdown;
#[cfg(windows)]
pub(crate) use windows::{dismiss_countdown, panel_visible};

#[cfg(test)]
mod tests {
    use super::*;
    use std::{sync::mpsc, time::Duration};

    #[test]
    fn tray_uses_aligned_mini_artwork() {
        let png = tray_png();
        assert_eq!(png.as_ptr().align_offset(4), 0);
        let icon = image::load_from_memory_with_format(png, image::ImageFormat::Png).unwrap();
        assert_eq!((icon.width(), icon.height()), (32, 32));
        assert!(icon.color().has_alpha());
    }

    // Keep the workspace full until the callback has returned and its menu
    // has been dropped. Then require the exact click sequence, once each.
    pub(super) fn full_channel(
        callback: impl FnOnce(Sender<Event>) + Send + 'static,
        expected: &[Command],
    ) {
        let (tx, rx) = async_channel::bounded(1);
        assert!(tx.try_send(Event::Menu(Command::Chat)).is_ok());
        let (sent, called) = mpsc::channel();
        std::thread::spawn(move || {
            callback(tx);
            let _ = sent.send(());
        });
        let timeout = Duration::from_secs(2);
        called.recv_timeout(timeout).unwrap();
        let (observed, received) = mpsc::channel();
        std::thread::spawn(move || {
            while let Ok(Event::Menu(cmd)) = rx.recv_blocking() {
                let _ = observed.send(cmd);
            }
        });
        for command in std::iter::once(Command::Chat).chain(expected.iter().copied()) {
            assert_eq!(received.recv_timeout(timeout).unwrap(), command);
        }
        assert_eq!(
            received.recv_timeout(timeout),
            Err(mpsc::RecvTimeoutError::Disconnected)
        );
    }

    #[test]
    fn full_event_channel_preserves_stop_before_quit_and_never_blocks_the_caller() {
        full_channel(
            |tx| {
                #[cfg(target_os = "macos")]
                let actions = Actions::new(tx);
                #[cfg(not(target_os = "macos"))]
                let actions = Actions::try_new(tx).unwrap();
                actions.send(Command::Show);
                actions.send(Command::StopRecording);
                actions.send(Command::Show);
                actions.send(Command::Quit);
            },
            &[
                Command::Show,
                Command::StopRecording,
                Command::Show,
                Command::Quit,
            ],
        );
    }
}
