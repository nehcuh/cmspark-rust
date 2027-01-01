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
    disclosure_hint: Option<&'static str>,
    scope: String,
    lease: u64,
    epoch: u64,
    query: Vec<u8>,
    host: Option<String>,
    options: Vec<Candidate>,
}

impl ContextReview {
    // Compare inside the host. Do not send a document digest or a previous
    // query to the panel. Indices in this response refer to the old list.
    fn changes(&self, next: &Self) -> Value {
        let reason = if self.thread != next.thread || self.lease != next.lease {
            "对话或操作窗口已切换，请重新确认。"
        } else if self.receiver != next.receiver || self.epoch != next.epoch {
            "接收模型或连接已变化，请核对新的接收方。"
        } else if self.scope != next.scope || self.last != next.last {
            "对话记录、模板或工具设置已变化，请重新确认。"
        } else if self.query != next.query {
            "问题已修改，请核对匹配结果。"
        } else if self.host != next.host {
            "网站域名已变化，请核对站点资料。"
        } else if self.created.elapsed() > Duration::from_secs(90) {
            "上次确认已超过 90 秒，请重新确认。"
        } else {
            ""
        };
        let positions: Vec<_> = self
            .options
            .iter()
            .map(|old| next.options.iter().position(|item| item == old))
            .collect();
        json!({"reason":reason,"positions":positions})
    }
}

impl Workspace {
    fn review_context(&self, peer: u64, m: &Value, host: Option<String>) -> Result<ContextReview> {
        let db = self.local.as_ref().ok_or(CHANGED)?;
        let thread = required(m, "thread_id")?;
        let id = db.host_id(&thread, false)?;
        check_fleet_scope(db, id, m)?;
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
        // Every selected document requires local-file disclosure, including
        // built-in skills and loopback receivers. Check the actual thread
        // destination without reading bodies of any unselected matches.
        // The normal send path still enforces all per-source categories.
        let destination = store::taints::Receiver::from_endpoint(&scope.endpoint, &scope.model);
        let local = store::taints::TaintSet::singleton(store::taints::TaintClass::PrivateLocal);
        let disclosure_hint = db
            .check_receiver_disclosure(&destination, &local, false)
            .err();
        Ok(ContextReview {
            token: uuid::Uuid::new_v4().to_string(),
            created: Instant::now(),
            last: db.last_message_id(id)?,
            lease: self.host.browser.revision(&thread).ok_or(CHANGED)?,
            thread,
            receiver,
            disclosure_hint,
            scope: scope.fingerprint,
            epoch: self.host.remote_epoch,
            query: digest(&SHA256, question.as_bytes()).as_ref().to_owned(),
            options: db.match_context(question, host.as_deref())?,
            host,
        })
    }

    pub(super) fn match_context(&mut self, peer: u64, m: &Value) -> Result<Value> {
        let previous = self.host.context_reviews.remove(&peer);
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
        let mut result = json!({"type":"knowledge.context_matches","native":true,"thread_id":review.thread,
            "receiver":review.receiver,"token":review.token,"hostname":review.host,"choices":choices,"recheck":true});
        if !choices.is_empty()
            && let Some(hint) = review.disclosure_hint
        {
            result["disclosure_required"] = json!(true);
            result["disclosure_hint"] = json!(hint);
        }
        if let Some(token) = m["previous_token"].as_str() {
            result["previous"] = match previous
                .filter(|old| old.token == token && old.thread == review.thread)
            {
                Some(old) => old.changes(&review),
                None => {
                    json!({"reason":"已切换对话、重新连接或进行过其他查找，请重新勾选。","positions":[]})
                }
            };
        }
        if !choices.is_empty() {
            self.host.context_reviews.insert(peer, review);
        }
        Ok(result)
    }

    pub(super) fn consume_context(&mut self, peer: u64, m: &Value) -> Result<Value> {
        let review = self
            .host
            .context_reviews
            .remove(&peer)
            .ok_or("本次引用已失效。请回到原对话重新核对。")?;
        let selection = &m["context_review"];
        if m["type"] != "chat.create"
            || m.get("llm_override").is_some()
            || m.get("context_refs").is_some()
            || selection["token"] != review.token
            || selection.as_object().is_none_or(|o| o.len() != 2)
        {
            return Err(CHANGED.into());
        }
        let fresh = self.review_context(peer, m, review.host.clone())?;
        let changes = review.changes(&fresh);
        if let Some(reason) = changes["reason"].as_str().filter(|r| !r.is_empty()) {
            return Err(reason.to_owned());
        }
        if review.options != fresh.options {
            return Err("候选资料有修改、移除或顺序变化。请重新核对本次引用。".into());
        }
        // A blocked review must be refreshed after granting. A revocation
        // after the latest UI check must not create a failed conversation turn.
        if let Some(hint) = fresh.disclosure_hint {
            return Err(hint.into());
        }
        if review.disclosure_hint.is_some() {
            return Err("授权已变化，请重新核对所选资料再发送。".into());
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
