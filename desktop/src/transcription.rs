//! Offline transcription of a user-selected local recording. The caller owns
//! the recording and decides whether to commit the completed transcript.
use std::{
    path::{Path, PathBuf},
    sync::{Arc, atomic::AtomicBool},
};

#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "macos")]
pub(crate) use macos::decode;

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
