//! GPUI owns command dispatch. A private worker owns the system tray so that
//! D-Bus/Explorer startup and rendering never block the GUI thread.
#[cfg(target_os = "linux")]
use super::linux::Tray;
#[cfg(windows)]
use super::windows::Tray;
use super::{Command, tasks_title};
use crate::Event;
use async_channel::Sender;
use std::cell::Cell;

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct State {
    pub mini: bool,
    pub recording: bool,
    pub jobs: usize,
}

impl State {
    pub(super) fn title(self) -> &'static str {
        if self.recording {
            "CMspark · 录制中"
        } else {
            "CMspark"
        }
    }

    pub(super) fn label(self, cmd: Command) -> String {
        match cmd {
            Command::ToggleMini if self.mini => "隐藏 Mini 小猫".into(),
            Command::Tasks => tasks_title(self.jobs),
            _ => cmd.row().0.into(),
        }
    }
}

pub struct Menu {
    state: Cell<State>,
    tray: Tray,
}

impl Menu {
    pub fn new(tx: Sender<Event>) -> Option<Self> {
        if cfg!(any(test, feature = "snapshot")) {
            return None;
        }
        Some(Self {
            state: Cell::default(),
            tray: Tray::new(tx)?,
        })
    }

    fn set(&self, next: State) {
        if self.state.replace(next) != next {
            self.tray.update(next)
        }
    }

    pub fn update_mini(&self, mini: bool) {
        self.set(State {
            mini,
            ..self.state.get()
        });
    }

    pub fn update(&self, recording: bool, jobs: usize) {
        self.set(State {
            recording,
            jobs,
            ..self.state.get()
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn test_windows_do_not_start_any_os_tray() {
        let (tx, rx) = async_channel::bounded(1);
        assert!(Menu::new(tx).is_none());
        assert!(rx.is_closed());
        let state = State {
            recording: true,
            jobs: 3,
            mini: true,
        };
        assert_eq!(state.label(Command::Tasks), "后台任务（3）");
        let capture = Command::CaptureTodo;
        assert_eq!(state.label(capture), "截图待办…");
        assert_eq!(
            super::super::COMMANDS
                .iter()
                .filter(|cmd| **cmd == capture)
                .count(),
            1
        );
        #[cfg(windows)]
        {
            assert_eq!(
                Command::from_item(capture as isize, true, false),
                Some(capture)
            );
            assert_eq!(Command::from_item(capture as isize, false, false), None);
            assert_eq!(Command::from_item(capture as isize, true, true), None);
        }
        assert_eq!(state.label(Command::ToggleMini), "隐藏 Mini 小猫");
        assert_eq!(state.title(), "CMspark · 录制中");
    }
}
