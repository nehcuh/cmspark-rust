//! A single extra desktop grant admits a single WAV or WebM from the active
//! capture. Both playback identifiers are opaque. No directory enumeration.
mod recovery;
#[cfg(all(test, target_os = "macos"))]
mod tests;
use super::*;
#[cfg(target_os = "macos")]
use crate::store::jobs::extension::media::{CHUNK, seal::Validated};
use crate::store::jobs::extension::media::{RANGE, Recording};
use base64::{Engine, engine::general_purpose::STANDARD};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

const FAILED: &str = "save_failed";
const BUSY: &str = "resource_conflict";
type Work = Box<dyn FnOnce(&AtomicBool) -> Api<ResultData> + Send>;

pub(super) fn handles(m: &Value) -> bool {
    m["type"]
        .as_str()
        .is_some_and(|s| s.starts_with("meeting.video.") || s == "meeting.recordings.read")
}

enum ResultData {
    #[cfg(target_os = "macos")]
    Open(Recording),
    #[cfg(target_os = "macos")]
    Append(Recording),
    #[cfg(target_os = "macos")]
    Seal(Recording, Option<Validated>),
    Bytes(Value),
}
struct Pending {
    negotiated: bool,
    peer: u64,
    owner: String,
    capture: String,
    request: String,
    deadline: Instant,
    stop: Arc<AtomicBool>,
    task: JoinHandle<Api<ResultData>>,
}

struct Frozen {
    name: String,
    partial: bool,
    file: Arc<Recording>,
}

struct Progress {
    request: Value,
    reply: Option<Value>,
    waiting: Option<Instant>,
}
impl Progress {
    fn current(&mut self) -> Value {
        self.waiting = None;
        self.reply.clone().unwrap_or_else(|| {
            json!({"type":"meeting.video.verifying","v":1,
            "capture_id":self.request["capture_id"],"verification_contract":1})
        })
    }
}
#[derive(Default)]
pub(super) struct Media {
    progress: Option<Progress>,
    recovery: Option<recovery::Recovery>,
    pub(super) allowed: bool,
    pub(super) wave_allowed: bool,
    #[cfg(target_os = "macos")]
    opened: bool,
    writing: Option<Recording>,
    last_chunk: Option<Instant>,
    saved: Option<Frozen>,
    linked: bool,
    pending: Vec<Pending>,
}

impl Drop for Media {
    fn drop(&mut self) {
        self.revoke();
    }
}

impl Media {
    pub(super) fn begin_exit(&mut self) {
        let deadline = Instant::now() + Duration::from_secs(5);
        for p in &mut self.pending {
            if p.negotiated {
                p.deadline = p.deadline.min(deadline);
            }
        }
    }
    pub(super) fn seal_wave(&mut self, c: &Capture) {
        if self.wave_allowed
            && let Some(file) = c.sealed_wave()
        {
            self.saved = Some(Frozen {
                name: format!("{}.wav", c.id),
                partial: false,
                file,
            });
        }
    }
    pub(super) fn busy(&self) -> bool {
        !self.pending.is_empty()
            || self.writing.is_some()
            || self.recovery.is_some()
            || self
                .progress
                .as_ref()
                .and_then(|p| p.waiting)
                .is_some_and(|t| t.elapsed() < Duration::from_secs(4))
    }
    pub(super) fn revoke(&mut self) {
        for p in &self.pending {
            p.stop.store(true, Ordering::Release)
        }
        self.progress = None;
        if let Some(r) = &self.recovery {
            r.stop.store(true, Ordering::Release)
        }
        self.allowed = false;
        self.wave_allowed = false;
        self.writing = None;
        self.saved = None;
        #[cfg(target_os = "macos")]
        {
            self.opened = false;
        }
        self.linked = false;
        self.last_chunk = None;
    }
    pub(super) fn list(&self) -> Value {
        if let Some(movie) = &self.saved {
            return json!([{"name":movie.name,"bytes":movie.file.bytes(),"started":movie.file.started}]);
        }
        json!([])
    }
    fn freeze(&mut self, file: Recording, partial: bool, capture: &str) {
        if file.bytes() > 44 {
            let ext = if partial { "partial.webm" } else { "webm" };
            self.saved = Some(Frozen {
                file: Arc::new(file),
                partial,
                name: format!("{capture}.{ext}"),
            });
        }
        self.last_chunk = None;
    }
    fn request(&mut self, p: &Permit, m: &Value, db: &Store, exiting: bool) -> Api<Option<Value>> {
        #[cfg(not(target_os = "macos"))]
        {
            let _ = db;
            if m["type"] != "meeting.recordings.read" {
                return Err(DENIED);
            }
        }
        let s = p.meeting.as_ref().ok_or(STALE)?;
        let c = p.active().ok_or(STALE)?;
        let kind = m["type"].as_str().ok_or(BAD)?;
        if !(self.allowed || self.wave_allowed && kind == "meeting.recordings.read") || m["v"] != 1
        {
            return Err(DENIED);
        }
        let request = m["id"]
            .as_str()
            .filter(|s| !s.is_empty() && s.len() <= 200 && !s.contains(char::is_control))
            .ok_or(BAD)?;
        let read = kind == "meeting.recordings.read";
        let fields = match kind {
            "meeting.video.open" | "meeting.video.discard" => &[][..],
            "meeting.video.append" => &["offset", "data"][..],
            #[cfg(target_os = "macos")]
            "meeting.video.finish" => {
                &["offset", "elapsed_ms", "partial", "verification_contract"][..]
            }
            "meeting.recordings.read" => &["meeting_id", "name", "size", "offset", "length"][..],
            _ => return Err(BAD),
        };
        if !m.as_object().is_some_and(|o| {
            o.keys().all(|k| {
                matches!(k.as_str(), "type" | "id" | "v")
                    || (!read && k == "capture_id")
                    || fields.contains(&k.as_str())
            })
        }) {
            return Err(BAD);
        }
        if read {
            if exiting || m["meeting_id"] != s.id || !request.starts_with("meeting-playback-") {
                return Err(DENIED);
            }
        } else if request != s.id || m["capture_id"] != c.id {
            return Err(STALE);
        }
        let negotiated = kind == "meeting.video.finish" && m.get("verification_contract").is_some();
        if negotiated {
            if m["verification_contract"] != 1 || m["partial"] != false {
                return Err(BAD);
            }
            if let Some(p) = &mut self.progress {
                if &p.request != m {
                    return Err(STALE);
                }
                return Ok(Some(p.current()));
            }
        }
        if self.pending.len() >= 4
            || (!read && !self.pending.is_empty())
            || self.pending.iter().any(|p| p.request == request)
        {
            return Err(BUSY);
        }
        let work: Work = match kind {
            #[cfg(target_os = "macos")]
            "meeting.video.open" => {
                if self.opened || exiting || c.done() {
                    return Err(BUSY);
                }
                let dir = db.meeting_dir().map_err(|_| FAILED)?;
                self.opened = true;
                Box::new(move |_| {
                    Recording::new(&dir)
                        .map(ResultData::Open)
                        .map_err(|_| FAILED)
                })
            }
            #[cfg(target_os = "macos")]
            "meeting.video.discard" => {
                // A later packet must never erase already acknowledged bytes.
                if self.writing.as_ref().is_none_or(|w| w.bytes() != 0) {
                    return Err(BUSY);
                }
                self.writing = None;
                self.last_chunk = None;
                return Ok(Some(
                    json!({"type":"meeting.video.discarded","v":1,"capture_id":c.id}),
                ));
            }
            #[cfg(target_os = "macos")]
            "meeting.video.append" => {
                let offset = m["offset"].as_u64().ok_or(BAD)?;
                let data = m["data"]
                    .as_str()
                    .filter(|s| !s.is_empty() && s.len() <= 4 * CHUNK.div_ceil(3))
                    .ok_or(BAD)?;
                if self.writing.as_ref().is_none_or(|w| w.bytes() != offset) {
                    return Err(BAD);
                }
                let mut writer = self.writing.take().ok_or(BAD)?;
                let data = data.to_owned();
                Box::new(move |_| {
                    let bytes = STANDARD.decode(data).map_err(|_| BAD)?;
                    writer.append(offset, &bytes).map_err(|_| FAILED)?;
                    Ok(ResultData::Append(writer))
                })
            }
            #[cfg(target_os = "macos")]
            "meeting.video.finish" => {
                let offset = m["offset"].as_u64().filter(|v| *v > 44).ok_or(BAD)?;
                let partial = m["partial"].as_bool().ok_or(BAD)?;
                if !m["elapsed_ms"]
                    .as_f64()
                    .is_some_and(|n| (0.0..=10_800_000.).contains(&n))
                    || self.writing.as_ref().is_none_or(|w| w.bytes() != offset)
                {
                    return Err(BAD);
                }
                let writer = self.writing.take().ok_or(BAD)?;
                let check = if partial {
                    None
                } else {
                    Some(writer.checkpoint(db).map_err(|_| FAILED)?)
                };
                Box::new(move |stop| {
                    let completed = check
                        .map(|c| c.verify(stop))
                        .transpose()
                        .map_err(|_| FAILED)?;
                    Ok(ResultData::Seal(writer, completed))
                })
            }
            "meeting.recordings.read" => {
                let file = self
                    .saved
                    .as_ref()
                    .filter(|v| m["name"] == v.name && m["size"] == v.file.bytes())
                    .ok_or(DENIED)?;
                let length = m["length"]
                    .as_u64()
                    .filter(|n| *n <= RANGE as u64)
                    .ok_or(BAD)? as usize;
                let offset = m["offset"].as_u64().ok_or(BAD)?;
                if offset.saturating_add(length as u64) > file.file.bytes() {
                    return Err(BAD);
                }
                let (name, id, file) = (file.name.clone(), s.id.clone(), file.file.clone());
                Box::new(move |_| {
                    let data = file.read(offset, length).map_err(|_| DENIED)?;
                    Ok(ResultData::Bytes(
                        json!({"type":"meeting.recordings.read_result","v":1,
                    "meeting_id":id,"name":name,"size":file.bytes(),"offset":offset,"data":STANDARD.encode(data)}),
                    ))
                })
            }
            _ => return Err(BAD),
        };
        let stop = Arc::new(AtomicBool::new(false));
        let cancel = stop.clone();
        let task = std::thread::Builder::new()
            .name("panel-recording".into())
            .spawn(move || {
                if cancel.load(Ordering::Acquire) {
                    return Err(DENIED);
                }
                work(&cancel)
            })
            .map_err(|_| FAILED)?;
        self.pending.push(Pending {
            negotiated,
            peer: p.peer,
            owner: s.id.clone(),
            capture: c.id.clone(),
            request: request.to_owned(),
            deadline: Instant::now()
                + Duration::from_secs(if negotiated && exiting {
                    5
                } else if negotiated {
                    240
                } else if read {
                    12
                } else {
                    17
                }),
            stop,
            task,
        });
        if negotiated {
            let mut progress = Progress {
                request: m.clone(),
                reply: None,
                waiting: None,
            };
            let reply = progress.current();
            self.progress = Some(progress);
            return Ok(Some(reply));
        }
        Ok(None)
    }

    #[cfg(not(target_os = "macos"))]
    fn apply(&mut self, result: ResultData, _capture: &str, _db: &Store) -> Api<Value> {
        let ResultData::Bytes(reply) = result;
        Ok(reply)
    }
    #[cfg(target_os = "macos")]
    fn apply(&mut self, result: ResultData, capture: &str, db: &Store) -> Api<Value> {
        let mut ack = json!({"v":1,"capture_id":capture});
        match result {
            ResultData::Open(file) => {
                self.writing = Some(file);
                self.last_chunk = Some(Instant::now());
                ack["type"] = json!("meeting.video.opened");
                ack["verification_contract"] = json!(1);
            }
            ResultData::Append(file) => {
                file.journal(db, false).map_err(|_| FAILED)?;
                ack["type"] = json!("meeting.video.appended");
                ack["offset"] = json!(file.bytes());
                self.writing = Some(file);
                self.last_chunk = Some(Instant::now());
            }
            ResultData::Seal(file, ready) => {
                let partial = ready.is_none();
                if let Some(check) = ready {
                    check.publish(db).map_err(|_| FAILED)?
                } else {
                    file.journal(db, false).map_err(|_| FAILED)?;
                }
                self.freeze(file, partial, capture);
                ack["type"] = json!("meeting.video.finished");
                ack["partial"] = json!(partial);
            }
            ResultData::Bytes(reply) => return Ok(reply),
        }
        Ok(ack)
    }
    fn poll(&mut self, owner: Option<&Permit>, db: Option<&Store>) -> Option<(u64, String, Value)> {
        for p in &self.pending {
            if p.deadline <= Instant::now() {
                p.stop.store(true, Ordering::Release)
            }
        }
        if let Some(c) = owner.and_then(Permit::active)
            && c.done()
            && self
                .last_chunk
                .is_some_and(|t| t.elapsed() >= Duration::from_secs(20))
            && let Some(writer) = self.writing.take()
        {
            self.freeze(writer, true, &c.id);
        }
        let index = self.pending.iter().position(|p| p.task.is_finished())?;
        let p = self.pending.swap_remove(index);
        let result = p.task.join().unwrap_or(Err(FAILED));
        let db = db?;
        owner.filter(|s| {
            (self.allowed || self.wave_allowed)
                && !s.expired()
                && s.peer == p.peer
                && s.meeting.as_ref().is_some_and(|m| m.id == p.owner)
                && s.active().is_some_and(|c| c.id == p.capture)
        })?;
        let result = if p.stop.load(Ordering::Acquire) {
            Err(FAILED)
        } else {
            result.and_then(|r| self.apply(r, &p.capture, db))
        };
        let mut reply = result.unwrap_or_else(|e| error(e, false));
        if p.negotiated {
            let progress = self.progress.as_mut()?;
            reply["verification_contract"] = json!(1);
            progress.reply = Some(reply);
            progress.waiting = Some(Instant::now());
            return None;
        }
        Some((p.peer, p.request, reply))
    }
}

impl Meetings {
    pub(crate) fn can_approve_recording(&self) -> bool {
        !self.media.allowed
            && !self.media.wave_allowed
            && !self.exiting
            && self
                .grant
                .as_ref()
                .is_some_and(|p| p.ready && !p.expired() && p.active().is_none())
    }
    pub(crate) fn video_allowed(&self) -> bool {
        self.media.allowed
    }
    pub(crate) fn wave_allowed(&self) -> bool {
        self.media.wave_allowed
    }
    pub(crate) fn can_approve_vision(&self) -> bool {
        cfg!(target_os = "macos")
            && self.assistant_enabled()
            && self.video_allowed()
            && !self.assistant.visual_allowed
            && !self.exiting
            && self
                .grant
                .as_ref()
                .is_some_and(|p| p.done() && !p.expired())
            && self.media.saved.as_ref().is_some_and(|v| !v.partial)
    }
    pub(crate) fn vision_allowed(&self) -> bool {
        self.assistant.visual_allowed
    }
}
impl Workspace {
    pub(crate) fn approve_meeting_video(&mut self, cx: &mut Context<Self>) {
        self.approve_recording(false, cx)
    }
    pub(crate) fn approve_meeting_wave(&mut self, cx: &mut Context<Self>) {
        self.approve_recording(true, cx)
    }
    fn approve_recording(&mut self, wave: bool, cx: &mut Context<Self>) {
        if (wave || cfg!(target_os = "macos"))
            && self.host.meetings.can_approve_recording()
            && self.host.peers.len() == 1
            && self
                .host
                .meetings
                .grant
                .as_ref()
                .is_some_and(|p| self.host.active(p.peer))
            && !self.studio.quitting
            && !self.studio.migration.busy()
            && !self.studio.runtime.busy(Service::Meeting)
        {
            self.host.meetings.media.allowed = !wave;
            self.host.meetings.media.wave_allowed = wave;
            self.notice.clear();
        } else {
            self.notice = "请在本次转写授权就绪后、开始录制前选择允许保留的录制类型。".into();
        }
        cx.notify()
    }
    pub(crate) fn approve_meeting_vision(&mut self, cx: &mut Context<Self>) {
        self.check_assistant(cx);
        if self.host.meetings.can_approve_vision() {
            self.host.meetings.assistant.visual_allowed = true;
            self.notice.clear();
        } else {
            self.notice = "需先完成本次录屏，并单独允许本机会议助手。".into();
        }
        cx.notify()
    }
    pub(super) fn meeting_media_request(
        &mut self,
        peer: u64,
        m: &Value,
        cx: &mut Context<Self>,
    ) -> Option<Value> {
        let s = &mut self.host.meetings;
        let before = s.verifying_recording();
        let reply = (|| {
            let p = s
                .grant
                .as_ref()
                .filter(|p| p.peer == peer && p.ready && !p.expired())
                .ok_or(DENIED)?;
            s.media
                .request(p, m, self.local.as_ref().ok_or(DENIED)?, s.exiting)
        })();
        if before != s.verifying_recording()
            && let Some(db) = self.local.as_ref()
        {
            let _ = self.studio.refresh(db);
            cx.notify();
        }
        reply.unwrap_or_else(|e| Some(error(e, false)))
    }
    pub(super) fn poll_meeting_media(&mut self, cx: &mut Context<Self>) {
        let valid = self.host.peers.len() == 1
            && !self.studio.quitting
            && !self.studio.migration.busy()
            && !self.studio.runtime.busy(Service::Meeting)
            && self
                .host
                .meetings
                .grant
                .as_ref()
                .is_some_and(|p| self.host.active(p.peer) && !p.expired());
        let s = &mut self.host.meetings;
        let owner = s.grant.as_ref().filter(|_| valid);
        let db = self.local.as_ref();
        let before = s.verifying_recording();
        let result = s.media.poll(owner, db);
        let mut refresh = before != s.verifying_recording();
        if s.media.allowed
            && !s.media.linked
            && let Some(db) = db
            && let Some(movie) = s
                .media
                .saved
                .as_ref()
                .map(|v| v.file.as_ref())
                .or_else(|| s.media.writing.as_ref().filter(|w| w.bytes() > 0))
            && let Some(c) = owner.and_then(Permit::active)
            && let Some(text) = &c.archive
        {
            if movie.link(db, text).is_err() {
                self.notice = "录屏和原稿已分别归档，关联失败。".into();
            }
            s.media.linked = true;
            refresh = true;
        }
        if let Some((peer, id, reply)) = result {
            if reply["type"] == "meeting.video.appended"
                && let Some(meeting) = s.grant.as_mut().and_then(|p| p.meeting.as_mut())
            {
                refresh |= !meeting.retained;
                meeting.retained = true;
            }
            refresh |= matches!(
                reply["type"].as_str(),
                Some("meeting.video.finished" | "meeting.error")
            );
            self.host.response(peer, &json!({"id":id}), reply);
        }
        if refresh && let Some(db) = db {
            let _ = self.studio.refresh(db);
            cx.notify();
        }
    }
}
