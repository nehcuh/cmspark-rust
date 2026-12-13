//! GPUI's X11 writer advertises text even for ClipboardItem::new_image.
//! Own only CLIPBOARD until another client takes it. The selection service
//! has its own local event queue and cannot consume GPUI's events.
use super::{expected_socket, local_x11};
use std::{collections::HashMap, env, ffi::CString, time::Instant};
use x11rb::{
    connection::{Connection, RequestConnection},
    protocol::{Event, xproto::*},
    wrapper::ConnectionExt as _,
    xcb_ffi::XCBConnection,
};
use zeroize::Zeroizing;

const FAILED: &str = "无法将截图复制到本地 X11 剪贴板。";
const MAX_CLIENTS: usize = 8;

struct Transfer {
    property: Atom,
    offset: usize,
    touched: Instant,
}

struct Owner {
    c: XCBConnection,
    id: Window,
    clipboard: Atom,
    targets: Atom,
    png: Atom,
    incr: Atom,
    chunk: usize,
    bytes: Zeroizing<Vec<u8>>,
    pending: HashMap<Window, Transfer>,
}

impl Owner {
    fn prepare(bytes: Zeroizing<Vec<u8>>) -> Option<Self> {
        if cfg!(test) || bytes.len() > 6 * 1024 * 1024 || !bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
            return None;
        }
        let display = env::var("DISPLAY").ok()?;
        expected_socket(&display)?;
        let (_, number) = display.split_once(':')?;
        let unix = CString::new(format!("unix/:{number}")).ok()?;
        let (c, screen) = XCBConnection::connect(Some(&unix)).ok()?;
        local_x11(&c)?;
        let root = c.setup().roots.get(screen)?.root;
        let id = c.generate_id().ok()?;
        c.create_window(
            0,
            id,
            root,
            0,
            0,
            1,
            1,
            0,
            WindowClass::INPUT_ONLY,
            0,
            &CreateWindowAux::new(),
        )
        .ok()?
        .check()
        .ok()?;
        let atom = |name: &[u8]| Some(c.intern_atom(false, name).ok()?.reply().ok()?.atom);
        let chunk = c.maximum_request_bytes().checked_sub(64)?.min(128 * 1024);
        if chunk == 0 {
            return None;
        }
        Some(Self {
            id,
            clipboard: atom(b"CLIPBOARD")?,
            targets: atom(b"TARGETS")?,
            png: atom(b"image/png")?,
            incr: atom(b"INCR")?,
            chunk,
            c,
            bytes,
            pending: HashMap::new(),
        })
    }

    fn owns(&self) -> bool {
        self.c
            .get_selection_owner(self.clipboard)
            .ok()
            .and_then(|q| q.reply().ok())
            .is_some_and(|r| r.owner == self.id)
    }

    fn listen(&self, window: Window, enabled: bool) -> Option<()> {
        let mask = if enabled {
            EventMask::PROPERTY_CHANGE | EventMask::STRUCTURE_NOTIFY
        } else {
            EventMask::NO_EVENT
        };
        self.c
            .change_window_attributes(window, &ChangeWindowAttributesAux::new().event_mask(mask))
            .ok()?
            .check()
            .ok()
    }

    fn offer(&mut self, req: &SelectionRequestEvent, prop: Atom) -> Option<()> {
        let w = req.requestor;
        if req.target == self.targets {
            return self
                .c
                .change_property32(
                    PropMode::REPLACE,
                    w,
                    prop,
                    AtomEnum::ATOM,
                    &[self.targets, self.png],
                )
                .ok()?
                .check()
                .ok();
        }
        if req.target != self.png || self.pending.contains_key(&w) {
            return None;
        }
        if self.bytes.len() <= self.chunk {
            return self
                .c
                .change_property8(PropMode::REPLACE, w, prop, self.png, &self.bytes)
                .ok()?
                .check()
                .ok();
        }
        // ICCCM INCR: the receiver deletes each property before requesting
        // its next chunk. Bound abandoned transfers and share the image.
        if self.pending.len() >= MAX_CLIENTS {
            return None;
        }
        self.listen(w, true)?;
        if self
            .c
            .change_property32(
                PropMode::REPLACE,
                w,
                prop,
                self.incr,
                &[self.bytes.len() as u32],
            )
            .ok()
            .and_then(|q| q.check().ok())
            .is_none()
        {
            self.listen(w, false);
            return None;
        }
        self.pending.insert(
            w,
            Transfer {
                property: prop,
                offset: 0,
                touched: Instant::now(),
            },
        );
        Some(())
    }

    fn request(&mut self, req: SelectionRequestEvent) {
        let prop = if req.property == x11rb::NONE {
            req.target
        } else {
            req.property
        };
        let property = if self.offer(&req, prop).is_some() {
            prop
        } else {
            x11rb::NONE
        };
        let notify = SelectionNotifyEvent {
            response_type: SELECTION_NOTIFY_EVENT,
            sequence: 0,
            time: req.time,
            requestor: req.requestor,
            selection: req.selection,
            target: req.target,
            property,
        };
        let _ = self
            .c
            .send_event(false, req.requestor, EventMask::NO_EVENT, notify);
    }

    fn advance(&mut self, w: Window, prop: Atom) {
        let Some(t) = self.pending.get_mut(&w).filter(|t| t.property == prop) else {
            return;
        };
        let end = (t.offset + self.chunk).min(self.bytes.len());
        let sent = self
            .c
            .change_property8(
                PropMode::REPLACE,
                w,
                prop,
                self.png,
                &self.bytes[t.offset..end],
            )
            .ok()
            .and_then(|q| q.check().ok())
            .is_some();
        // Exactly one zero-length property terminates the transfer.
        if !sent || t.offset == end {
            self.pending.remove(&w);
            self.listen(w, false);
        } else {
            t.offset = end;
            t.touched = Instant::now();
        }
    }

    fn serve(mut self, ready: std::sync::mpsc::SyncSender<()>) -> Option<()> {
        self.c
            .set_selection_owner(self.id, self.clipboard, x11rb::CURRENT_TIME)
            .ok()?
            .check()
            .ok()?;
        if !self.owns() {
            return None;
        }
        ready.send(()).ok()?;
        drop(ready);
        loop {
            let event = self.c.wait_for_event().ok()?;
            if !self.owns() {
                return None;
            }
            while let Some((&w, _)) = self
                .pending
                .iter()
                .find(|(_, t)| t.touched.elapsed().as_secs() >= 10)
            {
                self.pending.remove(&w);
                self.listen(w, false);
            }
            match event {
                Event::SelectionRequest(r)
                    if r.response_type == SELECTION_REQUEST_EVENT
                        && r.owner == self.id
                        && r.selection == self.clipboard =>
                {
                    self.request(r)
                }
                Event::PropertyNotify(p)
                    if p.response_type == PROPERTY_NOTIFY_EVENT && p.state == Property::DELETE =>
                {
                    self.advance(p.window, p.atom)
                }
                Event::DestroyNotify(d) if d.response_type == DESTROY_NOTIFY_EVENT => {
                    self.pending.remove(&d.window);
                }
                _ => {}
            }
            self.c.flush().ok()?;
        }
    }
}

pub(in crate::mini) fn copy_png(bytes: Vec<u8>) -> Result<(), String> {
    let owner = Owner::prepare(Zeroizing::new(bytes)).ok_or(FAILED)?;
    let (tx, rx) = std::sync::mpsc::sync_channel(1);
    std::thread::Builder::new()
        .name("cmspark-png".into())
        .spawn(move || owner.serve(tx))
        .map_err(|_| FAILED)?;
    rx.recv().map_err(|_| FAILED.to_owned())
}
