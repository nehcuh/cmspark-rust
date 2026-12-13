//! Output-only CPAL stream. The callback never waits or reads files.
use super::super::*;
use super::{Mixer, Packet};
use cpal::{
    FromSample, SampleFormat, SizedSample,
    traits::{DeviceTrait, HostTrait, StreamTrait},
};
use std::sync::mpsc::{Receiver, RecvTimeoutError, SyncSender, sync_channel};

struct State {
    failed: AtomicBool,
    running: AtomicBool,
}

pub(crate) struct Device {
    stream: cpal::Stream,
    state: Arc<State>,
    data: SyncSender<Packet>,
    acks: Receiver<(usize, Duration)>,
    started: bool,
    tail: Duration,
}

fn output<T: SizedSample + FromSample<f32>>(
    device: &cpal::Device,
    config: cpal::StreamConfig,
    mut mixer: Mixer,
    state: Arc<State>,
) -> Result<cpal::Stream> {
    let failed = state.clone();
    device
        .build_output_stream::<T, _, _>(
            config,
            move |data, info| {
                if !state.running.load(Ordering::Acquire) || state.failed.load(Ordering::Acquire) {
                    data.fill(T::EQUILIBRIUM);
                    return;
                }
                let stamp = info.timestamp();
                let latency = stamp.playback.saturating_duration_since(stamp.callback);
                if !mixer.fill(data, latency) {
                    data.fill(T::EQUILIBRIUM);
                    state.failed.store(true, Ordering::Release);
                }
            },
            move |err| {
                if err.kind() != cpal::ErrorKind::RealtimeDenied {
                    failed.failed.store(true, Ordering::Release);
                }
            },
            Some(STALL),
        )
        .map_err(|_| FAILED.into())
}

impl Output for Device {
    fn open() -> Result<Self> {
        let device = cpal::default_host().default_output_device().ok_or(FAILED)?;
        let cfg = device.default_output_config().map_err(|_| FAILED)?;
        let (data, rx) = sync_channel(BUFFERS);
        let (played, acks) = sync_channel(BUFFERS);
        let mixer = Mixer::new(
            cfg.sample_rate() as usize,
            cfg.channels() as usize,
            rx,
            played,
        )?;
        let state = Arc::new(State {
            failed: AtomicBool::new(false),
            running: AtomicBool::new(false),
        });
        let stream = match cfg.sample_format() {
            SampleFormat::F32 => output::<f32>(&device, cfg.config(), mixer, state.clone()),
            SampleFormat::F64 => output::<f64>(&device, cfg.config(), mixer, state.clone()),
            SampleFormat::I16 => output::<i16>(&device, cfg.config(), mixer, state.clone()),
            SampleFormat::I24 => output::<cpal::I24>(&device, cfg.config(), mixer, state.clone()),
            SampleFormat::I32 => output::<i32>(&device, cfg.config(), mixer, state.clone()),
            SampleFormat::U16 => output::<u16>(&device, cfg.config(), mixer, state.clone()),
            SampleFormat::U8 => output::<u8>(&device, cfg.config(), mixer, state.clone()),
            _ => return Err(FAILED.into()),
        }?;
        Ok(Self {
            stream,
            state,
            data,
            acks,
            started: false,
            tail: Duration::ZERO,
        })
    }
    fn enqueue(&mut self, pcm: &[u8]) -> Result<()> {
        self.data
            .try_send(Packet::from_bytes(pcm)?)
            .map_err(|_| FAILED.into())
    }
    fn start(&mut self) -> Result<()> {
        if self.state.failed.load(Ordering::Acquire) {
            return Err(FAILED.into());
        }
        if !self.started {
            self.stream.play().map_err(|_| FAILED)?;
            self.started = true;
        }
        self.state.running.store(true, Ordering::Release);
        Ok(())
    }
    fn pause(&mut self) -> Result<()> {
        // Some devices lack hardware pause. Preserve the exact read cursor
        // while supplying silence until the next explicit resume.
        self.state.running.store(false, Ordering::Release);
        Ok(())
    }
    fn consumed(&mut self) -> Result<Option<usize>> {
        if self.state.failed.load(Ordering::Acquire) {
            return Err(FAILED.into());
        }
        match self.acks.recv_timeout(POLL) {
            Ok((frames, tail)) => {
                self.tail = tail;
                Ok(Some(frames))
            }
            Err(RecvTimeoutError::Timeout) => Ok(None),
            Err(RecvTimeoutError::Disconnected) => Err(FAILED.into()),
        }
    }
    fn finish(&mut self, stop: &AtomicBool) -> Result<()> {
        if self.tail > STALL {
            return Err(FAILED.into());
        }
        let began = Instant::now();
        while !stop.load(Ordering::Acquire) && began.elapsed() < self.tail {
            if self.state.failed.load(Ordering::Acquire) {
                return Err(FAILED.into());
            }
            std::thread::sleep(POLL.min(self.tail.saturating_sub(began.elapsed())));
        }
        Ok(())
    }
}
impl Drop for Device {
    fn drop(&mut self) {
        self.state.running.store(false, Ordering::Release);
    }
}
