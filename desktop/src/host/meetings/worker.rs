//! One verified caption engine for one approved capture. Payloads and replies
//! never enter the global UI queue. Worker handles are retired asynchronously.
use super::{CAPACITY, SEGMENT};
use crate::{
    store::jobs::extension::{Archive, Writer, media::Recording},
    transcription::{
        Captioner,
        acoustic::{Features, Vector},
        embedding, has_signal, plain_speech,
    },
};
use std::{
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, SyncSender},
    },
    thread::JoinHandle,
};

pub(super) struct Segment {
    pub language: Option<String>,
    pub voice: Option<super::voice::Sample>,
    pub record: bool,
    pub start: usize,
    pub samples: Vec<f32>,
}
pub(super) struct Commit {
    pub wave: Option<Arc<Recording>>,
    pub start: usize,
    pub end: usize,
    pub text: String,
    pub archive: Option<Arc<Archive>>,
}
// Stored only for the lifetime of the single, explicit grouping grant.
pub(super) struct Analysis {
    pub(super) acoustic: Option<Vector>,
    pub(super) neural: Option<zeroize::Zeroizing<embedding::Vector>>,
    pub(super) digest: [u8; 32],
    pub(super) bytes: usize,
}
impl Drop for Analysis {
    fn drop(&mut self) {
        use zeroize::Zeroize;
        self.acoustic.zeroize();
        self.digest.zeroize();
    }
}
impl Analysis {
    pub(super) fn measure(
        samples: &[f32],
        engine: Option<&embedding::Engine>,
        acoustic: bool,
        stop: &AtomicBool,
    ) -> Self {
        use ring::digest::{Context, SHA256};
        let mut ctx = Context::new(&SHA256);
        let mut bytes = zeroize::Zeroizing::new([0u8; 2048]);
        for frames in samples.chunks(1024) {
            for (x, slot) in frames.iter().zip(bytes.as_chunks_mut::<2>().0) {
                slot.copy_from_slice(&((x * 32768.).round() as i16).to_le_bytes());
            }
            ctx.update(&bytes[..frames.len() * 2]);
        }
        let mut digest = [0; 32];
        digest.copy_from_slice(ctx.finish().as_ref());
        let acoustic = if acoustic {
            let mut f = Features::default();
            f.observe(samples);
            f.finish(samples.len())
        } else {
            None
        };
        let neural = engine
            .and_then(|e| e.vector(samples, stop).ok())
            .map(zeroize::Zeroizing::new);
        Self {
            acoustic,
            neural,
            digest,
            bytes: samples.len() * 2,
        }
    }
}
pub(super) enum Event {
    Dictated(super::voice::Sample, String),
    DictationError(super::voice::Sample, &'static str),
    Ready,
    Saved(Commit, mpsc::Sender<()>, Option<Box<Analysis>>),
    Error(&'static str),
}
pub(super) struct Worker {
    pub tx: SyncSender<Segment>,
    pub rx: Receiver<Event>,
    stop: Arc<AtomicBool>,
    pub(super) analyze: Arc<std::sync::OnceLock<Option<PathBuf>>>,
    handle: Option<JoinHandle<()>>,
}
enum Engine {
    Local(Option<PathBuf>, Option<super::voice::prewarm::Ticket>),
    Remote(Arc<super::external::Live>),
}
impl Worker {
    pub fn start(
        path: Option<PathBuf>,
        dir: PathBuf,
        warm: Option<super::voice::prewarm::Ticket>,
    ) -> Result<Self, &'static str> {
        Self::spawn(Engine::Local(path, warm), dir)
    }
    pub fn external(live: Arc<super::external::Live>, dir: PathBuf) -> Result<Self, &'static str> {
        Self::spawn(Engine::Remote(live), dir)
    }
    fn spawn(engine: Engine, dir: PathBuf) -> Result<Self, &'static str> {
        let (tx, input) = mpsc::sync_channel(CAPACITY.div_ceil(SEGMENT));
        let (out, rx) = mpsc::sync_channel(CAPACITY.div_ceil(SEGMENT) + 2);
        let stop = Arc::new(AtomicBool::new(false));
        let cancel = stop.clone();
        let analyze = Arc::new(std::sync::OnceLock::new());
        let allowed = analyze.clone();
        let handle = std::thread::Builder::new()
            .name("panel-meeting".into())
            .spawn(move || {
                if let Err(e) = run(engine, dir, input, &out, &cancel, &allowed) {
                    let _ = out.try_send(Event::Error(e));
                }
            })
            .map_err(|_| "infer_failed")?;
        Ok(Self {
            tx,
            rx,
            stop,
            analyze,
            handle: Some(handle),
        })
    }
    pub fn retire(mut self) -> Option<JoinHandle<()>> {
        self.stop.store(true, Ordering::Release);
        self.handle.take()
    }
}
impl Drop for Worker {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
    }
}

#[test]
fn isolated_impulses_never_generate_transcripts() {
    let mut window = vec![0.; 737];
    window[155] = -0.25;
    window[736] = 0.125;
    assert!(!has_signal(&window));
    window[180..380].fill(0.25);
    assert!(has_signal(&window));
    window.fill(0.0001);
    assert!(!has_signal(&window));
}

fn run(
    engine: Engine,
    dir: PathBuf,
    input: Receiver<Segment>,
    out: &SyncSender<Event>,
    stop: &AtomicBool,
    allowed: &std::sync::OnceLock<Option<PathBuf>>,
) -> Result<(), &'static str> {
    let (path, warm, external) = match engine {
        Engine::Local(path, warm) => (path, warm, None),
        Engine::Remote(live) => (None, None, Some(live)),
    };
    let mut whisper = path
        .as_deref()
        .map(|path| match warm {
            Some(ticket) => ticket.open(path, stop),
            None => Captioner::open(path, stop).map_err(|_| "model_missing"),
        })
        .transpose()?;
    #[cfg(not(target_os = "macos"))]
    if whisper.is_none() && external.is_none() {
        return Err(super::speech::UNAVAILABLE);
    }
    #[cfg(target_os = "macos")]
    let speech = if whisper.is_none() && external.is_none() {
        Some(super::speech::Speech::open(stop)?)
    } else {
        None
    };
    let mut speaker = None;
    let mut writer = None;
    let mut wave = None;
    out.try_send(Event::Ready).map_err(|_| "aborted")?;
    while let Ok(Segment {
        language,
        start,
        samples,
        voice,
        record,
    }) = input.recv()
    {
        if stop.load(Ordering::Acquire) {
            break;
        }
        if (voice.is_some() && record) || (external.is_some() && (voice.is_some() || record)) {
            return Err("invalid_audio");
        }
        let end = start + samples.len();
        if record {
            wave = Some(Arc::new(
                Recording::wave(&dir, wave.as_deref(), start, &samples)
                    .map_err(|_| "save_failed")?,
            ));
        }
        let stamped = if has_signal(&samples) {
            if let Some(live) = &external {
                let text = live.recognize(&samples, language.as_deref(), stop)?;
                if text.is_empty() {
                    String::new()
                } else {
                    let stamp =
                        |n: usize| crate::transcription::timestamp(n * 1000 / super::capture::RATE);
                    format!("[{}–{}] {text}\n", stamp(start), stamp(end))
                }
            } else if let Some(engine) = &mut whisper {
                match voice {
                    Some(v) => match engine.dictate(&samples, stop, v.language) {
                        Ok(text) => text,
                        Err(_) => {
                            if stop.load(Ordering::Acquire) {
                                break;
                            }
                            // Soft per-segment dictation inference error: keep the worker and
                            // grant alive so continuous dictation can roll over cleanly (`R39-P1-02`).
                            out.try_send(Event::DictationError(v, "infer_failed"))
                                .map_err(|_| "aborted")?;
                            continue;
                        }
                    },
                    None => engine
                        .window(start, &samples, stop)
                        .map_err(|_| "infer_failed")?,
                }
            } else {
                #[cfg(target_os = "macos")]
                {
                    let speech = speech.as_ref().ok_or("infer_failed")?;
                    objc2::rc::autoreleasepool(|_| speech.recognize(start, &samples, stop))?
                }
                #[cfg(not(target_os = "macos"))]
                return Err(super::speech::UNAVAILABLE);
            }
        } else {
            String::new()
        };
        if stop.load(Ordering::Acquire) {
            break;
        }
        let Some(text) = plain_speech(&stamped) else {
            if let Some(token) = voice {
                out.try_send(Event::DictationError(token, "infer_failed"))
                    .map_err(|_| "aborted")?;
                continue;
            }
            return Err("infer_failed");
        };
        if let Some(token) = voice {
            out.try_send(Event::Dictated(token, text))
                .map_err(|_| "aborted")?;
            continue;
        }
        // Optional grouping failures must never discard the transcript.
        let feature = allowed.get().filter(|_| !text.is_empty()).map(|path| {
            let engine = path.as_ref().and_then(|p| {
                speaker
                    .get_or_insert_with(|| embedding::Engine::open(p, stop).ok())
                    .as_ref()
            });
            Box::new(Analysis::measure(&samples, engine, path.is_none(), stop))
        });
        let archive = if !text.is_empty() {
            if writer.is_none() {
                writer = Some(Writer::new(&dir).map_err(|_| "save_failed")?);
            }
            Some(
                writer
                    .as_mut()
                    .unwrap()
                    .append(&stamped)
                    .map_err(|_| "save_failed")?,
            )
        } else {
            None
        };
        // Do not modify an archive while the host is validating its inode
        // and length. Dropping the receive queue releases the worker too.
        let (gate, wait) = mpsc::channel();
        out.try_send(Event::Saved(
            Commit {
                wave: wave.clone(),
                start,
                end,
                text,
                archive,
            },
            gate,
            feature,
        ))
        .map_err(|_| "aborted")?;
        if wait.recv().is_err() {
            break;
        }
    }
    Ok(())
}
