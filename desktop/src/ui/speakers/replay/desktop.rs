//! Linux and Windows play the same private job that the recorder or
//! importer saved. Neither the media name nor a device ID comes from a peer.
use super::*;
use std::path::Path;

const CHANGED: &str = "录音已变化，无法回听，请重新打开档案。";

pub(crate) struct Playback {
    job: u64,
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

fn prepare(db: Store, id: u64, path: &Path, stop: &AtomicBool) -> Result<Track> {
    use crate::library::directory::selected;
    let current = || -> Result<std::fs::File> {
        let job = db.job(id)?;
        if !job.can_transcribe() || job.existing(&db.meeting_dir()?)? != path {
            return Err(CHANGED.into());
        }
        selected(path, true).map_err(|_| CHANGED.into())
    };
    let source = current()?;
    let before = identity(&source)?;
    let track = Track::prepare(path, None, stop)?;
    if identity(&source)? != before || identity(&current()?)? != before {
        return Err(CHANGED.into());
    }
    Ok(track)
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
    pub(crate) fn play_job(&mut self, id: u64, cx: &mut Context<Self>) {
        if !self.can_use_local_audio() {
            return;
        }
        let Some(db) = self.local.as_ref() else {
            return;
        };
        let source = (|| -> Result<_> {
            let job = db.job(id)?;
            if !job.can_transcribe() {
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
        self.studio.playback = Some(Playback {
            job: id,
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
                    let track = prepare(db, id, &path, &signal)?;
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
                        format!("仅本机回听 #{} · 离开会议页即停止", p.job),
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
    }
}
