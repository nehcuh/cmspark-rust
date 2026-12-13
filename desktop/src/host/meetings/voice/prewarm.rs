//! Optional paired-session warmup. Keep one verified Whisper context only.
//! The owner thread takes no samples, cannot access a capture or write to
//! the store, and releases the potentially large model off the UI thread.
use super::*;
use crate::transcription::{Captioner, Prepared};
use std::{
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering},
        mpsc::{self, Receiver, RecvTimeoutError, Sender, SyncSender},
    },
};

pub(in crate::host::meetings) struct Prewarm {
    pub(in crate::host::meetings) peer: u64,
    path: PathBuf,
    stop: Arc<AtomicBool>,
    ready: Arc<AtomicBool>,
    used: Arc<AtomicUsize>,
    shown: &'static str,
    handle: Option<JoinHandle<()>>,
    requests: SyncSender<Sender<Arc<Prepared>>>,
}

pub(in crate::host::meetings) struct Ticket {
    response: Receiver<Arc<Prepared>>,
    used: Arc<AtomicUsize>,
}
impl Ticket {
    pub(in crate::host::meetings) fn open(self, path: &Path, stop: &AtomicBool) -> Api<Captioner> {
        loop {
            if stop.load(Ordering::Acquire) {
                return Err("aborted");
            }
            match self.response.recv_timeout(Duration::from_millis(25)) {
                Ok(model) => {
                    let state = model.fresh(path, stop).map_err(|_| "model_missing")?;
                    self.used.fetch_add(1, Ordering::Relaxed);
                    return Ok(state);
                }
                Err(RecvTimeoutError::Timeout) => continue,
                Err(RecvTimeoutError::Disconnected) => return Err("model_missing"),
            }
        }
    }
}

impl Prewarm {
    fn new(peer: u64, path: PathBuf) -> Self {
        let stop = Arc::<AtomicBool>::default();
        let ready = Arc::<AtomicBool>::default();
        let signal = stop.clone();
        let loaded = ready.clone();
        let selected = path.clone();
        let (requests, rx) = mpsc::sync_channel::<Sender<Arc<Prepared>>>(1);
        let handle = std::thread::Builder::new()
            .name("whisper-preload".into())
            .spawn(move || {
                let Ok(model) = Prepared::load(&selected, &signal) else {
                    return;
                };
                let model = Arc::new(model);
                loaded.store(true, Ordering::Release);
                while let Ok(tx) = rx.recv() {
                    if signal.load(Ordering::Acquire) {
                        break;
                    }
                    let _ = tx.send(model.clone());
                }
            })
            .ok();
        Self {
            peer,
            path,
            stop,
            ready,
            used: Arc::default(),
            shown: "",
            handle,
            requests,
        }
    }
    fn status(&self) -> &'static str {
        if self
            .handle
            .as_ref()
            .is_none_or(|thread| thread.is_finished())
        {
            "failed"
        } else if self.ready.load(Ordering::Acquire) {
            "ready"
        } else {
            "loading"
        }
    }
    pub(in crate::host::meetings) fn ticket(&self, peer: u64, path: &Path) -> Option<Ticket> {
        if self.peer != peer || self.path != path || self.status() == "failed" {
            return None;
        }
        let (tx, response) = mpsc::channel();
        self.requests.try_send(tx).ok()?;
        Some(Ticket {
            response,
            used: self.used.clone(),
        })
    }
}
impl Drop for Prewarm {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        // Dropping requests also wakes the owner if it was already idle.
    }
}

impl Meetings {
    pub(in crate::host::meetings) fn release_warm(&mut self) {
        if let Some(mut old) = self.warm.take() {
            self.retiring_warm = old.handle.take();
        }
    }
}

impl Workspace {
    fn preload_target(&self) -> Option<(u64, PathBuf)> {
        if !self.studio.voice.prefs().prewarm {
            return None;
        }
        let peer = self.meeting_peer()?;
        let path = self.studio.voice.selected()?;
        (self.studio.speech_model() == Some(&path)).then_some((peer, path))
    }
    pub(in crate::host::meetings) fn poll_prewarm(&mut self) {
        let target = self.preload_target();
        let mut changed = false;
        if self.host.meetings.warm.as_ref().is_some_and(|w| {
            !target
                .as_ref()
                .is_some_and(|(peer, path)| w.peer == *peer && *path == w.path)
        }) {
            self.host.meetings.release_warm();
            changed = true;
        }
        // Native weight initialization is not interruptible mid-call. Never
        // overlap old and new preload workers on rapid off/on or reconnect.
        if self
            .host
            .meetings
            .retiring_warm
            .as_ref()
            .is_some_and(|t| t.is_finished())
            && let Some(t) = self.host.meetings.retiring_warm.take()
        {
            let _ = t.join();
        }
        if let Some((peer, path)) = target
            && self.host.meetings.warm.is_none()
            && self.host.meetings.retiring_warm.is_none()
            && self.can_switch_voice()
        {
            self.host.meetings.warm = Some(Prewarm::new(peer, path));
        }
        if let Some(w) = &mut self.host.meetings.warm {
            let status = w.status();
            if w.shown != status {
                w.shown = status;
                changed = true;
            }
        }
        if changed {
            self.refresh_voice_state();
        }
    }
    pub(super) fn warm_state(&self, peer: u64) -> (&'static str, usize) {
        self.host
            .meetings
            .warm
            .as_ref()
            .filter(|w| {
                w.peer == peer
                    && self
                        .preload_target()
                        .is_some_and(|(_, path)| path == w.path)
            })
            .map_or(("idle", 0), |w| {
                (w.status(), w.used.load(Ordering::Relaxed))
            })
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn disconnect_only_clears_the_matching_owner_and_never_restarts_a_task() {
        let root = crate::store::private_test_dir();
        let mut meetings = Meetings {
            warm: Some(Prewarm::new(10, root.path().join("ggml-small.bin"))),
            failed_install: Some((10, "small")),
            ..Default::default()
        };
        let stop = meetings.warm.as_ref().unwrap().stop.clone();
        meetings.disconnect(11);
        assert!(meetings.warm.is_some() && meetings.failed_install.is_some());
        meetings.disconnect(10);
        assert!(meetings.warm.is_none() && meetings.failed_install.is_none());
        assert!(stop.load(Ordering::Acquire));
        meetings.retiring_warm.take().unwrap().join().unwrap();
    }

    #[test]
    fn unverified_models_fail_without_exposing_any_path_or_starting_a_capture() {
        let tmp = crate::store::private_test_dir();
        let path = tmp.path().join("ggml-medium.bin");
        std::fs::write(&path, b"not a model").unwrap();
        let mut warm = Prewarm::new(1, path.clone());
        assert!(warm.ticket(2, &path).is_none());
        assert!(warm.ticket(1, &tmp.path().join("ggml-small.bin")).is_none());
        warm.handle.take().unwrap().join().unwrap();
        assert_eq!(warm.status(), "failed");
        assert!(warm.ticket(1, &path).is_none());
        assert_eq!(warm.used.load(Ordering::Relaxed), 0);
    }
}
