//! One explicitly requested microphone utterance. The capture worker owns
//! the device lease and bounded PCM. It has no store or network handle.
use super::{CANCELLED, POLL, Permit, STARTUP};
use crate::{
    Result,
    transcription::{self, Captioner, catalog::Prefs},
};
use std::{
    cell::Cell,
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, RecvTimeoutError, TryRecvError},
    },
    time::{Duration, Instant},
};
use zeroize::Zeroizing;

const RATE: usize = 16_000;
const MAX_TIME: Duration = Duration::from_secs(60);
const MAX_FRAMES: usize = MAX_TIME.as_secs() as usize * RATE;
const NO_SPEECH: &str = "没有听到清晰的语音，请重试。";
const GAP: &str = "麦克风输入中断，请检查设备后重试。";
const OFFLINE_ERROR: &str = "本机语音识别失败，请重试。";

pub(super) type Pcm = Zeroizing<Vec<f32>>;

#[derive(Default)]
pub(super) struct Signals {
    // Finishing closes the input but still allows recognition. Dropping
    // the UI handle cancels both stages, even during model authorization.
    pub(super) stop: Arc<AtomicBool>,
    cancel: AtomicBool,
    ready: AtomicBool,
}

pub(crate) struct QuickDictation {
    signals: Arc<Signals>,
    rx: Receiver<Result<Zeroizing<String>>>,
    consumed: Cell<bool>,
}

impl Drop for QuickDictation {
    fn drop(&mut self) {
        self.signals.cancel.store(true, Ordering::Release);
        self.signals.stop.store(true, Ordering::Release);
    }
}

impl QuickDictation {
    pub(crate) fn start(path: PathBuf, prefs: Prefs) -> Result<Self> {
        let permit = Permit::reserve()?;
        let (handle, tx) = Self::channel();
        let signals = handle.signals.clone();
        std::thread::Builder::new()
            .name("quick-dictation".into())
            .spawn(move || {
                let run = || {
                    let mut engine = Captioner::open(&path, &signals.stop)?;
                    signals.check()?;
                    if signals.stop.load(Ordering::Acquire) {
                        return Err(CANCELLED.into());
                    }
                    #[cfg(target_os = "macos")]
                    let pcm = objc2::rc::autoreleasepool(|_| super::microphone::dictate(&signals))?;
                    #[cfg(not(target_os = "macos"))]
                    let pcm = super::portable::dictate(&signals)?;
                    // The device is closed before inference. Further recordings
                    // must never wait for the result to be consumed by a window.
                    drop(permit);
                    signals.transcribe(&pcm, prefs, |samples, stop| {
                        engine.dictate(samples, stop, "auto")
                    })
                };
                let result = run().map(Zeroizing::new);
                if !signals.cancel.load(Ordering::Acquire) {
                    let _ = tx.send(result);
                }
            })
            .map_err(|_| "无法启动本机听写，请稍后重试。")?;
        Ok(handle)
    }

    fn channel() -> (Self, mpsc::SyncSender<Result<Zeroizing<String>>>) {
        let (tx, rx) = mpsc::sync_channel(1);
        (
            Self {
                signals: Arc::default(),
                rx,
                consumed: Cell::new(false),
            },
            tx,
        )
    }

    pub(crate) fn ready(&self) -> bool {
        self.signals.ready.load(Ordering::Acquire)
    }

    pub(crate) fn finish(&self) {
        self.signals.stop.store(true, Ordering::Release);
    }

    pub(crate) fn transcribing(&self) -> bool {
        self.ready() && self.signals.stop.load(Ordering::Acquire)
    }

    pub(crate) fn poll(&self) -> Option<Result<String>> {
        if self.consumed.get() {
            return None;
        }
        let reply = match self.rx.try_recv() {
            Ok(outcome) => outcome.map(|mut v| std::mem::take(&mut *v)),
            Err(TryRecvError::Empty) => return None,
            Err(TryRecvError::Disconnected) => Err(OFFLINE_ERROR.into()),
        };
        self.consumed.set(true);
        Some(reply)
    }
}

impl Signals {
    fn check(&self) -> Result<()> {
        if self.cancel.load(Ordering::Acquire) {
            Err(CANCELLED.into())
        } else {
            Ok(())
        }
    }

    fn complete(&self, frames: usize, elapsed: Duration) -> bool {
        if frames >= MAX_FRAMES || elapsed >= MAX_TIME {
            self.stop.store(true, Ordering::Release);
        }
        self.stop.load(Ordering::Acquire)
    }

    // Both platform input queues already downmix to one channel. A stalled
    // device, lost callback or corrupt frame never yields a partial draft.
    pub(super) fn listen<T>(
        &self,
        input: &Receiver<T>,
        fault: impl Fn() -> Option<&'static str>,
        mut append: impl FnMut(T, &mut Pcm) -> Result<()>,
    ) -> Result<Pcm> {
        let mut pcm = Zeroizing::new(Vec::with_capacity(MAX_FRAMES));
        let mut start = Instant::now();
        let mut last = start;
        loop {
            self.check()?;
            if let Some(e) = fault() {
                return Err(e.into());
            }
            if self.complete(pcm.len(), start.elapsed()) {
                return if pcm.is_empty() {
                    Err(CANCELLED.into())
                } else {
                    Ok(pcm)
                };
            }
            let stall = if pcm.is_empty() {
                STARTUP
            } else {
                Duration::from_secs(3)
            };
            if last.elapsed() >= stall {
                return Err(GAP.into());
            }
            match input.recv_timeout(POLL) {
                Ok(frame) => {
                    self.check()?;
                    let first = pcm.is_empty();
                    append(frame, &mut pcm)?;
                    last = Instant::now();
                    if first && !pcm.is_empty() {
                        start = last;
                        self.ready.store(true, Ordering::Release);
                    }
                }
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => return Err(GAP.into()),
            }
        }
    }

    fn transcribe(
        &self,
        samples: &[f32],
        prefs: Prefs,
        recognize: impl FnOnce(&[f32], &AtomicBool) -> Result<String>,
    ) -> Result<String> {
        self.check()?;
        if samples.len() > MAX_FRAMES || !transcription::has_signal(samples) {
            return Err(NO_SPEECH.into());
        }
        let stamped = Zeroizing::new(recognize(samples, &self.cancel).map_err(|_| OFFLINE_ERROR)?);
        self.check()?;
        let text = transcription::plain_speech(&stamped).ok_or(OFFLINE_ERROR)?;
        let (text, _) = prefs.apply(text);
        if text.trim().is_empty() {
            return Err(NO_SPEECH.into());
        }
        self.check()?;
        Ok(text)
    }
}

pub(super) fn extend(pcm: &mut Pcm, block: impl Iterator<Item = f32>) {
    let left = MAX_FRAMES.saturating_sub(pcm.len());
    pcm.extend(block.take(left));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quick_dictation_stops_once_and_returns_only_the_edited_draft() {
        let (handle, tx) = QuickDictation::channel();
        assert!(!handle.ready() && !handle.transcribing() && handle.poll().is_none());
        let (source, rx) = mpsc::channel();
        source.send(vec![0.25; 320]).unwrap();
        source.send(vec![-0.125; 320]).unwrap();
        let pcm = handle
            .signals
            .listen(
                &rx,
                || None,
                |block, pcm| {
                    if !pcm.is_empty() {
                        assert!(handle.ready() && !handle.transcribing());
                        handle.finish();
                    }
                    extend(pcm, block.into_iter());
                    Ok(())
                },
            )
            .unwrap();
        assert!(handle.ready() && handle.transcribing());
        handle.finish();
        let prefs =
            serde_json::from_str(r#"{"fillers":true,"lowercase":true,"strip":true}"#).unwrap();
        let text = handle.signals.transcribe(&pcm, prefs, |samples, stop| {
            assert_eq!(&samples[..320], &[0.25; 320]);
            assert_eq!(&samples[320..], &[-0.125; 320]);
            assert!(!stop.load(Ordering::Acquire));
            Ok("[0] Um Hello\n[1] World!".into())
        });
        tx.send(text.map(Zeroizing::new)).unwrap();
        drop(tx);
        assert_eq!(handle.poll().unwrap().unwrap(), "hello world");
        assert!(handle.poll().is_none());
    }

    #[test]
    fn quick_dictation_drop_cancels_input_and_in_flight_inference() {
        let (handle, tx) = QuickDictation::channel();
        let signals = handle.signals.clone();
        drop(handle);
        let (_source, rx) = mpsc::channel::<()>();
        assert_eq!(
            signals
                .listen(&rx, || None, |(), _| unreachable!())
                .unwrap_err(),
            CANCELLED
        );
        assert!(signals.stop.load(Ordering::Acquire));
        assert!(tx.send(Ok(Zeroizing::new("discard".into()))).is_err());

        let (handle, _tx) = QuickDictation::channel();
        let signals = handle.signals.clone();
        let result = signals.transcribe(&[0.25; 320], Prefs::default(), |_, cancel| {
            drop(handle);
            assert!(cancel.load(Ordering::Acquire));
            Ok("[0] discard".into())
        });
        assert_eq!(result.unwrap_err(), CANCELLED);
    }

    #[test]
    fn quick_dictation_is_bounded_by_clock_and_sample_count() {
        let clock = Signals::default();
        assert!(!clock.complete(1, MAX_TIME - Duration::from_millis(1)));
        assert!(clock.complete(1, MAX_TIME));
        let (handle, _) = QuickDictation::channel();
        let (source, rx) = mpsc::channel();
        source.send(MAX_FRAMES + 320).unwrap();
        let pcm = handle
            .signals
            .listen(
                &rx,
                || None,
                |n, pcm| {
                    extend(pcm, std::iter::repeat_n(0.125, n));
                    Ok(())
                },
            )
            .unwrap();
        assert_eq!(pcm.len(), MAX_FRAMES);
        assert!(handle.transcribing());
    }

    #[test]
    fn quick_dictation_failure_or_silence_never_yields_a_partial_draft() {
        let (handle, tx) = QuickDictation::channel();
        let (source, rx) = mpsc::channel();
        source.send(()).unwrap();
        drop(source);
        assert_eq!(
            handle
                .signals
                .listen(
                    &rx,
                    || None,
                    |(), pcm| {
                        extend(pcm, [0.1; 320].into_iter());
                        Ok(())
                    }
                )
                .unwrap_err(),
            GAP
        );
        assert_eq!(
            handle
                .signals
                .listen(&rx, || Some("lost"), |(), _| unreachable!())
                .unwrap_err(),
            "lost"
        );
        for pcm in [&[0.; 320][..], &[1.][..]] {
            let result = handle
                .signals
                .transcribe(pcm, Prefs::default(), |_, _| unreachable!());
            assert_eq!(result.unwrap_err(), NO_SPEECH);
        }
        let result = handle
            .signals
            .transcribe(&[0.1; 320], Prefs::default(), |_, _| {
                Err("internal_info".into())
            });
        assert_eq!(result.unwrap_err(), OFFLINE_ERROR);
        drop(tx);
        assert_eq!(handle.poll().unwrap().unwrap_err(), OFFLINE_ERROR);
        assert!(handle.poll().is_none());
    }

    #[test]
    #[ignore = "requires CMSPARK_TEST_WHISPER_GGML and a short CMSPARK_SYNTHETIC_WAV"]
    fn quick_dictation_real_whisper_uses_only_synthetic_pcm() {
        let model = PathBuf::from(std::env::var_os("CMSPARK_TEST_WHISPER_GGML").unwrap());
        let wav = PathBuf::from(std::env::var_os("CMSPARK_SYNTHETIC_WAV").unwrap());
        let signals = Signals::default();
        let mut pcm = Pcm::default();
        transcription::decode(&wav, &signals.cancel, |at, samples| {
            assert_eq!(at, pcm.len());
            assert!(at + samples.len() <= MAX_FRAMES);
            pcm.extend_from_slice(samples);
            Ok(())
        })
        .unwrap();
        let mut engine = Captioner::open(&model, &signals.stop).unwrap();
        let text = signals
            .transcribe(&pcm, Prefs::default(), |samples, stop| {
                engine.dictate(samples, stop, "auto")
            })
            .unwrap();
        assert!(!text.trim().is_empty() && !text.contains("] "));
    }
}
