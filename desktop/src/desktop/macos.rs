//! AppKit's typed application commands correspond to Hide, Show, and
//! Bring All to Front. They need no keystrokes, Accessibility, Apple Events,
//! menu-tree inspection or screen recording.
use super::*;
use block2::RcBlock;
use objc2::{MainThreadMarker, rc::Retained};
use objc2_app_kit::{
    NSApplication, NSApplicationActivationOptions, NSRunningApplication, NSWorkspace,
    NSWorkspaceOpenConfiguration,
};
use objc2_foundation::{NSBundle, NSError, NSString, NSURL};
use std::{fs, os::unix::fs::MetadataExt, path::Path, sync::mpsc};

pub(super) struct AppKit;
pub(super) type Handle = Retained<NSRunningApplication>;

fn allowed() -> bool {
    !cfg!(any(test, feature = "snapshot")) && MainThreadMarker::new().is_some()
}

fn system_file(path: &str, directory: bool) -> bool {
    let Ok(info) = fs::symlink_metadata(path) else {
        return false;
    };
    info.uid() == 0
        && info.mode() & 0o022 == 0
        && (if directory {
            info.is_dir()
        } else {
            info.is_file() && info.mode() & 0o111 != 0
        })
        && fs::canonicalize(path).is_ok_and(|p| p == Path::new(path))
}

fn installed(app: Target) -> Result<()> {
    if !allowed() || !system_file(app.path(), true) || !system_file(&app.executable(), false) {
        return Err("无法核实系统应用的安装位置。");
    }
    let bundle = NSBundle::bundleWithPath(&NSString::from_str(app.path())).ok_or(STALE)?;
    if bundle.bundleIdentifier().ok_or(STALE)?.to_string() != app.bundle()
        || bundle.executablePath().ok_or(STALE)?.to_string() != app.executable()
    {
        return Err(STALE);
    }
    Ok(())
}

pub(super) fn kernel_path(pid: i32) -> Result<String> {
    let mut bytes = vec![0u8; libc::PROC_PIDPATHINFO_MAXSIZE as usize];
    // SAFETY: proc_pidpath writes at most the size of the supplied buffer.
    let n = unsafe { libc::proc_pidpath(pid, bytes.as_mut_ptr().cast(), bytes.len() as u32) };
    if n <= 0 {
        return Err(STALE);
    }
    bytes.truncate(n as usize);
    if bytes.last() == Some(&0) {
        bytes.pop();
    }
    String::from_utf8(bytes).map_err(|_| STALE)
}

fn matching(
    expected: (&str, &str, &str),
    bundle: &str,
    path: &str,
    exe: &str,
    kernel: &str,
) -> bool {
    expected == (bundle, path, exe) && exe == kernel
}

fn exact_path(url: Option<Retained<NSURL>>) -> Result<String> {
    let file = url.filter(|v| v.isFileURL()).ok_or(STALE)?;
    Ok(file.path().ok_or(STALE)?.to_string())
}

fn instance(handle: Handle) -> Option<Process<Handle>> {
    let pid = handle.processIdentifier();
    let started = handle.launchDate()?.timeIntervalSince1970();
    if pid <= 1 || !started.is_finite() || started <= 0.0 || handle.isTerminated() {
        return None;
    }
    Some(Process {
        pid,
        started: started.to_bits(),
        hidden: handle.isHidden(),
        front: handle.isActive(),
        handle,
    })
}

fn activate(app: &Handle, options: NSApplicationActivationOptions) -> bool {
    if !objc2::available!(macos = 14.0) {
        return app.activateWithOptions(options);
    }
    let Some(main) = MainThreadMarker::new() else {
        return false;
    };
    let owner = NSApplication::sharedApplication(main);
    if !owner.isActive() || app.isTerminated() {
        return false;
    }
    let from = NSRunningApplication::currentApplication();
    owner.yieldActivationToApplication(app);
    let accepted = app.activateFromApplication_options(&from, options);
    if !accepted && owner.isActive() {
        // Activating an already active app cancels its pending yield.
        owner.activate();
    }
    accepted
}

pub(super) fn running(expected: (&str, &str, &str)) -> Result<Option<Process<Handle>>> {
    if !allowed() {
        return Err(STALE);
    }
    let candidates = NSRunningApplication::runningApplicationsWithBundleIdentifier(
        &NSString::from_str(expected.0),
    );
    if candidates.count() == 0 {
        return Ok(None);
    }
    if candidates.count() != 1 {
        return Err("发现多个同名应用实例，无法确定目标。");
    }
    let handle = candidates.firstObject().ok_or(STALE)?;
    let process = instance(handle).ok_or(STALE)?;
    let handle = &process.handle;
    if !handle.isFinishedLaunching()
        || !matching(
            expected,
            &handle.bundleIdentifier().ok_or(STALE)?.to_string(),
            &exact_path(handle.bundleURL())?,
            &exact_path(handle.executableURL())?,
            &kernel_path(process.pid)?,
        )
    {
        return Err(STALE);
    }
    Ok(Some(process))
}

pub(super) fn launch_path(path: &str) -> Result<Launch<Handle>> {
    if !allowed() {
        return Err(DENIED);
    }
    let url = NSURL::fileURLWithPath(&NSString::from_str(path));
    let config = NSWorkspaceOpenConfiguration::configuration();
    config.setPromptsUserIfNeeded(false);
    config.setAllowsRunningApplicationSubstitution(false);
    config.setCreatesNewApplicationInstance(false);
    config.setAddsToRecentItems(false);
    config.setActivates(true);
    let (tx, rx) = mpsc::channel();
    let done = RcBlock::new(move |app: *mut NSRunningApplication, error: *mut NSError| {
        let observed = if error.is_null() {
            // SAFETY: AppKit passes the nullable NSRunningApplication for
            // this request, valid throughout the callback. Retain to move
            // it to the UI thread; never dereference the error pointer.
            unsafe { Retained::retain(app) }
        } else {
            None
        };
        // Defer all process metadata reads to the main run loop.
        let _ = tx.send(observed);
    });
    NSWorkspace::sharedWorkspace().openApplicationAtURL_configuration_completionHandler(
        &url,
        &config,
        Some(&done),
    );
    Ok(rx)
}

impl Platform for AppKit {
    type Handle = Handle;
    fn foreground(&self) -> bool {
        if !allowed() {
            return false;
        }
        let me = NSRunningApplication::currentApplication();
        me.isActive()
            && NSWorkspace::sharedWorkspace()
                .frontmostApplication()
                .as_ref()
                == Some(&me)
    }
    fn probe(&self, target: Target) -> Result<Option<Process<Handle>>> {
        installed(target)?;
        running((target.bundle(), target.path(), &target.executable()))
    }

    fn launch(&self, target: Target) -> Result<Launch<Handle>> {
        launch_path(target.path())
    }

    fn resolve(&self, receipt: &Handle) -> Result<Option<Process<Handle>>> {
        if !allowed() || receipt.isTerminated() {
            return Err(STALE);
        }
        if !receipt.isFinishedLaunching() {
            return Ok(None);
        }
        Ok(instance(receipt.clone()))
    }

    fn perform(&self, app: &Handle, action: Action) -> bool {
        if !allowed() || app.isTerminated() {
            return false;
        }
        match action {
            Action::Hide => app.hide(),
            Action::Show => app.unhide(),
            Action::Switch => activate(app, NSApplicationActivationOptions::empty()),
            Action::AllWindows => activate(app, NSApplicationActivationOptions::ActivateAllWindows),
            Action::Launch => false,
        }
    }
}

#[cfg(test)]
#[test]
fn exact_bundle_and_kernel_path_are_both_required() {
    let target = Target::TextEdit;
    let exe = target.executable();
    let expected = (target.bundle(), target.path(), exe.as_str());
    assert!(matching(
        expected,
        target.bundle(),
        target.path(),
        &exe,
        &exe
    ));
    for (id, path, binary, kernel) in [
        (
            "com.apple.Terminal",
            target.path(),
            exe.as_str(),
            exe.as_str(),
        ),
        (target.bundle(), "/Applications/TextEdit.app", &exe, &exe),
        (target.bundle(), target.path(), "/tmp/TextEdit", &exe),
        (target.bundle(), target.path(), &exe, "/tmp/TextEdit"),
    ] {
        assert!(!matching(expected, id, path, binary, kernel));
    }
    assert!(!allowed());
}
