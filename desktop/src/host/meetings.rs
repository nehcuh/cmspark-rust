//! A desktop grant covers one local model, one authenticated connection and
//! one new capture. The extension remains responsible for its device prompt.
//! No input device or prior desktop transcript is opened by this module.
mod capture;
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
        "contract_unavailable" => "当前仅支持本机连续转写，不保留音频。",
        _ => "本次连续转写未完成，请核对桌面会议页。",
    };
    json!({"type":if voice{"voice.stt.error"}else{"meeting.error"},"v":1,"code":code,"message":message})
}
fn model_state(model: Option<&str>) -> Value {
    let id = model.unwrap_or("medium");
    json!({"type":"voice.model.state","v":1,"sttEngine":"local","localModelId":id,
        "models":{(id):{"status":if model.is_some(){"ready"}else{"absent"}}},"binary":{"status":"ready"}})
}

struct Meeting {
    id: String,
    title: String,
    started: String,
    ended: Option<String>,
    capture: Option<Capture>,
}

impl Meeting {
    fn snapshot(&self) -> Value {
        let mut info = json!({"id":self.id,"title":self.title,"started_at":self.started,"ended_at":self.ended,
            "thread_id":null,"privacy":{"stt_engine":"local","audio_retained":false},
            "capture_epoch":0,"status":"draft","transcript":[],"original_transcript":[]});
        if let Some(c) = &self.capture {
            info["capture_epoch"] = json!(1);
            info["capture_summary"] = c.summary(&self.id);
            info["status"] = json!(if c.done() { "ready" } else { "recording" });
            info["transcript"] = json!(c.lines);
            info["original_transcript"] = json!(c.lines);
        }
        info
    }
    fn begin(&mut self, m: &Value) -> Api<Value> {
        if self.capture.is_some() || m["expected_capture_epoch"] != 0 {
            return Err(STALE);
        }
        if m["privacy_ack_v1"] != true || m["privacy_ack_v2"] != true {
            return Err(DENIED);
        }
        if m["queue_contract"] != 1
            || m["audio_retained"] != false
            || m["live_asr"] != "local"
            || m.get("sessionId").is_some()
            || m.get("capture_epoch").is_some()
            || !keys(
                m,
                &[
                    "meeting_id",
                    "capture_id",
                    "expected_capture_epoch",
                    "privacy_ack_v1",
                    "privacy_ack_v2",
                    "audio_retained",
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
        let active = Capture::new(capture.into(), speaker);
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
    model: String,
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
        self.active().is_some_and(Capture::done)
    }
    fn expired(&self) -> bool {
        self.active().is_none_or(|c| c.done()) && self.deadline <= Instant::now()
    }
    fn model_id(&self) -> Option<&str> {
        (self.ready && !self.expired() && !self.done()).then_some(&self.model)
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
            let meetings: Vec<_> = self.meeting.iter().map(Meeting::snapshot).collect();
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
            return c.voice(
                &meeting.id,
                m,
                &self.model,
                &self.worker.as_ref().ok_or(STALE)?.tx,
                db,
            );
        }
        if m.get("meeting_id").unwrap_or(&m["id"]) != &meeting.id {
            return Err(STALE);
        }
        match kind {
            "meeting.start" => meeting.begin(m),
            "meeting.get" => {
                Ok(json!({"type":"meeting.get_result","v":1,"meeting":meeting.snapshot()}))
            }
            "meeting.end" => {
                let c = meeting
                    .capture
                    .as_ref()
                    .filter(|c| c.done())
                    .ok_or("resource_conflict")?;
                if m.get("queue_contract").is_some()
                    && (m["queue_contract"] != 1
                        || m["capture_id"] != c.id
                        || m["capture_epoch"] != 1)
                {
                    return Err(STALE);
                }
                meeting
                    .ended
                    .get_or_insert_with(|| chrono::Utc::now().to_rfc3339());
                Ok(
                    json!({"type":"meeting.ended","v":1,"meeting":meeting.snapshot(),"audio_deleted":true}),
                )
            }
            _ => Err("contract_unavailable"),
        }
    }
}

#[derive(Default)]
pub(crate) struct Meetings {
    grant: Option<Permit>,
    retiring: Option<JoinHandle<()>>,
}
impl Meetings {
    pub(crate) fn busy(&self) -> bool {
        self.grant.as_ref().is_some_and(|p| !p.done())
            || self.retiring.as_ref().is_some_and(|t| !t.is_finished())
    }
    pub(crate) fn granted(&self) -> bool {
        self.grant.is_some()
    }
    pub(crate) fn label(&self) -> String {
        if let Some(p) = &self.grant {
            if let Some(c) = p.active() {
                if c.done() {
                    return format!("已结束 · 原稿 {} 段，断开后仅在本机保留", c.lines.len());
                }
                return format!(
                    "扩展转写中 · 收到 {} 秒音频，已保存 {} 段",
                    c.received / capture::RATE,
                    c.lines.len()
                );
            }
            return if p.ready {
                "已允许下一次转写，请在 60 秒内从 Chrome 启动".into()
            } else {
                "正在校验本机模型…".into()
            };
        }
        "允许当前唯一配对连接在 60 秒内发起一次转写。只在本机保存原稿并同步给该扩展，不保存音频。请先取得参会者同意。".into()
    }
    fn arm(&mut self, peer: u64, path: &Path, db: &Store) -> Result<(), String> {
        if self.busy() {
            return Err("请先结束当前扩展转写。".into());
        }
        let name = path
            .file_name()
            .and_then(|s| s.to_str())
            .and_then(|s| s.strip_prefix("ggml-"))
            .and_then(|s| s.strip_suffix(".bin"))
            .filter(|s| matches!(*s, "small" | "medium" | "large-v3-turbo"))
            .ok_or("请先选择受支持的 Whisper 模型。")?;
        let worker =
            Worker::start(path.to_owned(), db.meeting_dir()?).map_err(|_| "无法启动转写线程。")?;
        self.grant = Some(Permit {
            peer,
            model: name.into(),
            ready: false,
            deadline: Instant::now() + Duration::from_secs(60),
            worker: Some(worker),
            meeting: None,
        });
        Ok(())
    }
    fn retire(&mut self) {
        if let Some(p) = self.grant.as_mut()
            && let Some(worker) = p.worker.take()
        {
            self.retiring = worker.retire();
            p.deadline = Instant::now() + Duration::from_secs(300);
        }
    }
    pub(super) fn disconnect(&mut self, peer: u64) {
        if self.grant.as_ref().is_some_and(|p| p.peer == peer) {
            self.reset();
        }
    }
    pub(super) fn reset(&mut self) {
        self.retire();
        self.grant = None;
    }
    fn request(&mut self, peer: u64, m: &Value, db: &Store) -> Api<Value> {
        let kind = m["type"].as_str().ok_or(BAD)?;
        let permit = self
            .grant
            .as_mut()
            .filter(|p| p.peer == peer && !p.expired());
        let model = permit.as_ref().and_then(|p| p.model_id());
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
                "segmentMs":8000,"requestTimeoutMs":330000,"configIdentity":hex::encode(hash)}}),
            );
        }
        if kind == "meeting.list" && permit.is_none() {
            return Ok(json!({"type":"meeting.list_result","v":1,"meetings":[]}));
        }
        let p = permit.filter(|p| p.ready).ok_or(DENIED)?;
        let result = p.request(m, kind, db);
        if p.done() {
            self.retire();
        }
        result
    }
}

impl Workspace {
    pub(crate) fn approve_meeting(&mut self, cx: &mut Context<Self>) {
        let result = (|| -> Result<(), String> {
            if self.host.peers.len() != 1
                || self.studio.quitting
                || self.studio.mac.migration.busy()
                || self.studio.runtime.busy(Service::Meeting)
                || self.host.meetings.granted()
            {
                return Err("需唯一已配对连接，并先结束其他会议操作。".into());
            }
            let peer = *self.host.peers.iter().next().unwrap();
            if !self.host.active(peer) {
                return Err("请先连接 Chrome。".into());
            }
            let path = self
                .studio
                .mac
                .model
                .as_ref()
                .ok_or("请先选择本机 Whisper 模型。")?;
            self.host.meetings.arm(
                peer,
                path,
                self.local.as_ref().ok_or("请先打开本机资料库。")?,
            )
        })();
        if let Err(e) = result {
            self.notice = e;
        }
        cx.notify();
    }
    pub(crate) fn revoke_meeting(&mut self, cx: &mut Context<Self>) {
        if let Some(p) = self.host.meetings.grant.as_mut() {
            let peer = p.peer;
            if !p.done()
                && let Some(status) = p.status(Some("aborted"))
            {
                self.host.send(peer, status);
            }
            self.host.send(peer, model_state(None));
        }
        self.host.meetings.reset();
        cx.notify();
    }

    pub(super) fn poll_meetings(&mut self, cx: &mut Context<Self>) {
        let Some(p) = self.host.meetings.grant.as_ref() else {
            return;
        };
        let peer = p.peer;
        if !self.host.active(peer)
            || p.expired()
            || self.studio.quitting
            || self.studio.mac.migration.busy()
            || self.studio.runtime.busy(Service::Meeting)
            || self.host.peers.len() != 1
        {
            self.revoke_meeting(cx);
            return;
        }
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
        let reply = match event {
            Event::Ready => {
                p.ready = true;
                p.deadline = Instant::now() + Duration::from_secs(60);
                Some(model_state(Some(&p.model)))
            }
            Event::Error(code) => p.status(Some(code)),
            Event::Saved(commit) => {
                let Some(c) = p.meeting.as_mut().and_then(|m| m.capture.as_mut()) else {
                    self.revoke_meeting(cx);
                    return;
                };
                if let Err(e) = c.accept(db, commit) {
                    c.fail(e);
                }
                let _ = self.studio.refresh(db);
                p.status(None)
            }
        };
        let Some(reply) = reply else {
            self.notice = "转写线程不可用，请重新选择或校验模型。".into();
            self.revoke_meeting(cx);
            return;
        };
        if p.done() {
            self.host.meetings.retire();
        }
        self.host.send(peer, reply);
        cx.notify();
    }

    pub(super) fn meeting_request(
        &mut self,
        peer: u64,
        m: &Value,
        cx: &mut Context<Self>,
    ) -> Value {
        if self.host.meetings.granted()
            && (self.host.peers.len() != 1 || self.studio.runtime.busy(Service::Meeting))
        {
            self.revoke_meeting(cx);
        }
        let Some(db) = self.local.as_ref() else {
            return error(DENIED, false);
        };
        let response = self.host.meetings.request(peer, m, db);
        if !matches!(
            m["type"].as_str(),
            Some("voice.stt.chunk" | "voice.stt.partial_request" | "meeting.get")
        ) {
            if m["type"] == "voice.stt.end" {
                let _ = self.studio.refresh(db);
            }
            cx.notify();
        }
        response.unwrap_or_else(|code| {
            error(
                code,
                m["type"]
                    .as_str()
                    .is_some_and(|s| s.starts_with("voice.stt.")),
            )
        })
    }
}
