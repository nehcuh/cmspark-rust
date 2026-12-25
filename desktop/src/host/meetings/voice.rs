//! Desktop speech capabilities are scoped to the current authenticated
//! connection. File paths, disk layout and microphone identities stay local.
use super::*;
mod dictation;
pub(super) mod prewarm;
use crate::transcription::catalog;
pub(super) use dictation::{Dictation, Sample};

fn issue(message: &str) -> Value {
    json!({"type":"voice.model.error","v":1,"code":"desktop_model_required","message":message})
}
impl Workspace {
    pub(crate) fn voice_owner(&self, peer: Option<u64>) -> bool {
        peer.is_none_or(|p| self.host.peers.len() == 1 && self.host.active(p))
    }
    pub(crate) fn refresh_voice_state(&self) {
        for &peer in &self.host.peers {
            if self.host.active(peer) {
                self.host.send(peer, self.voice_state(peer));
            }
        }
    }
    pub(super) fn voice_state(&self, peer: u64) -> Value {
        let permit = self
            .host
            .meetings
            .grant
            .as_ref()
            .filter(|p| p.peer == peer && !p.expired());
        let model = permit.and_then(Permit::model_id);
        let mut result = model_state(model);
        let active = self.studio.speech_model().and_then(|p| catalog::id(p));
        if model.is_none()
            && let Some(id) = active
        {
            result["localModelId"] = json!(id);
            result["models"][id] = json!({"status":"absent"});
        }
        self.studio.voice.prefs().status(&mut result);
        let speaker = catalog::speaker::ID;
        result["diarizeModel"] = if self.studio.voice.speaker_path().is_some() {
            json!({"modelId":speaker, "status":"ready", "bytesOnDisk":catalog::speaker::SIZE})
        } else {
            json!({"modelId":speaker, "status":"absent"})
        };
        result["lastDownloadError"] = Value::Null;
        if let Some((owner, id)) = self.host.meetings.failed_install
            && owner == peer
        {
            result["lastDownloadError"] = json!(format!(
                "{id} 未安装。请在桌面会议页核对原因和可用空间后重试。"
            ));
            result["lastDownloadModelId"] = json!(id);
            if id == speaker {
                result["diarizeModel"]["error"] = json!("未安装。请在桌面会议页核对文件后重试。");
            }
        }
        let (preload, hits) = self.warm_state(peer);
        result["desktopVoice"] = json!({"active":active,"preload":preload,"preloadHits":hits,
            "registered":self.studio.voice.entries().collect::<Vec<_>>(),
            "dictation":false,"refine":false});
        if let Some(p) = self
            .studio
            .voice
            .proposal
            .as_ref()
            .filter(|p| p.owner == Some(peer))
        {
            result["desktopVoice"]["operation"] =
                json!({"modelId":p.model.id,"status":if p.remove{"remove"}else{"install"}});
        }
        if let Some(t) = self
            .studio
            .voice
            .transfer
            .as_ref()
            .filter(|p| p.owner == Some(peer))
        {
            result["desktopVoice"]["operation"] =
                json!({"modelId":t.model.id,"status":"downloading","percent":t.percent()});
            if t.model.id == speaker {
                result["diarizeModel"]["status"] = json!("downloading");
            }
        }
        if let Some(v) = permit
            .filter(|p| p.ready)
            .and_then(|p| p.dictation.as_ref())
        {
            result["desktopVoice"]["session"] = json!(v.session);
            result["desktopVoice"]["dictation"] = json!(!v.done());
            result["desktopVoice"]["refine"] = json!(self.host.meetings.assistant_enabled());
            result["desktop_voice_nonce"] = json!(v.nonce.to_string());
        }
        result
    }
    pub(super) fn voice_settings(&mut self, peer: u64, m: &Value, cx: &mut Context<Self>) -> Value {
        if !self.host.active(peer) || m.get("v").is_some_and(|v| v != 1) {
            return issue("请先重新连接当前桌面版。");
        }
        match m["type"].as_str() {
            Some("voice.model.get_state") => self.voice_state(peer),
            Some(
                kind @ ("voice.model.download"
                | "voice.model.delete"
                | "voice.model.cancel"
                | "voice.model.diarize_download"
                | "voice.model.diarize_cancel"
                | "voice.model.diarize_delete"),
            ) if m["source"] == "settings"
                && m["user_gesture"] == true
                && self.voice_owner(Some(peer))
                && m.as_object().is_some_and(|o| {
                    o.keys().all(|k| {
                        matches!(
                            k.as_str(),
                            "type" | "v" | "id" | "source" | "user_gesture" | "modelId"
                        )
                    })
                }) =>
            {
                let id = if kind.starts_with("voice.model.diarize_") {
                    if m.get("modelId").is_some_and(|v| v != catalog::speaker::ID) {
                        return issue("请重新选择说话人模型。");
                    }
                    catalog::speaker::ID
                } else {
                    let Some(id) = m["modelId"]
                        .as_str()
                        .filter(|id| *id != catalog::speaker::ID)
                    else {
                        return issue("请重新选择 Whisper 模型。");
                    };
                    id
                };
                let result = if matches!(kind, "voice.model.cancel" | "voice.model.diarize_cancel")
                {
                    self.stop_weight(Some(peer), id, cx)
                } else {
                    self.propose_weight(
                        Some(peer),
                        id,
                        matches!(kind, "voice.model.delete" | "voice.model.diarize_delete"),
                        cx,
                    )
                };
                match result {
                    Ok(()) => self.voice_state(peer),
                    Err(e) => issue(&e),
                }
            }
            Some("voice.model.set_prefs") => {
                let error = |why: &str| json!({"type":"error","error":why});
                if m["source"] != "settings"
                    || self.meeting_peer() != Some(peer)
                    || !self.can_switch_voice()
                {
                    return error("请先结束语音授权，再从设置保存听写偏好。");
                }
                let Some(db) = self.local.as_ref() else {
                    return error("本机资料库不可用");
                };
                if m["modelPrewarm"] == true
                    && (m["user_gesture"] != true
                        || self.studio.voice.active().is_none()
                        || m["expected_active"] != json!(self.studio.voice.active())
                        || self.studio.voice.selected().as_ref() != self.studio.speech_model())
                {
                    return error("请先在桌面登记并启用本机权重，再确认预载。");
                }
                match self.studio.voice.save_prefs(db, m) {
                    Ok(()) => {
                        self.poll_prewarm();
                        self.voice_state(peer)
                    }
                    Err(e) => error(&e),
                }
            }
            Some("voice.model.set_active")
                if self.meeting_peer() == Some(peer)
                    && m["source"] == "settings"
                    && m["user_gesture"] == true
                    && m.get("expected_active").is_some()
                    && m["expected_active"]
                        == json!(self.studio.speech_model().and_then(|p| catalog::id(p))) =>
            {
                let Some(id) = m["modelId"].as_str() else {
                    return issue("请选择已登记模型。");
                };
                match self.select_voice(id, false, cx) {
                    Ok(()) => self.voice_state(peer),
                    Err(e) => issue(&e),
                }
            }
            Some("voice.model.set_engine")
                if m["engine"] == "local" && m["privacy_ack_v2"] == true =>
            {
                self.voice_state(peer)
            }
            Some("voice.binary.download" | "voice.binary.cancel") => {
                issue("Rust 版已内置 Whisper 引擎，无需另外下载安装。")
            }
            _ => issue("请从设置发起模型申请，在桌面会议页确认。不会直接下载或删除文件。"),
        }
    }
}

impl Meetings {
    pub(crate) fn dictating(&self) -> bool {
        self.grant.as_ref().is_some_and(|p| p.dictation.is_some())
    }
}
impl Workspace {
    pub(crate) fn approve_dictation(&mut self, cx: &mut Context<Self>) {
        if self.can_share_meeting() && self.can_switch_voice() {
            self.arm_meeting(false, cx);
            if let Some(p) = self.host.meetings.grant.as_mut() {
                p.dictation = Some(Dictation::with_prefs(self.studio.voice.prefs()));
            }
        } else {
            self.notice = "请先结束其他语音授权并连接唯一 Chrome 侧栏。".into();
        }
        cx.notify();
    }
    pub(super) fn dictation_frame(
        &mut self,
        peer: u64,
        m: &Value,
        cx: &mut Context<Self>,
    ) -> Option<Value> {
        let id = m["sessionId"]
            .as_str()
            .filter(|s| s.len() <= 128 && !s.contains(char::is_control))
            .unwrap_or("");
        let hold = m["type"] == "voice.dictation.hold_state";
        let failed = |code: &str| {
            if hold {
                json!({"type":"voice.dictation.error","v":1,"code":code})
            } else {
                dictation::error_for(id, code)
            }
        };
        let p = self
            .host
            .meetings
            .grant
            .as_mut()
            .filter(|p| p.peer == peer && p.ready && !p.expired());
        let Some(p) = p else {
            return Some(failed(DENIED));
        };
        let Some(voice) = p
            .dictation
            .as_mut()
            .filter(|v| m["v"] == 1 && m["desktop_voice_nonce"] == v.nonce.to_string())
        else {
            return Some(failed(DENIED));
        };
        if hold {
            let result = voice.hold(m);
            if result.is_ok() && voice.done() {
                self.host.meetings.retire();
                self.refresh_voice_state();
            } else if result.is_ok() && m["active"] == true {
                // Starting an active hold extends the grant window so a full 45s batch
                // recording + WAV upload never expires against the initial ready timer (`R39-P1-05`).
                let extended = Instant::now() + Duration::from_secs(60);
                if extended > p.deadline {
                    p.deadline = extended;
                }
            }
            cx.notify();
            return Some(result.unwrap_or_else(failed));
        }
        let Some(worker) = &p.worker else {
            return Some(failed(STALE));
        };
        let model = p.model.as_deref().unwrap_or("");
        match voice.receive(m, model, id, &worker.tx) {
            Ok(time) => {
                p.deadline = Instant::now() + time;
                if m["type"] != "voice.stt.chunk" {
                    cx.notify();
                }
                None
            }
            Err(code) => {
                if code != STALE && voice.owns(id) {
                    voice.cancel(code);
                    self.revoke_meeting(cx);
                }
                Some(failed(code))
            }
        }
    }
}
