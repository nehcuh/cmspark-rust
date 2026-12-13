use super::{Actions, COMMANDS, Command, portable::State};
use crate::Event;
use async_channel::Sender;
use gpui_kit::{Pixels, Point, Window};
use ksni::{Icon, blocking::TrayMethods, menu::StandardItem};
use raw_window_handle::{HasDisplayHandle, HasWindowHandle, RawDisplayHandle, RawWindowHandle};
use x11rb::{
    connection::Connection,
    protocol::xproto::{ConfigureWindowAux, ConnectionExt},
    xcb_ffi::XCBConnection,
};

// Borrow only the GPUI-owned X11 connection. Never create a second X11
// connection from DISPLAY or consume events belonging to GPUI.
fn on_x11(w: &Window, apply: impl FnOnce(&XCBConnection, u32, usize) -> Option<()>) -> Option<()> {
    if cfg!(test) {
        return None;
    }
    let RawWindowHandle::Xcb(handle) = HasWindowHandle::window_handle(w).ok()?.as_raw() else {
        return None;
    };
    let RawDisplayHandle::Xcb(display) = w.display_handle().ok()?.as_raw() else {
        return None;
    };
    // SAFETY: both handles are borrowed from w and the non-owning wrapper
    // always drops before w. libxcb owns reply demultiplexing.
    let conn =
        unsafe { XCBConnection::from_raw_xcb_connection(display.connection?.as_ptr(), false) }
            .ok()?;
    apply(
        &conn,
        handle.window.get(),
        usize::try_from(display.screen).ok()?,
    )?;
    conn.flush().ok()
}

pub(super) fn map(w: &Window, show: bool) -> bool {
    on_x11(w, |conn, id, _| {
        let cookie = if show {
            conn.map_window(id)
        } else {
            conn.unmap_window(id)
        };
        cookie.ok()?.check().ok()
    })
    .is_some()
}

pub(crate) fn dismiss_countdown(w: &Window) -> bool {
    on_x11(w, |conn, id, _| {
        let state = conn.get_window_attributes(id).ok()?.reply().ok()?.map_state;
        (state == x11rb::protocol::xproto::MapState::UNMAPPED).then_some(())
    })
    .is_some()
}
pub(crate) fn move_panel(w: &Window, anchor: Point<Pixels>) -> bool {
    on_x11(w, |conn, id, screen| {
        let p = conn.query_pointer(id).ok()?.reply().ok()?;
        if !p.same_screen {
            return None;
        }
        let root = conn.setup().roots.get(screen)?;
        let scale = w.scale_factor();
        let offset = |n: i16, a: Pixels, limit: u16, span: Pixels| {
            let max = (i32::from(limit) - (f32::from(span) * scale).round() as i32).max(0);
            (i32::from(n) - (f32::from(a) * scale).round() as i32).clamp(0, max)
        };
        let dims = w.bounds().size;
        let x = offset(p.root_x, anchor.x, root.width_in_pixels, dims.width);
        let y = offset(p.root_y, anchor.y, root.height_in_pixels, dims.height);
        conn.configure_window(id, &ConfigureWindowAux::new().x(x).y(y))
            .ok()?;
        Some(())
    })
    .is_some()
}

struct Item {
    actions: Actions,
    state: State,
    icon: Icon,
}
impl Item {
    fn new(actions: Actions) -> Option<Self> {
        let mut image = image::load_from_memory_with_format(
            include_bytes!("../../../../companion/assets/cmspark.png"),
            image::ImageFormat::Png,
        )
        .ok()?
        .thumbnail(32, 32)
        .into_rgba8();
        for px in image.pixels_mut() {
            px.0.rotate_right(1);
        }
        let icon = Icon {
            width: image.width() as i32,
            height: image.height() as i32,
            data: image.into_raw(),
        };
        Some(Self {
            actions,
            state: State::default(),
            icon,
        })
    }

    fn send(&self, cmd: Command) {
        // StatusNotifierItem callbacks originate on a desktop bus, not a
        // trusted channel. Destructive actions require a local GPUI prompt.
        if cmd == Command::StopRecording && !self.state.recording {
            return;
        }
        self.actions.send(cmd);
    }
}

impl ksni::Tray for Item {
    fn id(&self) -> String {
        "io.cmspark.Native".into()
    }
    fn title(&self) -> String {
        self.state.title().into()
    }
    fn icon_pixmap(&self) -> Vec<Icon> {
        vec![self.icon.clone()]
    }
    fn activate(&mut self, _x: i32, _y: i32) {
        self.send(Command::Show);
    }
    fn menu(&self) -> Vec<ksni::MenuItem<Self>> {
        COMMANDS
            .into_iter()
            .map(|cmd| {
                let visible = cmd != Command::StopRecording || self.state.recording;
                StandardItem {
                    label: self.state.label(cmd),
                    visible,
                    enabled: visible,
                    activate: Box::new(move |item: &mut Self| item.send(cmd)),
                    ..Default::default()
                }
                .into()
            })
            .collect()
    }
}

pub(super) struct Tray(Sender<State>);
impl Tray {
    pub(super) fn new(tx: Sender<Event>) -> Option<Self> {
        let actions = Actions::try_new(tx)?;
        let (updates, rx) = async_channel::bounded(1);
        std::thread::Builder::new()
            .name("cmspark-status".into())
            .spawn(move || {
                let Some(item) = Item::new(actions) else {
                    return;
                };
                // A login session can start before its tray watcher is available.
                let Ok(handle) = item.assume_sni_available(true).spawn() else {
                    return;
                };
                while let Ok(state) = rx.recv_blocking() {
                    if handle.update(|item| item.state = state).is_none() {
                        return;
                    }
                }
                handle.shutdown().wait();
            })
            .ok()?;
        Some(Self(updates))
    }

    pub(super) fn update(&self, state: State) {
        // Only the latest visual state matters, commands use a separate path.
        let _ = self.0.force_send(state);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ksni::Tray;
    #[test]
    fn notifier_has_a_real_icon_and_cannot_stop_an_idle_capture() {
        super::super::tests::full_channel(
            |tx| {
                let mut item = Item::new(Actions::try_new(tx).unwrap()).unwrap();
                assert_eq!(item.icon_pixmap()[0].data.len(), 32 * 32 * 4);
                assert_eq!(item.menu().len(), COMMANDS.len());
                item.send(Command::StopRecording);
                item.activate(0, 0);
                item.state.recording = true;
                item.send(Command::StopRecording);
                item.send(Command::CaptureTodo);
            },
            &[Command::Show, Command::StopRecording, Command::CaptureTodo],
        );
    }
}
