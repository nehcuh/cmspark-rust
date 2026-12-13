//! Chrome MediaRecorder. Parse only local WebM with one Opus track. The
//! decoder backends share timestamps, input checks and exact sample budgets.
use super::{MAX_FRAMES, RATE, Result, TOO_LONG, Windows, check};
use input::Input;
use std::{path::Path, sync::atomic::AtomicBool};
use stream::Stream;

mod clock;
mod header;
mod input;
mod packet;
mod stream;

const BAD: &str = "无法完整读取 WebM，请使用含单条 Opus 音轨的完整会议录音";
const EBML: u32 = 0x1a45_dfa3;
const SEGMENT: u32 = 0x1853_8067;
const CLUSTER: u32 = 0x1f43_b675;
const MAX_MS: usize = MAX_FRAMES * 1000 / RATE;

#[cfg(target_os = "macos")]
mod apple;
#[cfg(target_os = "macos")]
use apple::decode as render;
#[cfg(not(target_os = "macos"))]
mod portable;
#[cfg(not(target_os = "macos"))]
use portable::decode as render;

pub(super) fn decode(
    path: &Path,
    stop: &AtomicBool,
    emit: impl FnMut(usize, &[f32]) -> Result<()>,
) -> Result<()> {
    render(Stream::open(Input::new(path, stop)?)?, stop, emit)
}

// A Windows extension writer pins its file until the recording lease ends.
// Use the exact read-only handle already authenticated by the archive, never
// lower ordinary import or playback sharing requirements to accommodate it.
#[cfg(windows)]
pub(crate) fn validate_pinned(path: &Path, file: std::fs::File, stop: &AtomicBool) -> Result<()> {
    let input = Input::pinned(path, file, stop)?;
    render(Stream::open(input)?, stop, |_, _| Ok(()))
}

// AudioConverter consumes 120 frames of lookahead at 48 kHz. Preserve the
// same time origin on every OS, including Chrome's zero-pre-skip streams.
// With an explicit pre-skip the priming samples are part of that trim.
const PRIMING: usize = 120 / 3;
const TAIL: usize = RATE * 120 / 1000;

struct Output {
    windows: Windows,
    preskip: usize,
    received: usize,
    tail: Vec<f32>,
    adjusted: Vec<f32>,
}

impl Output {
    fn new(stream: &Stream<'_>, consumed: usize) -> Self {
        Self {
            windows: Windows::default(),
            preskip: (stream.header.preskip + 1) / 3,
            received: consumed,
            tail: Vec::with_capacity(TAIL + 4096),
            adjusted: Vec::new(),
        }
    }

    fn push(
        &mut self,
        stream: &mut Stream<'_>,
        samples: &[f32],
        emit: &mut impl FnMut(usize, &[f32]) -> Result<()>,
    ) -> Result<()> {
        let skip = PRIMING.max(self.preskip).saturating_sub(self.received);
        self.received += samples.len();
        if self.received > stream.frames / 3 || samples.iter().any(|x| !x.is_finite()) {
            return Err(BAD.into());
        }
        self.tail
            .extend_from_slice(&samples[skip.min(samples.len())..]);
        // Keep a maximum Opus packet until the stream's end padding is known.
        if self.tail.len() > TAIL {
            let take = self.tail.len() - TAIL;
            let (at, pcm) = stream.clock.present(
                self.received - TAIL,
                self.preskip,
                &self.tail[..take],
                &mut self.adjusted,
            )?;
            self.windows.append(at, pcm, emit)?;
            self.tail.drain(..take);
        }
        Ok(())
    }

    fn finish(
        mut self,
        stream: &mut Stream<'_>,
        stop: &AtomicBool,
        mut emit: impl FnMut(usize, &[f32]) -> Result<()>,
    ) -> Result<()> {
        stream.finish()?;
        let discard = (stream.discard + 1) / 3;
        let keep = self.tail.len().checked_sub(discard).ok_or(BAD)?;
        if self.received != stream.frames / 3
            || self.received <= PRIMING.max(self.preskip) + discard
        {
            return Err(BAD.into());
        }
        let (at, pcm) = stream.clock.present(
            self.received - discard,
            self.preskip,
            &self.tail[..keep],
            &mut self.adjusted,
        )?;
        self.windows.append(at, pcm, &mut emit)?;
        if !self.windows.pcm.is_empty() {
            check(stop)?;
            emit(self.windows.start, &self.windows.pcm)?;
        }
        stream.finish()
    }
}

#[cfg(test)]
mod tests;
