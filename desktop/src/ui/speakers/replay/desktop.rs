//! Linux and Windows play the same private job that the recorder or
//! importer saved. Neither the media name nor a device ID comes from a peer.
use super::*;
use crate::store::jobs::{Job, Kind, extension::shared::Selection};
use std::{path::Path, sync::OnceLock};

const CHANGED: &str = "录音已变化，无法回听，请重新打开档案。";

pub(crate) struct Playback {
    job: u64,
    source: u64,
    cues: Arc<OnceLock<Vec<Cue>>>,
    control: Arc<Control>,
    stop: Arc<AtomicBool>,
}
impl Playback {
    pub(crate) fn stop(&self) {
        self.stop.store(true, Ordering::Release);
    }
}
impl Drop for Playback {
    fn drop(&mut self) {
        self.stop();
    }
}

#[cfg(target_os = "linux")]
fn identity(file: &std::fs::File) -> Result<(u64, u64, u64, i64, i64)> {
    use std::os::unix::fs::MetadataExt;
    let meta = file.metadata().map_err(|_| CHANGED)?;
    Ok((
        meta.dev(),
        meta.ino(),
        meta.len(),
        meta.ctime(),
        meta.ctime_nsec(),
    ))
}
#[cfg(windows)]
fn identity(file: &std::fs::File) -> Result<crate::library::directory::Stamp> {
    crate::store::migrate::verify_private(file)?;
    crate::library::directory::stamp(file).map_err(|_| CHANGED.into())
}

struct Cue {
    start: usize,
    end: usize,
    body: String,
}

fn cues(raw: &str, frames: usize) -> Vec<Cue> {
    let mut result = vec![];
    let mut previous = 0;
    for line in raw.lines() {
        let Some((stamp, body)) = line.split_once("] ") else {
            continue;
        };
        let Some((start, end)) = crate::transcription::track::interval(&format!("{stamp}]")) else {
            continue;
        };
        if start < previous || end > frames || result.len() >= 20_000 {
            return vec![];
        }
        let mut preview = body.chars().take(200).collect::<String>();
        if preview.len() != body.len() {
            preview.push('…');
        }
        result.push(Cue {
            start,
            end,
            body: preview,
        });
        previous = end;
    }
    result
}

fn cue_at(cues: &[Cue], position: usize) -> Option<&str> {
    let index = cues.partition_point(|c| c.end <= position);
    cues.get(index)
        .filter(|c| c.start <= position)
        .map(|c| c.body.as_str())
}

// Only walk the selected revision's direct parent. Siblings and other
// recordings from a multi-recording meeting cannot supply its timestamps.
fn source(job: &Job, mut get: impl FnMut(u64) -> Option<Job>) -> Option<u64> {
    if job.can_transcribe() {
        return Some(job.id);
    }
    if !job.shareable_text() {
        return None;
    }
    let text = if job.kind == Kind::Minutes {
        get(job.parent?)?
    } else {
        job.clone()
    };
    if text.kind != Kind::Transcribe || !text.shareable_text() {
        return None;
    }
    let audio = get(text.parent?)?;
    audio.can_transcribe().then_some(audio.id)
}

fn prepare(
    db: Store,
    id: u64,
    audio: u64,
    path: &Path,
    stop: &AtomicBool,
) -> Result<(Track, Vec<Cue>)> {
    use crate::library::directory::selected;
    let current = || -> Result<std::fs::File> {
        let job = db.job(audio)?;
        if source(&db.job(id)?, |id| db.job(id).ok()) != Some(audio)
            || !job.can_transcribe()
            || job.existing(&db.meeting_dir()?)? != path
        {
            return Err(CHANGED.into());
        }
        selected(path, true).map_err(|_| CHANGED.into())
    };
    let source = current()?;
    let before = identity(&source)?;
    let text = (id != audio)
        .then(|| Selection::load(&db, id))
        .transpose()?;
    let track = Track::prepare(path, None, stop)?;
    if identity(&source)? != before || identity(&current()?)? != before {
        return Err(CHANGED.into());
    }
    let captions = if let Some((selection, body, _)) = text {
        if !selection.verified(&db) {
            return Err(CHANGED.into());
        }
        cues(&body, track.frames)
    } else {
        vec![]
    };
    Ok((track, captions))
}

impl Workspace {
    pub(crate) fn review_busy(&self) -> bool {
        self.studio.playback.is_some()
    }
    pub(crate) fn cancel_review(&self) {
        if let Some(p) = &self.studio.playback {
            p.stop();
        }
    }
    pub(crate) fn playable_recording(&self, job: &Job) -> Option<u64> {
        source(job, |id| {
            self.studio.meetings.iter().find(|j| j.id == id).cloned()
        })
    }
    pub(crate) fn play_job(&mut self, id: u64, audio: u64, cx: &mut Context<Self>) {
        if !self.can_use_local_audio() {
            return;
        }
        let Some(db) = self.local.as_ref() else {
            return;
        };
        let source = (|| -> Result<_> {
            let job = db.job(audio)?;
            if !job.can_transcribe() || source(&db.job(id)?, |id| db.job(id).ok()) != Some(audio) {
                return Err(CHANGED.into());
            }
            Ok((db.meeting_worker()?, job.existing(&db.meeting_dir()?)?))
        })();
        let (db, path) = match source {
            Ok(tuple) => tuple,
            Err(e) => {
                self.studio.runtime.media_status = e;
                cx.notify();
                return;
            }
        };
        let stop = Arc::new(AtomicBool::new(false));
        let control = Arc::new(Control::default());
        let cues = Arc::new(OnceLock::new());
        self.studio.playback = Some(Playback {
            job: id,
            source: audio,
            cues: cues.clone(),
            control: control.clone(),
            stop: stop.clone(),
        });
        self.studio.runtime.media_status.clear();
        cx.notify();
        cx.spawn(async move |this, cx| {
            let signal = stop.clone();
            let state = control.clone();
            let worker = std::thread::Builder::new()
                .name("meeting-replay".into())
                .spawn(move || {
                    let (track, lines) = prepare(db, id, audio, &path, &signal)?;
                    let _ = cues.set(lines);
                    state.play(track, &signal)
                });
            let result = if let Ok(worker) = worker {
                while !worker.is_finished() {
                    cx.background_executor()
                        .timer(Duration::from_millis(125))
                        .await;
                    if !this
                        .update(cx, |s, cx| {
                            let same = s
                                .studio
                                .playback
                                .as_ref()
                                .is_some_and(|p| Arc::ptr_eq(&p.control, &control));
                            cx.notify();
                            same && !s.studio.quitting && s.page == Page::Meetings
                        })
                        .unwrap_or(false)
                    {
                        stop.store(true, Ordering::Release);
                    }
                }
                worker.join().unwrap_or_else(|_| Err(FAILED.into()))
            } else {
                Err(FAILED.into())
            };
            let _ = this.update(cx, |s, cx| {
                if s.studio
                    .playback
                    .as_ref()
                    .is_some_and(|p| Arc::ptr_eq(&p.control, &control))
                {
                    let status = if stop.load(Ordering::Acquire) {
                        "已停止回听。".to_owned()
                    } else {
                        result.err().unwrap_or_else(|| "回听结束。".into())
                    };
                    s.studio.playback = None;
                    s.studio.runtime.media_status = status;
                    cx.notify();
                }
            });
        })
        .detach();
    }
    pub(crate) fn listen_card(&self, cx: &Context<Self>) -> Div {
        let Some(p) = self.studio.playback.as_ref() else {
            return div();
        };
        v_flex()
            .gap_2()
            .child(
                h_flex()
                    .justify_between()
                    .items_center()
                    .child(muted(
                        format!("仅本机回听 #{} · 离开会议页即停止", p.source),
                        cx,
                    ))
                    .child(
                        Button::new("stop-listening")
                            .small()
                            .ghost()
                            .label("停止回听")
                            .disabled(p.stop.load(Ordering::Acquire))
                            .on_click(cx.listener(|s, _, _, cx| {
                                s.cancel_review();
                                cx.notify();
                            })),
                    ),
            )
            .child(p.control.render(cx))
            .when(p.job != p.source, |view| {
                let position = p.control.position.load(Ordering::Acquire);
                let cue = p.cues.get().and_then(|rows| cue_at(rows, position));
                view.child(muted(
                    format!(
                        "档案 #{}　{}",
                        p.job,
                        cue.unwrap_or("当前时间没有对应原文。")
                    ),
                    cx,
                ))
            })
    }
}

#[cfg(test)]
mod tests {
    use super::{AtomicBool, Kind, Ordering, Store, cue_at, cues, prepare, source};
    use crate::store::{
        jobs::extension::{Writer, media::Recording},
        private_test_dir,
    };

    #[test]
    fn captions_follow_the_bound_audio_clock_and_stop_at_gaps() {
        let values = cues(
            "[00:00:00.125–00:00:00.500] 甲：hello\n[原文第 2 行] comment\n[00:00:00.800–00:00:01.000] next",
            16_000,
        );
        assert_eq!(cue_at(&values, 1999), None);
        assert_eq!(cue_at(&values, 2000), Some("甲：hello"));
        assert_eq!(cue_at(&values, 8000), None);
        assert_eq!(cue_at(&values, 12_800), Some("next"));
        assert_eq!(cue_at(&values, 16_000), None);
        assert!(
            cues(
                "[00:00:00.125–00:00:00.500] a\n[00:00:00.200–00:00:00.600] b",
                16_000
            )
            .is_empty()
        );
        assert!(cues("[00:00:00.125–00:00:02.500] a", 16_000).is_empty());
    }

    #[test]
    fn a_minutes_page_can_play_only_the_validated_parent_of_its_transcript() {
        let root = private_test_dir();
        let db = Store::open(root.path()).unwrap();
        let dir = db.meeting_dir().unwrap();
        let clip = Recording::wave(&dir, None, 0, &vec![0.; 16_000]).unwrap();
        clip.journal(&db, false).unwrap();
        clip.journal(&db, true).unwrap();
        let raw = Writer::stage(
            &dir,
            Kind::Transcribe,
            "[00:00:00.000–00:00:01.000] contents\n",
        )
        .unwrap();
        raw.commit(&db, false).unwrap();
        clip.link(&db, &raw).unwrap();
        raw.commit(&db, true).unwrap();
        let note = Writer::stage(&dir, Kind::Minutes, "minutes").unwrap();
        note.publish(&db, Kind::Minutes, Some(&raw), "fixture")
            .unwrap();
        drop((note, raw, clip));
        let jobs = db.jobs(true, 3).unwrap();
        let id = jobs[0].id;
        let audio = jobs[2].id;
        let path = jobs[2].existing(&dir).unwrap();
        let stop = AtomicBool::new(false);
        assert_eq!(source(&jobs[0], |id| db.job(id).ok()), Some(audio));
        let check = |media| prepare(db.meeting_worker().unwrap(), id, media, &path, &stop);
        assert!(check(jobs[1].id).is_err());
        let (track, lines) = check(audio).unwrap();
        assert_eq!(track.frames, 16_000);
        assert_eq!(cue_at(&lines, 100), Some("contents"));
        stop.store(true, Ordering::Release);
        assert!(check(audio).is_err());
        stop.store(false, Ordering::Release);
        std::fs::remove_file(&path).unwrap();
        assert!(check(audio).is_err());
    }
}
