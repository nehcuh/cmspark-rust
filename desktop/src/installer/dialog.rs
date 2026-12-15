//! The Setup download and the portable program use the same executable.
//! This wizard runs before GPUI, storage, networking and GPU setup.
use super::{
    Action, INVALID, LIMIT, LOCKED, Paths, directory, execute, exists, platform, read, setup::*,
    sha,
};
use crate::Result;
use std::{
    cell::{Cell, OnceCell, RefCell},
    process::{Command, Stdio},
    ptr::{null, null_mut},
    sync::Arc,
    thread::{self, JoinHandle},
};
use windows_sys::Win32::{
    Foundation::{HWND, LPARAM, RECT, WPARAM},
    Graphics::Gdi::{CreateFontIndirectW, DeleteObject, GetObjectW, HFONT, LOGFONTW},
    System::LibraryLoader::GetModuleHandleW,
    UI::{Input::KeyboardAndMouse::EnableWindow, WindowsAndMessaging::*},
};
mod template;

const TITLE: &str = "CMspark Native 安装向导";
const HEADING: i32 = 1001;
const VERSION: i32 = 1002;
const LOGO: i32 = 1005;
const DESCRIPTION: i32 = 1006;
const LOCATION: i32 = 1007;
const PATH: i32 = 1008;
const NOTE: i32 = 1009;
const RULE: i32 = 1010;
const CHECK_WORK: usize = 12;
const FINISHED: isize = 100;
const PRESERVE: &str = "保留现有配置、历史对话、会议文件和模型。";
const BUSY: &str = "请稍候，正在核对程序文件。";
const FAILED: &str = "无法启动安装向导。请重新运行下载的安装文件。";
const START_FAILED: &str = "已安装，但未能安全启动应用。请从开始菜单打开 CMspark Native。";

/// Launch only on a separate, explicit choice. Pin the installed file and
/// directory through CreateProcess and compare to the actual Setup image.
fn launch(paths: &Paths) -> Result<()> {
    let root = platform::prepare(&paths.root, false, true)?;
    let _lock = platform::lock(&paths.root)?;
    let program = paths.program();
    let expected = sha(&platform::image()?);
    let held = directory::selected(&program, false).map_err(|_| INVALID)?;
    let digest = sha(&read(held.try_clone().map_err(|_| INVALID)?, LIMIT)?);
    if digest != expected || !root.same_directory(&paths.root) {
        return Err(INVALID.into());
    }
    Command::new(program)
        .current_dir(&paths.root)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|_| START_FAILED)?;
    Ok(())
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}

fn label(window: HWND, id: i32, text: &str) {
    // SAFETY: the control belongs to this live modal window. SetDlgItemTextW
    // copies the NUL-terminated text before returning.
    unsafe { SetDlgItemTextW(window, id, wide(text).as_ptr()) };
}

fn button(window: HWND, id: i32, text: &str) {
    // SAFETY: all button IDs are defined by the fixed local template.
    unsafe {
        let ctrl = GetDlgItem(window, id);
        label(window, id, text);
        EnableWindow(ctrl, i32::from(!text.is_empty()));
        ShowWindow(ctrl, if text.is_empty() { SW_HIDE } else { SW_SHOWNA });
    }
}

type Work = JoinHandle<Result<Option<Page>>>;

struct Wizard {
    paths: Result<Arc<Paths>>,
    initialized: Cell<bool>,
    page: Cell<Page>,
    task: RefCell<Option<Work>>,
    icon: Cell<HICON>,
    font: Cell<HFONT>,
}

// Exactly one modal wizard exists in this dedicated process. No mutable
// reference crosses a Win32 callback, and no pointer comes from a message.
thread_local! {
    static WIZARD: OnceCell<Wizard> = const { OnceCell::new() };
}

impl Wizard {
    fn init(&self, hwnd: HWND) {
        if self.initialized.replace(true) {
            return;
        }
        #[repr(align(4))]
        struct Aligned<const N: usize>([u8; N]);
        let png = Aligned(*include_bytes!("../../assets/cmspark.png"));
        // SAFETY: use the embedded, aligned PNG and a local LOGFONT buffer.
        // The created handles remain owned until DialogBox returns.
        unsafe {
            let icon =
                CreateIconFromResourceEx(png.0.as_ptr(), png.0.len() as u32, 1, 0x30000, 48, 48, 0);
            if !icon.is_null() {
                self.icon.set(icon);
                SendMessageW(hwnd, WM_SETICON, ICON_BIG as usize, icon as isize);
                SendMessageW(GetDlgItem(hwnd, LOGO), STM_SETICON, icon as usize, 0);
            }
            let mut font = LOGFONTW::default();
            let base = SendMessageW(hwnd, WM_GETFONT, 0, 0);
            let size = size_of::<LOGFONTW>() as i32;
            if base != 0 && GetObjectW(base as _, size, (&mut font as *mut LOGFONTW).cast()) == size
            {
                font.lfHeight = font.lfHeight * 3 / 2;
                font.lfWeight = 600;
                let title = CreateFontIndirectW(&font);
                if !title.is_null() {
                    self.font.set(title);
                    SendMessageW(GetDlgItem(hwnd, HEADING), WM_SETFONT, title as usize, 1);
                }
            }
        }
        label(
            hwnd,
            VERSION,
            concat!("Windows x64    ·    版本 ", env!("CARGO_PKG_VERSION")),
        );
        label(hwnd, LOCATION, "安装目录（仅当前用户）");
        let paths = match &self.paths {
            Ok(paths) => paths,
            Err(error) => return self.draw(hwnd, Page::Failed, error),
        };
        label(hwnd, PATH, &paths.root.to_string_lossy());
        match exists(&paths.receipt()) {
            Ok(true) => self.draw(hwnd, Page::Existing, ""),
            Ok(false) => self.draw(hwnd, Page::Fresh, ""),
            Err(error) => self.draw(hwnd, Page::Failed, &error),
        }
    }

    fn draw(&self, hwnd: HWND, page: Page, detail: &str) {
        use Page::*;
        let (title, body, primary, close) = match page {
            Fresh => (
                "安装 CMspark Native",
                "安装到当前 Windows 账户，并在开始菜单创建快捷方式。无需管理员权限。",
                "安装",
                "取消",
            ),
            Existing => (
                "更新 CMspark Native",
                "已检测到当前用户的安装。请先从系统托盘完全退出应用，再更新或重新安装。",
                "更新或重装",
                "取消",
            ),
            ConfirmRemoval => (
                "确认卸载 CMspark Native？",
                "将移除应用、开始菜单快捷方式、由本程序创建的登录项及上一版程序。此操作不会清空个人数据。",
                "返回",
                "取消",
            ),
            Busy => (detail, BUSY, "", ""),
            Installed => (
                "已安装 CMspark Native",
                "可从开始菜单打开应用。要更新或卸载，请再次运行此安装程序。",
                "打开应用",
                "完成",
            ),
            Removed => (
                "已卸载 CMspark Native",
                "应用已移除。重新安装后可以继续使用原有数据。",
                "",
                "完成",
            ),
            Failed => ("操作未完成", detail, "", "关闭"),
        };
        self.page.set(page);
        label(hwnd, DESCRIPTION, body);
        label(
            hwnd,
            NOTE,
            if detail == LOCKED {
                "关闭窗口可能只会隐藏应用。请从系统托盘选择退出，再重新运行安装程序。"
            } else {
                PRESERVE
            },
        );
        button(hwnd, REMOVE, if page == Existing { "卸载" } else { "" });
        button(
            hwnd,
            CONFIRM_REMOVE,
            if page == ConfirmRemoval {
                "确认卸载"
            } else {
                ""
            },
        );
        if page == Installed {
            // The second click of a double-click on Install must not
            // launch the program. The previous left button is now hidden.
            let mut point = RECT {
                left: 17,
                top: 186,
                ..Default::default()
            };
            // SAFETY: MapDialogRect uses this live dialog's base units.
            // Move only its existing child without changing size or focus.
            unsafe {
                if MapDialogRect(hwnd, &mut point) != 0 {
                    SetWindowPos(
                        GetDlgItem(hwnd, PRIMARY),
                        null_mut(),
                        point.left,
                        point.top,
                        0,
                        0,
                        SWP_NOSIZE | SWP_NOACTIVATE | SWP_NOZORDER,
                    );
                }
            }
        }
        button(hwnd, PRIMARY, primary);
        button(hwnd, CLOSE, close);
        if page != Busy {
            let default = if matches!(page, Fresh | Existing | ConfirmRemoval) {
                PRIMARY
            } else {
                CLOSE
            };
            // SAFETY: these two messages name only visible local buttons.
            unsafe {
                SendMessageW(hwnd, DM_SETDEFID, default as usize, 0);
                SendMessageW(hwnd, WM_NEXTDLGCTL, GetDlgItem(hwnd, default) as usize, 1);
            }
        }
        label(hwnd, HEADING, title);
    }

    fn clicked(&self, hwnd: HWND, button: i32) {
        let decision = self.page.get().decide(button);
        let caption = match decision {
            Decision::Stay => return,
            Decision::Show(page) => return self.draw(hwnd, page, ""),
            Decision::Exit(code) => return finish(hwnd, code),
            Decision::Apply(Action::Uninstall) => "正在卸载",
            Decision::Apply(_) => "正在安装",
            Decision::Launch => "正在打开应用",
        };
        let Ok(paths) = &self.paths else {
            return self.draw(hwnd, Page::Failed, INVALID);
        };
        let paths = Arc::clone(paths);
        self.draw(hwnd, Page::Busy, caption);
        // SAFETY: the window owns the timer, no callback or borrowed pointer
        // is shared with the worker. Failure occurs before starting work.
        if unsafe { SetTimer(hwnd, CHECK_WORK, 80, None) } == 0 {
            return self.draw(hwnd, Page::Failed, FAILED);
        }
        let work =
            thread::Builder::new()
                .name("native-setup".into())
                .spawn(move || match decision {
                    Decision::Apply(action) => {
                        execute(action, &paths)?;
                        Ok(Some(if action == Action::Install {
                            Page::Installed
                        } else {
                            Page::Removed
                        }))
                    }
                    Decision::Launch => launch(&paths)
                        .map(|_| None)
                        .map_err(|_| START_FAILED.into()),
                    _ => Err(FAILED.into()),
                });
        match work {
            Ok(task) => *self.task.borrow_mut() = Some(task),
            Err(_) => {
                // SAFETY: this window just created this timer.
                unsafe { KillTimer(hwnd, CHECK_WORK) };
                self.draw(hwnd, Page::Failed, FAILED);
            }
        }
    }

    fn poll(&self, hwnd: HWND) {
        let Some(task) = self.task.borrow_mut().take_if(|task| task.is_finished()) else {
            return;
        };
        // SAFETY: the worker has finished; this timer is no longer needed.
        unsafe { KillTimer(hwnd, CHECK_WORK) };
        match task.join() {
            Ok(Ok(Some(page))) => self.draw(hwnd, page, ""),
            Ok(Ok(None)) => finish(hwnd, 0),
            Ok(Err(message)) => self.draw(hwnd, Page::Failed, &message),
            Err(_) => self.draw(hwnd, Page::Failed, FAILED),
        }
    }
}

fn finish(hwnd: HWND, code: i32) {
    // SAFETY: only the dialog thread can reach here; the value avoids
    // DialogBox's own 0 and -1 failure codes.
    unsafe { EndDialog(hwnd, FINISHED + code as isize) };
}

unsafe extern "system" fn handle(hwnd: HWND, msg: u32, wp: WPARAM, _: LPARAM) -> isize {
    WIZARD.with(|state| {
        let Some(wizard) = state.get() else { return 0 };
        match msg {
            WM_INITDIALOG => {
                wizard.init(hwnd);
                return 0; // focus was set explicitly
            }
            WM_CLOSE => wizard.clicked(hwnd, CLOSE),
            WM_COMMAND if wp >> 16 == BN_CLICKED as usize => {
                wizard.clicked(hwnd, (wp & 0xffff) as i32)
            }
            WM_TIMER if wp == CHECK_WORK => wizard.poll(hwnd),
            _ => return 0,
        }
        1
    })
}

pub(super) fn run(paths: Result<Paths>) -> i32 {
    let layout = template::build();
    WIZARD.with(|store| {
        let wizard = store.get_or_init(|| Wizard {
            paths: paths.map(Arc::new),
            initialized: Cell::new(false),
            page: Cell::new(Page::Busy),
            task: RefCell::new(None),
            icon: Cell::new(null_mut()),
            font: Cell::new(null_mut()),
        });
        // SAFETY: the standard template is DWORD aligned, the dialog callback
        // stays loaded and the buffer and handles outlive the modal loop.
        unsafe {
            let code = DialogBoxIndirectParamW(
                GetModuleHandleW(null()),
                layout.as_ptr().cast(),
                null_mut(),
                Some(handle),
                0,
            );
            if !wizard.font.get().is_null() {
                DeleteObject(wizard.font.get());
            }
            if !wizard.icon.get().is_null() {
                DestroyIcon(wizard.icon.get());
            }
            if (FINISHED..=FINISHED + 2).contains(&code) {
                return (code - FINISHED) as i32;
            }
            MessageBoxW(
                null_mut(),
                wide(FAILED).as_ptr(),
                wide(TITLE).as_ptr(),
                MB_OK | MB_ICONERROR,
            );
        }
        1
    })
}
