//! GPUI 0.3.16 forwards applicationWillTerminate:, which is too late to
//! decline a Dock quit. Add only the missing optional selector on the
//! delegate owned by this executable, before AppKit sees it.
use super::{Command, macos::Actions};
use crate::Event;
use async_channel::Sender;
use objc2::{
    MainThreadMarker, ffi,
    runtime::{AnyClass, AnyObject, AnyProtocol, Bool, MethodImplementation, Sel},
    sel,
};
use objc2_app_kit::{NSApplication, NSApplicationTerminateReply as Reply};
use std::{
    cell::RefCell,
    rc::{Rc, Weak},
    sync::OnceLock,
};

thread_local! {
    static ACTIVE: RefCell<Weak<Actions>> = const { RefCell::new(Weak::new()) };
}
static INSTALLED: OnceLock<bool> = OnceLock::new();

fn decide() -> Reply {
    // Never re-enter GPUI here. Even a full event channel is drained outside
    // AppKit, on the serial queue already used for menu actions.
    let active = ACTIVE.with(|slot| slot.borrow().upgrade());
    if let Some(target) = active.filter(|a| !a.tx.is_closed()) {
        target.send(Command::Quit);
        Reply::TerminateCancel
    } else {
        Reply::TerminateNow
    }
}

extern "C-unwind" fn should_terminate(_: *mut AnyObject, _: Sel, _: *mut NSApplication) -> Reply {
    decide()
}

pub(crate) fn install() {
    if cfg!(any(test, feature = "snapshot")) || MainThreadMarker::new().is_none() {
        return;
    }
    INSTALLED.get_or_init(|| {
        let Some(class) = AnyClass::get(c"GPUIApplicationDelegate") else {
            return false;
        };
        let Some(protocol) = AnyProtocol::get(c"NSApplicationDelegate") else {
            return false;
        };
        let selector = sel!(applicationShouldTerminate:);
        if class.instance_method(selector).is_some() {
            return false;
        }
        let handler: extern "C-unwind" fn(*mut AnyObject, Sel, *mut NSApplication) -> Reply =
            should_terminate;
        // SAFETY: the public optional instance method takes an NSApplication
        // and returns NSApplicationTerminateReply (NSUInteger, not BOOL).
        // Obtain the ABI encoding from AppKit. class_addMethod cannot replace
        // a method. It touches neither NSApplication nor a system class.
        unsafe {
            let method =
                ffi::protocol_getMethodDescription(protocol, selector, Bool::NO, Bool::YES);
            method.name == Some(selector)
                && !method.types.is_null()
                && ffi::class_addMethod(
                    std::ptr::from_ref(class).cast_mut(),
                    selector,
                    handler.__imp(),
                    method.types,
                )
                .as_bool()
        }
    });
}

// Owned only by the single independent workspace. Dropping this token after
// draining workers or confirming a stalled exit allows GPUI to terminate.
pub(crate) struct Gate {
    _actions: Rc<Actions>,
}

impl Gate {
    pub(crate) fn bind(tx: Sender<Event>) -> Result<Option<Self>, String> {
        if cfg!(any(test, feature = "snapshot")) {
            return Ok(None);
        }
        if INSTALLED.get() != Some(&true) || MainThreadMarker::new().is_none() {
            return Err("系统退出保护不可用。请先保存校阅，再使用窗口关闭按钮。".into());
        }
        Ok(Some(Self::new(tx)))
    }

    #[cfg(test)]
    pub(crate) fn for_test(tx: Sender<Event>) -> Self {
        Self::new(tx)
    }

    fn new(tx: Sender<Event>) -> Self {
        let actions = Rc::new(Actions::new(tx));
        ACTIVE.with(|slot| *slot.borrow_mut() = Rc::downgrade(&actions));
        Self { _actions: actions }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn appkit_retries_through_the_workspace_until_it_releases_the_gate() {
        assert_eq!(decide(), Reply::TerminateNow);
        let (tx, rx) = async_channel::bounded(1);
        let gate = Gate::new(tx);
        for _ in 0..2 {
            assert_eq!(decide(), Reply::TerminateCancel);
            assert!(matches!(rx.recv_blocking(), Ok(Event::Menu(Command::Quit))));
        }
        drop(gate);
        assert_eq!(decide(), Reply::TerminateNow);
        assert!(rx.is_empty());
        let (tx, rx) = async_channel::bounded(1);
        let _closed = Gate::new(tx);
        drop(rx);
        assert_eq!(decide(), Reply::TerminateNow);
    }
}
