//! Use the picker's own local X server. Only GetImage reads pixels, and
//! its request is the approved rectangle in root coordinates.
use super::{Geometry, Rect, checked_len};
use gpui_kit::Window;
use raw_window_handle::{HasDisplayHandle, HasWindowHandle, RawDisplayHandle, RawWindowHandle};
use std::{
    env,
    hash::{DefaultHasher, Hash, Hasher},
    os::{fd::AsFd, linux::net::SocketAddrExt, unix::net::UnixStream},
};
use x11rb::{
    connection::Connection,
    protocol::{
        randr::{self, ConnectionExt as _},
        xproto::{
            ConfigureWindowAux, ConnectionExt as _, ImageFormat, ImageOrder, InputFocus, MapState,
            Screen, VisualClass,
        },
    },
    xcb_ffi::XCBConnection,
};
use zeroize::Zeroize;

mod clipboard;
pub(in crate::mini) use clipboard::copy_png;

// gpui-pre-linux 0.3.16 divides XI 16.16 coordinates by u16::MAX.
// Only undo that transformation for XInput events that round-trip exactly.
// In particular, do not snap a fractional edge to its nearest pixel.
pub(super) fn event_pixel(logical: f64, scale: f64) -> f64 {
    let raw = logical * scale;
    let fixed = (raw * 65535.).round() as f32;
    // The inverse can be one f32 step off after GPUI's two divisions
    // (e.g. x=303.999 at 1.5x). Accept only integral XI fixed-point
    // values that reconstruct the original event bit for bit.
    // If quantization makes two inputs indistinguishable, prefer a whole
    // pixel only when it also exactly reproduces the observed event.
    let whole = (fixed / 65536.).round() * 65536.;
    [whole, fixed, fixed.next_down(), fixed.next_up()]
        .into_iter()
        .find(|v| v.fract() == 0. && f64::from(*v / 65535. / scale as f32) == logical)
        .map_or(raw, |v| f64::from(v) / 65536.)
}

fn expected_socket(display: &str) -> Option<String> {
    let local = display
        .strip_prefix("unix/")
        .or_else(|| display.strip_prefix("unix"))
        .unwrap_or(display);
    let name = local.strip_prefix(':')?;
    let number = if let Some((name, screen)) = name.split_once('.') {
        screen.parse::<u16>().ok()?;
        name
    } else {
        name
    };
    Some(format!("/tmp/.X11-unix/X{}", number.parse::<u16>().ok()?))
}

fn local_x11(c: &XCBConnection) -> Option<()> {
    if env::var("XDG_SESSION_TYPE").is_ok_and(|s| s.eq_ignore_ascii_case("wayland"))
        || ["WAYLAND_DISPLAY", "WAYLAND_SOCKET"]
            .iter()
            .any(|k| env::var_os(k).is_some())
    {
        return None;
    }
    // DISPLAY alone can lie about a forwarded connection. Also inspect
    // the connected peer, including Linux abstract Unix socket names.
    let expected = expected_socket(&env::var("DISPLAY").ok()?)?;
    let fd = c.as_fd().try_clone_to_owned().ok()?;
    let addr = UnixStream::from(fd).peer_addr().ok()?;
    let path = addr
        .as_abstract_name()
        .or_else(|| addr.as_pathname().map(|p| p.as_os_str().as_encoded_bytes()))?;
    if path != expected.as_bytes() || c.query_extension(b"XWAYLAND").ok()?.reply().ok()?.present {
        return None;
    }
    Some(())
}

fn compositor(c: &XCBConnection, screen: &Screen) -> Option<u32> {
    let index = c.setup().roots.iter().position(|s| s.root == screen.root)?;
    let name = format!("_NET_WM_CM_S{index}");
    let atom = c
        .intern_atom(true, name.as_bytes())
        .ok()?
        .reply()
        .ok()?
        .atom;
    if atom == x11rb::NONE {
        return None;
    }
    let owner = c.get_selection_owner(atom).ok()?.reply().ok()?.owner;
    (owner != x11rb::NONE).then_some(owner)
}

pub(super) fn available(w: &Window) -> Result<(), String> {
    with_picker(w, |c, s, _| {
        Some(supported(c, s) && compositor(c, s).is_some())
    })
    .ok_or("截图需要本地 X11 桌面。")?
    .then_some(())
    .ok_or_else(|| "无法显示透明选区，请启用 X11 窗口合成后重试。".into())
}

// GPUI offsets new X11 windows by two physical pixels. A popup is also
// override-redirect, so the WM won't position it or route Escape to it.
pub(super) fn activate(w: &Window) -> Result<(), String> {
    with_picker(w, |c, s, id| {
        let attrs = c.get_window_attributes(id).ok()?.reply().ok()?;
        if !attrs.override_redirect || attrs.map_state != MapState::VIEWABLE {
            return None;
        }
        c.configure_window(id, &ConfigureWindowAux::new().x(0).y(0))
            .ok()?
            .check()
            .ok()?;
        layout(c, s, id, w)?;
        c.set_input_focus(InputFocus::POINTER_ROOT, id, x11rb::CURRENT_TIME)
            .ok()?
            .check()
            .ok()?;
        (c.get_input_focus().ok()?.reply().ok()?.focus == id).then_some(())
    })
    .ok_or_else(|| "无法激活透明选区，请重新框选。".into())
}

fn with_picker<T>(
    w: &Window,
    f: impl FnOnce(&XCBConnection, &Screen, u32) -> Option<T>,
) -> Option<T> {
    if cfg!(test) {
        return None;
    }
    let RawWindowHandle::Xcb(handle) = HasWindowHandle::window_handle(w).ok()?.as_raw() else {
        return None;
    };
    let RawDisplayHandle::Xcb(display) = w.display_handle().ok()?.as_raw() else {
        return None;
    };
    // SAFETY: GPUI owns this live connection throughout the borrow of w.
    // Drop the non-owning wrapper before returning. Never consume events.
    let c = unsafe { XCBConnection::from_raw_xcb_connection(display.connection?.as_ptr(), false) }
        .ok()?;
    local_x11(&c)?;
    let screen = c.setup().roots.get(usize::try_from(display.screen).ok()?)?;
    f(&c, screen, handle.window.get())
}

fn inside(r: Rect, area: Rect) -> bool {
    let fits = |pos: i32, span: u32, origin: i32, length: u32| {
        span > 0
            && pos >= origin
            && i64::from(pos) + i64::from(span) <= i64::from(origin) + i64::from(length)
    };
    fits(r.x, r.width, area.x, area.width) && fits(r.y, r.height, area.y, area.height)
}

fn authorized(r: Rect, screen: Geometry, outputs: &[Rect]) -> bool {
    if r.x < 0 || r.y < 0 || checked_len(r, screen).is_err() {
        return false;
    }
    // An X screen can span several monitors. Reject seams, holes and
    // partially overlapping clones, even if one output covers the box.
    let overlaps = |a: i32, w: u32, b: i32, h: u32| {
        i64::from(a) < i64::from(b) + i64::from(h) && i64::from(b) < i64::from(a) + i64::from(w)
    };
    let mut hits = outputs
        .iter()
        .filter(|o| overlaps(r.x, r.width, o.x, o.width) && overlaps(r.y, r.height, o.y, o.height));
    hits.next().is_some_and(|o| inside(r, *o)) && hits.next().is_none()
}

fn layout(
    c: &XCBConnection,
    screen: &Screen,
    id: u32,
    w: &Window,
) -> Option<(Geometry, Vec<Rect>)> {
    let size = c.get_geometry(id).ok()?.reply().ok()?;
    let root = c.get_geometry(screen.root).ok()?.reply().ok()?;
    let pos = c
        .translate_coordinates(id, screen.root, 0, 0)
        .ok()?
        .reply()
        .ok()?;
    let scale = w.scale_factor();
    let viewport = w.viewport_size();
    let area = Rect {
        x: pos.dst_x.into(),
        y: pos.dst_y.into(),
        width: size.width.into(),
        height: size.height.into(),
    };
    let bounds = Rect {
        x: 0,
        y: 0,
        width: root.width.into(),
        height: root.height.into(),
    };
    if size.depth != 32
        || !pos.same_screen
        || size.root != screen.root
        || !inside(area, bounds)
        || !scale.is_finite()
        || scale <= 0.
        || (f32::from(viewport.width) * scale).round() != f32::from(size.width)
        || (f32::from(viewport.height) * scale).round() != f32::from(size.height)
    {
        return None;
    }
    let cfg = c
        .randr_get_screen_resources_current(screen.root)
        .ok()?
        .reply()
        .ok()?;
    let mut key = DefaultHasher::new();
    (
        id,
        screen.root,
        root.width,
        root.height,
        cfg.timestamp,
        cfg.config_timestamp,
        compositor(c, screen)?,
    )
        .hash(&mut key);
    let mut monitors = Vec::new();
    for crtc in cfg.crtcs {
        let m = c
            .randr_get_crtc_info(crtc, cfg.config_timestamp)
            .ok()?
            .reply()
            .ok()?;
        if m.status != randr::SetConfig::SUCCESS {
            return None;
        }
        if m.mode == 0 {
            continue;
        }
        if m.outputs.is_empty() || m.width == 0 || m.height == 0 {
            return None;
        }
        // RandR can report UNKNOWN for a live KVM or a virtual monitor.
        // A running mode and the reciprocal output-to-CRTC binding identify
        // the pixels. Cloned outputs on that CRTC share one rectangle.
        for output in &m.outputs {
            let out = c
                .randr_get_output_info(*output, cfg.config_timestamp)
                .ok()?
                .reply()
                .ok()?;
            if out.status != randr::SetConfig::SUCCESS
                || !matches!(
                    out.connection,
                    randr::Connection::CONNECTED | randr::Connection::UNKNOWN
                )
                || out.crtc != crtc
                || out.name.starts_with(b"XWAYLAND")
            {
                return None;
            }
            (output, out.name, u8::from(out.connection)).hash(&mut key);
        }
        (
            crtc,
            m.mode,
            u16::from(m.rotation),
            m.x,
            m.y,
            m.width,
            m.height,
        )
            .hash(&mut key);
        let monitor = Rect {
            x: m.x.into(),
            y: m.y.into(),
            width: m.width.into(),
            height: m.height.into(),
        };
        if !monitors.contains(&monitor) {
            monitors.push(monitor);
        }
    }
    (!monitors.is_empty()).then_some((
        Geometry {
            area,
            scale,
            display: key.finish(),
        },
        monitors,
    ))
}

pub(super) fn geometry(w: &Window) -> Option<Geometry> {
    with_picker(w, |c, screen, id| Some(layout(c, screen, id, w)?.0))
}

fn supported(c: &XCBConnection, s: &Screen) -> bool {
    let setup = c.setup();
    matches!(s.root_depth, 24 | 32)
        && setup.image_byte_order == ImageOrder::LSB_FIRST
        && setup
            .pixmap_formats
            .iter()
            .any(|f| f.depth == s.root_depth && f.bits_per_pixel == 32 && f.scanline_pad == 32)
        && s.allowed_depths
            .iter()
            .filter(|d| d.depth == s.root_depth)
            .flat_map(|d| &d.visuals)
            .any(|v| {
                v.visual_id == s.root_visual
                    && v.class == VisualClass::TRUE_COLOR
                    && (v.red_mask, v.green_mask, v.blue_mask) == (0xff0000, 0xff00, 0xff)
            })
}

fn rgba(bytes: &mut [u8], expected: usize) -> bool {
    if bytes.is_empty() || bytes.len() != expected || !expected.is_multiple_of(4) {
        return false;
    }
    for p in bytes.as_chunks_mut::<4>().0 {
        p.swap(0, 2);
        p[3] = 255;
    }
    true
}

pub(super) fn capture(r: Rect, screen: Geometry, w: &Window) -> Result<Vec<u8>, String> {
    let expected = checked_len(r, screen)?;
    with_picker(w, |c, s, id| {
        let (current, outputs) = layout(c, s, id, w)?;
        if current != screen
            || !authorized(r, current, &outputs)
            || !supported(c, s)
            || c.get_window_attributes(id).ok()?.reply().ok()?.map_state != MapState::UNMAPPED
        {
            return None;
        }
        let mut image = c
            .get_image(
                ImageFormat::Z_PIXMAP,
                s.root,
                r.x.try_into().ok()?,
                r.y.try_into().ok()?,
                r.width.try_into().ok()?,
                r.height.try_into().ok()?,
                u32::MAX,
            )
            .ok()?
            .reply()
            .ok()?;
        // Drop the frame if a reconfiguration raced the image request.
        if image.depth != s.root_depth
            || image.visual != s.root_visual
            || layout(c, s, id, w).is_none_or(|(after, _)| after != screen)
            || !rgba(&mut image.data, expected)
        {
            image.data.zeroize();
            return None;
        }
        Some(image.data)
    })
    .ok_or_else(|| "无法确认本地 X11 选区。请在同一显示器内重新框选。".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::{point, px};

    #[test]
    fn xi16_event_pixels_round_trip_without_expanding_fractional_edges() {
        for scale in [1., 1.25, 1.5, 1.75, 2.] {
            for n in 0..=8192 {
                let encoded = n as f32 * 65536. / 65535. / scale;
                assert_eq!(event_pixel(encoded.into(), scale.into()), f64::from(n));
            }
            let g = Geometry {
                area: Rect {
                    x: 0,
                    y: 0,
                    width: 1440,
                    height: 900,
                },
                scale,
                display: 1,
            };
            let event = |x: f32, y: f32| {
                let u = |p: f32| px(p * 65536. / 65535. / scale);
                point(u(x), u(y))
            };
            let a = event(240., 202.);
            let b = event(304., 248.);
            let exact = Rect {
                x: 240,
                y: 202,
                width: 64,
                height: 46,
            };
            assert_eq!(g.select_event(a, b), Some(exact));
            assert_eq!(g.select_event(b, a), Some(exact));
            // Other native coordinates must continue to use the unmodified
            // inward rounding path, even for identical floating point bits.
            assert_ne!(g.select(a, b), Some(exact));
            let inside = Rect {
                x: 241,
                y: 203,
                width: 62,
                height: 44,
            };
            assert_eq!(
                g.select_event(event(240.125, 202.25), event(303.875, 247.75)),
                Some(inside)
            );
            assert_eq!(
                g.select_event(event(240.001, 202.001), event(303.999, 247.999)),
                Some(inside)
            );
        }
        // No XI fixed-point representation, leave this value untouched.
        assert_eq!(event_pixel(13.75, 1.), 13.75);
    }
    #[test]
    fn display_keeps_only_local_unix_forms() {
        for display in [":3", ":3.0", "unix:3", "unix/:3"] {
            assert_eq!(
                expected_socket(display).as_deref(),
                Some("/tmp/.X11-unix/X3")
            );
        }
        for display in [
            "localhost:10",
            "other:0",
            "tcp/:0",
            "[::1]:0",
            ":1.2.3",
            ":0/path",
        ] {
            assert!(expected_socket(display).is_none());
        }
    }
    #[test]
    fn physical_pixels_stay_in_the_picker_and_a_single_output() {
        let area = Rect {
            x: 8,
            y: 20,
            width: 2400,
            height: 800,
        };
        let left = Rect {
            x: 0,
            y: 0,
            width: 1280,
            height: 1024,
        };
        let right = Rect { x: 1280, ..left };
        let r = Rect {
            x: 1280,
            y: 20,
            width: 20,
            height: 800,
        };
        let screen = Geometry {
            area,
            scale: 1.,
            display: 1,
        };
        assert!(authorized(r, screen, &[left, right]));
        for bad in [
            Rect { x: 1279, ..r },
            Rect { x: 7, ..r },
            Rect { y: 21, ..r },
            Rect { x: i32::MAX, ..r },
            Rect {
                width: u32::MAX,
                ..r
            },
            Rect { height: 0, ..r },
        ] {
            assert!(!authorized(bad, screen, &[left, right]));
        }
        assert!(!authorized(r, screen, &[left]));
        assert!(!authorized(r, screen, &[right, Rect { x: 1299, ..left }]));
        for (width, height) in [(8193, 1), (1, 8193), (4001, 4000)] {
            let big = Rect {
                x: 0,
                y: 0,
                width,
                height,
            };
            assert!(!authorized(
                big,
                Geometry {
                    area: big,
                    ..screen
                },
                &[big]
            ));
        }
    }
    #[test]
    fn bgrx_requires_exact_size_and_never_uses_padding_as_alpha() {
        let mut bytes = [7, 8, 9, 0, 30, 20, 10, 44];
        assert!(!rgba(&mut bytes, 1));
        assert!(!rgba(&mut bytes, usize::MAX));
        assert!(rgba(&mut bytes, 8));
        assert_eq!(bytes, [9, 8, 7, 255, 10, 20, 30, 255]);
    }
}
