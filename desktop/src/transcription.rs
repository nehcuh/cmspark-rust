//! Offline transcription of a user-selected local recording. The caller owns
//! the recording and decides whether to commit the completed transcript.
use std::{
    path::{Path, PathBuf},
    sync::{Arc, atomic::AtomicBool},
};

#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "macos")]
pub(crate) use macos::Captioner;
#[cfg(target_os = "macos")]
pub(crate) use macos::decode;

/// A magic number cannot distinguish a playable Opus track from a video-only
/// or truncated WebM. Run this to completion on the import worker.
pub fn validate_webm(media: &Path, stop: &AtomicBool) -> Result<(), String> {
    #[cfg(target_os = "macos")]
    if media
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("webm"))
    {
        return decode(media, stop, |_, _| Ok(()));
    }
    let _ = (media, stop);
    Err("无法在当前平台校验 WebM 音轨".into())
}

/// Discover only the local model files described by the existing catalog.
/// Startup never scans recordings, reads model contents or starts a download.
pub fn default_model() -> Option<PathBuf> {
    #[cfg(target_os = "macos")]
    {
        let root = std::env::home_dir()?.join(".cmspark-agent/models/whisper");
        macos::find_model(&root)
    }
    #[cfg(not(target_os = "macos"))]
    None
}

/// Run on a worker thread. Timestamps use the media timeline, not inference
/// elapsed time. Never return a partial transcript on failure or cancellation.
pub fn transcribe(media: &Path, model: &Path, stop: Arc<AtomicBool>) -> Result<String, String> {
    #[cfg(target_os = "macos")]
    {
        macos::transcribe(media, model, &stop)
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (media, model, stop);
        Err("当前平台尚未接入本机会议转写".into())
    }
}
