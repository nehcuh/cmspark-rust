//! User-selected application identity for one native chat turn. Discovery never
//! executes code. The model cannot supply a path, bundle ID, PID or arguments.
mod ax;

use super::{Action, AppKit, Expected, Handle, Platform, STALE, UNKNOWN, VERIFY, macos};
use crate::Result;
pub(crate) use ax::{Controls, Operation, accessibility_enabled};
use objc2_foundation::{NSBundle, NSString};
use std::{
    fs,
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
    time::Instant,
};

const CHANGED: &str = "应用已更新或安装位置已变化。请重新扫描并选择。";
const NEED_APP: &str = "请先打开所选应用，再读取控件。";

#[derive(Clone, Debug, PartialEq, Eq)]
struct Stamp {
    dev: u64,
    inode: u64,
    changed: (i64, i64),
}

fn stamp(path: &Path, directory: bool) -> Option<Stamp> {
    let m = fs::symlink_metadata(path).ok()?;
    // SAFETY: geteuid is a read-only call without pointer arguments.
    if (m.uid() != 0 && m.uid() != unsafe { libc::geteuid() })
        || m.mode() & 0o002 != 0
        || !(if directory { m.is_dir() } else { m.is_file() })
        || fs::canonicalize(path).ok()? != path
    {
        return None;
    }
    Some(Stamp {
        dev: m.dev(),
        inode: m.ino(),
        changed: (m.ctime(), m.ctime_nsec()),
    })
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Candidate {
    pub name: String,
    pub bundle: String,
    pub path: String,
    exe: String,
    stamps: [Stamp; 3],
}

pub(crate) fn displayable(s: &str, limit: usize) -> bool {
    !s.trim().is_empty() && s.chars().count() <= limit &&
        !s.chars().any(|c| c.is_control() ||
            matches!(c,'\u{061c}'|'\u{200b}'..='\u{200f}'|'\u{2028}'..='\u{202e}'|'\u{2060}'..='\u{206f}'|'\u{feff}'))
}

impl Candidate {
    fn read(path: &Path) -> Option<Self> {
        let path = path.to_str()?;
        if !path.ends_with(".app") || !displayable(path, 400) {
            return None;
        }
        let base = Path::new(path);
        let executable_dir = base.join("Contents/MacOS");
        let info = base.join("Contents/Info.plist");
        let directory = stamp(base, true)?;
        let manifest = stamp(&info, false)?;
        if fs::metadata(&info).ok()?.len() > 2 * 1024 * 1024 {
            return None;
        }
        let app = NSBundle::bundleWithPath(&NSString::from_str(path))?;
        let bundle = app.bundleIdentifier()?.to_string();
        let exe = app.executablePath()?.to_string();
        let executable = Path::new(&exe);
        if executable.parent()? != executable_dir
            || !displayable(&exe, 520)
            || fs::metadata(executable).ok()?.mode() & 0o111 == 0
            || bundle.eq_ignore_ascii_case("io.cmspark.native")
            || !displayable(&bundle, 180)
            || !bundle
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
        {
            return None;
        }
        let binary = stamp(executable, false)?;
        let localized = app
            .objectForInfoDictionaryKey(&NSString::from_str("CFBundleDisplayName"))
            .and_then(|s| s.downcast::<NSString>().ok())
            .map(|s| s.to_string());
        let name = localized.unwrap_or(base.file_stem()?.to_str()?.to_owned());
        displayable(&name, 80).then(|| Self {
            name,
            bundle,
            path: path.to_owned(),
            exe,
            stamps: [directory, manifest, binary],
        })
    }

    pub(crate) fn validate(&self) -> Result<()> {
        #[cfg(test)]
        if *self == fixture() {
            return Ok(());
        }
        let path = Path::new(&self.path);
        if stamp(path, true).as_ref() == Some(&self.stamps[0])
            && stamp(&path.join("Contents/Info.plist"), false).as_ref() == Some(&self.stamps[1])
            && stamp(Path::new(&self.exe), false).as_ref() == Some(&self.stamps[2])
        {
            Ok(())
        } else {
            Err(CHANGED.into())
        }
    }

    fn probe(&self) -> Result<Option<super::Process<Handle>>> {
        self.validate()?;
        Ok(macos::running((&self.bundle, &self.path, &self.exe))?)
    }
}

pub(crate) fn discover() -> Result<Vec<Candidate>> {
    if cfg!(any(test, feature = "snapshot")) {
        return Ok(Vec::new());
    }
    Ok(installed_candidates())
}

fn scan(roots: Vec<PathBuf>, mut paths: Vec<PathBuf>) -> Vec<Candidate> {
    let mut remaining = 6144usize;
    for root in roots {
        let mut dirs = std::collections::VecDeque::from([(root, true)]);
        while let Some((folder, top)) = dirs.pop_front() {
            if remaining == 0 || fs::canonicalize(&folder).ok().as_ref() != Some(&folder) {
                continue;
            }
            let Ok(entries) = fs::read_dir(folder) else {
                continue;
            };
            for entry in entries.take(remaining.min(if top { 2048 } else { 256 })) {
                remaining -= 1;
                let Ok(e) = entry else { continue };
                if !e.file_type().is_ok_and(|t| t.is_dir())
                    || e.file_name().as_encoded_bytes().starts_with(b".")
                {
                    continue;
                }
                let p = e.path();
                if p.extension().is_some_and(|ext| ext == "app") {
                    paths.push(p);
                } else if top && dirs.len() < 64 {
                    dirs.push_back((p, false));
                }
            }
        }
    }
    let mut apps = paths
        .iter()
        .filter_map(|p| objc2::rc::autoreleasepool(|_| Candidate::read(p)))
        .collect::<Vec<_>>();
    apps.sort_by_cached_key(|v| (v.name.to_lowercase(), v.path.clone()));
    apps.dedup();
    apps
}

fn installed_candidates() -> Vec<Candidate> {
    let mut roots = vec![
        PathBuf::from("/Applications"),
        PathBuf::from("/System/Applications"),
    ];
    if let Some(home) = std::env::home_dir() {
        roots.push(home.join("Applications"));
    }
    scan(
        roots,
        vec![PathBuf::from("/System/Library/CoreServices/Finder.app")],
    )
}

#[cfg(test)]
pub(crate) fn fixture() -> Candidate {
    Candidate {
        name: "演示应用".into(),
        bundle: "test.cmspark.fixture".into(),
        path: "/fixture/Example.app".into(),
        exe: "/fixture/Example.app/Contents/MacOS/Example".into(),
        stamps: std::array::from_fn(|_| Stamp {
            dev: 0,
            inode: 0,
            changed: (0, 0),
        }),
    }
}

/// The model callback owns no AppKit objects. On its worker, check the kernel
/// process birth time as well as the executable before touching an AX element.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Identity {
    pid: i32,
    started: (u64, u64),
}
impl Identity {
    fn read(app: &Candidate, pid: i32) -> Result<Self> {
        let mut info = std::mem::MaybeUninit::<libc::proc_bsdinfo>::uninit();
        let bytes = std::mem::size_of_val(&info) as i32;
        // SAFETY: the kernel receives exactly the writable buffer for proc_bsdinfo.
        let read = unsafe {
            libc::proc_pidinfo(
                pid,
                libc::PROC_PIDTBSDINFO,
                0,
                info.as_mut_ptr().cast(),
                bytes,
            )
        };
        if read != bytes {
            return Err(STALE.into());
        }
        // SAFETY: proc_pidinfo returned a full struct.
        let info = unsafe { info.assume_init() };
        if pid <= 1
            || info.pbi_pid != pid as u32
            || info.pbi_start_tvsec == 0
            || macos::kernel_path(pid)? != app.exe
        {
            return Err(STALE.into());
        }
        Ok(Self {
            pid,
            started: (info.pbi_start_tvsec, info.pbi_start_tvusec),
        })
    }
    fn verify(self, app: &Candidate) -> Result<()> {
        app.validate()?;
        if Self::read(app, self.pid)? != self {
            return Err(STALE.into());
        }
        Ok(())
    }
}

pub(crate) fn preview(app: &Candidate) -> Result<Option<Identity>> {
    #[cfg(test)]
    if *app == fixture() {
        return Ok(None);
    }
    app.probe()?.map(|p| Identity::read(app, p.pid)).transpose()
}

pub(crate) fn approved(app: &Candidate, before: Option<Identity>) -> Result<Identity> {
    if !AppKit.foreground() || preview(app)? != before {
        return Err(STALE.into());
    }
    before.ok_or_else(|| NEED_APP.into())
}

pub(crate) struct Opening {
    expected: Expected<Handle>,
    since: Instant,
    activate: bool,
}
impl Opening {
    pub(crate) fn start(app: &Candidate, before: Option<Identity>) -> Result<Self> {
        let current = app.probe()?;
        if !AppKit.foreground()
            || current
                .as_ref()
                .map(|p| Identity::read(app, p.pid))
                .transpose()?
                != before
        {
            return Err(STALE.into());
        }
        let expected = match current {
            None => Expected::Launching(macos::launch_path(&app.path)?),
            Some(p) => {
                if p.hidden
                    && (!AppKit.perform(&p.handle, Action::Show)
                        || !app.probe()?.is_some_and(|now| now.same(&p))
                        || !AppKit.foreground())
                {
                    return Err(UNKNOWN.into());
                }
                if !AppKit.perform(&p.handle, Action::Switch) {
                    return Err(UNKNOWN.into());
                }
                Expected::Running(p)
            }
        };
        Ok(Self {
            expected,
            since: Instant::now(),
            activate: before.is_some(),
        })
    }

    pub(crate) fn poll(&mut self, app: &Candidate) -> Result<Option<Identity>> {
        if self.since.elapsed() >= VERIFY {
            return Err(UNKNOWN.into());
        }
        let Some(expected) = self.expected.running(&AppKit)? else {
            return Ok(None);
        };
        let Some(p) = app.probe()? else {
            return Ok(None);
        };
        if !expected.same(&p) {
            return Err(UNKNOWN.into());
        }
        if self.activate && (p.hidden || !p.front) {
            return Ok(None);
        }
        Identity::read(app, p.pid).map(Some)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::{PermissionsExt, symlink};
    #[test]
    #[ignore = "Opt-in read-only macOS check on a machine with a third-party app"]
    fn installed_discovery_counts_only() {
        let apps = installed_candidates();
        assert!(
            apps.iter()
                .any(|a| a.bundle == "com.apple.calculator" && a.validate().is_ok())
        );
        let installed = apps
            .iter()
            .filter(|a| !a.bundle.starts_with("com.apple.") && a.validate().is_ok())
            .count();
        assert!(installed > 0);
        assert!(
            apps.iter()
                .all(|a| !a.bundle.eq_ignore_ascii_case("io.cmspark.native"))
        );
        eprintln!(
            "Discovered {} valid apps, {} third-party",
            apps.len(),
            installed
        );
    }
    #[test]
    fn changed_binary_links_and_ambiguous_names_never_authorize() {
        // NSBundle presents /private/var/folders as /var/folders. Prefer a
        // private folder in this checkout so the exact path contract is exercised.
        let dir = tempfile::tempdir_in(env!("CARGO_MANIFEST_DIR")).unwrap();
        let root = dir.path().canonicalize().unwrap();
        let app = root.join("Publisher/Example.app");
        let exe = app.join("Contents/MacOS/Example");
        fs::create_dir_all(exe.parent().unwrap()).unwrap();
        fs::write(
            app.join("Contents/Info.plist"),
            r#"<?xml version="1.0" encoding="UTF-8"?>
            <plist version="1.0"><dict>
            <key>CFBundleIdentifier</key><string>test.cmspark.fake</string>
            <key>CFBundleExecutable</key><string>Example</string>
            <key>CFBundlePackageType</key><string>APPL</string></dict></plist>"#,
        )
        .unwrap();
        fs::write(&exe, "not an executable").unwrap();
        fs::set_permissions(&app, fs::Permissions::from_mode(0o700)).unwrap();
        fs::set_permissions(
            app.join("Contents/Info.plist"),
            fs::Permissions::from_mode(0o600),
        )
        .unwrap();
        fs::set_permissions(&exe, fs::Permissions::from_mode(0o700)).unwrap();
        symlink(&app, root.join("Linked.app")).unwrap();
        symlink(root.join("Publisher"), root.join("Linked")).unwrap();
        let apps = scan(vec![root], vec![]);
        assert_eq!(apps.len(), 1);
        assert_eq!(apps[0].bundle, "test.cmspark.fake");
        assert!(apps[0].validate().is_ok());
        fs::rename(&exe, exe.with_extension("previous")).unwrap();
        fs::write(&exe, "replacement").unwrap();
        assert!(apps[0].validate().is_err());
        assert!(!displayable("Hello\u{202e}app", 80));
        assert!(!displayable("Hello\nWorld", 80));
    }
}
