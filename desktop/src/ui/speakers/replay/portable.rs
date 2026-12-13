//! Bounded copy between the 16 kHz replay worker and default output.
use super::*;
use cpal::{FromSample, Sample};
use std::sync::mpsc::{Receiver, SyncSender};

#[cfg(not(test))]
pub(super) mod device;

struct Packet {
    len: usize,
    samples: [i16; BLOCK],
}
impl Packet {
    fn from_bytes(bytes: &[u8]) -> Result<Self> {
        if bytes.is_empty() || !bytes.len().is_multiple_of(2) || bytes.len() > 2 * BLOCK {
            return Err(FAILED.into());
        }
        let mut packet = Self {
            len: bytes.len() / 2,
            samples: [0; BLOCK],
        };
        for (slot, bytes) in packet.samples.iter_mut().zip(bytes.as_chunks::<2>().0) {
            *slot = i16::from_le_bytes(*bytes);
        }
        Ok(packet)
    }
}

struct Mixer {
    rate: usize,
    channels: usize,
    rx: Receiver<Packet>,
    played: SyncSender<(usize, Duration)>,
    offset: usize,
    phase: usize,
    current: Option<Packet>,
}

impl Mixer {
    fn new(
        rate: usize,
        channels: usize,
        rx: Receiver<Packet>,
        played: SyncSender<(usize, Duration)>,
    ) -> Result<Self> {
        if !(RATE..=192_000).contains(&rate) || !(1..=8).contains(&channels) {
            return Err(FAILED.into());
        }
        Ok(Self {
            rate,
            channels,
            rx,
            played,
            offset: 0,
            phase: 0,
            current: None,
        })
    }
    fn fill<T: Sample + FromSample<f32>>(&mut self, out: &mut [T], latency: Duration) -> bool {
        out.fill(T::EQUILIBRIUM);
        if !out.len().is_multiple_of(self.channels) {
            return false;
        }
        for (index, frame) in out.chunks_exact_mut(self.channels).enumerate() {
            if self.current.is_none() {
                self.current = self.rx.try_recv().ok();
            }
            let Some(block) = self.current.as_ref() else {
                break;
            };
            let a = f32::from(block.samples[self.offset]);
            let b = f32::from(block.samples[(self.offset + 1).min(block.len - 1)]);
            let sample = (a + (b - a) * (self.phase as f32 / self.rate as f32)) / 32768.;
            // Mirror mono to front left and right only, never to LFE.
            frame[..self.channels.min(2)].fill(T::from_sample(sample));
            self.phase += RATE;
            if self.phase >= self.rate {
                self.phase -= self.rate;
                self.offset += 1;
            }
            if self.offset == block.len {
                let until = latency.saturating_add(Duration::from_secs_f64(
                    (index + 1) as f64 / self.rate as f64,
                ));
                if self.played.try_send((block.len, until)).is_err() {
                    return false;
                }
                self.current = None;
                self.offset = 0;
            }
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::{BLOCK, Duration, Mixer, Packet};
    use std::sync::mpsc::sync_channel;
    #[test]
    fn output_tracks_fractional_rates_and_silences_underruns() {
        for rate in [16_000, 44_100, 48_000, 96_000] {
            let (tx, rx) = sync_channel(3);
            let (played, acks) = sync_channel(3);
            let mut mixer = Mixer::new(rate, 2, rx, played).unwrap();
            let mut output = vec![1f32; rate / 5];
            assert!(mixer.fill(&mut output, Duration::ZERO));
            assert!(output.iter().all(|x| *x == 0.));
            let bytes = 4096i16.to_le_bytes().repeat(BLOCK);
            tx.send(Packet::from_bytes(&bytes).unwrap()).unwrap();
            for frames in output.chunks_mut(154) {
                assert!(mixer.fill(frames, Duration::ZERO));
            }
            assert!(output.iter().all(|x| *x == 0.125));
            assert_eq!(acks.try_recv().unwrap().0, BLOCK);
            assert!(acks.try_recv().is_err());
            assert!(Packet::from_bytes(&bytes[1..]).is_err());
            assert!(Packet::from_bytes(&[]).is_err());
        }
    }
}
