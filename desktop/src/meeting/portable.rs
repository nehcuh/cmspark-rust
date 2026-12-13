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
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, RecvTimeoutError, SyncSender},
    },
    time::{Duration, Instant},
};

#[cfg(not(test))]
mod device;
#[cfg(test)]
mod tests;

const INPUT: &str = "默认录音设备不可用，请检查设备和系统麦克风权限。";
const GAP: &str = "输入设备变化、录音断流或处理超时。";
const FORMAT: &str = "请选择单声道或双声道、8–96 kHz 的默认录音设备。";
const STALL: Duration = Duration::from_secs(3);
const BLOCK: usize = 2048;
const DEPTH: usize = 128;

struct Packet {
    bytes: [u8; BLOCK * 2],
    len: usize,
}
struct Sender {
    tx: SyncSender<Packet>,
    failed: Arc<AtomicBool>,
    stop: Arc<AtomicBool>,
}
struct Input {
    rx: Receiver<Packet>,
    failed: Arc<AtomicBool>,
    rate: u32,
}

fn pipe(rate: u32, stop: Arc<AtomicBool>) -> Result<(Input, Sender), String> {
    if !(8_000..=96_000).contains(&rate) {
        return Err(FORMAT.into());
    }
    let (tx, rx) = mpsc::sync_channel(DEPTH);
    let failed = Arc::new(AtomicBool::new(false));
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
            self.failed.store(true, Ordering::Release);
            return;
        }
        for input in samples.chunks(BLOCK * channels) {
            if self.stop.load(Ordering::Acquire) || self.failed.load(Ordering::Acquire) {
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
                    self.failed.store(true, Ordering::Release);
                    return;
                }
                let pcm = (sample * 32768.).round() as i16;
                packet.bytes[packet.len..packet.len + 2].copy_from_slice(&pcm.to_le_bytes());
                packet.len += 2;
            }
            if self.tx.try_send(packet).is_err() {
                self.failed.store(true, Ordering::Release);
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
    fn push(&mut self, packet: Packet) -> Result<(), String> {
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
    input: Input,
    stream: impl Sized,
) -> Result<(), String> {
    let mut capture = Capture {
        file,
        rate: input.rate,
        frames: 0,
        pending: Vec::with_capacity(input.rate as usize * 2 + BLOCK * 2),
    };
    let mut ready = Some(ready);
    let mut started = Instant::now();
    let mut last = started;
    let result = loop {
        if input.failed.load(Ordering::Acquire) {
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
                if let Err(e) = capture.push(packet) {
                    break Err(e);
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
    if ready.is_some() {
        return result;
    }
    let mut result = result;
    if result.is_ok() || result.as_ref().err().map(String::as_str) == Some(GAP) {
        for packet in input.rx.try_iter() {
            if let Err(e) = capture.push(packet) {
                result = Err(e);
                break;
            }
        }
    }
    if result.as_ref().err().map(String::as_str) != Some(SAVE_ERROR) {
        capture.flush()?;
    }
    capture.file.check().map_err(|_| SAVE_ERROR)?;
    if result.is_ok() && input.failed.load(Ordering::Acquire) {
        result = Err(GAP.into());
    }
    result.map_err(|e| format!("{e}已保留之前的片段，请在文件夹中核对。"))
}

pub(super) fn record(
    path: &Path,
    stop: Arc<AtomicBool>,
    ready: impl FnOnce(),
) -> Result<(), String> {
    let _permit = super::Permit::acquire(&stop)?;
    let file = Microphone::open(path).map_err(|_| SAVE_ERROR)?;
    if stop.load(Ordering::Acquire) {
        return Err(CANCELLED.into());
    }
    #[cfg(not(test))]
    let (input, stream) = device::open(stop.clone())?;
    #[cfg(test)]
    let (input, stream) = tests::synthetic(stop.clone())?;
    save(file, &stop, ready, input, stream)
}
