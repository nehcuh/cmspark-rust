//! Strict RIFF/WAVE input. Read one second plus filter margins at a time,
//! downmix and resample on the CPU. Nothing is opened from container metadata.
use super::*;
use std::io::{Seek, SeekFrom};

const FORMAT: &str = "请选择完整的单声道或双声道 WAV（8–96 kHz，整数 PCM 或 32 位浮点）";
const RADIUS: usize = 32;
const TAPS: usize = RADIUS * 2;

#[derive(Clone, Copy)]
struct Format {
    rate: usize,
    channels: usize,
    bytes: usize,
    float: bool,
}

impl Format {
    fn parse(bytes: [u8; 16]) -> Result<Self> {
        let word = |k: usize| u16::from_le_bytes([bytes[k], bytes[k + 1]]) as usize;
        let tag = word(0);
        let channels = word(2);
        let rate = word(4) | word(6) << 16;
        let throughput = word(8) | word(10) << 16;
        let alignment = word(12);
        let bits = word(14);
        if !matches!(channels, 1 | 2)
            || !matches!((tag, bits), (1, 8 | 16 | 24 | 32) | (3, 32))
            || !(8_000..=96_000).contains(&rate)
            || alignment != channels * bits / 8
            || throughput != rate * alignment
        {
            return Err(FORMAT.into());
        }
        Ok(Self {
            rate,
            channels,
            bytes: bits / 8,
            float: tag == 3,
        })
    }

    fn mono(&self, frame: &[u8]) -> Result<f32> {
        let mut sum = 0.;
        for bytes in frame.chunks_exact(self.bytes) {
            let sample = match bytes {
                [a] => (f32::from(*a) - 128.) / 128.,
                [a, b] => f32::from(i16::from_le_bytes([*a, *b])) / 32768.,
                [a, b, c] => i32::from_le_bytes([0, *a, *b, *c]) as f32 / 2147483648.,
                [a, b, c, d] if self.float => f32::from_le_bytes([*a, *b, *c, *d]),
                [a, b, c, d] => i32::from_le_bytes([*a, *b, *c, *d]) as f32 / 2147483648.,
                _ => return Err(FORMAT.into()),
            };
            if !sample.is_finite() || sample.abs() > 1. {
                return Err(BAD_AUDIO.into());
            }
            sum += sample;
        }
        Ok(sum / self.channels as f32)
    }
}

fn read<const N: usize>(file: &mut File) -> Result<[u8; N]> {
    let mut out = [0; N];
    file.read_exact(&mut out).map_err(|_| BAD_AUDIO)?;
    Ok(out)
}

fn uint(file: &mut File) -> Result<u64> {
    read(file).map(|b| u64::from(u32::from_le_bytes(b)))
}

fn parse(file: &mut File, size: u64, stop: &AtomicBool) -> Result<(Format, u64, usize)> {
    if read::<4>(file)? != *b"RIFF" || uint(file)? + 8 != size || read::<4>(file)? != *b"WAVE" {
        return Err(BAD_AUDIO.into());
    }
    let mut offset = 12;
    let mut format = None;
    let mut info = None;
    let mut fact = None;
    for _ in 0..4096 {
        check(stop)?;
        if offset == size {
            break;
        }
        file.seek(SeekFrom::Start(offset)).map_err(|_| BAD_AUDIO)?;
        let tag = read::<4>(file)?;
        let len = uint(file)?;
        let start = offset + 8;
        offset = start + len + len % 2;
        if offset > size {
            return Err(BAD_AUDIO.into());
        }
        match &tag {
            b"fmt " if format.is_none() && matches!(len, 16 | 18) => {
                format = Some(Format::parse(read(file)?)?);
                if len == 18 && read::<2>(file)? != [0, 0] {
                    return Err(FORMAT.into());
                }
            }
            b"data" if info.is_none() && len > 0 => {
                let f = format.ok_or(BAD_AUDIO)?;
                let stride = f.channels * f.bytes;
                if !(len as usize).is_multiple_of(stride) {
                    return Err(BAD_AUDIO.into());
                }
                let frames = len as usize / stride;
                if frames * RATE > MAX_FRAMES * f.rate {
                    return Err(TOO_LONG.into());
                }
                info = Some((f, start, frames));
            }
            b"fact" if len >= 4 && fact.is_none() => fact = Some(uint(file)? as usize),
            b"LIST" if len >= 4 => {
                if read::<4>(file)? == *b"wavl" {
                    return Err(FORMAT.into());
                }
            }
            b"data" | b"fmt " | b"fact" | b"LIST" | b"slnt" | b"ds64" => {
                return Err(BAD_AUDIO.into());
            }
            _ => {}
        }
    }
    let info = info.ok_or(BAD_AUDIO)?;
    if offset != size || fact.is_some_and(|reported| reported != info.2) {
        return Err(BAD_AUDIO.into());
    }
    Ok(info)
}

// Normalized Hann-windowed sinc. Each rational phase is reused for the
// entire recording. Absolute frame positions prevent drift between blocks.
fn filter(rate: usize, phase: usize) -> [f32; TAPS] {
    let cutoff = 0.94 * f64::min(1., RATE as f64 / rate as f64);
    let mut taps = [0.; TAPS];
    for (i, w) in taps.iter_mut().enumerate() {
        let distance = (i + 1) as f64 - RADIUS as f64 - phase as f64 / RATE as f64;
        let angle = std::f64::consts::PI * distance;
        let sinc = if angle == 0. {
            cutoff
        } else {
            (angle * cutoff).sin() / angle
        };
        *w = (sinc * (0.5 + 0.5 * (angle / RADIUS as f64).cos())) as f32;
    }
    let scale = taps.iter().sum::<f32>();
    taps.map(|w| w / scale)
}

// Use identical filter phases and absolute sample positions for captions
// and the full, saved WAV. Only the recording worker touches this state.
struct Sampler {
    rate: usize,
    kernels: Vec<Option<Box<[f32; TAPS]>>>,
}
impl Sampler {
    fn new(rate: usize) -> Self {
        Self {
            rate,
            kernels: vec![None; RATE],
        }
    }
    fn render(&mut self, mono: &[f32], first: usize, at: usize, end: usize) -> Vec<f32> {
        let mut pcm = Vec::with_capacity(end - at);
        for frame in at..end {
            let tick = frame * self.rate;
            let index = tick / RATE;
            if self.rate == RATE {
                pcm.push(mono[index - first]);
                continue;
            }
            let phase = tick % RATE;
            let kernel =
                self.kernels[phase].get_or_insert_with(|| Box::new(filter(self.rate, phase)));
            let sample = kernel
                .iter()
                .enumerate()
                .map(|(i, weight)| {
                    let pos = (index + i + 1)
                        .saturating_sub(RADIUS)
                        .min(first + mono.len() - 1);
                    mono[pos - first] * weight
                })
                .sum::<f32>();
            pcm.push(sample.clamp(-1., 1.));
        }
        pcm
    }
}

pub(crate) struct PcmClock {
    sampler: Sampler,
    at: usize,
    first: usize,
    history: Vec<f32>,
}
impl PcmClock {
    pub(crate) fn new(rate: u32) -> Self {
        Self {
            sampler: Sampler::new(rate as usize),
            at: 0,
            first: 0,
            history: Vec::new(),
        }
    }

    /// Render the final right filter margin for an in-memory utterance.
    /// A recording with live subtitles gets this tail on its saved WAV pass.
    pub(crate) fn finish(mut self) -> Vec<f32> {
        let after = self.first + self.history.len();
        let end = (after * RATE).div_ceil(self.sampler.rate);
        self.sampler.render(&self.history, self.first, self.at, end)
    }

    // Never pad a callback boundary. Wait for the right filter margin and
    // discard all but the left margin. A partial final window is recovered
    // by the full WAV pass, never published as completed live transcription.
    pub(crate) fn push(&mut self, bytes: &[u8], mut emit: impl FnMut(usize, Vec<f32>)) {
        self.history.extend(
            bytes
                .as_chunks::<2>()
                .0
                .iter()
                .map(|v| i16::from_le_bytes(*v) as f32 / 32768.),
        );
        let rate = self.sampler.rate;
        let margin = if rate == RATE { 0 } else { RADIUS };
        let after = self.first + self.history.len();
        let available = (after.saturating_sub(margin) * RATE).div_ceil(rate);
        while self.at < available {
            let end = available.min(self.at + RATE / 4);
            let pcm = self.sampler.render(&self.history, self.first, self.at, end);
            emit(self.at, pcm);
            self.at = end;
        }
        let first = (self.at * rate / RATE).saturating_sub(margin).min(after);
        self.history.drain(..first - self.first);
        self.first = first;
    }
}

pub(crate) fn decode(
    media: &Path,
    stop: &AtomicBool,
    emit: impl FnMut(usize, &[f32]) -> Result<()>,
) -> Result<()> {
    check(stop)?;
    if !media
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("wav"))
    {
        return Err(FORMAT.into());
    }
    let file = crate::library::directory::selected(media, true).map_err(|_| BAD_AUDIO)?;
    #[cfg(windows)]
    crate::store::migrate::verify_private(&file).map_err(|_| BAD_AUDIO)?;
    decode_file(file, stop, emit)
}

fn decode_file(
    mut file: File,
    stop: &AtomicBool,
    mut emit: impl FnMut(usize, &[f32]) -> Result<()>,
) -> Result<()> {
    let m = file.metadata().map_err(|_| BAD_AUDIO)?;
    let before = (m.len(), m.modified().map_err(|_| BAD_AUDIO)?);
    let (f, start, frames) = parse(&mut file, before.0, stop)?;
    let duration = (frames * RATE).div_ceil(f.rate);
    let stride = f.channels * f.bytes;
    let mut windows = Windows::default();
    let mut sampler = Sampler::new(f.rate);
    for at in (0..duration).step_by(RATE) {
        check(stop)?;
        let end = duration.min(at + RATE);
        let first = (at * f.rate / RATE).saturating_sub(RADIUS);
        let after = frames.min(end * f.rate / RATE + RADIUS + 1);
        file.seek(SeekFrom::Start(start + (first * stride) as u64))
            .map_err(|_| BAD_AUDIO)?;
        let mut raw = vec![0; (after - first) * stride];
        file.read_exact(&mut raw).map_err(|_| BAD_AUDIO)?;
        let mono: Vec<_> = raw
            .chunks_exact(stride)
            .map(|frame| f.mono(frame))
            .collect::<Result<_>>()?;
        let pcm = sampler.render(&mono, first, at, end);
        windows.append(at, &pcm, &mut emit)?;
    }
    check(stop)?;
    if !windows.pcm.is_empty() {
        emit(windows.start, &windows.pcm)?;
    }
    check(stop)?;
    let m = file.metadata().map_err(|_| BAD_AUDIO)?;
    if (m.len(), m.modified().map_err(|_| BAD_AUDIO)?) != before {
        return Err(BAD_AUDIO.into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn stereo(rate: u32, frames: u32, float: bool) -> Vec<u8> {
        let bytes = if float { 8u16 } else { 4 };
        let size = u32::from(bytes) * frames;
        let mut wav = b"RIFF".to_vec();
        wav.extend((36 + size).to_le_bytes());
        wav.extend(b"WAVEfmt \x10\0\0\0");
        wav.extend([if float { 3 } else { 1 }, 0, 2, 0]);
        wav.extend(rate.to_le_bytes());
        wav.extend((rate * u32::from(bytes)).to_le_bytes());
        wav.extend(bytes.to_le_bytes());
        wav.extend((bytes * 4).to_le_bytes());
        wav.extend(b"data");
        wav.extend(size.to_le_bytes());
        for _ in 0..frames {
            if float {
                wav.extend(0.5f32.to_le_bytes());
                wav.extend(0f32.to_le_bytes());
            } else {
                wav.extend(16384i16.to_le_bytes());
                wav.extend(0i16.to_le_bytes());
            }
        }
        wav
    }

    fn input(bytes: &[u8]) -> File {
        let mut file = tempfile::tempfile().unwrap();
        file.write_all(bytes).unwrap();
        file.rewind().unwrap();
        file
    }

    #[test]
    fn live_and_saved_pcm_match_exactly_across_irregular_device_callbacks() {
        for rate in [8000u32, 16000, 22050, 44100, 48000, 96000] {
            let raw = (0..rate + 157)
                .flat_map(|i| ((i * 157) as i16).to_le_bytes())
                .collect::<Vec<_>>();
            let mut wav = crate::transcription::pcm_header_at(raw.len() as u32, rate).to_vec();
            wav.extend_from_slice(&raw);
            let mut saved = Vec::new();
            decode_file(input(&wav), &AtomicBool::default(), |at, pcm| {
                assert_eq!(at, saved.len());
                saved.extend_from_slice(pcm);
                Ok(())
            })
            .unwrap();
            let mut clock = PcmClock::new(rate);
            let mut streamed = Vec::new();
            let mut data = raw.as_slice();
            for n in [2, 38, 4096, 116, 1630, 8].into_iter().cycle() {
                let (head, tail) = data.split_at(n.min(data.len()));
                clock.push(head, |at, pcm| {
                    assert_eq!(at, streamed.len());
                    assert!(pcm.len() <= RATE / 4);
                    streamed.extend(pcm);
                });
                assert!(clock.history.len() <= RADIUS * 2);
                data = tail;
                if data.is_empty() {
                    break;
                }
            }
            assert!(streamed.len() >= RATE);
            assert!(saved.len() - streamed.len() <= RADIUS * 2);
            assert_eq!(streamed, saved[..streamed.len()]);
            streamed.extend(clock.finish());
            assert_eq!(streamed, saved);
        }
    }

    #[test]
    fn resampling_stays_on_the_media_clock_across_chunks_and_partial_seconds() {
        for rate in [8_000, 16_000, 44_100, 48_000, 96_000] {
            let frames = 2 * rate + rate / 3;
            let bytes = stereo(rate, frames, rate == 44_100);
            let mut count = 0;
            decode_file(input(&bytes), &AtomicBool::new(false), |start, samples| {
                assert_eq!(start, count);
                count += samples.len();
                assert!(samples.iter().all(|s| (s - 0.25).abs() < 0.0001));
                Ok(())
            })
            .unwrap();
            assert_eq!(count, (frames as usize * RATE).div_ceil(rate as usize));
        }
    }

    #[test]
    fn rejects_truncated_duplicate_misaligned_and_non_finite_audio_before_emitting() {
        let good = stereo(16_000, 100, true);
        let reject = |bad: &[u8]| {
            assert!(
                decode_file(input(bad), &AtomicBool::new(false), |_, _| unreachable!()).is_err()
            );
        };
        reject(&good[..good.len() - 1]);
        for (index, value) in [
            (24, 0u32),
            (28, 32),
            (40, 799),
            (44, f32::NAN.to_bits()),
            (52, f32::INFINITY.to_bits()),
        ] {
            let mut bad = good.clone();
            bad[index..index + 4].copy_from_slice(&value.to_le_bytes());
            reject(&bad);
        }
        let mut bad = good.clone();
        bad.extend(&good[36..]);
        let len = (bad.len() as u32 - 8).to_le_bytes();
        bad[4..8].copy_from_slice(&len);
        reject(&bad);
        assert_eq!(
            decode_file(input(&good), &AtomicBool::new(true), |_, _| unreachable!()).unwrap_err(),
            STOPPED
        );
    }

    #[test]
    fn refuses_declared_recording_over_three_hours_without_allocating_or_truncating() {
        let mut header = stereo(16_000, 0, false);
        let len = 4 * (MAX_FRAMES as u32 + 1);
        header[4..8].copy_from_slice(&(len + 36).to_le_bytes());
        header[40..44].copy_from_slice(&len.to_le_bytes());
        let mut file = input(&header);
        assert_eq!(
            parse(&mut file, u64::from(len) + 44, &AtomicBool::new(false))
                .err()
                .as_deref(),
            Some(TOO_LONG)
        );
    }
}
