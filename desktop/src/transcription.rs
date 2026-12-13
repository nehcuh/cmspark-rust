//! Offline transcription of a user-selected local recording. The caller owns
//! the recording and decides whether to commit the completed transcript.
use std::{
    path::{Path, PathBuf},
    sync::{Arc, atomic::AtomicBool},
};

mod recognizer;
pub(crate) use recognizer::{Captioner, decode};

pub(crate) fn audible(pcm: &[f32]) -> bool {
    // A conservative energy gate, not a claim of speech detection. No
    // timeouts or device reconnect attempts are driven by microphone volume.
    pcm.iter().map(|x| x * x).sum::<f32>() > (pcm.len() as f32) * 0.003_f32.powi(2)
}

pub(crate) fn pcm_header(size: u32) -> [u8; 44] {
    const RATE: u32 = 16_000;
    let mut out =
        *b"RIFF\0\0\0\0WAVEfmt \x10\0\0\0\x01\0\x01\0\0\0\0\0\0\0\0\0\x02\0\x10\0data\0\0\0\0";
    out[4..8].copy_from_slice(&(size + 36).to_le_bytes());
    out[24..28].copy_from_slice(&RATE.to_le_bytes());
    out[28..32].copy_from_slice(&(RATE * 2).to_le_bytes());
    out[40..44].copy_from_slice(&size.to_le_bytes());
    out
}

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
