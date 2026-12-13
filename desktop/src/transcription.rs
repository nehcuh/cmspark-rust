//! Offline transcription of a user-selected local recording. The caller owns
//! the recording and decides whether to commit the completed transcript.
use std::{
    path::{Path, PathBuf},
    sync::{Arc, atomic::AtomicBool},
};

pub(crate) mod acoustic;
pub(crate) mod catalog;
pub(crate) mod embedding;
mod recognizer;
pub(crate) mod track;
#[cfg(windows)]
pub(crate) use recognizer::validate_pinned;
#[cfg(not(target_os = "macos"))]
pub(crate) use recognizer::wave::PcmClock;
pub(crate) use recognizer::{Captioner, Prepared, decode, timestamp};

pub(crate) fn audible(pcm: &[f32]) -> bool {
    // A conservative energy gate, not a claim of speech detection. No
    // timeouts or device reconnect attempts are driven by microphone volume.
    pcm.iter().map(|x| x * x).sum::<f32>() > (pcm.len() as f32) * 0.003_f32.powi(2)
}

#[cfg(any(test, target_os = "macos"))]
pub(crate) fn pcm_header(size: u32) -> [u8; 44] {
    pcm_header_at(size, 16_000)
}

pub(crate) fn pcm_header_at(size: u32, rate: u32) -> [u8; 44] {
    let mut out =
        *b"RIFF\0\0\0\0WAVEfmt \x10\0\0\0\x01\0\x01\0\0\0\0\0\0\0\0\0\x02\0\x10\0data\0\0\0\0";
    out[4..8].copy_from_slice(&(size + 36).to_le_bytes());
    out[24..28].copy_from_slice(&rate.to_le_bytes());
    out[28..32].copy_from_slice(&(rate * 2).to_le_bytes());
    out[40..44].copy_from_slice(&size.to_le_bytes());
    out
}

/// A magic number cannot distinguish a playable Opus track from a video-only
/// or truncated WebM. Run this to completion on the import worker.
pub fn validate_webm(media: &Path, stop: &AtomicBool) -> Result<(), String> {
    if media
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("webm"))
    {
        return decode(media, stop, |_, _| Ok(()));
    }
    Err("请使用完整的 WebM 录制文件".into())
}

/// Discover only the local model files described by the existing catalog.
/// Startup never scans recordings, reads model contents or starts a download.
pub fn default_model() -> Option<PathBuf> {
    #[cfg(target_os = "macos")]
    {
        let root = std::env::home_dir()?.join(".cmspark-agent/models/whisper");
        recognizer::find_model(&root)
    }
    #[cfg(not(target_os = "macos"))]
    None
}

/// Run on a worker thread. Timestamps use the media timeline, not inference
/// elapsed time. Never return a partial transcript on failure or cancellation.
pub fn transcribe(media: &Path, model: &Path, stop: Arc<AtomicBool>) -> Result<String, String> {
    recognizer::transcribe(media, model, &stop)
}
