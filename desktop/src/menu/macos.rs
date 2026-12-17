pub(super) use super::Actions;
use super::{COMMANDS, Command, tasks_title};
use crate::Event;
use async_channel::Sender;
use objc2::{
    DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send, rc::Retained, sel,
};
use objc2_app_kit::{
    NSAccessibility, NSImage, NSMenu, NSMenuItem, NSSquareStatusItemLength, NSStatusBar,
    NSStatusBarButton, NSStatusItem,
};
use objc2_foundation::{NSData, NSObject, NSObjectProtocol, NSSize, NSString, ns_string};
use std::cell::Cell;

pub(super) fn hide_workspace(window: &gpui_kit::Window) -> Option<()> {
    use objc2_app_kit::NSView;
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};

    let handle = HasWindowHandle::window_handle(window).ok()?;
    let RawWindowHandle::AppKit(native) = handle.as_raw() else {
        return None;
    };
    // SAFETY: GPUI lends the view for this main-thread operation. Hide only
    // its owning NSWindow. An app-wide hide also removes floating panels.
    let view = unsafe { native.ns_view.cast::<NSView>().as_ref() };
    let owner = view.window()?;
    owner.orderOut(None);
    Some(())
}

define_class!(
    // SAFETY: NSObject has no subclassing requirements. AppKit invokes menu
    // targets on the main thread. No AppKit references leave the callback.
    #[unsafe(super = NSObject)]
    #[name = "CMSparkNativeStatusActions"]
    #[thread_kind = MainThreadOnly]
    #[ivars = Actions]
    struct Target;

    unsafe impl NSObjectProtocol for Target {}

    impl Target {
        #[unsafe(method(choose:))]
        fn choose(&self, sender: &NSMenuItem) {
            if let Some(command) = Command::from_item(sender.tag(), sender.isEnabled(), sender.isHidden())
            {
                self.ivars().send(command);
            }
        }
    }
);

impl Target {
    fn new(mtm: MainThreadMarker, tx: Sender<Event>) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(Actions::new(tx));
        unsafe { msg_send![super(this), init] }
    }

    fn add(&self, menu: &NSMenu, command: Command) {
        let (title, icon) = command.row();
        let title = NSString::from_str(title);
        // SAFETY: choose: has the NSMenuItem action signature. The workspace
        // owns Target for the full lifetime of its menu's weak target pointers.
        let item = unsafe {
            let item = NSMenuItem::initWithTitle_action_keyEquivalent(
                NSMenuItem::alloc(self.mtm()),
                &title,
                Some(sel!(choose:)),
                ns_string!(""),
            );
            item.setTarget(Some(self));
            item
        };
        item.setTag(command as isize);
        item.setImage(symbol(icon, &title).as_deref());
        menu.addItem(&item);
    }
}

fn symbol(name: &str, description: &NSString) -> Option<Retained<NSImage>> {
    let image = NSImage::imageWithSystemSymbolName_accessibilityDescription(
        &NSString::from_str(name),
        Some(description),
    )?;
    image.setTemplate(true);
    Some(image)
}

fn mini_icon() -> Option<Retained<NSImage>> {
    use objc2::AnyThread;

    let data = NSData::with_bytes(super::tray_png());
    let image = NSImage::initWithData(NSImage::alloc(), &data)?;
    // Keep the 2x pixels and the cat's colors when AppKit draws the status item.
    image.setSize(NSSize::new(16., 16.));
    image.setTemplate(false);
    image.setAccessibilityDescription(Some(ns_string!("CMspark")));
    Some(image)
}

/// Owned by the GPUI workspace. The retained AppKit controls keep this !Send.
pub struct Menu {
    status: Retained<NSStatusItem>,
    button: Retained<NSStatusBarButton>,
    _target: Retained<Target>,
    stop: Retained<NSMenuItem>,
    mini: Retained<NSMenuItem>,
    tasks: Retained<NSMenuItem>,
    state: Cell<Option<(bool, usize)>>,
}

impl Menu {
    pub fn new(tx: Sender<Event>) -> Option<Self> {
        if cfg!(any(test, feature = "snapshot")) {
            return None;
        }
        let mtm = MainThreadMarker::new()?;
        let target = Target::new(mtm, tx);
        let menu = NSMenu::initWithTitle(NSMenu::alloc(mtm), ns_string!("CMspark"));
        menu.setAutoenablesItems(false);
        for command in COMMANDS {
            if matches!(command, Command::Settings | Command::Quit) {
                menu.addItem(&NSMenuItem::separatorItem(mtm));
            }
            target.add(&menu, command);
        }
        let mini = menu.itemWithTag(Command::ToggleMini as isize)?;
        let stop = menu.itemWithTag(Command::StopRecording as isize)?;
        let tasks = menu.itemWithTag(Command::Tasks as isize)?;
        let bar = NSStatusBar::systemStatusBar();
        let status = bar.statusItemWithLength(NSSquareStatusItemLength);
        let Some(button) = status.button(mtm) else {
            bar.removeStatusItem(&status);
            return None;
        };
        let tray = Self {
            status,
            button,
            _target: target,
            stop,
            mini,
            tasks,
            state: Cell::new(None),
        };
        tray.update(false, 0);
        tray.status.setMenu(Some(&menu));
        Some(tray)
    }

    pub fn update_mini(&self, visible: bool) {
        self.mini.setTitle(if visible {
            ns_string!("隐藏 Mini 小猫")
        } else {
            ns_string!("显示 Mini 小猫")
        })
    }
    pub fn update(&self, recording: bool, jobs: usize) {
        let previous = self.state.replace(Some((recording, jobs)));
        if previous == Some((recording, jobs)) {
            return;
        }
        self.tasks.setTitle(&NSString::from_str(&tasks_title(jobs)));
        if previous.is_some_and(|(was_recording, _)| was_recording == recording) {
            return;
        }
        self.stop.setEnabled(recording);
        self.stop.setHidden(!recording);
        let (image, label) = if recording {
            let label = ns_string!("CMspark · 录制中");
            (symbol("record.circle.fill", label), label)
        } else {
            (mini_icon(), ns_string!("CMspark"))
        };
        self.button.setToolTip(Some(label));
        self.button.setAccessibilityLabel(Some(label));
        if let Some(image) = image {
            self.button.setTitle(ns_string!(""));
            self.button.setImage(Some(&image));
        } else {
            self.button.setImage(None);
            self.button.setTitle(if recording {
                ns_string!("●")
            } else {
                ns_string!("猫")
            });
        }
    }
}

impl Drop for Menu {
    fn drop(&mut self) {
        self.status.setMenu(None);
        NSStatusBar::systemStatusBar().removeStatusItem(&self.status);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mini_icon_keeps_color_and_status_size() {
        objc2::rc::autoreleasepool(|_| {
            let image = mini_icon().expect("embedded Mini icon");
            assert_eq!(image.size(), NSSize::new(16., 16.));
            assert!(!image.isTemplate());
            assert_eq!(
                image.accessibilityDescription().as_deref(),
                Some(ns_string!("CMspark"))
            );
        });
    }

    #[test]
    fn only_known_visible_enabled_rows_dispatch() {
        for cmd in COMMANDS {
            assert_eq!(Command::from_item(cmd as isize, true, false), Some(cmd));
        }
        for invalid in [-1, 0, isize::MAX] {
            assert_eq!(Command::from_item(invalid, true, false), None);
        }
        let stop = Command::StopRecording as isize;
        assert_eq!(Command::from_item(stop, false, false), None);
        assert_eq!(Command::from_item(stop, true, true), None);
        assert_eq!(tasks_title(0), "后台任务");
        assert_eq!(tasks_title(3), "后台任务（3）");
    }

    #[test]
    fn headless_tests_do_not_install_a_system_item() {
        // Register and check the Objective-C action without creating any UI.
        use objc2::ClassType;
        assert!(Target::class().instance_method(sel!(choose:)).is_some());
        let (tx, rx) = async_channel::bounded(1);
        assert!(Menu::new(tx).is_none());
        assert!(rx.is_empty());
    }
}
