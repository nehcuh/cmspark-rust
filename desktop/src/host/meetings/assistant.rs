//! The speech grant never authorizes generative inference. The desktop
//! separately pins local task receivers for the current paired panel.
//! Preview tokens and model replies cannot cross that boundary.
mod content;
mod generation;
mod grouping;
mod live;
pub(super) use grouping::Grouping;
mod refine;
mod resources;
mod service;
#[cfg(test)]
mod tests;
mod transcript;
mod vision;

use super::{Api, Context, Meeting, Meetings, Service, Store, Uuid, Value, Workspace, json};
use crate::{
    inference::Provider,
    library::policy,
    runtime::Model,
    store::host_config::ModelTask,
    store::jobs::{
        Kind,
        extension::{Archive, Writer},
    },
};
pub(super) use content::Notes;
use content::{Outcome, stage};
use ring::digest::{SHA256, digest};
use std::{
    collections::BTreeMap,
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    thread::JoinHandle,
    time::{Duration, Instant},
};

const DENY: &str = "assistant_not_approved";
const DISCLOSURE_DENY: &str = "receiver_disclosure_required";
const BAD: &str = "invalid_message";
const STALE: &str = "consent_changed";
const BUSY: &str = "meeting_busy";
const FAILED: &str = "model_failed";
const SAVE: &str = "save_failed";
const LIVE: &str = "meeting.live";
const TRANSLATE: &str = "meeting.translation";
const EDIT: &str = "meeting.assist";
const MINUTES: &str = "meeting.generate_minutes";
const EXPORT: &str = "meeting.export_knowledge";
const MATERIAL: &str = "meeting.material";
const SET_REFERENCE: &str = "meeting.set_reference";

pub(super) fn handles(m: &Value) -> bool {
    m["type"].as_str().is_some_and(transcript::handles)
        || matches!(
            m["type"].as_str(),
            Some(
                grouping::ACTION
                    | "meeting.diarize.upload_start"
                    | "meeting.diarize.upload_chunk"
                    | "meeting.diarize.upload_end"
                    | LIVE
                    | EDIT
                    | MINUTES
                    | MATERIAL
                    | EXPORT
                    | "meeting.prepare_knowledge_export"
                    | "meeting.prepare_assist"
                    | "meeting.prepare_minutes"
                    | "meeting.save_minutes"
                    | SET_REFERENCE
                    | "meeting.import_reference"
                    | "meeting.translation.list"
                    | "meeting.translation.prepare"
                    | "meeting.translation.run"
                    | "meeting.translation.cancel"
                    | "meeting.visual.list"
                    | "meeting.visual.prepare"
                    | "meeting.visual.recover"
                    | vision::LANE
                    | "meeting.visual.cancel"
                    | "meeting.visual.remove"
            )
        )
}

fn fault(kind: &str, code: &str) -> Value {
    let message = match code {
        "pcm_mismatch" => "音频片段与本次授权的原始转写不匹配。",
        grouping::MISSING => "可区分的有声片段不足，请减少分组数量或手动标记。",
        grouping::UNAVAILABLE => "请先在桌面授权分组，再开始转写。仅支持未修改的完整原稿。",
        DENY if kind == SET_REFERENCE => {
            "笔记尚未保存。请在桌面「会议」允许校订本次转写并保存笔记，再回到这场会议。"
        }
        DENY if transcript::handles(kind) => {
            "请在桌面会议页允许本次文字编辑，或为当前转写单独允许会议助手。"
        }
        DENY => "请先在桌面会议页为当前配对连接单独允许本机翻译与会议助手。",
        DISCLOSURE_DENY => {
            "目标接收方尚未授权本次会议材料所需的敏感外发类别，请先在桌面设置中为该精确接收方单独授权，再重新核对并生成。"
        }
        "vision_not_approved" => "请先在桌面会议页为本次已完成的录屏允许本机画面复核。",
        "legacy_visual_archive" => "旧版画面文件请从桌面设置导入，仅恢复完整文字，原件不会被改写。",
        STALE | "minutes_consent_changed" | "assist_context_expired" => {
            "本次确认已失效，内容、模型或会话可能已变化，请重新核对。"
        }
        BUSY => "本次会议还有操作进行中，请等待后再试。",
        SAVE => "写入本机会议档案失败，未登记为已保存。",
        "too_long" => "会议材料超出上限，请缩短文字后重试。",
        "stale" => "本段转写已变化，请重新选择。",
        "blocked" => "文字中可能含有凭据，未发送。请移除敏感信息后重试。",
        "aborted" => "本次操作已取消或超时。",
        "empty_transcript" => "请先保存转写。",
        "minutes_required" => "请先生成当前版本的纪要。",
        "unsupported" => "当前版本仅支持本场会议的文字，不支持该选项。",
        FAILED => "本机模型没有返回可核对的完整结果，请重试。原稿不受影响。",
        _ => "本次会议请求无效，请核对输入后重试。",
    };
    let name = if kind.starts_with(TRANSLATE) {
        "meeting.translation.error"
    } else if kind == LIVE {
        "meeting.live.error"
    } else if kind == MATERIAL {
        "meeting.material.error"
    } else {
        "meeting.error"
    };
    json!({"type":name,"v":1,"code":code,"message":message})
}

fn hash(s: &str) -> String {
    hex::encode(digest(&SHA256, s.as_bytes()))
}
fn uid() -> String {
    Uuid::new_v4().to_string()
}
fn len(s: &str) -> usize {
    s.encode_utf16().count()
}
pub(super) fn clean(s: &str, max: usize) -> Api<&str> {
    if s.len() > max.saturating_mul(4) || len(s) > max {
        return Err("too_long");
    }
    if s.chars().any(|c| {
        c.is_control() && !matches!(c, '\n' | '\r' | '\t')
            || matches!(c,'\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
    }) {
        return Err(BAD);
    }
    if policy::sensitive(&s.to_lowercase()) {
        return Err("blocked");
    }
    Ok(s)
}
fn text(v: &Value, max: usize) -> Api<&str> {
    clean(v.as_str().filter(|s| !s.trim().is_empty()).ok_or(BAD)?, max)
}
fn only(m: &Value, fields: &[&str]) -> Api<()> {
    if m.as_object().is_some_and(|o| {
        o.keys().all(|k| {
            matches!(k.as_str(), "type" | "v" | "id" | "meeting_id") || fields.contains(&k.as_str())
        })
    }) {
        Ok(())
    } else {
        Err(BAD)
    }
}

struct Token {
    id: String,
    scope: String,
    until: Instant,
    cursor: usize,
    runs: std::collections::HashSet<Uuid>,
}

struct Pending {
    preview: Option<live::Preview>,
    generation: Option<u64>,
    lane: &'static str,
    owner: String,
    request: String,
    token: Option<String>,
    deadline: Instant,
    stop: Arc<AtomicBool>,
    task: JoinHandle<Api<Outcome>>,
}
impl Pending {
    fn cancel(&self) {
        self.stop.store(true, Ordering::Release)
    }
}

#[derive(Default)]
pub(super) struct Assistant {
    review: vision::Review,
    // A frame batch always needs its own explicit grant, even when it
    // inherits the same local connection as the meeting assistant.
    pub(super) visual: Option<Arc<Model>>,
    pub(super) visual_bound: bool,
    catalog: BTreeMap<String, (String, String, String)>,
    imported_references: BTreeMap<String, crate::store::taints::TaintSet>,
    model: Option<Arc<Model>>,
    translation: Option<Arc<Model>>,
    minutes: Option<Arc<Model>>,
    tickets: BTreeMap<&'static str, Token>,
    pending: Vec<Pending>,
}

impl Drop for Assistant {
    fn drop(&mut self) {
        self.revoke()
    }
}

impl Assistant {
    pub(super) fn busy(&self) -> bool {
        !self.pending.is_empty()
    }
    pub(crate) fn cancel_model_jobs(&mut self) {
        for job in &self.pending {
            job.cancel()
        }
    }
    pub(super) fn revoke(&mut self) {
        self.review = Default::default();
        self.visual = None;
        self.visual_bound = false;
        self.model = None;
        self.translation = None;
        self.minutes = None;
        self.catalog.clear();
        self.tickets.clear();
        for job in &self.pending {
            job.cancel()
        }
    }

    fn matches(&self, target: Option<Model>) -> bool {
        self.model
            .as_ref()
            .is_some_and(|m| target.is_some_and(|now| m.same_target(&now)))
    }
    fn prepare(&mut self, lane: &'static str, scope: String, seconds: u64) -> Api<String> {
        if self.pending.iter().any(|p| p.lane == lane) {
            return Err(BUSY);
        }
        let id = uid();
        self.tickets.insert(
            lane,
            Token {
                id: id.clone(),
                scope,
                until: Instant::now() + Duration::from_secs(seconds),
                cursor: 0,
                runs: Default::default(),
            },
        );
        Ok(id)
    }
    fn verify(&mut self, lane: &'static str, key: &Value, scope: &str, single: bool) -> Api<usize> {
        let token = self
            .tickets
            .get(lane)
            .filter(|t| t.id == *key && t.until > Instant::now() && t.scope == scope)
            .ok_or(STALE)?;
        let cursor = token.cursor;
        if single {
            self.tickets.remove(lane);
        }
        Ok(cursor)
    }
    fn cancel(&mut self, lane: &str, token: &Value) {
        if self.tickets.get(lane).is_some_and(|t| t.id == *token) {
            self.tickets.remove(lane);
        }
        for p in &self.pending {
            if p.lane == lane && p.token.as_deref().is_some_and(|id| id == token) {
                p.cancel()
            }
        }
    }
    fn launch(
        &mut self,
        lane: &'static str,
        owner: &str,
        m: &Value,
        db: &Store,
        run: impl FnOnce(&Model, &Path, Arc<AtomicBool>) -> Api<Outcome> + Send + 'static,
    ) -> Api<Option<Value>> {
        let model = self.lane_model(lane).cloned().ok_or(DENY)?;
        self.launch_local(lane, owner, m, db, move |dir, cancel| {
            run(&model, dir, cancel)
        })
    }
    fn lane_model(&self, lane: &str) -> Option<&Arc<Model>> {
        match lane {
            TRANSLATE => self.translation.as_ref().or(self.model.as_ref()),
            MINUTES => self.minutes.as_ref().or(self.model.as_ref()),
            vision::LANE => self.visual.as_ref(),
            _ => self.model.as_ref(),
        }
    }
    fn binding_matches(selected: Option<&Model>, target: crate::Result<Option<Model>>) -> bool {
        match (selected, target) {
            (None, Ok(None)) => true,
            (Some(selected), Ok(Some(current))) => selected.same_target(&current),
            _ => false,
        }
    }
    fn bindings_current(&self, workspace: &Workspace) -> bool {
        let translation = if self.translation.is_some() {
            workspace.task_target(ModelTask::Translation).map(Some)
        } else {
            workspace.pinned_translation()
        };
        Self::binding_matches(self.translation.as_deref(), translation)
            && Self::binding_matches(self.minutes.as_deref(), workspace.pinned_minutes())
            && self.visual.as_ref().is_none_or(|model| {
                workspace
                    .pinned_task(ModelTask::Visual)
                    .is_ok_and(|p| p.is_some() == self.visual_bound)
                    && workspace.unchanged_task_target(model, ModelTask::Visual)
            })
    }
    fn launch_local(
        &mut self,
        lane: &'static str,
        owner: &str,
        m: &Value,
        db: &Store,
        run: impl FnOnce(&Path, Arc<AtomicBool>) -> Api<Outcome> + Send + 'static,
    ) -> Api<Option<Value>> {
        let dir = db.meeting_dir().map_err(|_| SAVE)?;
        let cancel: Arc<AtomicBool> = Arc::default();
        let stop = cancel.clone();
        let request = text(&m["id"], 200)?.to_owned();
        let seconds = match lane {
            refine::LANE => 20,
            TRANSLATE => 60,
            LIVE => 120,
            MATERIAL => 12,
            MINUTES | EDIT => 165,
            vision::LANE => 145,
            _ => 7,
        };
        let task = std::thread::Builder::new()
            .name("panel-meeting-text".into())
            .spawn(move || {
                if cancel.load(Ordering::Acquire) {
                    return Err("aborted");
                }
                run(&dir, cancel)
            })
            .map_err(|_| BUSY)?;
        self.pending.push(Pending {
            preview: None,
            generation: if lane == refine::LANE {
                m["refineGen"].as_u64()
            } else {
                None
            },
            lane,
            owner: owner.into(),
            request,
            token: m["token"]
                .as_str()
                .or_else(|| m["consent_token"].as_str())
                .map(str::to_owned),
            stop,
            deadline: Instant::now() + Duration::from_secs(seconds),
            task,
        });
        Ok(None)
    }
    fn poll(
        &mut self,
        meeting: Option<&mut Meeting>,
        db: Option<&Store>,
    ) -> Option<(String, Value)> {
        for p in &self.pending {
            if p.deadline <= Instant::now() {
                p.cancel();
            }
        }
        let index = self.pending.iter().position(|p| p.task.is_finished())?;
        let p = self.pending.swap_remove(index);
        if p.lane == vision::LANE {
            self.review.clear_plan();
        }
        let result = p.task.join().unwrap_or(Err(FAILED));
        if let Some(generation) = p.generation {
            return Some((
                p.request,
                refine::response(self.model.is_some(), &p.owner, generation, &p.stop, result),
            ));
        }
        let db = db?;
        let meeting = meeting.filter(|s| s.id == p.owner || p.owner.is_empty())?;
        let result = if (self.model.is_none() && p.lane != transcript::LANE)
            || p.stop.load(Ordering::Acquire)
        {
            Err("aborted")
        } else {
            result.and_then(|result| self.accept(meeting, db, result))
        };
        Some((p.request, result.unwrap_or_else(|e| fault(p.lane, e))))
    }
}
impl Meetings {
    pub(crate) fn visual_retry(&self) -> Option<(u64, &str, usize)> {
        let grant = self.grant.as_ref().filter(|p| p.ready && !p.expired())?;
        let meeting = grant.meeting.as_ref()?;
        let count = self.assistant.review.pending_count();
        (count > 0
            && meeting.retained
            && !meeting.recording()
            && !self.assistant.busy()
            && self.vision_allowed()
            && self.assistant_enabled()
            && !self.exiting)
            .then_some((grant.peer, &meeting.id, count))
    }

    pub(crate) fn assistant_enabled(&self) -> bool {
        self.assistant.model.is_some()
    }
}
impl Workspace {
    pub(crate) fn pinned_minutes(&self) -> crate::Result<Option<Model>> {
        if self.host.meetings.dictating() {
            return Ok(None);
        }
        self.pinned_task(ModelTask::Minutes)
    }

    pub(crate) fn meeting_local_target(&self, task: ModelTask) -> Option<Model> {
        self.task_target(task)
            .ok()
            .filter(|model| model.endpoint.provider() == Provider::Local)
    }

    fn assistant_target(&self) -> Option<Model> {
        if self.host.meetings.importing_file() || self.host.meetings.external_active() {
            return None;
        }
        let p = self.host.meetings.grant.as_ref()?;
        if self.host.peers.len() != 1
            || !self.host.active(p.peer)
            || self.host.meetings.exiting
            || p.expired()
            || self.studio.quitting
            || self.studio.migration.busy()
            || self.studio.runtime.busy(Service::Meeting)
            || self.chosen.trim().is_empty()
        {
            return None;
        }
        let endpoint = self.auxiliary_endpoint().ok()?;
        (endpoint.provider() == Provider::Local).then(|| Model {
            endpoint,
            name: self.chosen.clone(),
            usage: self.request_usage,
        })
    }
    pub(crate) fn approve_meeting_assistant(&mut self, cx: &mut Context<Self>) {
        if let Some(model) = self.assistant_target()
            && let Ok(translation) = self.task_target(ModelTask::Translation)
            && let Ok(minutes) = self.pinned_minutes()
            && !self.host.meetings.assistant_enabled()
        {
            self.host.meetings.assistant.translation = Some(Arc::new(translation));
            self.host.meetings.assistant.minutes = minutes.map(Arc::new);
            self.host.meetings.assistant.model = Some(Arc::new(model));
            if self.host.meetings.dictating() {
                self.refresh_voice_state();
            }
            self.notice.clear();
        } else {
            self.notice = "请确认已为当前 Chrome 连接授权本次转写，并在设置中选择本机模型。".into();
        }
        cx.notify();
    }
    pub(crate) fn revoke_meeting_assistant(&mut self, cx: &mut Context<Self>) {
        self.host.meetings.assistant.revoke();
        if self.host.meetings.dictating() {
            self.refresh_voice_state();
        }
        self.notice = "已停止扩展助手。已交给模型的文字和画面无法撤回，转写仍可独立使用。".into();
        cx.notify();
    }
    pub(super) fn check_assistant(&mut self, cx: &mut Context<Self>) {
        if self.host.meetings.assistant_enabled()
            && (!self
                .host
                .meetings
                .assistant
                .matches(self.assistant_target())
                || !self.host.meetings.assistant.bindings_current(self))
        {
            self.revoke_meeting_assistant(cx);
        }
    }
    pub(super) fn poll_meeting_assistant(&mut self, cx: &mut Context<Self>) {
        self.check_assistant(cx);
        let s = &mut self.host.meetings;
        if !s.assistant.busy() {
            return;
        }
        let peer = s.grant.as_ref().map(|p| p.peer);
        let meeting = s.grant.as_mut().and_then(|p| p.meeting.as_mut());
        let preview = meeting
            .as_deref()
            .and_then(|meeting| s.assistant.live_preview(meeting));
        let completed = s.assistant.poll(meeting, self.local.as_ref());
        if s.assistant
            .pending
            .iter()
            .any(|p| p.lane == LIVE && !p.stop.load(Ordering::Acquire))
            && let (Some(peer), Some(delta)) = (peer, preview)
        {
            self.host.send(peer, delta);
        }
        if let Some((id, response)) = completed
            && let Some(peer) = peer
        {
            self.host.response(peer, &json!({"id":id}), response);
            if let Some(db) = &self.local {
                let _ = self.studio.refresh(db);
            }
            cx.notify();
        }
    }
    pub(super) fn meeting_assist_request(
        &mut self,
        peer: u64,
        m: &Value,
        cx: &mut Context<Self>,
    ) -> Option<Value> {
        self.check_assistant(cx);
        let kind = m["type"].as_str().unwrap_or_default();
        let s = &mut self.host.meetings;
        let action = (|| {
            if s.importing_file() {
                return Err(BUSY);
            }
            let p = s
                .grant
                .as_mut()
                .filter(|p| p.peer == peer && p.ready && !p.expired())
                .ok_or(DENY)?;
            let db = self.local.as_ref().ok_or(DENY)?;
            if kind.starts_with("meeting.diarize.upload_")
                || (kind == grouping::ACTION && m.get("pcm_session").is_some())
            {
                return s.assistant.pcm_frame(p, m, db);
            }
            if kind == grouping::ACTION {
                return s.assistant.auto_group(p, m, db);
            }
            // Only an approved correction of a finished on-device transcription
            // can save notes without an assistant. Keep other edit grants intact.
            let local_edits = p.local_edits
                && (kind != SET_REFERENCE
                    || (p.done() && p.model.as_deref().is_some_and(|m| m != super::external::ID)));
            let meeting = p.meeting.as_mut().ok_or(DENY)?;
            s.assistant.route(meeting, peer, m, kind, db, local_edits)
        })();
        action.unwrap_or_else(|e| Some(fault(kind, e)))
    }
}
