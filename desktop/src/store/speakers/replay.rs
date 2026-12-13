//! Review only the original file or the direct parent of a transcript.
use super::*;
use crate::transcription::track::{LIMIT, Track};
const INVALID_AUDIO: &str = "没有可回听的完整音轨或对应时间段";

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
        let track = Track::prepare(&audio.path, media.as_ref().map(|_| (first, last)), stop)?;
        audio.check()?;
        source.check()?;
        Ok(track)
    }
}
