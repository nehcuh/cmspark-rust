//! Only macOS offers the system on-device decoder. Other platforms require
//! an explicitly selected Whisper model and never request OS speech access.
use super::{Value, json};
#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "macos")]
pub(super) use macos::Speech;

pub(super) const ID: &str = "macos-on-device";
pub(super) const UNAVAILABLE: &str = "system_unavailable";
pub(super) const DENIED: &str = "speech_not_authorized";

pub(super) fn status(armed: bool) -> Value {
    // Expose availability of *this lease* only. A status query must not
    // prompt for a system permission or disclose it to a different peer.
    #[cfg(not(target_os = "macos"))]
    {
        let _ = armed;
        let platform = if cfg!(windows) { "win32" } else { "other" };
        let reason = if cfg!(windows) {
            "helper_missing"
        } else {
            "not_win32"
        };
        json!({"type":"voice.system.state","v":1,"platform":platform,
            "helper":{"ok":false,"reason":reason},"systemSpeech":{"available":false,"reason":reason},
            "meetingOnDevice":false})
    }
    #[cfg(target_os = "macos")]
    json!({"type":"voice.system.state","v":1,"platform":"other",
        "helper":{"ok":false,"reason":"not_win32"},
        "systemSpeech":{"available":armed,"reason":if armed{"on_device"}else{"desktop_grant_required"}},
        "meetingOnDevice":armed})
}
