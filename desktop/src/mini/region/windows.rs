//! A single user-selected crop on the picker's monitor. Geometry queries read
//! metadata only. The hidden picker stays alive until the last validation.
use super::{Geometry, Rect, checked_len};
use gpui_kit::Window;
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use std::hash::{DefaultHasher, Hash, Hasher};
use windows::{
    Win32::{
        Foundation::{HANDLE, HWND, POINT, RECT},
        Graphics::{
            Dwm::{
                DWM_CLOAKED_APP, DWMWA_CLOAK, DWMWA_CLOAKED, DwmFlush, DwmGetWindowAttribute,
                DwmSetWindowAttribute,
            },
            Gdi::*,
        },
        System::{
            Com::{CLSCTX_INPROC_SERVER, CoCreateInstance},
            StationsAndDesktops::{GetThreadDesktop, GetUserObjectInformationW, UOI_IO},
            Threading::GetCurrentThreadId,
        },
        UI::{
            HiDpi::*,
            Shell::{IVirtualDesktopManager, VirtualDesktopManager},
            WindowsAndMessaging::*,
        },
    },
    core::PCWSTR,
};
use windows_sys::Win32::Devices::Display::*;
use zeroize::Zeroize;

const CHANGED: &str = "桌面、显示器或选区已变化，请重新框选。";
const FAILED: &str = "无法读取选区，请检查桌面状态或缩小选区后重试。";

fn handle(w: &Window) -> Option<HWND> {
    if cfg!(any(test, feature = "snapshot")) {
        return None;
    }
    let RawWindowHandle::Win32(raw) = HasWindowHandle::window_handle(w).ok()?.as_raw() else {
        return None;
    };
    Some(HWND(raw.hwnd.get() as _))
}

// GetThreadDesktop lends a handle to the current thread's desktop. Never
// open or switch to a different desktop (e.g. the lock screen or UAC UI).
fn active_desktop() -> Option<usize> {
    // SAFETY: UOI_IO writes a BOOL to the supplied stack buffer.
    unsafe {
        let desktop = GetThreadDesktop(GetCurrentThreadId()).ok()?;
        let mut active = 0i32;
        GetUserObjectInformationW(
            HANDLE(desktop.0),
            UOI_IO,
            Some((&raw mut active).cast()),
            size_of::<i32>() as u32,
            None,
        )
        .ok()?;
        (active != 0).then_some(desktop.0 as usize)
    }
}

// UOI_IO alone cannot detect Win+Ctrl+Arrow. The picker is the same
// top-level HWND for the entire operation. After hiding it the shell, a pinned
// app or no window at all may have focus, none can identify the selection.
fn desktop_identity(
    visible: bool,
    foreground: impl FnOnce() -> bool,
    current: bool,
    id: u128,
) -> Option<u128> {
    (current && id != 0 && (!visible || foreground())).then_some(id)
}

// SW_HIDE can drop a window's virtual-desktop registration. Cloak just this
// disposable overlay instead, retaining its identity until the crop finishes.
// Accept only our own cloak, never one added by a desktop switch.
pub(super) fn hide_picker(w: &Window) -> bool {
    let Some(hwnd) = handle(w) else { return false };
    let enable = 1i32;
    // SAFETY: the HWND belongs to this window and DWM copies the BOOL.
    unsafe {
        DwmSetWindowAttribute(
            hwnd,
            DWMWA_CLOAK,
            (&raw const enable).cast(),
            size_of::<i32>() as u32,
        )
        .is_ok()
    }
}

fn cloak(hwnd: HWND) -> Option<u32> {
    let mut state = 0u32;
    // SAFETY: the output buffer is a DWORD and lives through the call.
    unsafe {
        DwmGetWindowAttribute(
            hwnd,
            DWMWA_CLOAKED,
            (&raw mut state).cast(),
            size_of::<u32>() as u32,
        )
        .ok()?;
    }
    Some(state)
}

fn virtual_desktop(picker: HWND) -> Option<u128> {
    // SAFETY: GPUI initializes OLE on this thread. The COM interface stays
    // here, and no handle or shell identifier is serialized.
    unsafe {
        let manager: IVirtualDesktopManager =
            CoCreateInstance(&VirtualDesktopManager, None, CLSCTX_INPROC_SERVER).ok()?;
        let visible = match cloak(picker)? {
            0 => true,
            DWM_CLOAKED_APP => false,
            _ => return None,
        };
        if !IsWindowVisible(picker).as_bool() {
            return None;
        }
        desktop_identity(
            visible,
            || GetForegroundWindow() == picker,
            manager
                .IsWindowOnCurrentVirtualDesktop(picker)
                .ok()?
                .as_bool(),
            manager.GetWindowDesktopId(picker).ok()?.to_u128(),
        )
    }
}

fn inside(rect: Rect, area: Rect) -> bool {
    let within = |origin: i32, length: u32, start: i32, extent: u32| {
        length > 0
            && start <= origin
            && i64::from(origin) + i64::from(length) <= i64::from(start) + i64::from(extent)
    };
    within(rect.x, rect.width, area.x, area.width)
        && within(rect.y, rect.height, area.y, area.height)
}

fn bounds(first: POINT, end: POINT) -> Option<Rect> {
    Some(Rect {
        x: first.x,
        y: first.y,
        width: end.x.checked_sub(first.x)?.try_into().ok()?,
        height: end.y.checked_sub(first.y)?.try_into().ok()?,
    })
}

fn terminated(value: &[u16]) -> Option<&[u16]> {
    value.iter().position(|&c| c == 0).map(|end| &value[..end])
}

// QDC_ONLY_ACTIVE_PATHS returns all active destinations, including those
// behind an inactive GDI child at index zero. Bind the full set for the
// selected logical display, independent of the order returned by the OS.
fn target_identity(
    name: &[u16; 32],
    paths: &[DISPLAYCONFIG_PATH_INFO],
    source: impl Fn(&DISPLAYCONFIG_PATH_SOURCE_INFO) -> Option<[u16; 32]>,
    interface: impl Fn(&DISPLAYCONFIG_PATH_TARGET_INFO) -> Option<[u16; 128]>,
) -> Option<u64> {
    let expected = terminated(name).filter(|v| !v.is_empty())?;
    let source_id =
        |s: &DISPLAYCONFIG_PATH_SOURCE_INFO| (s.adapterId.HighPart, s.adapterId.LowPart, s.id);
    // Look up the chosen logical display first. An unrelated connector may
    // not expose a GDI name. Include every clone of the identified source,
    // even if only one path returned that source's name successfully.
    let mut selected = None;
    for path in paths {
        let s = &path.sourceInfo;
        if source(s).is_some_and(|v| terminated(&v) == Some(expected)) {
            let id = source_id(s);
            if selected.replace(id).is_some_and(|previous| previous != id) {
                return None;
            }
        }
    }
    let selected = selected?;
    let mut identities = Vec::new();
    for path in paths
        .iter()
        .filter(|p| source_id(&p.sourceInfo) == selected)
    {
        let target = &path.targetInfo;
        let raw = interface(target)?;
        let device = terminated(&raw)?;
        // Only indirect/wireless displays without a physical interface path
        // may use a live (adapter LUID, target ID) instead. ID zero is valid.
        let virtual_path = matches!(
            target.outputTechnology,
            DISPLAYCONFIG_OUTPUT_TECHNOLOGY_MIRACAST
                | DISPLAYCONFIG_OUTPUT_TECHNOLOGY_INDIRECT_VIRTUAL
        ) && (target.adapterId.LowPart != 0 || target.adapterId.HighPart != 0);
        if target.targetAvailable == 0
            || (device.is_empty() && !virtual_path)
            || !(DISPLAYCONFIG_ROTATION_IDENTITY..=DISPLAYCONFIG_ROTATION_ROTATE270)
                .contains(&target.rotation)
        {
            return None;
        }
        identities.push((
            target.adapterId.HighPart,
            target.adapterId.LowPart,
            target.id,
            target.outputTechnology,
            device.to_vec(),
            target.rotation,
            target.scaling,
        ));
    }
    identities.sort_unstable();
    let mut key = DefaultHasher::new();
    selected.hash(&mut key);
    identities.hash(&mut key);
    Some(key.finish())
}

fn active_target(name: &[u16; 32]) -> Option<u64> {
    let (mut paths, mut modes) = (0, 0);
    // SAFETY: pass initialized arrays of the exact reported capacity. A
    // topology change between size query and read cancels this selection.
    unsafe {
        if GetDisplayConfigBufferSizes(QDC_ONLY_ACTIVE_PATHS, &mut paths, &mut modes) != 0
            || !(1..=256).contains(&paths)
            || !(1..=1024).contains(&modes)
        {
            return None;
        }
        let mut entries = vec![DISPLAYCONFIG_PATH_INFO::default(); paths as usize];
        let mut mode_info = vec![DISPLAYCONFIG_MODE_INFO::default(); modes as usize];
        if QueryDisplayConfig(
            QDC_ONLY_ACTIVE_PATHS,
            &mut paths,
            entries.as_mut_ptr(),
            &mut modes,
            mode_info.as_mut_ptr(),
            std::ptr::null_mut(),
        ) != 0
        {
            return None;
        }
        // The header is the first field of each repr(C) request. Pass a
        // pointer to the entire request, not a narrowed reference to a field.
        target_identity(
            name,
            entries.get(..paths as usize)?,
            |s| {
                let mut info = DISPLAYCONFIG_SOURCE_DEVICE_NAME {
                    header: DISPLAYCONFIG_DEVICE_INFO_HEADER {
                        r#type: DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME,
                        size: size_of::<DISPLAYCONFIG_SOURCE_DEVICE_NAME>() as u32,
                        adapterId: s.adapterId,
                        id: s.id,
                    },
                    ..Default::default()
                };
                (DisplayConfigGetDeviceInfo((&raw mut info).cast()) == 0)
                    .then_some(info.viewGdiDeviceName)
            },
            |t| {
                let mut info = DISPLAYCONFIG_TARGET_DEVICE_NAME {
                    header: DISPLAYCONFIG_DEVICE_INFO_HEADER {
                        r#type: DISPLAYCONFIG_DEVICE_INFO_GET_TARGET_NAME,
                        size: size_of::<DISPLAYCONFIG_TARGET_DEVICE_NAME>() as u32,
                        adapterId: t.adapterId,
                        id: t.id,
                    },
                    ..Default::default()
                };
                (DisplayConfigGetDeviceInfo((&raw mut info).cast()) == 0)
                    .then_some(info.monitorDevicePath)
            },
        )
    }
}

// A handle or GDI name alone can be reused after a hotplug. Include the
// active monitor interface, current mode, desktop topology and picker HWND.
fn display(hwnd: HWND, monitor: HMONITOR, selection: Option<Rect>) -> Option<u64> {
    let mut key = DefaultHasher::new();
    hwnd.0.hash(&mut key);
    monitor.0.hash(&mut key);
    active_desktop()?.hash(&mut key);
    virtual_desktop(hwnd)?.hash(&mut key);
    // SAFETY: all outputs are initialized Win32 structures with their proper
    // sizes. The monitor name passes a NUL check before use as a PCWSTR.
    unsafe {
        let mut info = MONITORINFOEXW::default();
        info.monitorInfo.cbSize = size_of::<MONITORINFOEXW>() as u32;
        if !GetMonitorInfoW(monitor, (&raw mut info).cast()).as_bool()
            || info.szDevice[0] == 0
            || !info.szDevice.contains(&0)
        {
            return None;
        }
        let r = info.monitorInfo.rcMonitor;
        let screen = bounds(
            POINT {
                x: r.left,
                y: r.top,
            },
            POINT {
                x: r.right,
                y: r.bottom,
            },
        )?;
        // The transparent GPUI surface may overhang a scaled display by
        // the invisible window frame. Keep the real client origin for event
        // projection. Check the *physical crop* against this one monitor on
        // both sides of BitBlt, never clip it or move its origin.
        if selection.is_some_and(|rect| !inside(rect, screen)) {
            return None;
        }
        let name = PCWSTR(info.szDevice.as_ptr());
        let mut mode = DEVMODEW {
            dmSize: size_of::<DEVMODEW>() as u16,
            ..Default::default()
        };
        if !EnumDisplaySettingsW(name, ENUM_CURRENT_SETTINGS, &mut mode).as_bool()
            || mode.dmPelsWidth != screen.width
            || mode.dmPelsHeight != screen.height
        {
            return None;
        }
        // Rotation is supplied per active target even on drivers that omit
        // the optional DM_DISPLAYORIENTATION field in DEVMODE.
        active_target(&info.szDevice)?.hash(&mut key);
        terminated(&info.szDevice)?.hash(&mut key);
        [r.left, r.top, r.right, r.bottom].hash(&mut key);
        mode.dmDisplayFrequency.hash(&mut key);
        let count = GetSystemMetrics(SM_CMONITORS);
        let width = GetSystemMetrics(SM_CXVIRTUALSCREEN);
        let height = GetSystemMetrics(SM_CYVIRTUALSCREEN);
        if count <= 0 || width <= 0 || height <= 0 {
            return None;
        }
        [
            count,
            width,
            height,
            GetSystemMetrics(SM_XVIRTUALSCREEN),
            GetSystemMetrics(SM_YVIRTUALSCREEN),
        ]
        .hash(&mut key);
    }
    Some(key.finish())
}

pub(super) fn geometry(w: &Window) -> Option<Geometry> {
    checked_geometry(w, None)
}

fn checked_geometry(w: &Window, selection: Option<Rect>) -> Option<Geometry> {
    let hwnd = handle(w)?;
    // SAFETY: the GPUI window is borrowed for this synchronous operation.
    // Require physical coordinates from both user32 and the GPUI renderer.
    unsafe {
        if GetWindowThreadProcessId(hwnd, None) != GetCurrentThreadId()
            || IsIconic(hwnd).as_bool()
            || [
                GetThreadDpiAwarenessContext(),
                GetWindowDpiAwarenessContext(hwnd),
            ]
            .into_iter()
            .any(|context| {
                GetAwarenessFromDpiAwarenessContext(context) != DPI_AWARENESS_PER_MONITOR_AWARE
            })
        {
            return None;
        }
        let monitor = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONULL);
        if monitor.is_invalid() {
            return None;
        }
        let dpi = GetDpiForWindow(hwnd);
        let (mut x, mut y) = (0, 0);
        GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut x, &mut y).ok()?;
        let scale = dpi as f32 / USER_DEFAULT_SCREEN_DPI as f32;
        if dpi == 0 || dpi != x || dpi != y || scale != w.scale_factor() {
            return None;
        }
        let mut client = RECT::default();
        GetClientRect(hwnd, &mut client).ok()?;
        let mut first = POINT {
            x: client.left,
            y: client.top,
        };
        let mut end = POINT {
            x: client.right,
            y: client.bottom,
        };
        if !ClientToScreen(hwnd, &mut first).as_bool() || !ClientToScreen(hwnd, &mut end).as_bool()
        {
            return None;
        }
        let area = bounds(first, end)?;
        let size = w.viewport_size();
        if (f32::from(size.width) * scale).round() != area.width as f32
            || (f32::from(size.height) * scale).round() != area.height as f32
        {
            return None;
        }
        Some(Geometry {
            area,
            scale,
            display: display(hwnd, monitor, selection)?,
        })
    }
}

#[derive(Default)]
struct Crop {
    source: HDC,
    memory: HDC,
    bitmap: HBITMAP,
    previous: HGDIOBJ,
}

impl Drop for Crop {
    fn drop(&mut self) {
        // SAFETY: all handles were obtained on this thread. Deselect before
        // deletion, including on errors after a partially successful setup.
        unsafe {
            if !self.previous.is_invalid() {
                SelectObject(self.memory, self.previous);
            }
            if !self.memory.is_invalid() {
                let _ = DeleteDC(self.memory);
            }
            if !self.bitmap.is_invalid() {
                let _ = DeleteObject(self.bitmap.into());
            }
            if !self.source.is_invalid() {
                ReleaseDC(None, self.source);
            }
        }
    }
}

fn rgba(pixels: &mut [u8]) {
    for pixel in pixels.as_chunks_mut::<4>().0 {
        pixel.swap(0, 2);
        pixel[3] = 255;
    }
}

fn authorized(rect: Rect, screen: Geometry, current: Option<Geometry>, hidden: bool) -> bool {
    hidden && current == Some(screen) && checked_len(rect, screen).is_ok()
}

pub(super) fn capture(rect: Rect, screen: Geometry, w: &Window) -> Result<Vec<u8>, String> {
    let len = checked_len(rect, screen)?;
    // Keep the raw output pointer's capacity invariant local to the API call.
    if (rect.width as usize)
        .checked_mul(rect.height as usize)
        .and_then(|pixels| pixels.checked_mul(4))
        != Some(len)
    {
        return Err(FAILED.into());
    }
    let hwnd = handle(w).ok_or(CHANGED)?;
    // SAFETY: the picker remains borrowed, and the authorized dimensions
    // bound all allocations and the i32 parameters passed to GDI. No pixels
    // are read until the single BitBlt of the exact approved rectangle.
    unsafe {
        let hidden = || cloak(hwnd) == Some(DWM_CLOAKED_APP) && active_desktop().is_some();
        if DwmFlush().is_err() || !hidden() {
            return Err(CHANGED.into());
        }
        let width = rect.width as i32;
        let height = rect.height as i32;
        let mut crop = Crop {
            source: GetDC(None),
            ..Default::default()
        };
        if crop.source.is_invalid() {
            return Err(FAILED.into());
        }
        crop.memory = CreateCompatibleDC(Some(crop.source));
        crop.bitmap = CreateCompatibleBitmap(crop.source, width, height);
        if crop.memory.is_invalid() || crop.bitmap.is_invalid() {
            return Err(FAILED.into());
        }
        crop.previous = SelectObject(crop.memory, crop.bitmap.into());
        if crop.previous.is_invalid() {
            return Err(FAILED.into());
        }
        if !authorized(rect, screen, checked_geometry(w, Some(rect)), hidden()) {
            return Err(CHANGED.into());
        }
        BitBlt(
            crop.memory,
            0,
            0,
            width,
            height,
            Some(crop.source),
            rect.x,
            rect.y,
            SRCCOPY,
        )
        .map_err(|_| FAILED)?;
        if !GdiFlush().as_bool() || SelectObject(crop.memory, crop.previous) != crop.bitmap.into() {
            return Err(FAILED.into());
        }
        crop.previous = HGDIOBJ::default();
        if !authorized(rect, screen, checked_geometry(w, Some(rect)), hidden()) {
            return Err(CHANGED.into());
        }
        // GetDIBits requires a deselected bitmap. A top-down 32-bit BI_RGB
        // output has exactly four bytes per pixel and no row padding.
        let mut info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: width,
                biHeight: -height,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut bytes = vec![0u8; len];
        if GetDIBits(
            crop.source,
            crop.bitmap,
            0,
            rect.height,
            Some(bytes.as_mut_ptr().cast()),
            &mut info,
            DIB_RGB_COLORS,
        ) != height
        {
            bytes.zeroize();
            return Err(FAILED.into());
        }
        drop(crop);
        rgba(&mut bytes);
        Ok(bytes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hidden_picker_ignores_unrelated_foreground_but_not_a_desktop_switch() {
        assert_eq!(desktop_identity(true, || true, true, 3), Some(3));
        assert_eq!(desktop_identity(true, || false, true, 3), None);
        let unrelated = || panic!("queried someone else's foreground window");
        assert_eq!(desktop_identity(false, unrelated, true, 3), Some(3));
        assert_eq!(desktop_identity(false, unrelated, false, 3), None);
        assert_eq!(desktop_identity(false, unrelated, true, 0), None);
        assert_ne!(desktop_identity(false, unrelated, true, 4), Some(3));
    }

    fn wide<const N: usize>(value: u16, pad: u16) -> [u16; N] {
        let mut name = [pad; N];
        name[0] = value;
        name[1] = 0;
        name
    }

    #[test]
    fn unrelated_source_failures_and_utf16_padding_do_not_change_target_identity() {
        let mut target = DISPLAYCONFIG_PATH_INFO::default();
        target.sourceInfo.id = 7;
        target.targetInfo.adapterId.LowPart = 16;
        target.targetInfo.targetAvailable = 1;
        target.targetInfo.rotation = DISPLAYCONFIG_ROTATION_IDENTITY;
        let other = DISPLAYCONFIG_PATH_INFO::default();
        let stamp = |paths: &[_], pad| {
            target_identity(
                &wide(7, 0),
                paths,
                |s| (s.id == 7).then(|| wide(7, pad)),
                |_| Some(wide(19, pad)),
            )
        };
        let expected = stamp(&[target], 0);
        assert!(expected.is_some());
        assert_eq!(stamp(&[other, target], 0), expected);
        assert_eq!(stamp(&[target], 255), expected);
        assert_eq!(stamp(&[other], 0), None);
        assert_eq!(
            target_identity(&wide(7, 0), &[target], |_| None, |_| Some(wide(19, 0))),
            None
        );
    }

    #[test]
    fn wireless_target_without_a_path_still_needs_an_adapter_and_live_id() {
        let mut target = DISPLAYCONFIG_PATH_INFO::default();
        target.targetInfo.targetAvailable = 1;
        target.targetInfo.rotation = DISPLAYCONFIG_ROTATION_IDENTITY;
        target.targetInfo.outputTechnology = DISPLAYCONFIG_OUTPUT_TECHNOLOGY_MIRACAST;
        let stamp = |t| {
            target_identity(
                &wide(1, 0),
                &[t],
                |_| Some(wide(1, 0)),
                |_| Some(wide(0, 1)),
            )
        };
        assert!(stamp(target).is_none());
        target.targetInfo.adapterId.LowPart = 9;
        let first = stamp(target);
        assert!(first.is_some());
        target.targetInfo.id = 2;
        assert_ne!(stamp(target), first);
        target.targetInfo.outputTechnology = DISPLAYCONFIG_OUTPUT_TECHNOLOGY_HDMI;
        assert!(stamp(target).is_none());
    }

    #[test]
    fn active_path_may_not_be_first_and_rotation_or_replug_changes_the_identity() {
        let path = |id, rotation| DISPLAYCONFIG_PATH_INFO {
            sourceInfo: DISPLAYCONFIG_PATH_SOURCE_INFO {
                id,
                ..Default::default()
            },
            targetInfo: DISPLAYCONFIG_PATH_TARGET_INFO {
                id,
                rotation,
                targetAvailable: 1,
                ..Default::default()
            },
            ..Default::default()
        };
        let first = path(1, DISPLAYCONFIG_ROTATION_IDENTITY);
        let selected = path(2, DISPLAYCONFIG_ROTATION_IDENTITY);
        let identity = |paths: &[_]| {
            target_identity(
                &wide(2, 0),
                paths,
                |s| Some(wide(s.id as u16, 0)),
                |t| Some(wide(t.id as u16, 0)),
            )
        };
        let expected = identity(&[selected]);
        assert!(expected.is_some());
        assert_eq!(identity(&[first, selected]), expected);
        assert_eq!(identity(&[selected, first]), expected);
        assert_eq!(identity(&[first]), None);
        let rotated = path(2, DISPLAYCONFIG_ROTATION_ROTATE180);
        assert_ne!(identity(&[rotated]), expected);
        let mut replaced = selected;
        replaced.targetInfo.id = 5;
        assert_ne!(identity(&[replaced]), expected);
        replaced.targetInfo.targetAvailable = 0;
        assert_eq!(identity(&[replaced]), None);
        assert_eq!(identity(&[path(2, 0)]), None);
        assert_eq!(
            target_identity(&wide(2, 0), &[selected], |_| Some(wide(2, 0)), |_| None),
            None
        );
    }

    #[test]
    fn frame_overhang_does_not_shift_a_scaled_selection_or_allow_offscreen_pixels() {
        let screen = Rect {
            x: 0,
            y: 0,
            width: 3840,
            height: 2160,
        };
        let geometry = Geometry {
            area: Rect {
                x: -1,
                y: -1,
                width: 3842,
                height: 2162,
            },
            scale: 1.5,
            display: 7,
        };
        let point = |x, y| gpui_kit::point(gpui_kit::px(x), gpui_kit::px(y));
        let crop = geometry
            .select_event(point(24., 108.), point(694., 1338.))
            .unwrap();
        assert_eq!(
            (crop.x, crop.y, crop.width, crop.height),
            (35, 161, 1005, 1845)
        );
        assert!(inside(crop, screen));
        let beyond = geometry
            .select_event(point(0., 0.), point(24., 30.))
            .unwrap();
        assert!(!inside(beyond, screen));
    }

    #[test]
    fn crop_cannot_cross_the_edge_of_a_secondary_monitor() {
        let monitor = Rect {
            x: -2560,
            y: -280,
            width: 2560,
            height: 1440,
        };
        assert!(inside(monitor, monitor));
        assert!(inside(
            Rect {
                x: -16,
                width: 16,
                ..monitor
            },
            monitor
        ));
        assert!(!inside(
            Rect {
                x: -15,
                width: 16,
                ..monitor
            },
            monitor
        ));
        assert!(!inside(Rect { y: -281, ..monitor }, monitor));
        assert!(!inside(
            Rect {
                height: u32::MAX,
                ..monitor
            },
            monitor
        ));
        assert!(!inside(
            Rect {
                width: 0,
                ..monitor
            },
            monitor
        ));
    }

    #[test]
    fn only_hidden_picker_same_desktop_and_client_can_supply_pixels() {
        let area = Rect {
            x: -1920,
            y: -300,
            width: 1920,
            height: 1080,
        };
        let screen = Geometry {
            area,
            display: 5,
            scale: 1.25,
        };
        let rect = Rect {
            x: -20,
            y: -300,
            width: 20,
            height: 10,
        };
        assert!(authorized(rect, screen, Some(screen), true));
        assert!(!authorized(rect, screen, Some(screen), false));
        assert!(!authorized(rect, screen, None, true));
        for current in [
            Geometry {
                display: 6,
                ..screen
            },
            Geometry {
                scale: 1.5,
                ..screen
            },
            Geometry {
                area: Rect { x: -1921, ..area },
                ..screen
            },
        ] {
            assert!(!authorized(rect, screen, Some(current), true));
        }
        for invalid in [
            Rect { x: -19, ..rect },
            Rect { y: -301, ..rect },
            Rect { width: 0, ..rect },
            Rect { height: 1, ..rect },
            Rect {
                x: i32::MAX,
                width: u32::MAX,
                ..rect
            },
        ] {
            assert!(!authorized(invalid, screen, Some(screen), true));
        }
    }

    #[test]
    fn range_checked_before_gdi_or_byte_count_arithmetic() {
        let area = Rect {
            x: 0,
            y: 0,
            width: 16384,
            height: 16384,
        };
        let screen = Geometry {
            area,
            display: 1,
            scale: 1.,
        };
        let allowed = |width, height| {
            authorized(
                Rect {
                    width,
                    height,
                    ..area
                },
                screen,
                Some(screen),
                true,
            )
        };
        assert!(allowed(4000, 4000));
        assert!(!allowed(4000, 4001));
        assert!(!allowed(8193, 2));
        assert!(!allowed(2, 8193));
        assert!(!allowed(u32::MAX, u32::MAX));
    }

    #[test]
    fn bgrx_becomes_opaque_rgba_in_scanline_order() {
        let mut pixels = [12, 24, 36, 0, 1, 2, 3, 7];
        rgba(&mut pixels);
        assert_eq!(pixels, [36, 24, 12, 255, 3, 2, 1, 255]);
    }
}
