//! A desktop grant covers one local model, one authenticated connection and
//! one new capture. The extension remains responsible for its device prompt.
//! Prior meeting text can only be read under a separate version-specific
//! desktop approval. It cannot authorize devices, media or model calls.
mod assistant;
mod capture;
mod external;
mod import;
mod media;
mod preparation;
mod share;
mod speech;
#[cfg(test)]
mod tests;
mod translation_models;
mod voice;
mod worker;
use super::{Context, Store, Value, Workspace, json};
use crate::store::jobs::Service;
use capture::{CAPACITY, Capture, SEGMENT};
use std::{
    path::Path,
    sync::mpsc::TryRecvError,
    thread::JoinHandle,
    time::{Duration, Instant},
};
use uuid::Uuid;
use worker::{Event, Worker};

type Api<T> = Result<T, &'static str>;
const DENIED: &str = "need_privacy_ack";
const BAD: &str = "queue_protocol_error";
const STALE: &str = "stale_capture";

fn keys(m: &Value, extra: &[&str]) -> bool {
    m.as_object().is_some_and(|obj| {
        obj.keys().all(|k| {
            matches!(
                k.as_str(),
                "type" | "v" | "id" | "queue_contract" | "sessionId" | "capture_epoch"
            ) || extra.contains(&k.as_str())
        })
    })
}
fn error(code: &str, voice: bool) -> Value {
    let message = match code {
        DENIED => "请先在桌面版会议页允许本次本机转写，并确认会议隐私提示。",
        "model_missing" => "请在桌面版选择并校验本机 Whisper 模型。",
        "save_failed" => "原稿保存失败，未确认保存的部分请另行保留。",
        "recording_not_approved" => "请先在桌面会议页单独允许保存本次麦克风录音。",
        "contract_unavailable" => "当前仅支持本机连续转写，保留录制需要另行授权。",
        _ => "本次连续转写未完成，请核对桌面会议页。",
    };
    json!({"type":if voice{"voice.stt.error"}else{"meeting.error"},"v":1,"code":code,"message":message})
}
fn model_state(model: Option<&str>) -> Value {
    if model == Some(speech::ID) {
        let mut state = model_state(None);
        state["meetingOnDevice"] = json!(true);
        return state;
    }
    let id = model.unwrap_or("medium");
    json!({"type":"voice.model.state","v":1,"sttEngine":"local","localModelId":id,
        "models":{(id):{"status":if model.is_some(){"ready"}else{"absent"}}},"binary":{"status":"ready"}})
}

struct Meeting {
    retained: bool,
    notes: assistant::Notes,
    id: String,
    title: String,
    started: String,
    ended: Option<String>,
    capture: Option<Capture>,
}

impl Meeting {
    fn snapshot(&self) -> Value {
        let mut info = json!({"id":self.id,"title":self.title,"started_at":self.started,"ended_at":self.ended,
            "thread_id":null,"privacy":{"stt_engine":"local","audio_retained":self.retained},
            "capture_epoch":0,"status":"draft","transcript":[],"original_transcript":[]});
        if let Some(c) = &self.capture {
            info["capture_epoch"] = json!(1);
            info["capture_summary"] = c.summary(&self.id);
            info["status"] = json!(if c.done() { "ready" } else { "recording" });
            info["transcript"] = json!(c.lines);
            info["original_transcript"] = json!(c.lines);
        }
        self.notes.decorate(&mut info);
        if self.capture.is_none() && self.source().is_some() {
            info["status"] = json!("ready");
        }
        info
    }
    fn begin(&mut self, m: &Value, remote: bool) -> Api<Value> {
        if self.capture.is_some() || m["expected_capture_epoch"] != 0 {
            return Err(STALE);
        }
        if m["privacy_ack_v1"] != true
            || if remote {
                m["privacy_ack_meeting_asr_v1"] != true
                    || m.get("privacy_ack_v2").is_some()
                    || m.get("save_recording").is_some()
            } else {
                m["privacy_ack_v2"] != true || m.get("privacy_ack_meeting_asr_v1").is_some()
            }
        {
            return Err(DENIED);
        }
        if m["queue_contract"] != 1
            || m["audio_retained"] != false
            || (!remote && m["live_asr"] != "local")
            || m.get("sessionId").is_some()
            || m.get("capture_epoch").is_some()
            || !keys(
                m,
                &[
                    "meeting_id",
                    "capture_id",
                    "expected_capture_epoch",
                    "privacy_ack_v1",
                    "privacy_ack_meeting_asr_v1",
                    "privacy_ack_v2",
                    "audio_retained",
                    "save_recording",
                    "speaker",
                    "live_asr",
                ],
            )
        {
            return Err("contract_unavailable");
        }
        let capture = m["capture_id"]
            .as_str()
            .filter(|s| {
                s.len() == 36
                    && Uuid::parse_str(s).is_ok_and(|v| {
                        v.get_version_num() == 4 && v.get_variant() == uuid::Variant::RFC4122
                    })
            })
            .ok_or(BAD)?;
        let speaker = m
            .get("speaker")
            .map(|v| {
                v.as_str()
                    .filter(|s| {
                        !s.trim().is_empty()
                            && s.chars().count() <= 32
                            && !s.contains(char::is_control)
                    })
                    .map(String::from)
                    .ok_or(BAD)
            })
            .transpose()?;
        let mut active = Capture::new(capture.into(), speaker);
        active.record = m["save_recording"] == true;
        self.retained = active.record;
        let status = active.status(&self.id);
        self.capture = Some(active);
        Ok(
            json!({"type":"meeting.started","v":1,"meeting":self.snapshot(),"continuous_capture":status,
            "meeting_pcm_contract":1,"meeting_pcm_caps":capture::caps()}),
        )
    }
}

struct Permit {
    peer: u64,
    // A text-only permit owns no speech model, worker or microphone grant.
    model: Option<String>,
    local_edits: bool,
    upload: Option<import::Upload>,
    grouping: Option<assistant::Grouping>,
    dictation: Option<voice::Dictation>,
    ready: bool,
    deadline: Instant,
    worker: Option<Worker>,
    meeting: Option<Meeting>,
}
impl Permit {
    fn active(&self) -> Option<&Capture> {
        self.meeting.as_ref()?.capture.as_ref()
    }
    fn done(&self) -> bool {
        self.dictation.as_ref().is_some_and(voice::Dictation::done)
            || self.model.is_none()
            || self.upload.as_ref().is_some_and(import::Upload::done)
            || self.active().is_some_and(Capture::done)
    }
    fn expired(&self) -> bool {
        self.active().is_none_or(|c| c.done()) && self.deadline <= Instant::now()
    }
    fn model_id(&self) -> Option<&str> {
        self.model
            .as_deref()
            .filter(|id| *id != external::ID && self.ready && !self.expired() && !self.done())
    }
    fn status(&mut self, code: Option<&'static str>) -> Option<Value> {
        let meeting = self.meeting.as_mut()?;
        let c = meeting.capture.as_mut()?;
        if let Some(code) = code {
            c.fail(code);
        }
        Some(c.status(&meeting.id))
    }
    fn request(&mut self, m: &Value, kind: &str, db: &Store) -> Api<Value> {
        if kind == "meeting.list" {
            let meetings: Vec<_> = self
                .meeting
                .iter()
                .map(|s| {
                    json!({"id":s.id,"title":s.title,
                "started_at":s.started,"desktop_managed":true})
                })
                .collect();
            return Ok(json!({"type":"meeting.list_result","v":1,"meetings":meetings}));
        }
        if kind == "meeting.create" {
            if self.meeting.is_some() {
                return Err("resource_conflict");
            }
            let title = m
                .get("title")
                .map(|v| {
                    v.as_str()
                        .filter(|s| s.len() <= 500 && !s.contains(char::is_control))
                        .ok_or(BAD)
                })
                .transpose()?
                .unwrap_or("Chrome 扩展会议");
            let session = Meeting {
                retained: false,
                notes: Default::default(),
                id: Uuid::new_v4().to_string(),
                title: title.into(),
                started: chrono::Utc::now().to_rfc3339(),
                ended: None,
                capture: None,
            };
            let result = json!({"type":"meeting.created","v":1,"meeting":session.snapshot()});
            self.meeting = Some(session);
            return Ok(result);
        }
        let meeting = self.meeting.as_mut().ok_or(STALE)?;
        if kind.starts_with("voice.stt.") {
            let c = meeting.capture.as_mut().ok_or(STALE)?;
            if c.done()
                && m["queue_contract"] == 1
                && m["sessionId"] == c.id
                && m["capture_epoch"] == 1
                && matches!(kind, "voice.stt.partial_request" | "voice.stt.abort")
            {
                return Ok(c.status(&meeting.id));
            }
            let result = c.voice(
                &meeting.id,
                m,
                self.model.as_deref().ok_or(DENIED)?,
                &self.worker.as_ref().ok_or(STALE)?.tx,
                db,
            );
            if let Err(code) = result
                && code != STALE
            {
                // Reject a broken prefix and release its worker. A stale
                // capture ID or epoch must never poison a legitimate owner.
                c.fail(code);
            }
            return result;
        }
        if m.get("meeting_id").unwrap_or(&m["id"]) != &meeting.id {
            return Err(STALE);
        }
        match kind {
            "meeting.recordings.list" => Ok(
                json!({"type":"meeting.recordings.list_result","v":1,"meeting_id":meeting.id,"recordings":[]}),
            ),
            "meeting.start" => {
                if self.model.is_none() || self.upload.is_some() {
                    return Err(DENIED);
                }
                if meeting.source().is_some() {
                    return Err("resource_conflict");
                }
                let mut ack = meeting.begin(m, self.model.as_deref() == Some(external::ID))?;
                ack["meetingOnDevice"] = json!(self.model.as_deref() == Some(speech::ID));
                Ok(ack)
            }
            "meeting.get" => {
                Ok(json!({"type":"meeting.get_result","v":1,"meeting":meeting.snapshot()}))
            }
            "meeting.end" => {
                if let Some(c) = meeting.capture.as_ref().filter(|c| c.done()) {
                    if m.get("queue_contract").is_some()
                        && (m["queue_contract"] != 1
                            || m["capture_id"] != c.id
                            || m["capture_epoch"] != 1)
                    {
                        return Err(STALE);
                    }
                } else if (self.model.is_some()
                    && !self.upload.as_ref().is_some_and(import::Upload::done))
                    || meeting.source().is_none()
                    || !m.as_object().is_some_and(|o| {
                        o.keys()
                            .all(|k| matches!(k.as_str(), "type" | "id" | "v" | "meeting_id"))
                    })
                {
                    return Err("resource_conflict");
                }
                meeting
                    .ended
                    .get_or_insert_with(|| chrono::Utc::now().to_rfc3339());
                Ok(
                    json!({"type":"meeting.ended","v":1,"meeting":meeting.snapshot(),"audio_deleted":!meeting.retained}),
                )
            }
            _ => Err("contract_unavailable"),
        }
    }
}

#[derive(Default)]
pub(crate) struct Meetings {
    pub(crate) preparing: Option<u64>,
    /// Connection-scoped, bounded marker. Never send paths or URLs.
    pub(crate) failed_install: Option<(u64, &'static str)>,
    warm: Option<voice::prewarm::Prewarm>,
    retiring_warm: Option<JoinHandle<()>>,
    probe: Option<translation_models::Probe>,
    external: external::External,
    sharing: share::Sharing,
    assistant: assistant::Assistant,
    media: media::Media,
    grant: Option<Permit>,
    exiting: bool,
    retiring: Option<JoinHandle<()>>,
}
impl Meetings {
    pub(crate) fn assistant_busy(&self) -> bool {
        self.assistant.busy()
    }
    pub(crate) fn cancel_assistant_model_jobs(&mut self) {
        self.assistant.cancel_model_jobs()
    }
    pub(crate) fn busy(&self) -> bool {
        self.external.busy()
            || self.sharing.pending()
            || self.assistant.busy()
            || self.media.busy()
            || self.grant.as_ref().is_some_and(|p| !p.done())
            || self.retiring.as_ref().is_some_and(|t| !t.is_finished())
    }
    pub(crate) fn granted(&self) -> bool {
        self.grant.is_some() || self.sharing()
    }
    pub(crate) fn importing_file(&self) -> bool {
        self.grant
            .as_ref()
            .and_then(|p| p.upload.as_ref())
            .is_some_and(|f| !f.done())
    }
    pub(crate) fn label(&self) -> String {
        if self
            .external_proposal()
            .is_some_and(|(_, _, approved)| !approved)
        {
            return "外部转写待确认。尚未发送音频。".into();
        }
        if self.sharing() {
            return "正在向当前配对的 Chrome 分享所选文字，5 分钟内只读。随时可以结束授权。".into();
        }
        if self.sharing.pending() {
            return "正在核对所选文字和配对连接…".into();
        }
        if let Some(p) = &self.grant {
            if let Some(v) = &p.dictation {
                return v.label(p.ready);
            }
            if let Some(f) = &p.upload {
                return f.label(p.ready);
            }
            if let Some(c) = p.active() {
                if c.done() {
                    if p.local_edits {
                        return format!(
                            "已结束 · 原稿 {} 段，允许当前连接另存校订稿。原始录制和原稿保留。",
                            c.lines.len()
                        );
                    }
                    return format!("已结束 · 原稿 {} 段，断开后仅在本机保留", c.lines.len());
                }
                return format!(
                    "扩展转写中 · 收到 {} 秒音频，已保存 {} 段",
                    c.received / capture::RATE,
                    c.lines.len()
                );
            }
            if p.model.is_none() {
                if self.external_active() {
                    return "已允许指定服务转写一份音频文件，不允许启动麦克风。".into();
                }
                return "已允许当前连接在 5 分钟内导入、校订一份文字。本机保留各版，不允许录音和录屏。".into();
            }
            if p.model.as_deref() == Some(external::ID) {
                return "已允许一次实时外部转写，请在 60 秒内从 Chrome 核对并开始。".into();
            }
            if p.model.as_deref() == Some(speech::ID) {
                return if p.ready {
                    "已授权一次 macOS 设备端识别，请在 60 秒内从 Chrome 启动。"
                } else {
                    "正在检查系统语音权限与设备端识别能力…"
                }
                .into();
            }
            return if p.ready {
                "已允许下一次转写，请在 60 秒内从 Chrome 启动".into()
            } else {
                "正在校验本机模型…".into()
            };
        }
        "允许当前唯一配对连接在 60 秒内发起一次转写。只在本机保存原稿并同步给该扩展，不保存音频。请先取得参会者同意。".into()
    }
    fn arm(&mut self, peer: u64, path: Option<&Path>, db: &Store) -> Result<(), String> {
        if self.busy() || self.sharing() {
            return Err("请先结束当前扩展转写。".into());
        }
        let name = if let Some(path) = path {
            path.file_name()
                .and_then(|s| s.to_str())
                .and_then(|s| s.strip_prefix("ggml-"))
                .and_then(|s| s.strip_suffix(".bin"))
                .filter(|s| matches!(*s, "small" | "medium" | "large-v3-turbo"))
                .ok_or("请先选择受支持的 Whisper 模型。")?
        } else if cfg!(target_os = "macos") {
            speech::ID
        } else {
            return Err("请选择受支持的本机 Whisper 模型。".into());
        };
        let warm = path.and_then(|p| self.warm.as_ref()?.ticket(peer, p));
        let worker = Worker::start(path.map(Path::to_owned), db.meeting_dir()?, warm)
            .map_err(|_| "无法启动转写线程。")?;
        self.grant = Some(Permit {
            peer,
            model: Some(name.into()),
            local_edits: false,
            upload: None,
            grouping: None,
            dictation: None,
            ready: false,
            deadline: Instant::now() + Duration::from_secs(60),
            worker: Some(worker),
            meeting: None,
        });
        Ok(())
    }
    fn retire(&mut self) {
        self.external.cancel_live();
        if let Some(p) = self.grant.as_mut()
            && let Some(worker) = p.worker.take()
        {
            self.retiring = worker.retire();
            if let Some(c) = p.active() {
                self.media.seal_wave(c);
            }
            p.deadline =
                Instant::now() + Duration::from_secs(if p.dictation.is_some() { 60 } else { 300 });
        }
    }
    pub(super) fn disconnect(&mut self, peer: u64) {
        if self.preparing == Some(peer) {
            self.preparing = None;
        }
        if self.failed_install.is_some_and(|(owner, _)| owner == peer) {
            self.failed_install = None;
        }
        if self.warm.as_ref().is_some_and(|w| w.peer == peer) {
            self.release_warm();
        }
        if let Some(probe) = &self.probe {
            probe.disconnect(peer);
        }
        self.external.disconnect(peer);
        self.sharing.disconnect(peer);
        if self.grant.as_ref().is_some_and(|p| p.peer == peer) {
            self.reset();
        }
    }
    pub(crate) fn reset(&mut self) {
        self.preparing = None;
        if let Some(probe) = &self.probe {
            probe.cancel();
        }
        self.external.clear();
        self.sharing = share::Sharing::default();
        self.assistant.revoke();
        self.media.revoke();
        self.retire();
        self.grant = None;
    }
    fn request(&mut self, peer: u64, m: &Value, db: &Store) -> Api<Value> {
        let kind = m["type"].as_str().ok_or(BAD)?;
        let permit = self
            .grant
            .as_mut()
            .filter(|p| p.peer == peer && !p.expired());
        let model = permit
            .as_ref()
            .filter(|p| p.dictation.is_none())
            .and_then(|p| p.model_id());
        if kind == "voice.system.state" {
            return Ok(speech::status(model == Some(speech::ID)));
        }
        if kind == "voice.model.get_state" {
            return Ok(model_state(model));
        }
        if m["v"] != 1
            || m.get("id").is_some_and(|v| {
                v.as_str()
                    .is_none_or(|s| s.is_empty() || s.len() > 200 || s.contains(char::is_control))
            })
        {
            return Err(BAD);
        }
        if kind == "meeting.asr.get" {
            let hash = ring::digest::digest(
                &ring::digest::SHA256,
                model.unwrap_or("local-disabled").as_bytes(),
            );
            return Ok(
                json!({"type":"meeting.asr.state","v":1,"state":{"mode":"local","style":"openai",
                "model":model.unwrap_or(""),"baseUrl":"","normalizedUrl":"","ready":model.is_some(),"keyConfigured":false,
                "desktop_file":true,"desktop_file_nonce":permit.as_ref().filter(|_|model.is_some()).and_then(|p|p.upload.as_ref()).map(|u|u.nonce.to_string()),
                "segmentMs":8000,"requestTimeoutMs":330000,"configIdentity":hex::encode(hash)}}),
            );
        }
        if kind == "meeting.list" && permit.is_none() {
            return Ok(json!({"type":"meeting.list_result","v":1,"meetings":[]}));
        }
        let p = permit.filter(|p| p.ready).ok_or(DENIED)?;
        if kind == "meeting.start"
            && p.model.as_deref() == Some(external::ID)
            && !self.external.permits_stream(peer, m)
        {
            return Err("meeting_asr_configuration_changed");
        }
        if kind == "meeting.start" && self.assistant.busy() {
            return Err("resource_conflict");
        }
        if kind == "meeting.start"
            && m.get("save_recording")
                .is_some_and(|v| v != true || !self.media.wave_allowed)
        {
            return Err("recording_not_approved");
        }
        let mut result = p.request(m, kind, db);
        if let Ok(reply) = &mut result {
            if kind == "meeting.get" {
                if let Some(group) = p.grouping_offer() {
                    reply["meeting"]["desktop_acoustic"] = group;
                }
                reply["meeting"]["desktop_video_supported"] = json!(true);
                reply["meeting"]["desktop_capture_allowed"] =
                    json!(p.model.is_some() && p.upload.is_none() && p.active().is_none());
                if let Some(upload) = &p.upload
                    && !upload.done()
                {
                    reply["meeting"]["desktop_file_nonce"] = json!(upload.nonce.to_string());
                }
                reply["meeting"]["desktop_video_allowed"] =
                    json!(self.media.allowed && p.active().is_none());
                reply["meeting"]["desktop_wave_allowed"] =
                    json!(self.media.wave_allowed && p.active().is_none());
            }
            if kind == "meeting.recordings.list" {
                reply["recordings"] = self.media.list();
            }
        }
        if p.done() {
            self.retire();
        }
        result
    }
}

impl Workspace {
    fn meeting_peer(&self) -> Option<u64> {
        let peer = *self.host.peers.iter().next()?;
        (self.host.peers.len() == 1
            && self.host.active(peer)
            && !self.studio.quitting
            && !self.studio.migration.busy()
            && !self.studio.runtime.busy(Service::Meeting)
            && self.local.is_some())
        .then_some(peer)
    }
    pub(crate) fn can_approve_meeting_edits(&self) -> bool {
        self.page == crate::Page::Meetings
            && !self.review_busy()
            && !self.host.meetings.exiting
            && !self.host.meetings.assistant_enabled()
            && !self.host.meetings.busy()
            && self.host.meetings.grant.as_ref().is_some_and(|p| {
                !p.local_edits
                    && !p.expired()
                    && self.meeting_peer() == Some(p.peer)
                    && (p
                        .active()
                        .is_some_and(|c| c.complete() && c.archive.is_some())
                        || (p.upload.as_ref().is_some_and(import::Upload::done)
                            && p.meeting.as_ref().is_some_and(|s| s.source().is_some())))
            })
    }
    pub(crate) fn approve_meeting_edits(&mut self, cx: &mut Context<Self>) {
        if self.can_approve_meeting_edits()
            && let Some(p) = self.host.meetings.grant.as_mut()
        {
            p.local_edits = true;
            let peer = p.peer;
            self.send_asr_state(peer);
            self.notice.clear();
        } else {
            self.notice = "请确认当前配对连接的转写已经完整保存。".into();
        }
        cx.notify();
    }
    pub(crate) fn approve_meeting_text(&mut self, cx: &mut Context<Self>) {
        if self.can_share_meeting()
            && let Some(peer) = self.meeting_peer()
        {
            self.host.meetings.grant = Some(Permit {
                peer,
                model: None,
                local_edits: true,
                upload: None,
                grouping: None,
                dictation: None,
                ready: true,
                deadline: Instant::now() + Duration::from_secs(300),
                worker: None,
                meeting: None,
            });
            self.notice.clear();
            if self.studio.archived_meetings {
                self.show_meeting_archive(cx);
            }
        } else {
            self.notice = "需唯一已配对连接，并先结束其他会议操作。".into();
        }
        cx.notify();
    }
    pub(crate) fn approve_meeting(&mut self, cx: &mut Context<Self>) {
        self.arm_meeting(false, cx)
    }
    #[cfg(target_os = "macos")]
    pub(crate) fn approve_system_speech(&mut self, cx: &mut Context<Self>) {
        self.arm_meeting(true, cx)
    }
    fn arm_meeting(&mut self, system: bool, cx: &mut Context<Self>) {
        let result = (|| -> Result<(), String> {
            if self.host.meetings.external_proposal().is_some() {
                return Err("请先结束外部转写或拒绝待确认的接收方。".into());
            }
            if self.review_busy() {
                return Err("请先停止回听或等待会议校阅完成。".into());
            }
            if self.host.peers.len() != 1
                || self.host.meetings.exiting
                || self.studio.quitting
                || self.studio.migration.busy()
                || self.studio.runtime.busy(Service::Meeting)
                || self.host.meetings.granted()
            {
                return Err("需唯一已配对连接，并先结束其他会议操作。".into());
            }
            let peer = *self.host.peers.iter().next().unwrap();
            if !self.host.active(peer) {
                return Err("请先连接 Chrome。".into());
            }
            let path = if system {
                None
            } else {
                Some(
                    self.studio
                        .speech_model()
                        .map(|p| p.as_path())
                        .ok_or("请先选择本机 Whisper 模型。")?,
                )
            };
            self.host.meetings.arm(
                peer,
                path,
                self.local.as_ref().ok_or("请先打开本机资料库。")?,
            )
        })();
        if let Err(e) = result {
            self.notice = e;
        } else if self.studio.archived_meetings {
            self.show_meeting_archive(cx);
        }
        cx.notify();
    }
    pub(crate) fn revoke_meeting(&mut self, cx: &mut Context<Self>) {
        let announce = self.host.meetings.external_proposal().is_some()
            || self
                .host
                .meetings
                .grant
                .as_ref()
                .is_some_and(|p| p.dictation.is_none());
        self.end_share();
        if let Some(p) = self.host.meetings.grant.as_mut() {
            let peer = p.peer;
            let stop = if let Some(v) = p.dictation.as_mut() {
                v.cancel("aborted")
            } else if let Some(u) = p.upload.as_mut() {
                u.cancel("aborted")
            } else if !p.done() {
                p.status(Some("aborted"))
            } else {
                None
            };
            if let Some(status) = stop {
                self.host.send(peer, status);
            }
        }
        self.host.meetings.reset();
        self.refresh_voice_state();
        if announce && let Some(peer) = self.meeting_peer() {
            self.send_asr_state(peer);
        }
        cx.notify();
    }

    /// The panel owns its audio graph. Request a normal flush before the
    /// general quit gate stops accepting chunks. Don't block the UI thread on
    /// model shutdown and don't treat an interrupted prefix as complete.
    pub(crate) fn drain_meeting_on_exit(&mut self, cx: &mut Context<Self>) -> bool {
        self.end_share();
        if self.host.meetings.external_active() {
            self.revoke_meeting(cx);
        }
        if !self.host.meetings.busy() {
            return false;
        }
        if self.host.meetings.exiting {
            return true;
        }
        self.host.meetings.exiting = true;
        self.host.meetings.media.begin_exit();
        self.host.meetings.assistant.revoke();
        if let Some(p) = self.host.meetings.grant.as_mut()
            && let Some(meeting) = &mut p.meeting
            && let Some(c) = &mut meeting.capture
        {
            let peer = p.peer;
            c.request_stop();
            let msg = c.status(&meeting.id);
            let done = c.done();
            self.host.send(peer, msg);
            if done {
                self.host.meetings.retire();
            }
        } else {
            self.revoke_meeting(cx);
        }
        self.notice = "正在停止扩展采集并保存已收到的转写…".into();
        cx.notify();
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(100))
                    .await;
                if this
                    .update(cx, |s, cx| {
                        if s.host.meetings.busy() {
                            return false;
                        }
                        s.host.meetings.exiting = false;
                        if s.try_close(cx) {
                            cx.quit();
                        }
                        true
                    })
                    .unwrap_or(true)
                {
                    break;
                }
            }
        })
        .detach();
        true
    }

    pub(super) fn poll_meetings(&mut self, cx: &mut Context<Self>) {
        self.poll_translation_models();
        self.poll_weight(cx);
        self.poll_prewarm();
        self.poll_share(cx);
        // Revoke before polling staged edits or media. Late workers cannot
        // publish or send data on an expired or replaced connection.
        if self
            .host
            .meetings
            .grant
            .as_ref()
            .is_some_and(|p| p.expired() || self.meeting_peer() != Some(p.peer))
        {
            self.revoke_meeting(cx);
        }
        self.poll_external(cx);
        self.poll_meeting_assistant(cx);
        self.poll_meeting_media(cx);
        if self
            .host
            .meetings
            .retiring
            .as_ref()
            .is_some_and(|t| t.is_finished())
            && let Some(handle) = self.host.meetings.retiring.take()
        {
            let _ = handle.join();
            cx.notify();
        }
        let Some(p) = self.host.meetings.grant.as_ref() else {
            return;
        };
        let peer = p.peer;
        let Some(db) = self.local.as_ref() else {
            self.revoke_meeting(cx);
            return;
        };
        let p = self.host.meetings.grant.as_mut().unwrap();
        let Some(worker) = p.worker.as_ref() else {
            return;
        };
        let event = match worker.rx.try_recv() {
            Ok(event) => event,
            Err(TryRecvError::Empty) => {
                let Some(code) = p.active().and_then(Capture::expired) else {
                    return;
                };
                Event::Error(code)
            }
            Err(TryRecvError::Disconnected) => Event::Error("infer_failed"),
        };
        let startup_error = match &event {
            Event::Error(v) => Some(*v),
            _ => None,
        };
        let mut observed = None;
        let reply = match event {
            Event::Ready => {
                p.ready = true;
                // Initial dictation grant covers the advertised 60s start window PLUS a full
                // 45s non-streaming batch recording + WAV upload margin (`R39-P1-05`).
                p.deadline = Instant::now()
                    + Duration::from_secs(initial_ready_grant_secs(
                        p.upload.is_some(),
                        p.dictation.is_some(),
                    ));
                Some(model_state(p.model.as_deref()))
            }
            Event::Dictated(token, text) => {
                let Some(v) = p.dictation.as_mut() else {
                    self.revoke_meeting(cx);
                    return;
                };
                let Some(reply) = v.accept(token, text, p.model.as_deref().unwrap_or("")) else {
                    return;
                };
                if !token.partial {
                    // Align inter-segment grant lifetime with 45s non-streaming batch
                    // recording + WAV upload margin (matching the 60s `Event::Ready` window, `R38-P1-04`).
                    p.deadline = Instant::now()
                        + Duration::from_secs(post_final_dictation_grant_secs(v.done()));
                }
                Some(reply)
            }
            Event::DictationError(token, code) => {
                let Some(v) = p.dictation.as_mut() else {
                    self.revoke_meeting(cx);
                    return;
                };
                let Some(reply) = v.fail_segment(token, code) else {
                    return;
                };
                if !token.partial {
                    p.deadline = Instant::now()
                        + Duration::from_secs(post_final_dictation_grant_secs(v.done()));
                }
                Some(reply)
            }
            Event::Error(code) => {
                if let Some(error) = p.dictation.as_mut().and_then(|v| v.cancel(code)) {
                    self.host.send(peer, error);
                    self.revoke_meeting(cx);
                    return;
                }
                if let Some(error) = p.upload.as_mut().and_then(|u| u.cancel(code)) {
                    self.host.send(peer, error);
                    self.notice = "音频文件识别中断，仅保留已确认的文字。".into();
                    self.revoke_meeting(cx);
                    return;
                }
                p.status(Some(code))
            }
            Event::Saved(commit, gate, feature) if p.upload.is_some() => {
                let has_text = !commit.text.is_empty();
                let upload = p.upload.as_mut().unwrap();
                let result = p
                    .meeting
                    .as_mut()
                    .ok_or(STALE)
                    .and_then(|meeting| upload.accept(db, meeting, commit));
                match result {
                    Ok(ack) => {
                        if has_text {
                            observed = Some(feature);
                        }
                        let _ = gate.send(());
                        p.deadline = Instant::now()
                            + Duration::from_secs(if upload.done() { 300 } else { 60 });
                        let _ = self.studio.refresh(db);
                        Some(ack)
                    }
                    Err(code) => {
                        if let Some(error) = upload.cancel(code) {
                            self.host.send(peer, error);
                        }
                        self.notice = "文件转写已中断，仅保留本机已确认的文字。".into();
                        self.revoke_meeting(cx);
                        return;
                    }
                }
            }
            Event::Saved(commit, gate, feature) => {
                let has_text = !commit.text.is_empty();
                let Some(c) = p.meeting.as_mut().and_then(|m| m.capture.as_mut()) else {
                    self.revoke_meeting(cx);
                    return;
                };
                if let Err(e) = c.accept(db, commit) {
                    c.fail(e);
                } else {
                    if has_text {
                        observed = Some(feature);
                    }
                    let _ = gate.send(());
                }
                let _ = self.studio.refresh(db);
                p.status(None)
            }
        };
        if let Some(feature) = observed {
            p.observe_turn(feature);
        }
        let Some(reply) = reply else {
            self.notice = match startup_error {
                Some(speech::DENIED) => {
                    "未取得系统语音权限。可在系统设置的隐私与安全性中授权，或手动改用本机 Whisper。"
                }
                Some(speech::UNAVAILABLE) => {
                    "当前系统语言不支持设备端识别或暂时不可用。请手动改用本机 Whisper。"
                }
                _ => "转写线程不可用，请重新选择或校验模型。",
            }
            .into();
            self.revoke_meeting(cx);
            return;
        };
        let dictation_done = p.dictation.is_some() && p.done();
        let meeting = p.dictation.is_none();
        let meeting_done = meeting && p.done();
        if p.done() {
            self.host.meetings.retire();
        }
        if reply["type"] == "voice.model.state" {
            self.refresh_voice_state();
            if meeting {
                self.send_asr_state(peer);
            }
        } else {
            self.host.send(peer, reply);
            if dictation_done {
                self.refresh_voice_state();
            } else if meeting_done {
                self.send_asr_state(peer);
            }
        }
        cx.notify();
    }

    pub(super) fn meeting_request(
        &mut self,
        peer: u64,
        m: &Value,
        cx: &mut Context<Self>,
    ) -> Option<Value> {
        if self.host.meetings.sharing()
            && m["type"]
                .as_str()
                .is_some_and(|kind| kind.starts_with("meeting."))
        {
            self.poll_share(cx);
            return Some(self.read_share(peer, m));
        }
        if self
            .host
            .meetings
            .grant
            .as_ref()
            .is_some_and(|p| p.expired() || self.meeting_peer() != Some(p.peer))
        {
            self.revoke_meeting(cx);
        }
        let kind = m["type"].as_str().unwrap_or("");
        if kind == "model.translation.models" {
            return self.translation_models(peer, m);
        }
        if kind.starts_with("meeting.asr.") {
            return self.external_request(peer, m, cx);
        }
        if kind.starts_with("voice.model.")
            || kind.starts_with("voice.binary.")
            || kind == "voice.external.set"
        {
            return Some(self.voice_settings(peer, m, cx));
        }
        if import::handles(m) {
            return self.upload_frame(peer, m, cx);
        }
        if matches!(kind, "voice.refine.request" | "voice.refine.abort") {
            return self.voice_refine(peer, m, cx);
        }
        if (kind.starts_with("voice.stt.") && m.get("queue_contract").is_none())
            || kind == "voice.dictation.hold_state"
        {
            return self.dictation_frame(peer, m, cx);
        }
        if self.host.meetings.dictating()
            && kind.starts_with("meeting.")
            && !matches!(kind, "meeting.asr.get" | "meeting.list")
        {
            return Some(error(DENIED, false));
        }
        if assistant::handles(m) {
            if self.host.meetings.exiting {
                return Some(error(DENIED, false));
            }
            return self.meeting_assist_request(peer, m, cx);
        }
        if media::handles(m) {
            return self.meeting_media_request(peer, m, cx);
        }
        let Some(db) = self.local.as_ref() else {
            return Some(error(DENIED, false));
        };
        let was_active = self
            .host
            .meetings
            .grant
            .as_ref()
            .is_some_and(|p| p.peer == peer && !p.done());
        let response = self.host.meetings.request(peer, m, db);
        if was_active
            && response.is_err()
            && let Some(p) = self.host.meetings.grant.as_mut()
            && p.done()
            && let Some(msg) = p.status(None)
        {
            self.host.send(peer, msg);
        }
        if !matches!(
            m["type"].as_str(),
            Some("voice.stt.chunk" | "voice.stt.partial_request" | "meeting.get")
        ) {
            if m["type"] == "voice.stt.end" {
                let _ = self.studio.refresh(db);
            }
            cx.notify();
        }
        Some(response.unwrap_or_else(|code| {
            error(
                code,
                m["type"]
                    .as_str()
                    .is_some_and(|s| s.starts_with("voice.stt.")),
            )
        }))
    }
}

const fn initial_ready_grant_secs(is_upload: bool, is_dictation: bool) -> u64 {
    if is_upload {
        300
    } else if is_dictation {
        120
    } else {
        60
    }
}

const fn post_final_dictation_grant_secs(done: bool) -> u64 {
    if done { 30 } else { 60 }
}

#[cfg(test)]
mod dictation_grant_window_tests {
    use super::{initial_ready_grant_secs, post_final_dictation_grant_secs};

    #[test]
    fn inter_segment_grant_exceeds_45s_batch_window() {
        assert!(
            initial_ready_grant_secs(false, true) >= 120,
            "R39-P1-05: initial dictation grant MUST cover 60s start window + 45s batch recording + upload margin"
        );
        assert_eq!(initial_ready_grant_secs(true, false), 300);
        assert_eq!(initial_ready_grant_secs(false, false), 60);
        assert!(
            post_final_dictation_grant_secs(false) > 45,
            "R38-P1-04: active continuous batch dictation inter-segment grant MUST exceed 45s LOCAL_STT_MAX_RECORD_MS"
        );
        assert_eq!(post_final_dictation_grant_secs(false), 60);
        assert_eq!(post_final_dictation_grant_secs(true), 30);
    }
}
