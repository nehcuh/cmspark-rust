//! One explicitly chosen quick-chat shortcut. Carbon delivers only this
//! registered chord. No event tap, raw keyboard monitoring or accessibility.
use super::{Command, macos::Actions};
use crate::{Event, Result, Store};
use async_channel::Sender;
use objc2::{MainThreadMarker, rc::Retained};
use objc2_foundation::{NSArray, NSDictionary, NSNumber, NSString, ns_string};
use std::{
    cell::RefCell,
    ffi::c_void,
    ptr::{NonNull, null_mut},
    rc::{Rc, Weak},
    sync::atomic::{AtomicU32, Ordering},
};

pub(crate) const PREF: &str = "quick_chat_hotkey";
pub(crate) const HINT: &str = "quick_chat_hotkey_hint";
const CONFLICT: &str = "这个组合已被系统使用或无法注册，请换一个。";
const UNAVAILABLE: &str = "当前无法注册快捷键，可从菜单栏打开快速对话。";
const CTRL_OPT: u32 = (1 << 12) | (1 << 11);
const CMD: u32 = 1 << 8;
const SHIFT: u32 = 1 << 9;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct Key {
    pub(crate) combo: &'static str,
    pub(crate) label: &'static str,
    code: u32,
    modifiers: u32,
}
const fn chord(combo: &'static str, label: &'static str, code: u32, modifiers: u32) -> Key {
    Key {
        combo,
        label,
        code,
        modifiers,
    }
}

// Match the six canonical settings in the original tray. Unknown values,
// Spotlight, launcher and input-source defaults are never registered.
pub(crate) const KEYS: [Key; 6] = [
    chord("ctrl+alt+space", "⌃⌥空格", 0x31, CTRL_OPT),
    chord("ctrl+alt+cmd+space", "⌃⌥⌘空格", 0x31, CTRL_OPT | CMD),
    chord("ctrl+alt+c", "⌃⌥C", 0x08, CTRL_OPT),
    chord("ctrl+alt+k", "⌃⌥K", 0x28, CTRL_OPT),
    chord("ctrl+alt+s", "⌃⌥S", 0x01, CTRL_OPT),
    chord("ctrl+alt+cmd+period", "⌃⌥⌘.", 0x2f, CTRL_OPT | CMD),
];
pub(crate) fn known(value: &str) -> Option<Key> {
    KEYS.into_iter().find(|key| key.combo == value)
}

type Handle = *mut c_void;
#[repr(C)]
struct EventTypeSpec {
    class: u32,
    kind: u32,
}
#[repr(C)]
#[derive(Default)]
struct HotKeyId {
    signature: u32,
    id: u32,
}
const SIGNATURE: u32 = u32::from_be_bytes(*b"CMSQ");
const UNHANDLED: i32 = -9874;

// CarbonEvents.h and CarbonEventsCore.h. Both ItemCount and ByteCount
// are unsigned long on macOS. All Carbon calls stay on the AppKit thread.
#[link(name = "Carbon", kind = "framework")]
unsafe extern "C" {
    fn GetApplicationEventTarget() -> Handle;
    fn InstallEventHandler(
        target: Handle,
        callback: unsafe extern "C" fn(Handle, Handle, Handle) -> i32,
        count: usize,
        spec: *const EventTypeSpec,
        context: Handle,
        out: *mut Handle,
    ) -> i32;
    fn RemoveEventHandler(handler: Handle) -> i32;
    fn GetEventParameter(
        event: Handle,
        name: u32,
        kind: u32,
        actual_kind: *mut u32,
        size: usize,
        written: *mut usize,
        bytes: Handle,
    ) -> i32;
    fn CopySymbolicHotKeys(array: *mut Handle) -> i32;
    fn RegisterEventHotKey(
        code: u32,
        modifiers: u32,
        id: HotKeyId,
        target: Handle,
        options: u32,
        out: *mut Handle,
    ) -> i32;
    fn UnregisterEventHotKey(key: Handle) -> i32;
}

fn conflicts(key: Key, code: u32, modifiers: u32, enabled: bool) -> bool {
    enabled && key.code == code && key.modifiers == (modifiers & (CTRL_OPT | CMD | SHIFT))
}

fn available(key: Key) -> Option<bool> {
    type Bindings = NSArray<NSDictionary<NSString, NSNumber>>;
    let mut raw = null_mut();
    // SAFETY: Copy returns an owned CFArray of CFDictionary with CFString
    // keys and CFNumber/CFBoolean values, toll-free bridged to Foundation.
    let bindings = unsafe {
        if CopySymbolicHotKeys(&mut raw) != 0 {
            return None;
        }
        Retained::<Bindings>::from_raw(raw.cast())?
    };
    for index in 0..bindings.count() {
        let entry = bindings.objectAtIndex(index);
        let enabled = entry
            .objectForKey(ns_string!("kHISymbolicHotKeyEnabled"))?
            .boolValue();
        if conflicts(
            key,
            entry
                .objectForKey(ns_string!("kHISymbolicHotKeyCode"))?
                .unsignedIntValue(),
            entry
                .objectForKey(ns_string!("kHISymbolicHotKeyModifiers"))?
                .unsignedIntValue(),
            enabled,
        ) {
            return Some(false);
        }
    }
    Some(true)
}

struct Registration {
    id: u32,
    key: Key,
    binding: NonNull<c_void>,
    actions: Actions,
}
struct Handler(NonNull<c_void>);

thread_local! {
    // Never put a workspace pointer into Carbon. A delayed event after
    // replacement or teardown cannot resolve the previous registration.
    static CURRENT: RefCell<Weak<Registration>> = const { RefCell::new(Weak::new()) };
}

fn matches(id: &HotKeyId, expected: u32) -> bool {
    id.signature == SIGNATURE && id.id != 0 && id.id == expected
}

unsafe extern "C" fn pressed(_: Handle, event: Handle, _: Handle) -> i32 {
    let Some(current) = CURRENT
        .try_with(|slot| slot.try_borrow().ok()?.upgrade())
        .ok()
        .flatten()
    else {
        return UNHANDLED;
    };
    let mut id = HotKeyId::default();
    let mut written = 0;
    // SAFETY: the event is borrowed for this callback only. Request the
    // typed kEventParamDirectObject as typeEventHotKeyID and check its size.
    if event.is_null()
        || unsafe {
            GetEventParameter(
                event,
                u32::from_be_bytes(*b"----"),
                u32::from_be_bytes(*b"hkid"),
                null_mut(),
                size_of::<HotKeyId>(),
                &mut written,
                (&raw mut id).cast(),
            )
        } != 0
        || written != size_of::<HotKeyId>()
        || !matches(&id, current.id)
    {
        return UNHANDLED;
    }
    current.actions.send(Command::Chat);
    0
}

impl Handler {
    fn install() -> Result<Self> {
        let spec = EventTypeSpec {
            class: u32::from_be_bytes(*b"keyb"),
            kind: 5,
        };
        let mut handler = null_mut();
        // SAFETY: one kEventHotKeyPressed spec, no raw callback data.
        unsafe {
            let target = GetApplicationEventTarget();
            if target.is_null()
                || InstallEventHandler(target, pressed, 1, &spec, null_mut(), &mut handler) != 0
            {
                return Err(UNAVAILABLE.into());
            }
        }
        Ok(Self(NonNull::new(handler).ok_or(UNAVAILABLE)?))
    }
}
impl Drop for Handler {
    fn drop(&mut self) {
        // SAFETY: sole owner of the installed handler on the main thread.
        unsafe {
            RemoveEventHandler(self.0.as_ptr());
        }
    }
}
impl Registration {
    fn create(key: Key, tx: &Sender<Event>) -> Result<Rc<Self>> {
        match available(key) {
            Some(true) => (),
            Some(false) => return Err(CONFLICT.into()),
            None => return Err(UNAVAILABLE.into()),
        }
        static NEXT: AtomicU32 = AtomicU32::new(1);
        let id = NEXT
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |v| v.checked_add(1))
            .map_err(|_| UNAVAILABLE)?;
        let mut binding = null_mut();
        // SAFETY: valid Carbon target. Options 0 is non-exclusive and
        // cannot suppress another application's existing registration.
        unsafe {
            let target = GetApplicationEventTarget();
            if target.is_null()
                || RegisterEventHotKey(
                    key.code,
                    key.modifiers,
                    HotKeyId {
                        signature: SIGNATURE,
                        id,
                    },
                    target,
                    0,
                    &mut binding,
                ) != 0
            {
                return Err(CONFLICT.into());
            }
        }
        Ok(Rc::new(Self {
            id,
            key,
            binding: NonNull::new(binding).ok_or(UNAVAILABLE)?,
            actions: Actions::new(tx.clone()),
        }))
    }
}
impl Drop for Registration {
    fn drop(&mut self) {
        // SAFETY: sole owner of this registration on the main thread.
        unsafe {
            UnregisterEventHotKey(self.binding.as_ptr());
        }
    }
}

// Keep the old binding alive until both registration and persistence succeed.
// Dropping an unsuccessful candidate releases only the candidate.
fn replace<T>(
    current: &mut Option<T>,
    choice: Option<Key>,
    register: impl FnOnce(Key) -> Result<T>,
    persist: impl FnOnce(&str) -> Result<()>,
) -> Result<()> {
    let next = choice.map(register).transpose()?;
    persist(choice.map_or("off", |key| key.combo))?;
    *current = next;
    Ok(())
}

#[derive(Default)]
pub(crate) struct Hotkey {
    current: Option<Rc<Registration>>,
    handler: Option<Handler>,
    pub(crate) expanded: bool,
    pub(crate) suggestion: Option<Key>,
    pub(crate) error: Option<String>,
}

impl Hotkey {
    pub(crate) fn load(db: Option<&Store>, tx: &Sender<Event>) -> Self {
        let mut state = Self::default();
        if let Some(db) = db {
            state.error = match db.get(PREF) {
                Ok(None) => None,
                Ok(Some(value)) if value == "off" => None,
                Ok(Some(value)) => match known(&value) {
                    Some(key) => state.update(Some(key), tx, |_| Ok(())).err(),
                    None => Some("已忽略不支持的快捷键，请重新选择。".into()),
                },
                Err(e) => Some(e),
            };
        }
        state
    }
    pub(crate) fn active(&self) -> Option<Key> {
        self.current.as_ref().map(|entry| entry.key)
    }
    pub(crate) fn toggle(&mut self, db: &Store) {
        self.expanded = !self.expanded;
        self.suggestion = None;
        if self.expanded && matches!(db.get(PREF), Ok(None)) {
            self.suggestion = db.get(HINT).ok().flatten().as_deref().and_then(known);
        }
    }
    pub(crate) fn choose(&mut self, key: Option<Key>, db: &Store, tx: &Sender<Event>) {
        self.error = self.update(key, tx, |value| db.set(PREF, value)).err();
        if self.error.is_none() {
            self.expanded = false;
            self.suggestion = None;
        }
    }
    fn update(
        &mut self,
        key: Option<Key>,
        tx: &Sender<Event>,
        save: impl FnOnce(&str) -> Result<()>,
    ) -> Result<()> {
        if key.is_some() && key == self.active() {
            return Ok(());
        }
        if key.is_some()
            && (cfg!(any(test, feature = "snapshot")) || MainThreadMarker::new().is_none())
        {
            return Err(UNAVAILABLE.into());
        }
        let handler = if key.is_some() && self.handler.is_none() {
            Some(Handler::install()?)
        } else {
            None
        };
        replace(
            &mut self.current,
            key,
            |key| Registration::create(key, tx),
            save,
        )?;
        CURRENT.with(|slot| {
            slot.replace(self.current.as_ref().map(Rc::downgrade).unwrap_or_default())
        });
        if key.is_none() || handler.is_some() {
            self.handler = handler;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_six_allowlisted_canonical_chords_can_be_restored() {
        for (i, key) in KEYS.iter().enumerate() {
            assert_eq!(known(key.combo), Some(*key));
            assert!(KEYS[..i].iter().all(|other| !conflicts(
                *key,
                other.code,
                other.modifiers,
                true
            )));
            assert!(conflicts(*key, key.code, key.modifiers, true));
            assert!(!conflicts(*key, key.code, key.modifiers, false));
            assert!(!conflicts(*key, key.code, key.modifiers | SHIFT, true));
        }
        for invalid in [
            "",
            "off",
            "cmd+space",
            "alt+space",
            "ctrl+shift+space",
            "ctrl+space",
            "ctrl+alt+c\n",
            "ctrl+alt+x",
        ] {
            assert_eq!(known(invalid), None);
        }
    }

    #[test]
    fn wrong_signature_stale_or_disabled_ids_are_not_shortcuts() {
        let mut id = HotKeyId {
            signature: SIGNATURE,
            id: 4,
        };
        assert!(matches(&id, 4));
        assert!(!matches(&id, 5));
        id.signature = 0;
        assert!(!matches(&id, 4));
        id.signature = SIGNATURE;
        id.id = 0;
        assert!(!matches(&id, 0));
    }

    #[test]
    fn candidate_failure_neither_persists_nor_releases_the_old_key() {
        let old = Rc::new(());
        let mut current = Some(old.clone());
        let pending = Rc::new(());
        let conflict = replace(
            &mut current,
            Some(KEYS[0]),
            |_| Err(CONFLICT.into()),
            |_| panic!("persisted a failed registration"),
        );
        assert!(conflict.is_err());
        let rejected = replace(
            &mut current,
            Some(KEYS[1]),
            |_| Ok(pending.clone()),
            |_| Err("read only".into()),
        );
        assert!(rejected.is_err());
        assert_eq!(Rc::strong_count(&pending), 1);
        assert_eq!(Rc::strong_count(&old), 2);
        replace(
            &mut current,
            Some(KEYS[2]),
            |_| Ok(pending.clone()),
            |v| {
                assert_eq!(v, KEYS[2].combo);
                assert_eq!(Rc::strong_count(&old), 2);
                Ok(())
            },
        )
        .unwrap();
        assert!(Rc::ptr_eq(current.as_ref().unwrap(), &pending));
        assert_eq!(Rc::strong_count(&old), 1);
    }

    #[gpui_kit::test]
    fn shortcut_picker_does_not_arm_on_open_or_persist_a_failed_key(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        use gpui_kit::{AppContext, test::TestWindowExt};
        let (window, app) = crate::tests::fixture(cx, false);
        cx.update_window(window, |_, w, cx| {
            app.update(cx, |s, cx| {
                s.local.as_ref().unwrap().set(HINT, KEYS[1].combo).unwrap();
                s.page(crate::Page::Tasks, w, cx);
            });
            w.render_frame(cx);
            w.click("quick-hotkey", cx);
            w.render_frame(cx);
            let hotkey = &app.read(cx).studio.mac.hotkey;
            assert_eq!(hotkey.suggestion, Some(KEYS[1]));
            assert!(hotkey.active().is_none());
            w.click(("quick-hotkey-option", 1usize), cx);
            w.render_frame(cx);
            assert!(app.read(cx).studio.mac.hotkey.error.is_some());
            assert!(
                app.read(cx)
                    .local
                    .as_ref()
                    .unwrap()
                    .get(PREF)
                    .unwrap()
                    .is_none()
            );
            w.click(("quick-hotkey-option", KEYS.len()), cx);
            w.render_frame(cx);
            assert!(!app.read(cx).studio.mac.hotkey.expanded);
            assert_eq!(
                app.read(cx)
                    .local
                    .as_ref()
                    .unwrap()
                    .get(PREF)
                    .unwrap()
                    .as_deref(),
                Some("off")
            );
        })
        .unwrap();
    }

    #[test]
    fn an_import_is_only_an_inert_suggestion_and_off_survives_restart() {
        let db = Store::memory();
        let (tx, rx) = async_channel::bounded(1);
        db.set(HINT, KEYS[0].combo).unwrap();
        let mut hotkey = Hotkey::load(Some(&db), &tx);
        assert!(hotkey.current.is_none() && hotkey.handler.is_none());
        assert!(db.get(PREF).unwrap().is_none());
        hotkey.toggle(&db);
        assert_eq!(hotkey.suggestion, Some(KEYS[0]));
        hotkey.choose(Some(KEYS[0]), &db, &tx); // test windows never register a real key
        assert!(hotkey.error.is_some() && db.get(PREF).unwrap().is_none());
        hotkey.choose(None, &db, &tx);
        assert_eq!(db.get(PREF).unwrap().as_deref(), Some("off"));
        let mut reloaded = Hotkey::load(Some(&db), &tx);
        reloaded.toggle(&db);
        assert!(
            reloaded.error.is_none() && reloaded.suggestion.is_none() && reloaded.current.is_none()
        );
        assert!(rx.is_empty());
    }
}
