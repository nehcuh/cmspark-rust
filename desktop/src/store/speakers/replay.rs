//! Read only the recording or the direct, authenticated parent of a segment.
//! Decode and verify to EOF before exposing any sound. The anonymous private
//! scratch file bounds RAM and permits sample-accurate seeks without redecoding.
use super::*;
use std::os::unix::fs::FileExt;

const RATE: usize = 16_000;
const LIMIT: usize = RATE * 10_800;
const INVALID_AUDIO: &str = "没有可回听的完整音轨或对应时间段";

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
        self.file
            .read_exact_at(bytes, (at * 2) as u64)
            .map_err(|_| INVALID_AUDIO.into())
    }
}

impl Document {
    pub(crate) fn can_play(&self, row: usize) -> bool {
        !self.job.archive_only()
            && (self.job.kind.media()
                || (self.job.kind == Kind::Transcribe
                    && self.audio.is_some()
                    && self
                        .rows
                        .get(row)
                        .and_then(acoustic::interval)
                        .is_some_and(|(_, b)| b <= LIMIT)))
    }
}

impl Archive {
    pub(crate) fn replay(&self, doc: &Document, row: usize, stop: &AtomicBool) -> Result<Track> {
        check(stop)?;
        let source = self.check_revision(doc)?;
        if !doc.can_play(row) {
            return Err(INVALID_AUDIO.into());
        }
        let (media, first, last) = if doc.job.kind.media() {
            (None, 0, LIMIT)
        } else {
            let id = doc
                .audio
                .filter(|id| Some(*id) == doc.job.parent)
                .ok_or(INVALID_AUDIO)?;
            let job = self.0.job(id)?;
            if !job.kind.media() || !job.saved() || job.archive_only() {
                return Err(INVALID_AUDIO.into());
            }
            let audio = Source::open(&self.0, &job)?;
            if Some(audio.before) != doc.audio_version {
                return Err(CHANGED.into());
            }
            let (first, last) = doc
                .rows
                .get(row)
                .and_then(acoustic::interval)
                .ok_or(INVALID_AUDIO)?;
            (Some(audio), first, last)
        };
        let audio = media.as_ref().unwrap_or(&source);
        let file = tempfile::tempfile_in(self.0.meeting_dir()?).map_err(|_| WRITE)?;
        let meta = file.metadata().map_err(|_| WRITE)?;
        // Reject even a private file with a directory entry. No recording
        // bytes are written until unlinking has succeeded.
        if !meta.is_file()
            || meta.nlink() != 0
            || meta.mode() & 0o077 != 0
            || meta.uid() != unsafe { libc::geteuid() }
        {
            return Err(WRITE.into());
        }
        let mut frames = 0;
        let mut block = Vec::with_capacity(32 * 1024);
        // One peak per 10 ms, at most 2.1 MiB for a three-hour track.
        const STEP: usize = RATE / 100;
        let mut envelope = Vec::<u16>::new();
        crate::transcription::decode(&audio.path, stop, |start, samples| {
            check(stop)?;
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
                check(stop)?;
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
                file.write_all_at(&block, (frames * 2) as u64)
                    .map_err(|_| WRITE)?;
                frames += chunk.len();
            }
            Ok(())
        })?;
        check(stop)?;
        audio.check()?;
        source.check()?;
        if frames == 0 || file.metadata().map_err(|_| WRITE)?.len() != (frames * 2) as u64 {
            return Err(INVALID_AUDIO.into());
        }
        // Match the transcript's millisecond precision. Only a sub-ms tail
        // can come from rounding the same interval in the decoder.
        if media.is_some() && frames + RATE / 1000 <= last - first {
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
