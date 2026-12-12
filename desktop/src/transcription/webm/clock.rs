//! Reconcile the Opus sample clock with WebM's millisecond timestamps.
//! AudioConverter reads ahead. Only apply a timestamp correction after the
//! corresponding decoded sample has reached the output.
use super::{BAD, Result};
use std::collections::VecDeque;

#[derive(Default)]
pub(super) struct Clock {
    pub first_ms: Option<usize>,
    pub last_count: usize,
    last_pts: usize,
    // Possible timeline origins, in thousandths of a 48 kHz frame.
    low: i64,
    high: i64,
    phase: i64,
    // Decoder positions and their presentation origins at 16 kHz.
    pending: VecDeque<(usize, isize)>,
    origin: isize,
}

impl Clock {
    fn target(&self) -> isize {
        (self.phase + 1500).div_euclid(3000) as isize
    }

    pub fn observe(&mut self, ms: usize, frames: usize, count: usize, chrome: bool) -> Result<()> {
        let pts = ms * 48;
        let measured = (pts as i64 - frames as i64) * 1000;
        if self.first_ms.is_none() {
            self.first_ms = Some(ms);
            self.low = measured;
            self.high = measured;
            self.phase = measured;
            self.origin = self.target();
        } else {
            // Quantization is not drift. Allow one Web Audio render quantum
            // plus EBML rounding on Chrome's zero-delay 20/60 ms packets.
            let jitter = if chrome && matches!(self.last_count, 960 | 2880) {
                128 + 48
            } else {
                48
            };
            if pts <= self.last_pts || pts.abs_diff(self.last_pts + self.last_count) > jitter {
                return Err(BAD.into());
            }
            // Keep all past observations in the bound. A per-packet tolerance
            // alone would admit a 1 ms loss on *every* 20 ms packet. Limit
            // sustained drift to 1 ms/s (1000 ppm) in either direction.
            let step = self.last_count as i64;
            let radius = jitter as i64 * 1000;
            self.low = (self.low - step).max(measured - radius);
            self.high = (self.high + step).min(measured + radius);
            if self.low > self.high {
                return Err(BAD.into());
            }
            let old = self.target();
            let required = self.phase.clamp(self.low, self.high);
            self.phase += (required - self.phase).clamp(-step, step);
            let next = self.target();
            if next != old {
                // Bound read-ahead independently of meeting duration.
                if self.pending.len() >= 256 {
                    return Err(BAD.into());
                }
                self.pending.push_back((frames / 3, next));
            }
        }
        self.last_count = count;
        self.last_pts = pts;
        Ok(())
    }

    pub fn end(&self, samples: usize) -> Result<usize> {
        samples
            .checked_add_signed(self.target() * 3)
            .ok_or_else(|| BAD.into())
    }

    /// Convert one contiguous chunk to presentation time. Preserve both
    /// endpoints; identical clocks need neither copying nor interpolation.
    pub fn present<'a>(
        &mut self,
        source_end: usize,
        preskip: usize,
        pcm: &'a [f32],
        scratch: &'a mut Vec<f32>,
    ) -> Result<(usize, &'a [f32])> {
        let start = source_end
            .checked_sub(pcm.len())
            .and_then(|at| at.checked_add_signed(self.origin))
            .and_then(|at| at.checked_sub(preskip))
            .ok_or(BAD)?;
        while let Some(&(at, origin)) = self.pending.front() {
            if at > source_end {
                break;
            }
            self.origin = origin;
            self.pending.pop_front();
        }
        let len = source_end
            .checked_add_signed(self.origin)
            .and_then(|end| end.checked_sub(preskip + start))
            .ok_or(BAD)?;
        if len == pcm.len() {
            return Ok((start, pcm));
        }
        if len < 2 || pcm.len() < 2 || len.abs_diff(pcm.len()) > pcm.len().div_ceil(1000) + 2 {
            return Err(BAD.into());
        }
        scratch.clear();
        for i in 0..len {
            let x = i * (pcm.len() - 1);
            let ix = x / (len - 1);
            let weight = (x % (len - 1)) as f32 / (len - 1) as f32;
            let right = (ix + 1).min(pcm.len() - 1);
            scratch.push(pcm[ix] * (1. - weight) + pcm[right] * weight);
        }
        Ok((start, scratch))
    }
}

#[test]
fn future_pts_does_not_retime_an_earlier_decoder_buffer() {
    let mut clock = Clock::default();
    clock.observe(2, 0, 960, true).unwrap();
    clock.pending.push_back((640, 33));
    let samples: Vec<_> = (0..320).map(|i| i as f32).collect();
    let mut scratch = Vec::new();
    let (at, first) = clock.present(320, 0, &samples, &mut scratch).unwrap();
    assert_eq!(at, 32);
    assert_eq!(first, samples);
    let (at, second) = clock.present(640, 0, &samples, &mut scratch).unwrap();
    assert_eq!(at, 352);
    assert_eq!(second.len(), 321);
    assert_eq!(second.first(), samples.first());
    assert_eq!(second.last(), samples.last());
    assert!(second.windows(2).all(|s| s[0] < s[1]));
    let (at, third) = clock.present(960, 0, &samples, &mut scratch).unwrap();
    assert_eq!(at, 673);
    assert_eq!(third, samples);
}
