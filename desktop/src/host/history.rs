//! The original panel reads diagnostic lists directly. A range export or
//! event bundle is an explicit, one-shot approval on the requesting socket.
use super::*;
use ring::digest::{SHA256, digest};
use std::time::{Duration, Instant};
use store::diagnostics::error;
use uuid::Uuid;

const TTL: Duration = Duration::from_secs(45);
#[derive(Default)]
pub(super) struct Exports(HashMap<u64, Pending>);
struct Pending {
    id: String,
    request: Value,
    reviewed: Vec<u8>,
    start: Instant,
}
impl Exports {
    pub(super) fn pending_for(&self, peer: u64) -> bool {
        self.0.contains_key(&peer)
    }
    #[cfg(test)]
    pub(super) fn age(&mut self) {
        assert_eq!(self.0.len(), 1);
        for pending in self.0.values_mut() {
            pending.start -= TTL;
        }
    }
    pub(super) fn disconnect(&mut self, peer: u64) {
        self.0.remove(&peer);
    }
}
fn seal(data: &Value) -> Vec<u8> {
    digest(&SHA256, data.to_string().as_bytes())
        .as_ref()
        .to_vec()
}

impl Host {
    pub(super) fn history_frame(&mut self, db: &Store, peer: u64, m: &Value) -> Option<Value> {
        if !self.browser.project_surface(peer) || !self.active(peer) || m.to_string().len() > 4096 {
            return Some(error(m, "请在配对侧栏查看本机操作记录。"));
        }
        let event = m["type"] == "history.failure_events"
            && m["event_id"].as_str().is_some_and(|id| !id.is_empty());
        let reply = db.history_request(m);
        if (m["type"] != "history.export" && !event) || reply.get("error").is_some() {
            return Some(reply);
        }
        if self.history.0.contains_key(&peer) {
            return Some(error(m, "请先处理上一次导出确认。"));
        }
        let count = reply[if event { "events" } else { "data" }]
            .as_array()
            .map_or(0, Vec::len);
        if event && count != 1 {
            return Some(error(m, "事件已变化，请刷新列表后重新选择。"));
        }
        let descriptor = if event {
            "所选事件"
        } else {
            "时间范围"
        };
        let preview = format!(
            "导出{descriptor}内的 {count} 条本机诊断记录为 {}。包含工具名、结果、时间和关联编号，不含参数、返回内容或错误原文。",
            if m["format"] == "markdown" {
                "Markdown"
            } else {
                "JSON"
            }
        );
        let id = Uuid::new_v4().to_string();
        self.history.0.insert(
            peer,
            Pending {
                id: id.clone(),
                request: m.clone(),
                reviewed: seal(&reply),
                start: Instant::now(),
            },
        );
        self.send(peer,json!({"type":"security.confirmation.request","confirmation_id":id,
            "tool_name":"history.export","requested_at":chrono::Utc::now().to_rfc3339(),"timeout_ms":45000,
            "dangerous_apis":[],"auto_confirm_eligible":false,"risk_level":"high","risk_score":80,
            "risk_category":"local_read","code_preview":preview,"full_preview":preview}));
        None
    }
    pub(super) fn resolve_history(&mut self, db: &Store, peer: u64, m: &Value) -> bool {
        if self
            .history
            .0
            .get(&peer)
            .is_none_or(|pending| m["confirmation_id"] != pending.id)
        {
            return false;
        }
        let Some(pending) = self.history.0.remove(&peer) else {
            return false;
        };
        let allowed = self.active(peer)
            && pending.start.elapsed() < TTL
            && m["approved"] == true
            && m["stop_thread"] != true
            && m.get("add_to_whitelist")
                .is_none_or(|a| a.as_array().is_some_and(Vec::is_empty));
        let reply = if allowed {
            let reply = db.history_request(&pending.request);
            if seal(&reply) == pending.reviewed {
                reply
            } else {
                error(&pending.request, "记录已变化，请刷新后重新导出。")
            }
        } else {
            error(&pending.request, "导出未获批准或已超时。")
        };
        self.finish_export(peer, pending, reply);
        true
    }
    pub(super) fn expire_history(&mut self) {
        if self.history.0.is_empty() {
            return;
        }
        let expired = self
            .history
            .0
            .iter()
            .filter(|(_, p)| p.start.elapsed() >= TTL)
            .map(|(&id, _)| id)
            .collect::<Vec<_>>();
        for peer in expired {
            if let Some(pending) = self.history.0.remove(&peer) {
                let reply = error(&pending.request, "导出确认已超时。");
                self.finish_export(peer, pending, reply);
            }
        }
    }
    fn finish_export(&self, peer: u64, pending: Pending, reply: Value) {
        self.send(
            peer,
            json!({"type":"security.confirmation.resolved","confirmation_id":pending.id,
            "approved":reply.get("error").is_none()}),
        );
        self.response(peer, &pending.request, reply);
    }
}
