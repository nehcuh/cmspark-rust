//! A private, duration-bounded render cache for local playback. Only expose
//! the selected sample range after the complete input passed verification.
use crate::Result;
use std::{
    fs::File,
    io::{Read, Seek, SeekFrom, Write},
    path::Path,
    sync::atomic::AtomicBool,
};

const WRITE: &str = "无法创建本机临时回听缓存，请检查可用空间。";
const RATE: usize = 16_000;
pub(crate) const LIMIT: usize = RATE * 10_800;
const INVALID_AUDIO: &str = "没有可回听的完整音轨或对应时间段";

fn frame(stamp: &str) -> Option<usize> {
    let (clock, millis) = stamp.split_once('.')?;
    let mut parts = clock.split(':');
    let h = parts.next()?.parse::<usize>().ok()?;
    let m = parts.next()?.parse::<usize>().ok()?;
    let s = parts.next()?.parse::<usize>().ok()?;
    let ms = millis.parse::<usize>().ok()?;
    if h > 99 || m >= 60 || s >= 60 || ms >= 1000 || millis.len() != 3 || parts.next().is_some() {
        return None;
    }
    Some((h * 3600 + m * 60 + s) * RATE + ms * 16)
}

pub(crate) fn interval(stamp: &str) -> Option<(usize, usize)> {
    let (from, to) = stamp
        .strip_prefix('[')?
        .strip_suffix(']')?
        .split_once('–')?;
    let (from, to) = (frame(from)?, frame(to)?);
    (to > from).then_some((from, to))
}

pub(crate) struct Track {
    file: File,
    pub(crate) frames: usize,
    pub(crate) peaks: [u16; 64],
}

impl Track {
    pub(crate) fn read(&self, at: usize, bytes: &mut [u8]) -> Result<()> {
        if !bytes.len().is_multiple_of(2) || at.saturating_add(bytes.len() / 2) > self.frames {
            return Err(INVALID_AUDIO.into());
        }
        let mut file = &self.file;
        file.seek(SeekFrom::Start((at * 2) as u64))
            .and_then(|_| file.read_exact(bytes))
            .map_err(|_| INVALID_AUDIO.into())
    }
}

fn scratch(dir: &Path) -> Result<File> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let file = tempfile::tempfile_in(dir).map_err(|_| WRITE)?;
        #[cfg(target_os = "linux")]
        {
            // tempfile's Linux O_TMPFILE fast path uses the process umask.
            // Narrow the *empty, unlinked* descriptor first, then verify
            // again before writing samples. Never chmod a named object.
            use std::os::unix::fs::PermissionsExt;
            let blank = file.metadata().map_err(|_| WRITE)?;
            if !blank.is_file()
                || blank.nlink() != 0
                || blank.len() != 0
                || blank.uid() != unsafe { libc::geteuid() }
            {
                return Err(WRITE.into());
            }
            file.set_permissions(std::fs::Permissions::from_mode(0o600))
                .map_err(|_| WRITE)?;
        }
        let meta = file.metadata().map_err(|_| WRITE)?;
        if !meta.is_file()
            || meta.nlink() != 0
            || meta.mode() & 0o077 != 0
            || meta.uid() != unsafe { libc::geteuid() }
        {
            return Err(WRITE.into());
        }
        Ok(file)
    }
    #[cfg(windows)]
    crate::store::migrate::playback_cache(dir)
}

impl Track {
    pub(crate) fn prepare(
        path: &Path,
        clip: Option<(usize, usize)>,
        stop: &AtomicBool,
    ) -> Result<Self> {
        let (first, last) = clip.unwrap_or((0, LIMIT));
        if last > LIMIT || first >= last {
            return Err(INVALID_AUDIO.into());
        }
        let mut file = scratch(path.parent().ok_or(WRITE)?)?;
        let mut frames = 0;
        let mut block = Vec::with_capacity(32 * 1024);
        // One peak per 10 ms, at most 2.1 MiB for a three-hour track.
        const STEP: usize = RATE / 100;
        let mut envelope = Vec::<u16>::new();
        super::decode(path, stop, |start, samples| {
            super::recognizer::check(stop)?;
            let end = start
                .checked_add(samples.len())
                .filter(|v| *v <= LIMIT)
                .ok_or(INVALID_AUDIO)?;
            let (lo, hi) = (first.max(start), last.min(end));
            if lo >= hi {
                return Ok(());
            }
            if lo - first < frames {
                return Err(INVALID_AUDIO.into());
            }
            frames = lo - first;
            for chunk in samples[lo - start..hi - start].chunks(RATE) {
                super::recognizer::check(stop)?;
                block.clear();
                for (i, part) in chunk.chunks(STEP).enumerate() {
                    let index = frames / STEP + i;
                    if index >= envelope.len() {
                        envelope.resize(index + 1, 0);
                    }
                    let mut peak = envelope[index];
                    for sample in part {
                        let pcm = (sample * 32768.).round() as i16;
                        block.extend_from_slice(&pcm.to_le_bytes());
                        peak = peak.max(pcm.unsigned_abs());
                    }
                    envelope[index] = peak;
                }
                // Preserve presentation-time gaps as sparse silence.
                file.seek(SeekFrom::Start((frames * 2) as u64))
                    .and_then(|_| file.write_all(&block))
                    .map_err(|_| WRITE)?;
                frames += chunk.len();
            }
            Ok(())
        })?;
        super::recognizer::check(stop)?;
        if frames == 0 || file.metadata().map_err(|_| WRITE)?.len() != (frames * 2) as u64 {
            return Err(INVALID_AUDIO.into());
        }
        // Match the transcript's millisecond precision. Only a sub-ms tail
        // can come from rounding the same interval in the decoder.
        if clip.is_some() && frames + RATE / 1000 <= last - first {
            return Err(INVALID_AUDIO.into());
        }
        let peaks = std::array::from_fn(|i| {
            let start = i * envelope.len() / 64;
            let end = ((i + 1) * envelope.len()).div_ceil(64);
            envelope[start..end].iter().copied().max().unwrap_or(0)
        });
        Ok(Track {
            file,
            frames,
            peaks,
        })
    }
}
