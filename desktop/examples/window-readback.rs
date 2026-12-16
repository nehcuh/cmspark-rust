//! macOS in-process accessibility smoke test. Does not inspect other processes,
//! order windows on screen, request TCC permissions or post key/mouse events.
//! Run with cargo run --locked --features standalone --example window-readback.
#[cfg(not(all(target_os = "macos", feature = "native-runtime")))]
fn main() {
    println!("SKIP · macOS native runtime required");
}

#[cfg(all(target_os = "macos", feature = "native-runtime"))]
type Result<T> = std::result::Result<T, String>;
#[cfg(all(target_os = "macos", feature = "native-runtime"))]
#[path = "../src/desktop/control/ax/readback.rs"]
mod readback;

#[cfg(all(target_os = "macos", feature = "native-runtime"))]
fn main() {
    use objc2::{
        DefinedClass, MainThreadMarker, MainThreadOnly, class, define_class, msg_send,
        rc::Retained, sel,
    };
    use objc2_app_kit::{
        NSApplication, NSApplicationActivationPolicy, NSButton, NSControl, NSWindow,
    };
    use objc2_foundation::{NSObject, NSObjectProtocol, NSString, ns_string};
    use readback::{Evidence, State, verify_once};
    use std::cell::Cell;

    struct Contents {
        field: Retained<NSControl>,
        result: Retained<NSControl>,
        count: Cell<usize>,
    }
    define_class!(
        // SAFETY: only this fixture's NSButton calls this target on the main thread.
        #[unsafe(super = NSObject)]
        #[name="CMSparkFixtureReceiver"]
        #[thread_kind=MainThreadOnly]
        #[ivars=Contents]
        struct Receiver;
        unsafe impl NSObjectProtocol for Receiver{}
        impl Receiver{
            #[unsafe(method(search:))]
            fn search(&self,sender:&NSButton){
                let state=self.ivars();
                state.count.set(state.count.get()+1);
                if state.field.stringValue().to_string()=="周报"{
                    if sender.title().to_string()=="搜索"{
                        state.result.setStringValue(ns_string!("找到两份周报"))
                    }else{
                        sender.setTitle(ns_string!("查询完毕"))
                    }
                }
            }
        }
    );
    let mtm = MainThreadMarker::new().unwrap();
    let app = NSApplication::sharedApplication(mtm);
    if app.activationPolicy() != NSApplicationActivationPolicy::Prohibited {
        assert!(app.setActivationPolicy(NSApplicationActivationPolicy::Prohibited));
    }
    // SAFETY: both objects are allocated on the AppKit main thread. NSSearchField
    // subclasses NSControl. No system window is displayed or activated.
    let window: Retained<NSWindow> = unsafe { msg_send![class!(NSWindow), new] };
    let field: Retained<NSControl> = unsafe { msg_send![class!(NSSearchField), new] };
    let draft: Retained<NSControl> = unsafe { msg_send![class!(NSSearchField), new] };
    draft.setStringValue(ns_string!("external draft"));
    // SAFETY: NSTextField.labelWithString creates an uneditable local field.
    let result: Retained<NSControl> =
        unsafe { msg_send![class!(NSTextField),labelWithString:ns_string!("等待搜索")] };
    let this = Receiver::alloc(mtm).set_ivars(Contents {
        field: field.clone(),
        result: result.clone(),
        count: Cell::new(0),
    });
    // SAFETY: Receiver inherits NSObject.init and outlives the button's weak target.
    let receiver: Retained<Receiver> = unsafe { msg_send![super(this), init] };
    let button = unsafe {
        NSButton::buttonWithTitle_target_action(
            ns_string!("搜索"),
            Some(&receiver),
            Some(sel!(search:)),
            mtm,
        )
    };
    let root = window.contentView().expect("private fixture window");
    root.addSubview(&field);
    root.addSubview(&button);
    root.addSubview(&result);
    assert!(!window.isVisible() && !app.isActive());
    // SAFETY: Cocoa controls in this fixture own their cell. AX metadata for
    // a field may be exposed by the cell instead of its NSControl container.
    let cell: Retained<objc2::runtime::AnyObject> = unsafe { msg_send![&field, cell] };
    let role: Option<Retained<NSString>> = unsafe { msg_send![&cell, accessibilityRole] };
    let subrole: Option<Retained<NSString>> = unsafe { msg_send![&cell, accessibilitySubrole] };
    assert_eq!(role.unwrap().to_string(), "AXTextField");
    assert_eq!(subrole.unwrap().to_string(), "AXSearchField");
    let alive = || {
        !window.isVisible()
            && !app.isActive()
            && field.window().as_ref() == Some(&window)
            && button.window().as_ref() == Some(&window)
    };
    let wait = || std::thread::sleep(readback::INTERVAL);
    let inspect = || {
        let current: Retained<NSString> = unsafe { msg_send![&cell, accessibilityValue] };

        Ok(State::Search {
            empty: current.is_empty(),
            equal: current.to_string() == "周报",
        })
    };
    let fill = verify_once(
        alive,
        inspect,
        || {
            // SAFETY: a string is a valid accessibility value for this process's own NSSearchField.
            unsafe {
                let _: () = msg_send![&cell,setAccessibilityValue:ns_string!("周报")];
            }
            Ok(())
        },
        wait,
    )
    .unwrap();
    assert_eq!(fill, Evidence::Input);
    assert!(verify_once(alive, inspect, || panic!("must not overwrite"), wait).is_err());
    // SAFETY: the static label cell exposes an NSString value. Its title
    // is not the result, and the original search button does not change.
    let output: Retained<objc2::runtime::AnyObject> = unsafe { msg_send![&result, cell] };
    let output_role: Retained<NSString> = unsafe { msg_send![&output, accessibilityRole] };
    assert_eq!(output_role.to_string(), "AXStaticText");
    let read = || {
        let shown: Retained<NSString> = unsafe { msg_send![&output, accessibilityValue] };
        Ok(State::Marker(shown.to_string() == "找到两份周报"))
    };
    let press = verify_once(
        alive,
        read,
        || {
            // SAFETY: this in-process control has only the action defined above.
            unsafe { button.performClick(None) }
            Ok(())
        },
        wait,
    )
    .unwrap();
    assert_eq!(press, Evidence::Marker);
    assert_eq!(button.title().to_string(), "搜索");
    assert_eq!(press.report()["business_result_verified"], false);
    assert!(verify_once(alive, read, || panic!("cannot double click"), wait).is_err());
    assert_eq!(receiver.ivars().count.get(), 1);
    assert_eq!(draft.stringValue().to_string(), "external draft");

    // SAFETY: this checkbox has no target and cannot call any application code.
    let check = unsafe {
        NSButton::checkboxWithTitle_target_action(ns_string!("仅本地"), None, None, mtm)
    };
    root.addSubview(&check);
    let toggle = verify_once(
        alive,
        || {
            // SAFETY: NSButton.state returns NSControlStateValue (NSInteger).
            let selected: isize = unsafe { msg_send![&check, state] };
            Ok(State::Toggle(selected == 1))
        },
        || {
            // SAFETY: local checkbox, nil sender, no target.
            unsafe { check.performClick(None) };
            Ok(())
        },
        wait,
    )
    .unwrap();
    assert_eq!(toggle, Evidence::Toggle(true));

    // AppKit can return NO while still invoking the action on an off-screen
    // cell. Treat that as unresolved, even if the diagnostic sees a change.
    let other = unsafe {
        NSButton::buttonWithTitle_target_action(
            ns_string!("查询"),
            Some(&receiver),
            Some(sel!(search:)),
            mtm,
        )
    };
    root.addSubview(&other);
    let outcome = verify_once(
        alive,
        || {
            Ok(State::Controls(vec![readback::Label {
                role: "AXButton".into(),
                title: other.title().to_string(),
            }]))
        },
        || {
            // SAFETY: this NSButton owns its cell, with a local press handler only.
            let cell: Retained<objc2::runtime::AnyObject> = unsafe { msg_send![&other, cell] };
            let ok: bool = unsafe { msg_send![&cell, accessibilityPerformPress] };
            if ok {
                Ok(())
            } else {
                Err(readback::UNCERTAIN.into())
            }
        },
        wait,
    );
    match outcome {
        Ok(Evidence::Changed) => assert_eq!(receiver.ivars().count.get(), 2),
        Err(msg) => assert_eq!(msg, readback::UNCERTAIN),
        _ => panic!("unexpected accessibility response"),
    }
    assert!(receiver.ivars().count.get() <= 2);
    assert!(alive());
    println!(
        "PASS · one private AppKit window, AX search value, single search click, static AXValue result, unchanged button, toggle and unchanged draft"
    );
}
