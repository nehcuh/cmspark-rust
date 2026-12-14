//! An explicitly approved default-input recording. The callback only
//! downmixes into fixed blocks. The runtime worker owns the private file,
//! holds an exclusive device lease and checkpoints the RIFF length.
use super::{CANCELLED, LIMIT, MAX_CAPTURE, POLL, SAVE_ERROR, STARTUP, user_stop};
use crate::store::jobs::extension::media::Microphone;
use cpal::{FromSample, Sample};
use std::{
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU8, Ordering},
        mpsc::{self, Receiver, RecvTimeoutError, SyncSender},
    },
    time::{Duration, Instant},
};

#[cfg(not(test))]
mod device;
#[cfg(test)]
mod tests;

#[cfg(windows)]
const PERMISSION: &str =
    "麦克风访问被拒绝。请在 Windows 设置的「麦克风」隐私页允许桌面应用访问，再重新确认录音。";
#[cfg(not(windows))]
const PERMISSION: &str = "麦克风访问被拒绝。请检查桌面隐私权限和音频输入权限，再重新确认录音。";
const INPUT: &str = "默认录音设备不可用。请检查默认输入、音频服务和系统麦克风权限，再重试。";
const BUSY: &str = "麦克风正被占用。请先结束其他应用的独占录音，再重试。";
const DISCONNECTED: &str = "录音设备已断开或切换。请确认默认输入后重新开始录音。";
const GAP: &str = "录音断流或处理超时。请检查输入设备后重试。";
const FORMAT: &str = "请选择单声道或双声道、8–96 kHz 的默认录音设备。";
const STALL: Duration = Duration::from_secs(3);
const BLOCK: usize = 2048;
const DEPTH: usize = 128;

// Preserve the first device failure across the callback boundary, without
// retaining backend messages (which may contain device names or paths).
#[derive(Clone, Copy, PartialEq, Eq)]
struct Failure(u8);
impl Failure {
    const GAP: Self = Self(1);
    const DENIED: Self = Self(2);
    const BUSY: Self = Self(3);
    const LOST: Self = Self(4);
    const FORMAT: Self = Self(5);
    const HOST: Self = Self(6);
    fn classify(error: &cpal::Error) -> Self {
        use cpal::ErrorKind::*;
        match error.kind() {
            PermissionDenied => Self::DENIED,
            DeviceBusy => Self::BUSY,
            DeviceNotAvailable | DeviceChanged | StreamInvalidated => Self::LOST,
            UnsupportedConfig => Self::FORMAT,
            HostUnavailable => Self::HOST,
            // CPAL 0.18.2 WASAPI preserves E_ACCESSDENIED as the signed
            // HRESULT in io::Error's numeric suffix on BackendError.
            #[cfg(windows)]
            BackendError
                if error
                    .message()
                    .is_some_and(|m| m.ends_with("(os error -2147024891)")) =>
            {
                Self::DENIED
            }
            _ => Self::GAP,
        }
    }

    fn message(self) -> &'static str {
        match self {
            Self::DENIED => PERMISSION,
            Self::BUSY => BUSY,
            Self::LOST => DISCONNECTED,
            Self::FORMAT => FORMAT,
            Self::HOST => INPUT,
            _ => GAP,
        }
    }
}

#[derive(Default)]
struct Fault(AtomicU8);
impl Fault {
    fn set(&self, cause: Failure) {
        let _ = self
            .0
            .compare_exchange(0, cause.0, Ordering::Release, Ordering::Relaxed);
    }
    fn get(&self) -> Option<Failure> {
        let n = self.0.load(Ordering::Acquire);
        (n != 0).then_some(Failure(n))
    }
}

struct Packet {
    bytes: [u8; BLOCK * 2],
    len: usize,
}
struct Sender {
    tx: SyncSender<Packet>,
    failed: Arc<Fault>,
    stop: Arc<AtomicBool>,
}
struct Input {
    rx: Receiver<Packet>,
    failed: Arc<Fault>,
    rate: u32,
}

fn pipe(rate: u32, stop: Arc<AtomicBool>) -> Result<(Input, Sender), String> {
    if !(8_000..=96_000).contains(&rate) {
        return Err(FORMAT.into());
    }
    let (tx, rx) = mpsc::sync_channel(DEPTH);
    let failed = Arc::new(Fault::default());
    Ok((
        Input {
            rx,
            rate,
            failed: failed.clone(),
        },
        Sender { tx, failed, stop },
    ))
}

impl Sender {
    fn push<T: Sample>(&self, samples: &[T], channels: usize)
    where
        f32: FromSample<T>,
    {
        if !matches!(channels, 1 | 2) || !samples.len().is_multiple_of(channels) {
            self.failed.set(Failure::GAP);
            return;
        }
        for input in samples.chunks(BLOCK * channels) {
            if self.stop.load(Ordering::Acquire) || self.failed.get().is_some() {
                return;
            }
            let mut packet = Packet {
                bytes: [0; BLOCK * 2],
                len: 0,
            };
            for frame in input.chunks_exact(channels) {
                let sample =
                    frame.iter().map(|s| f32::from_sample(*s)).sum::<f32>() / channels as f32;
                if !sample.is_finite() {
                    self.failed.set(Failure::GAP);
                    return;
                }
                let pcm = (sample * 32768.).round() as i16;
                packet.bytes[packet.len..packet.len + 2].copy_from_slice(&pcm.to_le_bytes());
                packet.len += 2;
            }
            if self.tx.try_send(packet).is_err() {
                self.failed.set(Failure::GAP);
                return;
            }
        }
    }
}

struct Capture {
    file: Microphone,
    rate: u32,
    frames: u64,
    pending: Vec<u8>,
}
impl Capture {
    fn push(&mut self, packet: &Packet) -> Result<(), String> {
        let total = self.frames + packet.len as u64 / 2;
        if total > MAX_CAPTURE.as_secs() * u64::from(self.rate) {
            return Err(LIMIT.into());
        }
        self.pending.extend_from_slice(&packet.bytes[..packet.len]);
        if self.frames == 0 || self.pending.len() >= self.rate as usize * 2 {
            self.flush()?;
        }
        self.frames = total;
        Ok(())
    }
    fn flush(&mut self) -> Result<(), String> {
        if !self.pending.is_empty() {
            self.file
                .checkpoint(self.rate, &self.pending)
                .map_err(|_| SAVE_ERROR)?;
            self.pending.clear();
        }
        Ok(())
    }
}

fn save(
    file: Microphone,
    stop: &AtomicBool,
    ready: impl FnOnce(),
    captions: Option<super::Live>,
    input: Input,
    stream: impl Sized,
) -> Result<(), String> {
    let mut capture = Capture {
        file,
        rate: input.rate,
        frames: 0,
        pending: Vec::with_capacity(input.rate as usize * 2 + BLOCK * 2),
    };
    let mut subtitles = captions
        .and_then(|c| super::live::Session::start(c, false))
        .map(|session| (session, crate::transcription::PcmClock::new(input.rate)));
    let mut ready = Some(ready);
    let mut started = Instant::now();
    let mut last = started;
    let result = loop {
        if input.failed.get().is_some() {
            break Err(GAP.to_owned());
        }
        match user_stop(started.elapsed(), stop) {
            Err(e) => break Err(e),
            Ok(true) if ready.is_some() => break Err(CANCELLED.into()),
            Ok(true) => break Ok(()),
            _ => {}
        }
        if ready.is_some() && started.elapsed() >= STARTUP {
            break Err(INPUT.into());
        }
        if ready.is_none() && last.elapsed() >= STALL {
            break Err(GAP.into());
        }
        match input.rx.recv_timeout(POLL) {
            Ok(packet) => {
                if ready.is_some() && stop.load(Ordering::Acquire) {
                    break Err(CANCELLED.into());
                }
                last = Instant::now();
                if let Err(e) = capture.push(&packet) {
                    break Err(e);
                }
                if let Some((session, clock)) = &mut subtitles {
                    session
                        .sink
                        .push_portable(clock, &packet.bytes[..packet.len]);
                }
                if let Some(signal) = ready.take() {
                    started = last;
                    signal();
                }
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => break Err(GAP.into()),
        }
    };
    // Drop the input before finishing the file. No device or callback outlives
    // a normal receipt. Keep a valid prefix on device loss, marked as error.
    drop(stream);
    drop(subtitles);
    let failed = input.failed.get().map(Failure::message);
    if ready.is_some() {
        if let Some(reason) = failed {
            return Err(reason.into());
        }
        return result;
    }
    let mut result = result;
    if result.is_ok() || result.as_ref().err().map(String::as_str) == Some(GAP) {
        for packet in input.rx.try_iter() {
            if let Err(e) = capture.push(&packet) {
                result = Err(e);
                break;
            }
        }
    }
    if result.as_ref().err().map(String::as_str) != Some(SAVE_ERROR) {
        capture.flush()?;
    }
    capture.file.check().map_err(|_| SAVE_ERROR)?;
    if (result.is_ok() || result.as_ref().err().map(String::as_str) == Some(GAP))
        && let Some(reason) = failed
    {
        result = Err(reason.into());
    }
    result.map_err(|e| format!("{e}已保留之前的片段，请在文件夹中核对。"))
}

fn open(stop: Arc<AtomicBool>) -> Result<(Input, impl Sized), String> {
    if stop.load(Ordering::Acquire) {
        return Err(CANCELLED.into());
    }
    #[cfg(not(test))]
    let pair = device::open(stop)?;
    #[cfg(test)]
    let pair = tests::synthetic(stop)?;
    Ok(pair)
}

pub(super) fn dictate(
    signals: &super::dictation::Signals,
) -> Result<super::dictation::Pcm, String> {
    let (input, stream) = open(signals.stop.clone())?;
    let mut clock = crate::transcription::PcmClock::new(input.rate);
    let mut append = |packet: Packet, pcm: &mut super::dictation::Pcm| {
        clock.push(&packet.bytes[..packet.len], |_, block| {
            super::dictation::extend(pcm, block.into_iter())
        });
        Ok(())
    };
    let captured = signals.listen(
        &input.rx,
        || input.failed.get().map(Failure::message),
        &mut append,
    );
    drop(stream);
    if let Some(reason) = input.failed.get() {
        return Err(reason.message().into());
    }
    let mut pcm = captured?;
    for packet in input.rx.try_iter() {
        append(packet, &mut pcm)?;
    }
    super::dictation::extend(&mut pcm, clock.finish().into_iter());
    Ok(pcm)
}

pub(super) fn record(
    path: &Path,
    stop: Arc<AtomicBool>,
    ready: impl FnOnce(),
    captions: Option<super::Live>,
) -> Result<(), String> {
    let _permit = super::Permit::acquire(&stop)?;
    let file = Microphone::open(path).map_err(|_| SAVE_ERROR)?;
    let (input, stream) = open(stop.clone())?;
    save(file, &stop, ready, captions, input, stream)
}
