//! Best-effort local subtitles. The recorder continues to own the entire file.
//! This worker has a separate cancellation token, never writes to disk, and
//! cannot publish a transcript or delay a microphone / SCK callback.
mod assist;
pub(crate) use assist::Purpose;
mod mixer;
#[cfg(target_os = "macos")]
mod sample;
#[cfg(test)]
mod tests;

use crate::transcription::Captioner;
use mixer::Mixer;
use std::{
    collections::VecDeque,
    path::PathBuf,
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering},
        mpsc::{self, Receiver, RecvTimeoutError, SyncSender},
    },
    thread::JoinHandle,
    time::{Duration, Instant},
};

const RATE: usize = 16_000;
const MAX_FRAME: usize = RATE / 4;
const MAX_QUEUED: usize = 24 * RATE;
const MAX_TOTAL: usize = super::MAX_CAPTURE.as_secs() as usize * RATE;
const STALLED: Duration = Duration::from_secs(2);
const SILENT: Duration = Duration::from_secs(5);

/// Created on the UI thread only on explicit opt-in. No worker, model or
/// device is opened here. Distinct allocations isolate late jobs completely.
pub(crate) struct Live {
    model: PathBuf,
    preview: Preview,
}

impl Live {
    fn open(&self, stop: &AtomicBool) -> Result<Captioner, String> {
        self.preview.update(|v| v.status = "正在校验并加载本机模型");
        let engine = Captioner::open(&self.model, stop)?;
        self.preview.update(|v| v.status = "");
        Ok(engine)
    }

    fn recognize(
        &self,
        engine: &mut Captioner,
        start: usize,
        pcm: &[f32],
        stop: &AtomicBool,
    ) -> Result<String, String> {
        self.preview.update(|v| v.status = "正在识别语音");
        let text = engine.window(start, pcm, stop)?;
        if !stop.load(Ordering::Acquire) {
            self.preview.add(start, &text);
            self.preview.update(|v| v.status = "");
        }
        Ok(text)
    }

    pub(crate) fn new(model: PathBuf) -> (Self, Preview) {
        let preview = Preview(Arc::new(Shared {
            model: Some(model.clone()),
            ..Shared::default()
        }));
        (
            Self {
                model,
                preview: preview.clone(),
            },
            preview,
        )
    }
}

#[derive(Clone, Default)]
pub(crate) struct Preview(Arc<Shared>);

#[derive(Default)]
struct Shared {
    model: Option<PathBuf>,
    origin: OnceLock<Instant>,
    last_packet: AtomicU64,
    last_voice: AtomicU64,
    skipped: AtomicBool,
    pending: AtomicUsize,
    high_water: AtomicUsize,
    view: Mutex<View>,
}

#[derive(Default)]
struct View {
    assistant: assist::Assistant,
    status: &'static str,
    error: Option<String>,
    lines: VecDeque<String>,
}

pub(crate) struct Display {
    pub status: String,
    pub lines: Vec<String>,
    pub incomplete: bool,
}

impl Preview {
    pub(crate) fn uses_model(&self, path: &std::path::Path) -> bool {
        self.0.model.as_deref() == Some(path)
    }

    fn update(&self, change: impl FnOnce(&mut View)) {
        if let Ok(mut v) = self.0.view.lock() {
            change(&mut v);
        }
    }

    fn add(&self, start: usize, text: &str) {
        self.update(|v| {
            v.assistant.enqueue(start, text);
            for line in text.lines().map(str::trim).filter(|line| !line.is_empty()) {
                if v.lines.len() >= 3 {
                    v.lines.pop_front();
                }
                v.lines.push_back(line.chars().take(320).collect());
            }
        });
    }

    fn fail(&self, error: String) {
        self.0.close_assistant();
        self.update(|v| v.error = Some(error));
    }

    pub(crate) fn display(&self) -> Display {
        let elapsed = self
            .0
            .origin
            .get()
            .map_or(0, |t| t.elapsed().as_millis() as u64);
        self.display_at(elapsed)
    }

    fn display_at(&self, elapsed: u64) -> Display {
        let stalled = elapsed.saturating_sub(self.0.last_packet.load(Ordering::Relaxed))
            >= STALLED.as_millis() as u64;
        let silent = elapsed.saturating_sub(self.0.last_voice.load(Ordering::Relaxed))
            >= SILENT.as_millis() as u64;
        let view = self.0.view.lock().unwrap_or_else(|e| e.into_inner());
        let status = if let Some(err) = &view.error {
            format!("实时字幕不可用 · {err}")
        } else if stalled {
            "音频流暂停，正在等候同一输入恢复".into()
        } else if self.0.pending.load(Ordering::Relaxed) >= RATE * 8 {
            "正在追赶录音进度".into()
        } else if !view.status.is_empty() {
            view.status.into()
        } else if silent {
            "暂时安静，有声音时自动继续".into()
        } else {
            "正在聆听".into()
        };
        Display {
            status,
            lines: view.lines.iter().cloned().collect(),
            incomplete: self.0.skipped.load(Ordering::Relaxed),
        }
    }
}

struct Frame {
    at: usize,
    pcm: Vec<f32>,
}

// Digital silence may continue while a CPU recognizer is busy. Store its
// exact clock and length, not thousands of zero floats. One marker still
// occupies one bounded queue slot; no nonzero sample is gated or retimed.
enum Queued {
    Audio(Frame),
    Silence { at: usize, count: usize },
}
impl Queued {
    fn encode(frame: Frame) -> Self {
        if frame.pcm.iter().all(|v| v.to_bits() == 0) {
            Self::Silence {
                at: frame.at,
                count: frame.pcm.len(),
            }
        } else {
            Self::Audio(frame)
        }
    }
    fn samples(&self) -> usize {
        match self {
            Self::Audio(f) => f.pcm.len(),
            Self::Silence { .. } => 0,
        }
    }
    fn decode(self) -> Frame {
        match self {
            Self::Audio(f) => f,
            Self::Silence { at, count } => Frame {
                at,
                pcm: vec![0.; count],
            },
        }
    }
}

#[derive(Clone)]
pub(super) struct Sink {
    preview: Preview,
    tx: SyncSender<Queued>,
    #[cfg(target_os = "macos")]
    epoch: Arc<OnceLock<f64>>,
    cancelled: Arc<AtomicBool>,
}

impl Sink {
    pub(super) fn begin(&self) {
        self.preview.0.origin.get_or_init(Instant::now);
    }

    pub(super) fn skipped(&self) {
        self.preview.0.skipped.store(true, Ordering::Relaxed);
    }

    #[cfg(not(target_os = "macos"))]
    pub(super) fn push_portable(&self, clock: &mut crate::transcription::PcmClock, bytes: &[u8]) {
        if self.cancelled.load(Ordering::Acquire) {
            return;
        }
        self.begin();
        clock.push(bytes, |at, pcm| self.send(Frame { at, pcm }));
    }

    #[cfg(any(test, target_os = "macos"))]
    pub(super) fn push_mic(&self, at: usize, bytes: &[u8]) {
        if bytes.len() > MAX_FRAME * 2 || !bytes.len().is_multiple_of(2) {
            self.skipped();
            return;
        }
        let pcm = bytes
            .as_chunks::<2>()
            .0
            .iter()
            .map(|b| i16::from_le_bytes(*b) as f32 / 32768.)
            .collect();
        self.send(Frame { at, pcm });
    }

    fn send(&self, frame: Frame) {
        let shared = &self.preview.0;
        let Some(start) = shared.origin.get() else {
            return;
        };
        if self.cancelled.load(Ordering::Acquire) {
            return;
        }
        let n = frame.pcm.len();
        if n == 0
            || n > MAX_FRAME
            || frame.at.saturating_add(n) > MAX_TOTAL
            || frame.pcm.iter().any(|v| !v.is_finite())
        {
            self.skipped();
            return;
        }
        shared.high_water.fetch_max(frame.at + n, Ordering::Release);
        let elapsed = start.elapsed().as_millis() as u64;
        if elapsed.saturating_sub(shared.last_packet.swap(elapsed, Ordering::Relaxed))
            >= STALLED.as_millis() as u64
        {
            self.skipped();
        }
        if mixer::audible(&frame.pcm) {
            shared.last_voice.store(elapsed, Ordering::Relaxed);
        }
        // Bound both the number of tiny callbacks and the total audio payload.
        let frame = Queued::encode(frame);
        let n = frame.samples();
        let previous = shared.pending.fetch_add(n, Ordering::Relaxed);
        if previous + n > MAX_QUEUED || self.tx.try_send(frame).is_err() {
            shared.pending.fetch_sub(n, Ordering::Relaxed);
            self.skipped();
        }
    }
}

pub(super) struct Session {
    pub sink: Sink,
    worker: Option<JoinHandle<()>>,
}

impl Session {
    pub(super) fn start(live: Live, dual: bool) -> Option<Self> {
        let (tx, rx) = mpsc::sync_channel(4096);
        let stop = Arc::new(AtomicBool::new(false));
        let preview = live.preview.clone();
        let sink = Sink {
            tx,
            preview: preview.clone(),
            #[cfg(target_os = "macos")]
            epoch: Arc::default(),
            cancelled: stop.clone(),
        };
        let worker = std::thread::Builder::new()
            .name("meeting-captions".into())
            .spawn(move || {
                let result = std::panic::catch_unwind(|| run(live, rx, dual, &stop));
                if !stop.load(Ordering::Acquire) {
                    match result {
                        Err(_) => preview.fail("识别线程意外结束".into()),
                        Ok(Err(err)) => preview.fail(err),
                        _ => {}
                    }
                    stop.store(true, Ordering::Release);
                }
            });
        let Ok(worker) = worker else {
            sink.preview.fail("无法启动本机识别线程".into());
            return None;
        };
        Some(Self {
            sink,
            worker: Some(worker),
        })
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        self.sink.cancelled.store(true, Ordering::Release);
        self.sink.preview.0.close_assistant();
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

fn run(live: Live, rx: Receiver<Queued>, dual: bool, stop: &AtomicBool) -> Result<(), String> {
    let mut model = None;
    let mut mixer = Mixer::new(dual);
    let view = &live.preview;
    let mut translate = |start: usize, pcm: &[f32]| -> Result<(), String> {
        if model.is_none() {
            model = Some(live.open(stop)?);
        }
        live.recognize(model.as_mut().unwrap(), start, pcm, stop)?;
        Ok(())
    };
    while !stop.load(Ordering::Acquire) {
        match rx.recv_timeout(Duration::from_millis(100)) {
            Ok(frame) => {
                view.0.pending.fetch_sub(frame.samples(), Ordering::Relaxed);
                let frame = frame.decode();
                if mixer.push(frame, &mut translate)? {
                    view.0.skipped.store(true, Ordering::Relaxed);
                }
            }
            Err(RecvTimeoutError::Disconnected) => break,
            Err(RecvTimeoutError::Timeout) => {
                let quiet = view.0.origin.get().is_some_and(|origin| {
                    let last = view.0.last_packet.load(Ordering::Relaxed);
                    (origin.elapsed().as_millis() as u64).saturating_sub(last) >= 1000
                });
                if quiet {
                    mixer.flush(&mut translate)?;
                }
            }
        }
    }
    Ok(())
}
