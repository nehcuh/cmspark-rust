//! Single-use native desktop transport. The GPUI channels live for exactly one
//! authenticated socket. No requests, credentials or run IDs survive disconnect.
use serde_json::Value;
use std::sync::mpsc::{Receiver, Sender};

#[cfg(any(target_os = "macos", test))]
#[path = "bridge/protocol.rs"]
mod protocol;

#[cfg(any(target_os = "macos", test))]
#[path = "bridge/reads.rs"]
mod reads;

#[cfg(target_os = "macos")]
#[path = "bridge/macos.rs"]
mod macos;

/// Call before creating the UI. Wait for desktop.ready before submitting requests.
/// desktop.close (owner retirement) and desktop.offline (failure) are terminal.
pub fn start() -> Result<(Sender<Value>, Receiver<Value>), String> {
    #[cfg(target_os = "macos")]
    {
        macos::start()
    }
    #[cfg(not(target_os = "macos"))]
    Err("此平台暂不支持 Rust 原生桌面通道".into())
}

#[cfg(test)]
#[path = "bridge/tests.rs"]
mod tests;
