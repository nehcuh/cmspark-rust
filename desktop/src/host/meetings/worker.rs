//! One verified caption engine for one approved capture. Payloads and replies
//! never enter the global UI queue. Worker handles are retired asynchronously.
use super::{CAPACITY, SEGMENT};
use crate::{
    meeting::Live,
    store::jobs::extension::{Archive, Writer},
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
    pub start: usize,
    pub samples: Vec<f32>,
}
pub(super) struct Commit {
    pub start: usize,
    pub end: usize,
    pub text: String,
    pub archive: Option<Arc<Archive>>,
}
pub(super) enum Event {
    Ready,
    Saved(Commit),
    Error(&'static str),
}
pub(super) struct Worker {
    pub tx: SyncSender<Segment>,
    pub rx: Receiver<Event>,
    stop: Arc<AtomicBool>,
    handle: Option<JoinHandle<()>>,
}
impl Worker {
    pub fn start(path: PathBuf, dir: PathBuf) -> Result<Self, &'static str> {
        let (tx, input) = mpsc::sync_channel(CAPACITY.div_ceil(SEGMENT));
        let (out, rx) = mpsc::sync_channel(CAPACITY.div_ceil(SEGMENT) + 2);
        let stop = Arc::new(AtomicBool::new(false));
        let cancel = stop.clone();
        let handle = std::thread::Builder::new()
            .name("panel-meeting".into())
            .spawn(move || {
                if let Err(e) = run(path, dir, input, &out, &cancel) {
                    let _ = out.try_send(Event::Error(e));
                }
            })
            .map_err(|_| "infer_failed")?;
        Ok(Self {
            tx,
            rx,
            stop,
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

fn run(
    path: PathBuf,
    dir: PathBuf,
    input: Receiver<Segment>,
    out: &SyncSender<Event>,
    stop: &AtomicBool,
) -> Result<(), &'static str> {
    let (live, _) = Live::new(path);
    let mut engine = live.open(stop).map_err(|_| "model_missing")?;
    let mut writer = None;
    out.try_send(Event::Ready).map_err(|_| "aborted")?;
    while let Ok(Segment { start, samples }) = input.recv() {
        if stop.load(Ordering::Acquire) {
            break;
        }
        let end = start + samples.len();
        let stamped = if samples.chunks(320).any(Live::audible) {
            live.recognize(&mut engine, start, &samples, stop)
                .map_err(|_| "infer_failed")?
        } else {
            String::new()
        };
        if stop.load(Ordering::Acquire) {
            break;
        }
        let text = stamped
            .lines()
            .filter_map(|s| s.split_once("] ").map(|(_, body)| body))
            .collect::<Vec<_>>()
            .join(" ");
        if !stamped.is_empty() && text.trim().is_empty() {
            return Err("infer_failed");
        }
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
        out.try_send(Event::Saved(Commit {
            start,
            end,
            text,
            archive,
        }))
        .map_err(|_| "aborted")?;
    }
    Ok(())
}
