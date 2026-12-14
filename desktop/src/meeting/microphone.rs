//! Core Audio converts the current default microphone directly to our mono PCM contract.
use super::{CANCELLED, LIMIT, MAX_CAPTURE, POLL, SAVE_ERROR, STARTUP};
use crate::transcription::pcm_header as header;
use block2::RcBlock;
use dispatch2::DispatchQueue;
use objc2::runtime::Bool;
use objc2_audio_toolbox::{
    AudioQueueAllocateBuffer, AudioQueueBufferRef, AudioQueueDispose, AudioQueueEnqueueBuffer,
    AudioQueueNewInputWithDispatchQueue, AudioQueueRef, AudioQueueStart, AudioQueueStop,
};
use objc2_av_foundation::{AVAuthorizationStatus, AVCaptureDevice, AVMediaTypeAudio};
use objc2_core_audio_types::{
    AudioStreamBasicDescription, AudioStreamPacketDescription, AudioTimeStamp, AudioTimeStampFlags,
    kAudioFormatFlagIsPacked, kAudioFormatFlagIsSignedInteger, kAudioFormatLinearPCM,
};
use objc2_foundation::{NSBundle, ns_string};
use std::{
    fs::File,
    io::{self, Write},
    os::unix::fs::FileExt,
    path::Path,
    ptr::{NonNull, null, null_mut},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, RecvTimeoutError},
    },
    time::{Duration, Instant},
};

const RATE: u32 = 16_000;
const BLOCK_BYTES: usize = 640 * 2;
const MAX_BYTES: u32 = MAX_CAPTURE.as_secs() as u32 * RATE * 2;
const INPUT_ERROR: &str = "无法获取麦克风声音，请检查输入设备和权限。";
const MIC_DENIED: &str = "麦克风未获授权。请在系统设置的「隐私与安全性 → 麦克风」中允许访问。";
const GAP: &str = "麦克风输入中断，录音可能不完整。";

pub(super) fn request_access(stop: &AtomicBool) -> Result<(), String> {
    // macOS terminates processes requesting capture without an explicit purpose string.
    if NSBundle::mainBundle()
        .objectForInfoDictionaryKey(ns_string!("NSMicrophoneUsageDescription"))
        .is_none()
    {
        return Err("请从签名应用中启动麦克风录制。".into());
    }
    // SAFETY: the immutable AVMediaTypeAudio constant is owned by AVFoundation.
    let audio = unsafe { AVMediaTypeAudio }.ok_or(INPUT_ERROR)?;
    match unsafe { AVCaptureDevice::authorizationStatusForMediaType(audio) } {
        AVAuthorizationStatus::Authorized => return Ok(()),
        AVAuthorizationStatus::NotDetermined => {}
        _ => return Err(MIC_DENIED.into()),
    }
    let (tx, rx) = mpsc::channel();
    // The OS may reply after cancellation. Only this attempt's sender survives.
    let callback = RcBlock::new(move |ok: Bool| {
        let _ = tx.send(ok.as_bool());
    });
    unsafe { AVCaptureDevice::requestAccessForMediaType_completionHandler(audio, &callback) };
    let start = Instant::now();
    while start.elapsed() < STARTUP {
        if stop.load(Ordering::Acquire) {
            return Err(CANCELLED.into());
        }
        match rx.recv_timeout(POLL) {
            Ok(true) => return Ok(()),
            Ok(false) => return Err(MIC_DENIED.into()),
            Err(RecvTimeoutError::Disconnected) => return Err(INPUT_ERROR.into()),
            Err(RecvTimeoutError::Timeout) => {}
        }
    }
    Err("麦克风授权等待超时，请确认权限后重试。".into())
}

struct Wav {
    file: File,
    bytes: u32,
    checkpoint: u32,
}

impl Wav {
    fn prepare(path: &Path) -> io::Result<(Self, tempfile::TempPath)> {
        let (mut file, temp) = tempfile::Builder::new()
            .prefix(".capture-")
            .tempfile_in(path.parent().ok_or(io::ErrorKind::InvalidInput)?)?
            .into_parts();
        file.write_all(&header(0))?;
        Ok((
            Self {
                file,
                bytes: 0,
                checkpoint: 0,
            },
            temp,
        ))
    }

    fn push(&mut self, data: &[u8]) -> Result<(), String> {
        if data.is_empty() || !data.len().is_multiple_of(2) {
            return Err(GAP.into());
        }
        if data.len() > (MAX_BYTES - self.bytes) as usize {
            return Err(LIMIT.into());
        }
        self.file.write_all(data).map_err(|_| SAVE_ERROR)?;
        self.bytes += data.len() as u32;
        // Even if the process is lost, the previous checkpoint describes a decodable prefix.
        if self.checkpoint == 0 || self.bytes - self.checkpoint >= RATE * 2 {
            self.commit()?;
        }
        Ok(())
    }

    fn commit(&mut self) -> Result<(), String> {
        self.file
            .write_all_at(&header(self.bytes), 0)
            .map_err(|_| SAVE_ERROR)?;
        self.checkpoint = self.bytes;
        Ok(())
    }

    fn finish(mut self, path: &Path) -> Result<(), String> {
        // A failed write_all may have written part of a sample. Retain only
        // complete frames already accounted for by the WAV header.
        self.file
            .set_len(44 + u64::from(self.bytes))
            .map_err(|_| SAVE_ERROR)?;
        self.commit()?;
        super::seal(&self.file, path)?;
        if self.bytes == 0 {
            return Err(INPUT_ERROR.into());
        }
        Ok(())
    }
}

// Fixed-size messages cross from the serial Core Audio callback to the file writer.
// No file I/O, blocking channel send or unbounded backlog on the callback queue.
struct Chunk {
    data: [u8; BLOCK_BYTES],
    len: usize,
    sample_time: Option<f64>,
}

impl Chunk {
    fn samples(&self, next: &mut Option<f64>) -> Result<&[u8], String> {
        if self.len == 0 || self.len > BLOCK_BYTES || !self.len.is_multiple_of(2) {
            return Err(GAP.into());
        }
        if let Some(start) = self.sample_time
            && (!start.is_finite() || next.is_some_and(|t| (start - t).abs() > 0.5))
        {
            return Err(GAP.into());
        }
        *next = self.sample_time.map(|s| s + (self.len / 2) as f64);
        Ok(&self.data[..self.len])
    }

    fn dictate(
        &self,
        next: &mut Option<f64>,
        pcm: &mut super::dictation::Pcm,
    ) -> Result<(), String> {
        let bytes = self.samples(next)?;
        super::dictation::extend(
            pcm,
            bytes
                .as_chunks::<2>()
                .0
                .iter()
                .map(|b| i16::from_le_bytes(*b) as f32 / 32768.),
        );
        Ok(())
    }
}

struct Input {
    queue: AudioQueueRef,
    closing: Arc<AtomicBool>,
    failed: Arc<AtomicBool>,
    callbacks: dispatch2::DispatchRetained<DispatchQueue>,
    rx: Receiver<Chunk>,
}

impl Input {
    fn open() -> Result<Self, String> {
        let mut format = AudioStreamBasicDescription {
            mSampleRate: RATE as f64,
            mFormatID: kAudioFormatLinearPCM,
            mFormatFlags: kAudioFormatFlagIsPacked | kAudioFormatFlagIsSignedInteger,
            mBytesPerPacket: 2,
            mFramesPerPacket: 1,
            mBytesPerFrame: 2,
            mChannelsPerFrame: 1,
            mBitsPerChannel: 16,
            mReserved: 0,
        };
        let (tx, rx) = mpsc::sync_channel(8);
        let closing = Arc::new(AtomicBool::new(false));
        let failed = Arc::new(AtomicBool::new(false));
        let (ended, lost) = (closing.clone(), failed.clone());
        let callbacks = DispatchQueue::new("io.cmspark.native.microphone", None);
        let callback = RcBlock::new(
            move |queue: AudioQueueRef,
                  ptr: AudioQueueBufferRef,
                  timestamp: NonNull<AudioTimeStamp>,
                  _: u32,
                  _: *const AudioStreamPacketDescription| {
                if lost.load(Ordering::Acquire) {
                    return;
                }
                // SAFETY: the queue lends a filled input buffer and its timestamp for this
                // callback. Finish copying and release every borrow before re-enqueuing it.
                let Some(buf) = (unsafe { ptr.as_ref() }) else {
                    lost.store(true, Ordering::Release);
                    return;
                };
                let len = buf.mAudioDataByteSize as usize;
                if len > BLOCK_BYTES
                    || len > buf.mAudioDataBytesCapacity as usize
                    || !len.is_multiple_of(2)
                {
                    lost.store(true, Ordering::Release);
                    return;
                }
                if len > 0 {
                    let stamp = unsafe { timestamp.as_ref() };
                    let sample_time = stamp
                        .mFlags
                        .contains(AudioTimeStampFlags::SampleTimeValid)
                        .then_some(stamp.mSampleTime);
                    let mut data = [0; BLOCK_BYTES];
                    data[..len].copy_from_slice(unsafe {
                        std::slice::from_raw_parts(buf.mAudioData.cast::<u8>().as_ptr(), len)
                    });
                    if tx
                        .try_send(Chunk {
                            data,
                            len,
                            sample_time,
                        })
                        .is_err()
                    {
                        lost.store(true, Ordering::Release);
                        return;
                    }
                }
                if !ended.load(Ordering::Acquire)
                    && unsafe { AudioQueueEnqueueBuffer(queue, ptr, 0, null()) } != 0
                    && !ended.load(Ordering::Acquire)
                {
                    lost.store(true, Ordering::Release);
                }
            },
        );
        let mut queue = null_mut();
        // SAFETY: the queue retains its block, which owns all callback state.
        // The format is copied during creation and the queue owns the buffers.
        let status = unsafe {
            AudioQueueNewInputWithDispatchQueue(
                NonNull::from(&mut queue),
                NonNull::from(&mut format),
                0,
                &callbacks,
                RcBlock::as_ptr(&callback),
            )
        };
        if status != 0 || queue.is_null() {
            return Err(INPUT_ERROR.into());
        }
        let input = Self {
            queue,
            closing,
            failed,
            callbacks,
            rx,
        };
        for _ in 0..3 {
            let mut buffer = null_mut();
            if unsafe {
                AudioQueueAllocateBuffer(queue, BLOCK_BYTES as u32, NonNull::from(&mut buffer))
            } != 0
                || buffer.is_null()
                || unsafe { AudioQueueEnqueueBuffer(queue, buffer, 0, null()) } != 0
            {
                return Err(INPUT_ERROR.into());
            }
        }
        Ok(input)
    }

    fn start(stop: &AtomicBool) -> Result<Self, String> {
        let input = Self::open()?;
        if stop.load(Ordering::Acquire) {
            return Err(CANCELLED.into());
        }
        // SAFETY: a live, configured queue owned exclusively by this worker.
        if unsafe { AudioQueueStart(input.queue, null()) } != 0 {
            return Err(INPUT_ERROR.into());
        }
        Ok(input)
    }

    fn close(&mut self) -> Result<(), String> {
        self.closing.store(true, Ordering::Release);
        // Stop synchronously, then fence callbacks before disposing their buffers.
        let stopped = unsafe { AudioQueueStop(self.queue, true) };
        self.callbacks.exec_sync(|| {});
        let disposed = unsafe { AudioQueueDispose(self.queue, true) };
        self.queue = null_mut();
        if stopped != 0 || disposed != 0 || self.failed.load(Ordering::Acquire) {
            return Err(GAP.into());
        }
        Ok(())
    }
}

impl Drop for Input {
    fn drop(&mut self) {
        if !self.queue.is_null() {
            let _ = self.close();
        }
    }
}

#[derive(Default)]
struct Writer {
    wav: Option<Wav>,
    next_sample: Option<f64>,
}

impl Writer {
    /// Recover only a short, precisely measured positive hole on the same
    /// capture clock. The live preview flags the gap. Do not concatenate
    /// speech across missing time, adopt another device, or infer wall time.
    fn append_live(
        &mut self,
        path: &Path,
        chunk: Chunk,
        stop: &AtomicBool,
        sink: &super::live::Sink,
    ) -> Result<(), String> {
        if chunk.len == 0 || chunk.len > BLOCK_BYTES || !chunk.len.is_multiple_of(2) {
            return Err(GAP.into());
        }
        if let (Some(next), Some(start), Some(wav)) =
            (self.next_sample, chunk.sample_time, self.wav.as_mut())
        {
            let gap = start - next;
            if gap.fract() == 0. && (1.0..RATE as f64).contains(&gap) {
                let pad = vec![0; gap as usize * 2];
                wav.push(&pad)?;
                self.next_sample = Some(start);
                sink.skipped();
            }
        }
        let at = self.wav.as_ref().map_or(0, |wav| wav.bytes as usize / 2);
        let bytes = chunk.data;
        let len = chunk.len;
        self.append(path, chunk, stop)?;
        sink.begin();
        sink.push_mic(at, &bytes[..len]);
        Ok(())
    }

    fn append(&mut self, path: &Path, chunk: Chunk, stop: &AtomicBool) -> Result<(), String> {
        let data = chunk.samples(&mut self.next_sample)?;
        if let Some(wav) = self.wav.as_mut() {
            return wav.push(data);
        }
        // A stop may have arrived during recv_timeout. Publish only a
        // checkpointed first block and leave no header-only file on failure.
        let (mut wav, temp) = Wav::prepare(path).map_err(|_| SAVE_ERROR)?;
        wav.push(data)?;
        if stop.load(Ordering::Acquire) {
            return Err(CANCELLED.into());
        }
        temp.persist_noclobber(path).map_err(|_| SAVE_ERROR)?;
        self.wav = Some(wav);
        Ok(())
    }

    fn finish(self, path: &Path, result: Result<(), String>) -> Result<(), String> {
        let Some(wav) = self.wav else {
            return result.and(Err(CANCELLED.into()));
        };
        wav.finish(path)?;
        result.map_err(|err| super::partial(&err))
    }
}

pub(super) fn dictate(
    signals: &super::dictation::Signals,
) -> Result<super::dictation::Pcm, String> {
    request_access(&signals.stop)?;
    let mut input = Input::start(&signals.stop)?;
    let mut next = None;
    let captured = signals.listen(
        &input.rx,
        || input.failed.load(Ordering::Acquire).then_some(GAP),
        |chunk, pcm| chunk.dictate(&mut next, pcm),
    );
    input.close()?;
    let mut pcm = captured?;
    for chunk in input.rx.try_iter() {
        chunk.dictate(&mut next, &mut pcm)?;
    }
    Ok(pcm)
}

pub(super) fn capture(
    path: &Path,
    stop: &AtomicBool,
    ready: impl FnOnce(),
    captions: Option<&super::live::Sink>,
) -> Result<(), String> {
    let mut input = Input::start(stop)?;
    let started = Instant::now();
    let mut last = started;
    let mut writer = Writer::default();
    let mut ready = Some(ready);
    let result = (|| {
        loop {
            if input.failed.load(Ordering::Acquire) {
                return Err(GAP.to_owned());
            }
            if super::user_stop(started.elapsed(), stop)? {
                return Ok(());
            }
            let idle = if ready.is_some() {
                STARTUP
            } else {
                Duration::from_secs(10)
            };
            if last.elapsed() >= idle {
                return Err(GAP.into());
            }
            match input.rx.recv_timeout(POLL) {
                Ok(chunk) => {
                    if let Some(sink) = captions {
                        writer.append_live(path, chunk, stop, sink)?;
                    } else {
                        writer.append(path, chunk, stop)?;
                    }
                    last = Instant::now();
                    if let Some(callback) = ready.take() {
                        callback();
                    }
                }
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => return Err(INPUT_ERROR.into()),
            }
        }
    })();
    let closed = input.close();
    let flushed = if result.is_ok() && ready.is_none() {
        input.rx.try_iter().try_for_each(|chunk| match captions {
            Some(sink) => writer.append_live(path, chunk, stop, sink),
            None => writer.append(path, chunk, stop),
        })
    } else {
        Ok(())
    };
    writer.finish(path, result.and(closed).and(flushed))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, os::unix::fs::PermissionsExt};

    fn chunk(sample_time: f64) -> Chunk {
        let mut data = [0; BLOCK_BYTES];
        for (n, pair) in data.as_chunks_mut::<2>().0.iter_mut().enumerate() {
            pair.copy_from_slice(&(n as i16 - 320).to_le_bytes());
        }
        Chunk {
            data,
            len: BLOCK_BYTES,
            sample_time: Some(sample_time),
        }
    }

    #[test]
    fn quick_dictation_decodes_signed_pcm_and_rejects_missing_frames() {
        let mut pcm = super::super::dictation::Pcm::default();
        let mut next = None;
        chunk(0.).dictate(&mut next, &mut pcm).unwrap();
        chunk(640.).dictate(&mut next, &mut pcm).unwrap();
        assert_eq!(pcm.len(), 1280);
        assert_eq!(pcm[0], -320. / 32768.);
        assert_eq!(pcm[1279], 319. / 32768.);
        for at in [1281., 1279., f64::NAN] {
            assert_eq!(chunk(at).dictate(&mut next, &mut pcm).unwrap_err(), GAP);
        }
        assert_eq!(pcm.len(), 1280);
    }

    #[test]
    fn cancellation_during_the_first_buffer_and_invalid_input_leave_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("cancelled.wav");
        let mut writer = Writer::default();
        assert_eq!(
            writer
                .append(&target, chunk(0.), &AtomicBool::new(true))
                .unwrap_err(),
            CANCELLED
        );
        assert!(writer.wav.is_none());
        for len in [0, 1, BLOCK_BYTES + 1] {
            let mut invalid = chunk(0.);
            invalid.len = len;
            assert!(
                Writer::default()
                    .append(&target, invalid, &AtomicBool::new(false))
                    .is_err()
            );
        }
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 0);
    }

    #[test]
    fn stopped_audio_keeps_a_playable_prefix_without_claiming_success() {
        for cause in [LIMIT, GAP] {
            let dir = tempfile::tempdir().unwrap();
            let target = dir.path().join("partial.wav");
            let mut writer = Writer::default();
            for sample in [0., 640.] {
                writer
                    .append(&target, chunk(sample), &AtomicBool::new(false))
                    .unwrap();
            }
            // Simulate an interrupted third block before its accounting step.
            writer
                .wav
                .as_mut()
                .unwrap()
                .file
                .write_all(&[0xff])
                .unwrap();
            let outcome = writer.finish(&target, Err(cause.into()));
            assert_eq!(outcome.unwrap_err(), super::super::partial(cause));
            let bytes = fs::read(&target).unwrap();
            assert_eq!(&bytes[..44], &header(2 * BLOCK_BYTES as u32));
            assert_eq!(&bytes[44..], &chunk(0.).data.repeat(2));
            assert_eq!(
                fs::metadata(&target).unwrap().permissions().mode() & 0o777,
                0o600
            );
        }
    }

    #[test]
    fn mono_pcm_is_checkpointed_before_stop_and_finalized_without_truncating_samples() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("demo.wav");
        let mut writer = Writer::default();
        for n in 0..27 {
            writer
                .append(&path, chunk(n as f64 * 640.), &AtomicBool::new(false))
                .unwrap();
        }
        let prefix = fs::read(&path).unwrap();
        let size = |bytes: &[u8]| u32::from_le_bytes(bytes[40..44].try_into().unwrap()) as usize;
        assert_eq!(size(&prefix), 26 * BLOCK_BYTES);
        assert!(
            Writer::default()
                .append(&path, chunk(0.), &AtomicBool::new(false))
                .is_err()
        );
        writer.finish(&path, Ok(())).unwrap();
        let wav = fs::read(&path).unwrap();
        assert_eq!(&wav[0..4], b"RIFF");
        assert_eq!(
            u32::from_le_bytes(wav[4..8].try_into().unwrap()) as usize,
            wav.len() - 8
        );
        assert_eq!(&wav[8..16], b"WAVEfmt ");
        assert_eq!(&wav[20..24], &[1, 0, 1, 0]);
        assert_eq!(&wav[24..28], &16_000_u32.to_le_bytes());
        assert_eq!(&wav[28..32], &32_000_u32.to_le_bytes());
        assert_eq!(&wav[32..40], b"\x02\0\x10\0data");
        assert_eq!(size(&wav), 27 * BLOCK_BYTES);
        assert_eq!(wav.len(), 44 + size(&wav));
        assert_eq!(wav[44..], chunk(0.).data.repeat(27));
        assert_eq!(
            fs::metadata(path).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }

    #[test]
    fn live_mic_recovers_measured_subsecond_holes_without_switching_sources() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("gap.wav");
        let stop = AtomicBool::new(false);
        let (live, preview) = crate::meeting::Live::new(dir.path().join("unused"));
        let session = crate::meeting::live::Session::start(live, false).unwrap();
        let mut writer = Writer::default();
        writer
            .append_live(&path, chunk(0.), &stop, &session.sink)
            .unwrap();
        writer
            .append_live(&path, chunk(1280.), &stop, &session.sink)
            .unwrap();
        assert!(preview.display().incomplete);
        for stamp in [1919., 1921.25, 1920. + RATE as f64, f64::INFINITY] {
            assert_eq!(
                writer
                    .append_live(&path, chunk(stamp), &stop, &session.sink)
                    .unwrap_err(),
                GAP
            );
        }
        writer.finish(&path, Ok(())).unwrap();
        let bytes = fs::read(&path).unwrap();
        assert_eq!(&bytes[..44], &header(3 * BLOCK_BYTES as u32));
        assert_eq!(&bytes[44..44 + BLOCK_BYTES], &chunk(0.).data);
        assert_eq!(
            &bytes[44 + BLOCK_BYTES..44 + 2 * BLOCK_BYTES],
            &[0; BLOCK_BYTES]
        );
        assert_eq!(&bytes[44 + 2 * BLOCK_BYTES..], &chunk(1280.).data);
    }

    #[test]
    fn discontinuity_keeps_the_last_intact_prefix() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("gap.wav");
        let mut writer = Writer::default();
        writer
            .append(&path, chunk(0.), &AtomicBool::new(false))
            .unwrap();
        for stamp in [641., 638., f64::NAN] {
            assert_eq!(
                writer
                    .append(&path, chunk(stamp), &AtomicBool::new(false))
                    .unwrap_err(),
                GAP
            );
        }
        drop(writer); // Simulate losing the normal finish path.
        let bytes = fs::read(&path).unwrap();
        assert_eq!(&bytes[..44], &header(BLOCK_BYTES as u32));
        assert_eq!(&bytes[44..], &chunk(0.).data);
    }

    #[test]
    fn empty_partial_or_overlong_pcm_cannot_be_success() {
        let dir = tempfile::tempdir().unwrap();
        let (mut wav, temp) = Wav::prepare(&dir.path().join("empty.wav")).unwrap();
        assert_eq!(wav.push(&[]).unwrap_err(), GAP);
        assert_eq!(wav.push(&[0]).unwrap_err(), GAP);
        assert_eq!(wav.finish(&temp).unwrap_err(), INPUT_ERROR);
        let (mut wav, _temp) = Wav::prepare(&dir.path().join("limit.wav")).unwrap();
        wav.bytes = MAX_BYTES;
        assert_eq!(wav.push(&[0, 0]).unwrap_err(), LIMIT);
    }
}
