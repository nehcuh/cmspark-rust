//! AVFoundation can report completion after skipping a broken MP3 tail.
//! Validate the frame boundaries in the private copy before asking the
//! system decoder for PCM. No tag parsing, URL resolution or resync scan.
use super::{BAD_AUDIO, MAX_FRAMES, RATE, Result, TOO_LONG, check};
use crate::library::directory::selected;
use std::{
    fs::{File, Metadata},
    io::{BufReader, Read, Seek, SeekFrom},
    os::unix::fs::MetadataExt,
    path::Path,
    sync::atomic::AtomicBool,
};

pub(super) const MAX_BYTES: u64 = 512 * 1024 * 1024;
const MAX_TAG: usize = 4 * 1024 * 1024;

#[derive(Clone, Copy, PartialEq, Eq)]
struct Format {
    rate: usize,
    samples: usize,
    mono: bool,
}
fn header(h: [u8; 4]) -> Option<(Format, usize)> {
    let version = (h[1] >> 3) & 3;
    let index = usize::from(h[2] >> 4);
    if h[0] != 0xff
        || h[1] & 0xe6 != 0xe2
        || version == 1
        || !(1..=14).contains(&index)
        || h[3] & 3 == 2
    {
        return None;
    }
    let base = [44100, 48000, 32000]
        .get(usize::from((h[2] >> 2) & 3))
        .copied()?;
    let rate = base
        >> match version {
            3 => 0,
            2 => 1,
            _ => 2,
        };
    let (samples, kbps) = if version == 3 {
        (
            1152,
            [
                32, 40, 48, 56, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320,
            ][index - 1],
        )
    } else {
        (
            576,
            [8, 16, 24, 32, 40, 48, 56, 64, 80, 96, 112, 128, 144, 160][index - 1],
        )
    };
    let bytes = samples * 125 * kbps / rate + usize::from((h[2] >> 1) & 1);
    Some((
        Format {
            rate,
            samples,
            mono: h[3] >> 6 == 3,
        },
        bytes,
    ))
}

fn tag(bytes: &[u8; 10]) -> Option<usize> {
    if &bytes[..3] != b"ID3" {
        return Some(0);
    }
    if !matches!(bytes[3], 2..=4)
        || bytes[4] == 255
        || bytes[5] & 0x1f != 0
        || bytes[6..].iter().any(|b| *b > 127)
    {
        return None;
    }
    let n = bytes[6..]
        .iter()
        .fold(0usize, |n, b| (n << 7) + usize::from(*b));
    (n <= MAX_TAG).then_some(n + 10)
}

fn same(a: &Metadata, b: &Metadata) -> bool {
    let stamp = |v: &Metadata| {
        (
            v.dev(),
            v.ino(),
            v.len(),
            v.ctime(),
            v.ctime_nsec(),
            v.mtime(),
            v.mtime_nsec(),
        )
    };
    stamp(a) == stamp(b)
}

pub(super) struct Stream {
    file: File,
    before: Metadata,
    frames: usize,
    format: Format,
}
impl Stream {
    pub(super) fn inspect(path: &Path, stop: &AtomicBool) -> Result<Self> {
        let file = selected(path, true).map_err(|_| BAD_AUDIO)?;
        let before = file.metadata().map_err(|_| BAD_AUDIO)?;
        if !(10..=MAX_BYTES).contains(&before.len()) {
            return Err(BAD_AUDIO.into());
        }
        let mut input = BufReader::with_capacity(64 * 1024, &file);
        let mut start = [0u8; 10];
        input.read_exact(&mut start).map_err(|_| BAD_AUDIO)?;
        let offset = tag(&start).ok_or(BAD_AUDIO)?;
        input
            .seek(SeekFrom::Start(offset as u64))
            .map_err(|_| BAD_AUDIO)?;
        let mut left = (before.len() as usize)
            .checked_sub(offset)
            .ok_or(BAD_AUDIO)?;
        let mut format = None;
        let mut count = 0;
        let mut audio_bytes = 0;
        let mut xing = false;
        let mut declared = (None, None);
        let mut frame = [0u8; 1441];
        while left > 0 {
            check(stop)?;
            let mut h = [0u8; 4];
            input.read_exact(&mut h).map_err(|_| BAD_AUDIO)?;
            if left == 128 && &h[..3] == b"TAG" {
                break;
            }
            let (spec, size) = header(h).ok_or(BAD_AUDIO)?;
            if !(4..=frame.len()).contains(&size)
                || size > left
                || format.is_some_and(|f| f != spec)
            {
                return Err(BAD_AUDIO.into());
            }
            format = Some(spec);
            frame[..4].copy_from_slice(&h);
            input
                .read_exact(&mut frame[4..size])
                .map_err(|_| BAD_AUDIO)?;
            if count == 0 {
                let side = match (spec.samples, spec.mono) {
                    (1152, false) => 32,
                    (576, true) => 9,
                    _ => 17,
                };
                let at = 4 + side + if h[1] & 1 == 0 { 2 } else { 0 };
                if matches!(frame[..size].get(at..at + 4), Some(b"Xing" | b"Info")) {
                    xing = true;
                    let mut cursor = at + 4;
                    let mut next = || {
                        let bytes = frame[..size].get(cursor..cursor + 4)?;
                        cursor += 4;
                        Some(u32::from_be_bytes(bytes.try_into().ok()?) as usize)
                    };
                    let flags = next().ok_or(BAD_AUDIO)?;
                    if flags & 1 != 0 {
                        declared.0 = Some(next().ok_or(BAD_AUDIO)?);
                    }
                    if flags & 2 != 0 {
                        declared.1 = Some(next().ok_or(BAD_AUDIO)?);
                    }
                }
            }
            count += 1;
            audio_bytes += size;
            left -= size;
            if count * spec.samples * RATE > MAX_FRAMES * spec.rate + 4 * spec.samples * RATE {
                return Err(TOO_LONG.into());
            }
        }
        let frames = count.checked_sub(usize::from(xing)).ok_or(BAD_AUDIO)?;
        if frames < 2
            || declared.0.is_some_and(|n| n != frames)
            || declared.1.is_some_and(|n| n != audio_bytes)
        {
            return Err(BAD_AUDIO.into());
        }
        drop(input);
        let stream = Self {
            file,
            before,
            frames,
            format: format.ok_or(BAD_AUDIO)?,
        };
        stream.verify(path)?;
        Ok(stream)
    }
    fn verify(&self, path: &Path) -> Result<()> {
        let current = selected(path, true)
            .and_then(|file| file.metadata())
            .map_err(|_| BAD_AUDIO)?;
        if !same(&self.before, &current)
            || !same(&self.before, &self.file.metadata().map_err(|_| BAD_AUDIO)?)
        {
            return Err(BAD_AUDIO.into());
        }
        Ok(())
    }
    pub(super) fn decoded(&self, path: &Path, samples: usize) -> Result<()> {
        self.verify(path)?;
        // Allow only codec priming, encoder tail padding and rounding.
        // An AVAssetReader "Completed" status alone cannot vouch for length.
        let expected = self.frames * self.format.samples * RATE / self.format.rate;
        let tolerance = (2 * self.format.samples * RATE).div_ceil(self.format.rate) + 1;
        if samples.abs_diff(expected) > tolerance {
            return Err(BAD_AUDIO.into());
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn layer_three_header_boundaries_are_strict() {
        assert_eq!(header([0xff, 0xfb, 0x90, 0]).unwrap().1, 417);
        assert_eq!(header([0xff, 0xf3, 0x88, 0xc0]).unwrap().1, 288);
        for h in [
            [0xff, 0xfb, 0x0c, 0],
            [0xff, 0xfb, 0xfc, 0],
            [0xff, 0xfb, 0x9c, 0],
            [0xff, 0xfd, 0x90, 0],
            [0xff, 0xeb, 0x90, 0],
        ] {
            assert!(header(h).is_none());
        }
        assert_eq!(tag(b"ID3\x04\x00\x00\x00\x00\x01\x00"), Some(138));
        assert!(tag(b"ID3\x04\x00\x00\x00\x00\x80\x00").is_none());
    }
}
