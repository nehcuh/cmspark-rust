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
mod appearance;
mod template;

const TITLE: &str = "CMspark Native 安装向导";
const HEADING: i32 = 1001;
const VERSION: i32 = 1002;
const LOGO: i32 = 1005;
const DESCRIPTION: i32 = 1006;
const LOCATION: i32 = 1007;
const PATH: i32 = 1008;
const NOTE: i32 = 1009;
const REFRESH_DPI: u32 = WM_APP + 1;
const CHECK_WORK: usize = 12;
const FINISHED: isize = 100;
const PRESERVE: &str = "配置、历史对话、会议文件和模型均会保留。";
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
        // IsDialogMessage also uses IDCANCEL for Esc when its button is
        // hidden. The Busy state ignores it until work has completed.
        EnableWindow(ctrl, i32::from(id == CLOSE || !text.is_empty()));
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
    secondary: Cell<HFONT>,
    themed: Cell<bool>,
}

// Exactly one modal wizard exists in this dedicated process. No mutable
// reference crosses a Win32 callback, and no pointer comes from a message.
thread_local! {
    static WIZARD: OnceCell<Wizard> = const { OnceCell::new() };
}

impl Wizard {
    fn typography(&self, hwnd: HWND) {
        #[repr(align(4))]
        struct Aligned<const N: usize>([u8; N]);
        let png = Aligned(*include_bytes!("../../assets/cmspark.png"));
        let size = appearance::rect(hwnd, [0, 0, template::ICON_SIZE, 0]).right;
        // SAFETY: the embedded PNG is aligned and all controls belong to
        // this dialog. Release each old handle only after replacing it.
        unsafe {
            let icon = CreateIconFromResourceEx(
                png.0.as_ptr(),
                png.0.len() as u32,
                1,
                0x30000,
                size,
                size,
                0,
            );
            if !icon.is_null() {
                SendMessageW(hwnd, WM_SETICON, ICON_BIG as usize, icon as isize);
                SendMessageW(GetDlgItem(hwnd, LOGO), STM_SETICON, icon as usize, 0);
                let old = self.icon.replace(icon);
                if !old.is_null() {
                    DestroyIcon(old);
                }
            }
            let mut font = LOGFONTW::default();
            let base = SendMessageW(hwnd, WM_GETFONT, 0, 0);
            let len = size_of::<LOGFONTW>() as i32;
            if base == 0 || GetObjectW(base as _, len, (&raw mut font).cast()) != len {
                return;
            }
            let height = font.lfHeight;
            let mut apply = |slot: &Cell<HFONT>, ids: &[i32], scale: i32, weight: i32| {
                font.lfHeight = (height * scale + height.signum() * 5) / 10;
                font.lfWeight = weight;
                let handle = CreateFontIndirectW(&font);
                if !handle.is_null() {
                    for &id in ids {
                        SendMessageW(GetDlgItem(hwnd, id), WM_SETFONT, handle as usize, 1);
                    }
                    let old = slot.replace(handle);
                    if !old.is_null() {
                        DeleteObject(old);
                    }
                }
            };
            apply(&self.font, &[HEADING], 14, 600);
            apply(&self.secondary, &[VERSION, NOTE, PATH], 9, 400);
        }
    }

    fn init(&self, hwnd: HWND) {
        if self.initialized.replace(true) {
            return;
        }
        self.typography(hwnd);
        self.themed.set(appearance::use_brand_colors());
        appearance::style_controls(hwnd, self.themed.get());
        label(
            hwnd,
            VERSION,
            concat!("版本 ", env!("CARGO_PKG_VERSION"), "   ·   Windows x64"),
        );
        label(hwnd, LOCATION, "安装位置（仅当前用户）");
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
                "将在开始菜单创建快捷方式，无需管理员权限。",
                "安装",
                "取消",
            ),
            Existing => (
                "更新 CMspark Native",
                "如果应用正在运行，请先从系统托盘完全退出。",
                "更新或重装",
                "取消",
            ),
            ConfirmRemoval => (
                "确认卸载 CMspark Native？",
                "将移除应用、上一版本、开始菜单快捷方式和应用创建的登录项。",
                "返回",
                "",
            ),
            Busy => (detail, BUSY, "", ""),
            Installed => (
                "已安装 CMspark Native",
                "可以从开始菜单打开应用。再次运行安装包可更新或卸载。",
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
        for (id, bounds) in [PRIMARY, CLOSE].into_iter().zip(template::actions(page)) {
            let r = appearance::rect(hwnd, bounds);
            // SAFETY: both children are defined in the live dialog template.
            unsafe {
                SetWindowPos(
                    GetDlgItem(hwnd, id),
                    null_mut(),
                    r.left,
                    r.top,
                    r.right - r.left,
                    r.bottom - r.top,
                    SWP_NOACTIVATE | SWP_NOZORDER,
                );
            }
        }
        label(hwnd, DESCRIPTION, body);
        label(
            hwnd,
            NOTE,
            if detail == LOCKED {
                "请从系统托盘完全退出应用，再运行安装程序。"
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

unsafe extern "system" fn handle(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> isize {
    WIZARD.with(|state| {
        let Some(wizard) = state.get() else { return 0 };
        match msg {
            WM_INITDIALOG => {
                wizard.init(hwnd);
                return 0; // focus was set explicitly
            }
            WM_DPICHANGED => {
                // Let the system resize the dialog and update its base font first.
                unsafe { PostMessageW(hwnd, REFRESH_DPI, 0, 0) };
                return 0;
            }
            REFRESH_DPI => wizard.typography(hwnd),
            WM_SETTINGCHANGE => {
                let enabled = appearance::use_brand_colors();
                if wizard.themed.replace(enabled) != enabled {
                    appearance::style_controls(hwnd, enabled);
                }
                return 0;
            }
            WM_CTLCOLORDLG | WM_CTLCOLORSTATIC | WM_PAINT if wizard.themed.get() => {
                return appearance::paint(hwnd, msg, wp, lp);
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
    use windows::Win32::UI::HiDpi::{
        DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetThreadDpiAwarenessContext,
    };
    // Setup runs before GPUI configures scaling. Scope it to this modal loop.
    let dpi = unsafe { SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
    let layout = template::build();
    WIZARD.with(|store| {
        let wizard = store.get_or_init(|| Wizard {
            paths: paths.map(Arc::new),
            initialized: Cell::new(false),
            page: Cell::new(Page::Busy),
            task: RefCell::new(None),
            icon: Cell::new(null_mut()),
            font: Cell::new(null_mut()),
            secondary: Cell::new(null_mut()),
            themed: Cell::new(false),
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
            if !dpi.0.is_null() {
                SetThreadDpiAwarenessContext(dpi);
            }
            for font in [wizard.font.get(), wizard.secondary.get()] {
                if !font.is_null() {
                    DeleteObject(font);
                }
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
