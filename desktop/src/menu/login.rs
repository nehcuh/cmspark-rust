//! Registration belongs to the main app only. No helper, LaunchAgent or saved preference.
use objc2::{
    MainThreadMarker, msg_send,
    rc::{Retained, autoreleasepool},
    runtime::{AnyClass, AnyObject},
};
use objc2_foundation::{NSBundle, NSError, ns_string};
use std::sync::Mutex;

#[link(name = "ServiceManagement", kind = "framework")]
unsafe extern "C" {}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Status {
    Off,
    Enabled,
    Approval,
    Unavailable(&'static str),
}

impl Status {
    fn from_system(value: isize) -> Self {
        // SMAppServiceStatus is an NSInteger. A disabled item may still be registered.
        match value {
            0 => Self::Off,
            1 => Self::Enabled,
            2 => Self::Approval,
            3 => Self::Unavailable("系统找不到此应用的登录项。请从已安装的应用打开。"),
            _ => Self::Unavailable("无法识别系统登录项状态。"),
        }
    }
}

pub(crate) struct Report {
    pub status: Status,
    pub error: Option<String>,
}

fn reconcile(
    clicked: Option<Status>,
    mut read: impl FnMut() -> Status,
    change: impl FnOnce(bool) -> Result<(), isize>,
) -> Report {
    let mut report = Report {
        status: read(),
        error: None,
    };
    let Some(expected) = clicked else {
        return report;
    };
    if expected != report.status {
        report.error = Some("系统状态已变化，未执行修改。请重新核对。".into());
        return report;
    }
    let enable = match expected {
        Status::Off => true,
        Status::Enabled | Status::Approval => false,
        Status::Unavailable(_) => return report,
    };
    let result = change(enable);
    report.status = read();
    report.error = match result {
        Err(code) => Some(format!(
            "macOS 未接受修改（错误 {code}）。请检查应用签名和登录项权限。"
        )),
        Ok(()) => match (enable, report.status) {
            (true, Status::Enabled | Status::Approval) | (false, Status::Off) => None,
            _ => Some("系统尚未确认修改。请刷新后核对。".into()),
        },
    };
    report
}

fn service_class() -> Result<&'static AnyClass, &'static str> {
    if !objc2::available!(macos = 13.0) {
        return Err("登录时启动需要 macOS 13 或更高版本。");
    }
    let bundle = NSBundle::mainBundle();
    if cfg!(any(test, feature = "snapshot"))
        || !cfg!(feature = "standalone")
        || bundle.bundleIdentifier().as_deref() != Some(ns_string!("io.cmspark.native"))
        || !bundle.bundlePath().hasSuffix(ns_string!(".app"))
    {
        return Err("请从已签名的 CMspark Native 独立应用设置登录项。");
    }
    AnyClass::get(c"SMAppService").ok_or("系统登录项服务不可用。")
}

pub(crate) fn inspect(clicked: Option<Status>) -> Report {
    // A settings page can be closed and reopened during a pending change.
    static LOCK: Mutex<()> = Mutex::new(());
    let _guard = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    autoreleasepool(|_| {
        let class = match service_class() {
            Ok(class) => class,
            Err(reason) => {
                return Report {
                    status: Status::Unavailable(reason),
                    error: None,
                };
            }
        };
        // SAFETY: these are the macOS 13+ SMAppService public selectors.
        // The registration methods return BOOL and fill NSError** on failure.
        unsafe {
            let service: Retained<AnyObject> = msg_send![class, mainAppService];
            reconcile(
                clicked,
                || Status::from_system(msg_send![&service, status]),
                |enable| {
                    let result: Result<(), Retained<NSError>> = if enable {
                        msg_send![&service, registerAndReturnError: _]
                    } else {
                        msg_send![&service, unregisterAndReturnError: _]
                    };
                    result.map_err(|error| error.code())
                },
            )
        }
    })
}

pub(crate) fn open_settings() {
    if MainThreadMarker::new().is_some()
        && let Ok(class) = service_class()
    {
        // SAFETY: this no-argument class method only opens the system pane.
        let _: () = unsafe { msg_send![class, openSystemSettingsLoginItems] };
    }
}

#[cfg(test)]
mod tests {
    use super::{Status::*, *};

    #[test]
    fn linked_framework_exposes_the_expected_selectors() {
        use objc2::sel;
        if objc2::available!(macos = 13.0) {
            let class = AnyClass::get(c"SMAppService").unwrap();
            assert!(class.metaclass().responds_to(sel!(mainAppService)));
            assert!(
                class
                    .metaclass()
                    .responds_to(sel!(openSystemSettingsLoginItems))
            );
            assert!(class.responds_to(sel!(status)));
            assert!(class.responds_to(sel!(registerAndReturnError:)));
            assert!(class.responds_to(sel!(unregisterAndReturnError:)));
        }
    }

    #[test]
    fn reads_stale_clicks_and_unavailable_services_never_register() {
        for raw in [-1, 0, 1, 2, 3, 4] {
            let status = Status::from_system(raw);
            assert_eq!(reconcile(None, || status, |_| panic!()).status, status);
            if raw != 0 {
                assert!(
                    reconcile(Some(Off), || status, |_| panic!())
                        .error
                        .is_some()
                );
            }
            if matches!(status, Unavailable(_)) {
                reconcile(Some(status), || status, |_| panic!());
            }
        }
        assert!(service_class().is_err());
    }

    #[test]
    fn successful_request_is_not_proof_of_approval() {
        for (before, after, enable) in [
            (Off, Approval, true),
            (Off, Enabled, true),
            (Approval, Off, false),
            (Enabled, Off, false),
        ] {
            let mut values = [before, after].into_iter();
            let report = reconcile(
                Some(before),
                || values.next().unwrap(),
                |intent| {
                    assert_eq!(intent, enable);
                    Ok(())
                },
            );
            assert_eq!(report.status, after);
            assert!(report.error.is_none());
        }
        assert!(reconcile(Some(Off), || Off, |_| Ok(())).error.is_some());
        let mut changed = [Approval, Enabled].into_iter();
        let raced = reconcile(Some(Approval), || changed.next().unwrap(), |_| Ok(()));
        assert_eq!(raced.status, Enabled);
        assert!(raced.error.is_some());
        let failed = reconcile(Some(Off), || Off, |_| Err(3));
        assert_eq!(failed.status, Off);
        assert!(failed.error.unwrap().contains("错误 3"));
    }
}
