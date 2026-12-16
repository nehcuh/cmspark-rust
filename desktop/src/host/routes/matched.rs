//! Per-peer, one-use selection for the ordinary text composer. The extension
//! can refer to displayed rows by number, never supply their body or revision.
use super::*;
use crate::store::host_resources::matched::Candidate;
use ring::digest::{SHA256, digest};
use std::time::Instant;

#[cfg(test)]
mod tests;

const CHANGED: &str = "资料、问题或模型已变化，请重新查找并核对。";
pub(in crate::host) struct ContextReview {
    token: String,
    created: Instant,
    thread: String,
    last: Option<String>,
    receiver: String,
    scope: String,
    lease: u64,
    epoch: u64,
    query: Vec<u8>,
    host: Option<String>,
    options: Vec<Candidate>,
}

impl Workspace {
    fn review_context(&self, peer: u64, m: &Value, host: Option<String>) -> Result<ContextReview> {
        let db = self.local.as_ref().ok_or(CHANGED)?;
        let thread = required(m, "thread_id")?;
        let id = db.host_id(&thread, false)?;
        if !self.host.browser.panel_surface(peer)
            || self.host.browser.gate(peer, &thread).is_err()
            || !self.host.board_editor(&thread, peer)
            || !self.host.turn_writer(&thread, peer)
            || self.host.loops.contains_key(&thread)
            || db.worker_parent(id)?.is_some()
            || db.ticket_for(id).is_some()
            || self.host.parsing_for(&thread)
        {
            return Err("请在空闲的主对话中查找资料。".into());
        }
        let question = m["message"]
            .as_str()
            .filter(|s| !s.trim().is_empty() && s.len() <= 128 * 1024)
            .ok_or("请先输入问题。")?;
        // Resolve the actual destination without opening any pinned material.
        let scope = self.host_scope(
            id,
            &json!({"thread_id":thread,"chat_context":{
            "automatic_knowledge":false,"skill_ids":[],"include_page":false}}),
        )?;
        let receiver = format!(
            "{} · {} · {}",
            if scope.endpoint.provider() == inference::Provider::Local {
                "本机"
            } else {
                "远程"
            },
            scope.model,
            scope.endpoint.base()
        );
        Ok(ContextReview {
            token: uuid::Uuid::new_v4().to_string(),
            created: Instant::now(),
            last: db.last_message_id(id)?,
            lease: self.host.browser.revision(&thread).ok_or(CHANGED)?,
            thread,
            receiver,
            scope: scope.fingerprint,
            epoch: self.host.remote_epoch,
            query: digest(&SHA256, question.as_bytes()).as_ref().to_owned(),
            options: db.match_context(question, host.as_deref())?,
            host,
        })
    }

    pub(super) fn match_context(&mut self, peer: u64, m: &Value) -> Result<Value> {
        self.host.context_reviews.remove(&peer);
        if m["user_gesture"] != true {
            return Err("请先点击查找资料。".into());
        }
        let host = if m["requested_site"] == true {
            // A hint for metadata matching only. Reuse the exact parser from
            // the fresh opening route, never the current unrelated website.
            web_intent::Intent::detect(m["message"].as_str().unwrap_or(""))
                .and_then(|i| i.target)
                .and_then(|target| url::Url::parse(target.address()).ok())
                .and_then(|url| url.host_str().map(str::to_owned))
        } else if let Some(raw) = m.get("hostname") {
            let name = raw
                .as_str()
                .filter(|s| {
                    !s.is_empty()
                        && s.len() <= 253
                        && s.bytes()
                            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'.')
                })
                .ok_or(CHANGED)?;
            Some(name.to_owned())
        } else {
            None
        };
        let review = self.review_context(peer, m, host)?;
        let choices: Vec<_> = review
            .options
            .iter()
            .map(|entry| {
                json!({
                    "kind":if entry.skill{"技能"}else{"知识"},"title":entry.title,"site":entry.site,
                    "name":entry.id
                })
            })
            .collect();
        let result = json!({"type":"knowledge.context_matches","native":true,"thread_id":review.thread,
            "receiver":review.receiver,"token":review.token,"hostname":review.host,"choices":choices});
        if !choices.is_empty() {
            self.host.context_reviews.insert(peer, review);
        }
        Ok(result)
    }

    pub(super) fn consume_context(&mut self, peer: u64, m: &Value) -> Result<Value> {
        let review = self.host.context_reviews.remove(&peer).ok_or(CHANGED)?;
        let selection = &m["context_review"];
        if m["type"] != "chat.create"
            || m.get("llm_override").is_some()
            || m.get("context_refs").is_some()
            || selection["token"] != review.token
            || review.created.elapsed() > Duration::from_secs(90)
            || selection.as_object().is_none_or(|o| o.len() != 2)
        {
            return Err(CHANGED.into());
        }
        let fresh = self.review_context(peer, m, review.host.clone())?;
        if review.thread != fresh.thread
            || review.last != fresh.last
            || review.receiver != fresh.receiver
            || review.scope != fresh.scope
            || review.lease != fresh.lease
            || review.epoch != fresh.epoch
            || review.query != fresh.query
            || review.options != fresh.options
        {
            return Err(CHANGED.into());
        }
        let mut skills = vec![];
        let mut knowledge = vec![];
        let mut seen = HashSet::new();
        for index in selection["selected"]
            .as_array()
            .filter(|a| (1..=8).contains(&a.len()))
            .ok_or(CHANGED)?
        {
            let id = index
                .as_u64()
                .filter(|i| *i < 8 && seen.insert(*i))
                .ok_or(CHANGED)?;
            let entry = review.options.get(id as usize).ok_or(CHANGED)?;
            if entry.skill {
                skills.push(&entry.id);
            } else {
                knowledge.push(&entry.id);
            }
        }
        let mut frame = m.clone();
        frame
            .as_object_mut()
            .ok_or(CHANGED)?
            .remove("context_review");
        frame["chat_context"] = json!({"automatic_knowledge":false,"include_page":false,
            "skill_ids":skills,"knowledge_ids":knowledge});
        Ok(frame)
    }
}
