//! Setup runs before the main UI. Keep the dialog manager's regular BUTTON,
//! STATIC and EDIT controls (including default actions, Tab and accessibility).
//! Only the client area changes. In high contrast use native painting throughout.
use super::*;
use windows::Win32::UI::{
    Accessibility::{HCF_HIGHCONTRASTON, HIGHCONTRASTW},
    Controls::WM_MOUSELEAVE,
};
use windows_sys::Win32::{
    Graphics::Gdi::*,
    UI::{
        Input::KeyboardAndMouse::{GetFocus, TME_LEAVE, TRACKMOUSEEVENT, TrackMouseEvent},
        Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass},
    },
};

const WHITE: u32 = 0xffffff;
const INK: u32 = 0x202033;
const BODY: u32 = 0x424354;
const MUTED: u32 = 0x68697d;
const FIELD: u32 = 0xf5f5fa;
const ACCENT: u32 = 0x5146db;

const fn color(rgb: u32) -> u32 {
    rgb.swap_bytes() >> 8 // Win32 COLORREF is 0x00BBGGRR.
}

pub(super) fn use_brand_colors() -> bool {
    let mut hc = HIGHCONTRASTW {
        cbSize: size_of::<HIGHCONTRASTW>() as u32,
        ..Default::default()
    };
    // SAFETY: the buffer includes its size. No scheme string is requested.
    unsafe {
        SystemParametersInfoW(SPI_GETHIGHCONTRAST, hc.cbSize, (&raw mut hc).cast(), 0) != 0
            && !hc.dwFlags.contains(HCF_HIGHCONTRASTON)
    }
}

pub(super) fn rect(hwnd: HWND, [x, y, w, h]: [u16; 4]) -> RECT {
    let mut r = RECT {
        left: x.into(),
        top: y.into(),
        right: (x + w).into(),
        bottom: (y + h).into(),
    };
    // SAFETY: the same dialog units as the template, converted in place.
    unsafe { MapDialogRect(hwnd, &mut r) };
    r
}

fn rounded(dc: HDC, r: RECT, fill: u32, stroke: u32) {
    let diameter = (r.bottom - r.top) / 3;
    // SAFETY: both objects are system-owned. The caller owns the paint DC.
    unsafe {
        SelectObject(dc, GetStockObject(DC_PEN));
        SelectObject(dc, GetStockObject(DC_BRUSH));
        SetDCPenColor(dc, color(stroke));
        SetDCBrushColor(dc, color(fill));
        RoundRect(dc, r.left, r.top, r.right, r.bottom, diameter, diameter);
    }
}

pub(super) fn paint(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> isize {
    // SAFETY: CTLCOLOR supplies a borrowed HDC and child HWND. No message
    // payload is dereferenced. Only return stock brushes to the controls.
    unsafe {
        match msg {
            WM_CTLCOLORDLG => GetStockObject(WHITE_BRUSH) as isize,
            WM_CTLCOLORSTATIC => {
                let dc = wp as HDC;
                let (text, bg) = match GetDlgCtrlID(lp as HWND) {
                    HEADING | LOCATION => (INK, WHITE),
                    NOTE | VERSION => (MUTED, WHITE),
                    PATH => (BODY, FIELD),
                    _ => (BODY, WHITE),
                };
                SetTextColor(dc, color(text));
                SetBkColor(dc, color(bg));
                SetDCBrushColor(dc, color(bg));
                GetStockObject(DC_BRUSH) as isize
            }
            WM_PAINT => {
                let mut ps = PAINTSTRUCT::default();
                let dc = BeginPaint(hwnd, &mut ps);
                let frame = rect(hwnd, template::PATH_FRAME);
                rounded(dc, frame, FIELD, FIELD);
                let y = rect(hwnd, [0, template::DIVIDER, 0, 0]).top;
                SetDCPenColor(dc, color(0xeaeaf1));
                MoveToEx(dc, frame.left, y, null_mut());
                LineTo(dc, frame.right, y);
                EndPaint(hwnd, &ps);
                1
            }
            _ => 0,
        }
    }
}

pub(super) fn style_controls(hwnd: HWND, enabled: bool) {
    // SAFETY: controls and the modal loop have the same thread and lifetime.
    unsafe {
        for id in [PRIMARY, CLOSE, REMOVE, CONFIRM_REMOVE, PATH] {
            let control = GetDlgItem(hwnd, id);
            if enabled {
                SetWindowSubclass(control, Some(control_proc), id as usize, 0);
            } else {
                RemoveWindowSubclass(control, Some(control_proc), id as usize);
            }
        }
        RedrawWindow(
            hwnd,
            null(),
            null_mut(),
            RDW_ALLCHILDREN | RDW_INVALIDATE | RDW_ERASE,
        );
    }
}

unsafe extern "system" fn control_proc(
    hwnd: HWND,
    msg: u32,
    wp: WPARAM,
    lp: LPARAM,
    id: usize,
    hot: usize,
) -> isize {
    // SAFETY: registered only on the buttons and read-only path. Leave input, keyboard
    // routing and default-button semantics with the original procedure.
    unsafe {
        let path = id as i32 == PATH;
        match msg {
            WM_PAINT | WM_PRINTCLIENT if !path || GetFocus() != hwnd => {
                let mut ps = PAINTSTRUCT::default();
                let dc = if msg == WM_PAINT {
                    BeginPaint(hwnd, &mut ps)
                } else {
                    wp as HDC
                };
                let saved = SaveDC(dc);
                if path {
                    draw_path(hwnd, dc);
                } else {
                    draw_button(hwnd, dc, id as i32, hot != 0);
                }
                RestoreDC(dc, saved);
                if msg == WM_PAINT {
                    EndPaint(hwnd, &ps);
                }
                return 0;
            }
            WM_MOUSEMOVE if !path && hot == 0 => {
                let mut track = TRACKMOUSEEVENT {
                    cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                    dwFlags: TME_LEAVE,
                    hwndTrack: hwnd,
                    dwHoverTime: 0,
                };
                if TrackMouseEvent(&mut track) != 0 {
                    SetWindowSubclass(hwnd, Some(control_proc), id, 1);
                    InvalidateRect(hwnd, null(), 0);
                }
            }
            WM_MOUSELEAVE if !path => {
                SetWindowSubclass(hwnd, Some(control_proc), id, 0);
                InvalidateRect(hwnd, null(), 0);
            }
            WM_NCDESTROY => {
                RemoveWindowSubclass(hwnd, Some(control_proc), id);
            }
            _ => {}
        }
        let result = DefSubclassProc(hwnd, msg, wp, lp);
        if matches!(
            msg,
            WM_SETFOCUS | WM_KILLFOCUS | WM_UPDATEUISTATE | BM_SETSTATE | BM_SETSTYLE
        ) {
            InvalidateRect(hwnd, null(), 0);
        }
        result
    }
}

// Abbreviate only the unfocused presentation. The native edit always
// contains the full directory for selection, copying and screen readers.
fn draw_path(hwnd: HWND, dc: HDC) {
    // SAFETY: same-thread read from the edit, including space for the NUL.
    unsafe {
        let capacity = GetWindowTextLengthW(hwnd).clamp(0, 32_767) + 1;
        let mut path = vec![0u16; capacity as usize];
        let count = GetWindowTextW(hwnd, path.as_mut_ptr(), capacity);
        let mut r = RECT::default();
        GetClientRect(hwnd, &mut r);
        SetDCBrushColor(dc, color(FIELD));
        FillRect(dc, &r, GetStockObject(DC_BRUSH));
        SelectObject(dc, SendMessageW(hwnd, WM_GETFONT, 0, 0) as _);
        SetBkMode(dc, TRANSPARENT as i32);
        SetTextColor(dc, color(BODY));
        DrawTextW(
            dc,
            path.as_ptr(),
            count,
            &mut r,
            DT_PATH_ELLIPSIS | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
        );
    }
}

fn draw_button(hwnd: HWND, dc: HDC, id: i32, hot: bool) {
    // SAFETY: the native control supplies the text, state and font. Its DC
    // is saved and restored by control_proc, including for WM_PRINTCLIENT.
    unsafe {
        let mut caption = [0u16; 64];
        let count = GetWindowTextW(hwnd, caption.as_mut_ptr(), caption.len() as i32);
        let pressed = SendMessageW(hwnd, BM_GETSTATE, 0, 0) as u32 & BST_PUSHED != 0;
        let page = WIZARD.with(|w| w.get().map(|w| w.page.get()));
        let accent = match page {
            Some(Page::ConfirmRemoval) => false,
            Some(Page::Failed | Page::Removed) => id == CLOSE,
            _ => id == PRIMARY,
        };
        let (fill, stroke, text) = match id {
            _ if accent => {
                let bg = if pressed {
                    0x3930a8
                } else if hot {
                    0x453ac4
                } else {
                    ACCENT
                };
                (bg, bg, WHITE)
            }
            CONFIRM_REMOVE => {
                let bg = if pressed {
                    0x912539
                } else if hot {
                    0xb1293e
                } else {
                    0xc03349
                };
                (bg, bg, WHITE)
            }
            REMOVE => {
                let bg = if hot || pressed { 0xffeff1 } else { WHITE };
                (bg, bg, if hot || pressed { 0xb1293e } else { MUTED })
            }
            _ => (
                if pressed {
                    0xeaeaf2
                } else if hot {
                    FIELD
                } else {
                    WHITE
                },
                0xd9dae4,
                BODY,
            ),
        };
        let mut r = RECT::default();
        GetClientRect(hwnd, &mut r);
        FillRect(dc, &r, GetStockObject(WHITE_BRUSH));
        rounded(dc, r, fill, stroke);
        SelectObject(dc, SendMessageW(hwnd, WM_GETFONT, 0, 0) as _);
        SetBkMode(dc, TRANSPARENT as i32);
        SetTextColor(dc, color(text));
        DrawTextW(
            dc,
            caption.as_ptr(),
            count,
            &mut r,
            DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
        );
        if GetFocus() == hwnd
            && SendMessageW(hwnd, WM_QUERYUISTATE, 0, 0) as u32 & UISF_HIDEFOCUS == 0
        {
            let inset = (r.bottom / 10).max(2);
            InflateRect(&mut r, -inset, -inset);
            DrawFocusRect(dc, &r);
        }
    }
}
