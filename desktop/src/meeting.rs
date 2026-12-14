//! The standalone recorder owns one explicitly requested local capture at a time.
//! No device access during app startup. No HTTP, shell or shared Companion state.
use std::{
    path::Path,
    sync::{Arc, atomic::AtomicBool},
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    Microphone,
    #[cfg(target_os = "macos")]
    Screen,
    #[cfg(target_os = "macos")]
    ScreenAndMic,
}

impl Source {
    pub fn extension(self) -> &'static str {
        match self {
            Self::Microphone => "wav",
            #[cfg(target_os = "macos")]
            Self::Screen | Self::ScreenAndMic => "mp4",
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            Self::Microphone => "仅麦克风",
            #[cfg(target_os = "macos")]
            Self::Screen => "屏幕或窗口 + 系统声音",
            #[cfg(target_os = "macos")]
            Self::ScreenAndMic => "屏幕或窗口 + 系统声音 + 麦克风",
        }
    }
}

mod dictation;
pub(crate) use dictation::QuickDictation;
mod live;
pub(crate) use live::{Live, Preview, Purpose};
#[cfg(target_os = "macos")]
mod microphone;
#[cfg(target_os = "macos")]
mod screen;
#[cfg(target_os = "macos")]
pub(crate) use screen::snapshot;

#[cfg(not(target_os = "macos"))]
mod portable;
use std::{sync::atomic::Ordering, time::Duration};

static BUSY: AtomicBool = AtomicBool::new(false);
pub(crate) struct Permit;
impl Permit {
    pub(crate) fn acquire(stop: &AtomicBool) -> Result<Self, String> {
        if stop.load(Ordering::Acquire) {
            return Err(CANCELLED.into());
        }
        Self::reserve()
    }
    pub(crate) fn reserve() -> Result<Self, String> {
        BUSY.compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .map_err(|_| "已有录制或截图正在进行，请稍后重试。")?;
        Ok(Self)
    }
}
impl Drop for Permit {
    fn drop(&mut self) {
        BUSY.store(false, Ordering::Release);
    }
}

// Correspond to meeting-pcm-contract.ts: 30s startup, 3h hard stop.
// A limit, a lost source and a user stop must not be conflated.
const STARTUP: Duration = Duration::from_secs(30);
const MAX_CAPTURE: Duration = Duration::from_secs(10800);
const LIMIT: &str = "已达 3 小时录制上限。";
pub(crate) const CANCELLED: &str = "已取消录制。";
const POLL: Duration = Duration::from_millis(40);
const SAVE_ERROR: &str = "录制文件写入失败，请检查磁盘空间和目录权限。";

// A user stop racing the hard deadline must not reclassify a partial file
// as a complete recording.
fn user_stop(elapsed: Duration, stop: &AtomicBool) -> Result<bool, String> {
    if elapsed >= MAX_CAPTURE {
        return Err(LIMIT.into());
    }
    Ok(stop.load(Ordering::Acquire))
}

/// Seal usable prefixes on the same terms as full recordings. Never chmod
/// a path that has been replaced, or a hard link to another file.
#[cfg(target_os = "macos")]
fn protect(file: &std::fs::File, path: &Path) -> Result<(), String> {
    use std::{
        fs,
        os::unix::fs::{MetadataExt, PermissionsExt},
    };
    let meta = file.metadata().map_err(|_| SAVE_ERROR)?;
    let entry = path.symlink_metadata().map_err(|_| SAVE_ERROR)?;
    if !entry.is_file()
        || entry.nlink() != 1
        || meta.dev() != entry.dev()
        || meta.ino() != entry.ino()
        || meta.uid() != unsafe { libc::geteuid() }
    {
        return Err(SAVE_ERROR.into());
    }
    file.set_permissions(fs::Permissions::from_mode(0o600))
        .map_err(|_| SAVE_ERROR.into())
}

#[cfg(target_os = "macos")]
fn seal(file: &std::fs::File, path: &Path) -> Result<(), String> {
    use std::{fs, os::unix::fs::OpenOptionsExt};
    protect(file, path)?;
    file.sync_all().map_err(|_| SAVE_ERROR)?;
    fs::File::options()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_DIRECTORY)
        .open(path.parent().ok_or(SAVE_ERROR)?)
        .and_then(|dir| dir.sync_all())
        .map_err(|_| SAVE_ERROR.into())
}

#[cfg(target_os = "macos")]
fn partial(reason: &str) -> String {
    format!("{reason}部分录制已保留，请在访达中核对。")
}

/// Recordings and imported media must not resolve external file or network references.
#[cfg(target_os = "macos")]
pub(crate) fn local_asset(
    path: &Path,
) -> Option<objc2::rc::Retained<objc2_av_foundation::AVURLAsset>> {
    use objc2::{rc::Retained, runtime::AnyObject};
    use objc2_av_foundation::{
        AVAssetReferenceRestrictions, AVURLAsset, AVURLAssetReferenceRestrictionsKey,
    };
    use objc2_foundation::{NSDictionary, NSNumber, NSString, NSURL};
    if !path.is_absolute()
        || !path
            .symlink_metadata()
            .is_ok_and(|m| m.is_file() && m.len() > 0)
    {
        return None;
    }
    let url = NSURL::from_file_path(path)?;
    // SAFETY: the immutable AVFoundation option key expects an NSNumber. The
    // URL is constructed solely from an absolute file path, never a URL string.
    unsafe {
        let options: Retained<NSDictionary<NSString, AnyObject>> = NSDictionary::from_slices(
            &[AVURLAssetReferenceRestrictionsKey],
            &[&NSNumber::new_u64(
                AVAssetReferenceRestrictions::ForbidAll.bits() as u64,
            )],
        );
        Some(AVURLAsset::URLAssetWithURL_options(&url, Some(&options)))
    }
}

#[cfg(target_os = "macos")]
fn validate_target(source: Source, path: &Path) -> Result<(), String> {
    use std::{fs, os::unix::fs::MetadataExt};
    let parent = path
        .parent()
        .and_then(|p| p.symlink_metadata().ok())
        .ok_or(SAVE_ERROR)?;
    if !path.is_absolute()
        || path.extension().and_then(|s| s.to_str()) != Some(source.extension())
        || !parent.is_dir()
        || parent.mode() & 0o077 != 0
        || parent.uid() != unsafe { libc::geteuid() }
        || !matches!(fs::symlink_metadata(path), Err(e) if e.kind() == std::io::ErrorKind::NotFound)
    {
        return Err("录制需要专用私有目录和新的文件名。".into());
    }
    Ok(())
}

/// Call on a worker; the main queue must remain available while starting and stopping.
/// A returned error may have an incomplete file. Only the caller may publish success.
#[cfg(target_os = "macos")]
pub fn record(
    source: Source,
    path: &Path,
    stop: Arc<AtomicBool>,
    ready: impl FnOnce(),
) -> Result<(), String> {
    record_live(source, path, stop, ready, None)
}

#[cfg(target_os = "macos")]
pub(crate) fn record_live(
    source: Source,
    path: &Path,
    stop: Arc<AtomicBool>,
    ready: impl FnOnce(),
    captions: Option<Live>,
) -> Result<(), String> {
    use objc2::{MainThreadMarker, rc::autoreleasepool};
    let _permit = Permit::acquire(&stop)?;
    if MainThreadMarker::new().is_some() {
        return Err("请在后台线程启动录制。".into());
    }
    validate_target(source, path)?;

    autoreleasepool(|_| {
        if source != Source::Microphone && !objc2::available!(macos = 15.0) {
            return Err("屏幕录制需要 macOS 15 或更高版本。".into());
        }
        if source != Source::Screen {
            microphone::request_access(&stop)?;
        }
        if stop.load(Ordering::Acquire) {
            return Err(CANCELLED.into());
        }
        let subtitles =
            captions.and_then(|c| live::Session::start(c, source == Source::ScreenAndMic));
        let sink = subtitles.as_ref().map(|s| &s.sink);
        match source {
            Source::Microphone => microphone::capture(path, &stop, ready, sink),
            Source::Screen | Source::ScreenAndMic => {
                screen::capture(path, source == Source::ScreenAndMic, &stop, ready, sink)
            }
        }
    })
}

#[cfg(not(target_os = "macos"))]
pub(crate) fn record_live(
    _: Source,
    path: &Path,
    stop: Arc<AtomicBool>,
    ready: impl FnOnce(),
    captions: Option<Live>,
) -> Result<(), String> {
    portable::record(path, stop, ready, captions)
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn hard_stop_is_never_a_normal_finish_even_if_the_user_stops_at_the_deadline() {
        let stop = AtomicBool::new(false);
        let limit = Duration::from_secs(3 * 60 * 60);
        assert!(!user_stop(limit - POLL, &stop).unwrap());
        assert_eq!(user_stop(limit, &stop).unwrap_err(), LIMIT);
        stop.store(true, Ordering::Release);
        assert!(user_stop(limit - POLL, &stop).unwrap());
        assert_eq!(user_stop(limit, &stop).unwrap_err(), LIMIT);
        assert_eq!(user_stop(limit + POLL, &stop).unwrap_err(), LIMIT);
    }

    #[test]
    fn only_new_files_directly_under_a_private_directory_are_allowed() {
        use std::os::unix::fs::{PermissionsExt, symlink};
        let dir = tempfile::tempdir().unwrap();
        let real = dir.path().join("private");
        fs::create_dir(&real).unwrap();
        fs::set_permissions(&real, fs::Permissions::from_mode(0o700)).unwrap();
        let target = real.join("new.mp4");
        assert!(validate_target(Source::ScreenAndMic, &target).is_ok());
        assert!(validate_target(Source::Microphone, &target).is_err());
        let alias = dir.path().join("linked");
        symlink(&real, &alias).unwrap();
        assert!(validate_target(Source::Screen, &alias.join("new.mp4")).is_err());
        symlink(real.join("absent"), &target).unwrap();
        assert!(validate_target(Source::Screen, &target).is_err());
        fs::set_permissions(&real, fs::Permissions::from_mode(0o750)).unwrap();
        assert!(validate_target(Source::Screen, &real.join("next.mp4")).is_err());
    }

    #[test]
    fn refusal_happens_before_any_device_access() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("recording.wav");
        fs::write(&path, b"prior").unwrap();
        assert!(record(Source::Microphone, &path, Arc::default(), || panic!()).is_err());
        assert_eq!(fs::read(&path).unwrap(), b"prior");
        let fresh = dir.path().join("fresh.wav");
        assert_eq!(
            record(
                Source::Microphone,
                &fresh,
                Arc::new(AtomicBool::new(true)),
                || panic!()
            )
            .unwrap_err(),
            CANCELLED
        );
        assert!(record(Source::Screen, &fresh, Arc::default(), || panic!()).is_err());
        assert!(!fresh.exists());
    }

    #[test]
    fn mini_reservation_and_recording_are_mutually_exclusive() {
        let cancel = AtomicBool::new(false);
        let shot = Permit::reserve().unwrap();
        assert!(Permit::acquire(&cancel).is_err());
        // A blocked quick chat must fail before loading a model or opening input.
        assert!(QuickDictation::start("unused".into(), Default::default()).is_err());
        drop(shot);
        let meeting = Permit::acquire(&cancel).unwrap();
        assert!(Permit::reserve().is_err());
        drop(meeting);
    }
}
