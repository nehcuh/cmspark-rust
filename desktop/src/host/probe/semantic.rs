//! A proposal is short-lived, bound to one paired panel, and read-only.
//! Applying a choice takes IDs only and reuses the normal revision-checked
//! settings transaction and credential revocation path.
use super::*;
use crate::store::Store;
use uuid::Uuid;

mod catalog;
mod local;
#[cfg(test)]
mod tests;

const TTL: Duration = Duration::from_secs(5 * 60);
const INVALID: &str = "无法核对这项设置，请重新描述或进入原设置页面。";
const EXPIRED: &str = "候选已失效、已提交或来自其他连接，请重新核对。";
const STALE: &str = "设置已变化，请重新生成候选。";
const FAILED_SAVE: &str = "未确认保存结果，请到原设置核对，不会自动重试。";

pub(in crate::host) struct Proposal {
    id: String,
    when: Instant,
    revision: String,
    candidates: Value,
    profile: Option<String>,
}
impl Proposal {
    pub(in crate::host) fn active(&self) -> bool {
        self.when.elapsed() < TTL
    }
    fn selected(&self, m: &Value) -> Result<Vec<Value>> {
        if !self.active() || m["proposalId"] != self.id {
            return Err(EXPIRED.into());
        }
        if !shape(
            m,
            &[
                "type",
                "id",
                "candidateId",
                "proposalId",
                "changeIds",
                "userConfirmed",
            ],
        ) || m["userConfirmed"] != true
        {
            return Err(INVALID.into());
        }
        let ids = m["changeIds"]
            .as_array()
            .filter(|ids| (1..=5).contains(&ids.len()))
            .ok_or(INVALID)?;
        let candidate = self
            .candidates
            .as_array()
            .and_then(|rows| rows.iter().find(|row| row["id"] == m["candidateId"]))
            .ok_or(INVALID)?;
        let choices = candidate["changes"]
            .as_array()
            .ok_or(INVALID)?
            .iter()
            .filter(|change| ids.contains(&change["id"]))
            .cloned()
            .collect::<Vec<_>>();
        if choices.len() != ids.len() {
            return Err(INVALID.into());
        }
        Ok(choices)
    }
    fn request(&self, choices: &[Value]) -> Result<Option<Value>> {
        if let Some(profile) = &self.profile {
            return Ok(Some(
                json!({"type":"model.center.save","config_revision":self.revision,
                "action":{"kind":"bind","scope":"chat","profile_id":profile}}),
            ));
        }
        let mut patch = json!({});
        for c in choices.iter().filter(|c| c["scope"] == "companion") {
            catalog::patch(
                &mut patch,
                c["settingId"].as_str().ok_or(INVALID)?,
                &c["after"],
            )?;
        }
        Ok((patch != json!({}))
            .then(|| json!({"type":"config.set","config_revision":self.revision,"config":patch})))
    }
    fn receipt(&self, db: &Store, choices: &[Value]) -> Result<Value> {
        let (_, current) = snapshot(db)?;
        let items = choices
            .iter()
            .map(|c| {
                let mut item =
                    json!({"settingId":c["settingId"],"label":c["label"],"section":c["section"]});
                if c["scope"] == "manual" {
                    item["status"] = "manual".into();
                    item["message"] = "请打开对应页面核对并单独确认，此项尚未修改。".into();
                    if let Some(destination) = c.get("destination") {
                        item["destination"] = destination.clone()
                    }
                } else {
                    let actual = if let Some(profile) = &self.profile {
                        let center = db.host_config(&json!({"type":"model.center.get"})).response;
                        if center["model_center"]["chat_profile_id"] == *profile {
                            c["after"].clone()
                        } else {
                            Value::Null
                        }
                    } else {
                        catalog::before(&current, c["settingId"].as_str().unwrap_or_default())
                    };
                    if !actual.is_null() && actual == c["after"] {
                        item["actual"] = actual;
                        item["status"] = "saved".into();
                        item["message"] = "已保存并读取核对。".into();
                    } else {
                        item["status"] = "failed".into();
                        item["message"] = FAILED_SAVE.into();
                    }
                }
                item
            })
            .collect::<Vec<_>>();
        Ok(json!({"type":"settings.assistant.receipt","proposalId":self.id,"items":items}))
    }
}

fn snapshot(db: &Store) -> Result<(String, Value)> {
    let mut current = db.host_config(&json!({"type":"config.get"})).response;
    let revision = current["config_revision"].as_str().ok_or(STALE)?.to_owned();
    Ok((revision, current["config"].take()))
}
fn shape(m: &Value, keys: &[&str]) -> bool {
    m.as_object()
        .is_some_and(|obj| obj.len() == keys.len() && keys.iter().all(|k| obj.contains_key(*k)))
        && m["id"].as_str().is_some_and(|s| {
            (1..=100).contains(&s.len())
                && s.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"_.:-".contains(&b))
        })
}
fn clean(text: &str, limit: usize, endpoint: Option<&Endpoint>) -> bool {
    !text.trim().is_empty()&&text.encode_utf16().count()<=limit
        &&!text.chars().any(|c|c.is_control()||matches!(c,'\u{200b}'..='\u{200f}'|'\u{202a}'..='\u{202e}'|'\u{2066}'..='\u{2069}'|'\u{feff}'))
        &&!endpoint.is_some_and(|e|e.mentions_credential(text))
        &&crate::store::host_search::redact(text).1==0
        &&!crate::library::policy::sensitive(&text.to_lowercase())
}
fn error(text: &str) -> Value {
    let code = match text {
        STALE => "STALE_SETTINGS",
        EXPIRED => "PROPOSAL_EXPIRED",
        FAILED_SAVE => "SAVE_UNKNOWN",
        _ => "PROPOSAL_UNAVAILABLE",
    };
    json!({"type":"settings.assistant.error","error_code":code,"error":text})
}
impl Host {
    fn proposal(&mut self, peer: u64, revision: String, mut proposed: local::Local) -> Value {
        let id = Uuid::new_v4().to_string();
        proposed.content["id"] = id.clone().into();
        proposed.content["expiresAt"] =
            json!(chrono::Utc::now().timestamp_millis() + TTL.as_millis() as i64);
        if proposed.content["candidates"]
            .as_array()
            .is_some_and(|v| !v.is_empty())
        {
            self.suggestions.insert(
                peer,
                Proposal {
                    id,
                    when: Instant::now(),
                    revision,
                    candidates: proposed.content["candidates"].clone(),
                    profile: proposed.profile,
                },
            );
        }
        json!({"type":"settings.assistant.proposal","proposal":proposed.content})
    }
}

impl Workspace {
    pub(in crate::host) fn suggest_settings(
        &mut self,
        peer: u64,
        m: &Value,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let result = self.semantic_request(peer, m, w, cx);
        match result {
            Ok(Some(reply)) => self.host.response(peer, m, reply),
            Err(reason) => self.host.response(peer, m, error(&reason)),
            Ok(None) => {}
        }
    }
    fn semantic_request(
        &mut self,
        peer: u64,
        m: &Value,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<Option<Value>> {
        if !self.host.active(peer)
            || !self.host.peers.contains(&peer)
            || !self.host.browser.panel_surface(peer)
            || self.studio.quitting
            || self.studio.migration.busy()
        {
            return Err(EXPIRED.into());
        }
        let db = self.local.as_ref().ok_or(EXPIRED)?;
        let (revision, config) = snapshot(db)?;
        if m["type"] == "settings.assistant.apply" {
            let proposal = self.host.suggestions.get(&peer).ok_or(EXPIRED)?;
            let choices = proposal.selected(m)?;
            let proposal = self.host.suggestions.remove(&peer).ok_or(EXPIRED)?;
            if proposal.revision != revision {
                return Err(STALE.into());
            }
            if let Some(request) = proposal.request(&choices)? {
                let reply = self
                    .panel_config(&request, w, cx)
                    .map_err(|_| FAILED_SAVE)?;
                if !matches!(
                    reply.response["type"].as_str(),
                    Some("config.updated" | "model.center.state")
                ) {
                    return Err(FAILED_SAVE.into());
                }
                if let Some(frame) = reply.broadcast {
                    self.host.broadcast(frame)
                }
            }
            return proposal
                .receipt(self.local.as_ref().ok_or(FAILED_SAVE)?, &choices)
                .map(Some);
        }
        if !shape(m, &["type", "id", "text"]) {
            return Err(INVALID.into());
        }
        if self.host.probes.contains_key(&peer) {
            return Err("请等待上一次请求结束。".into());
        }
        let endpoint = self.active_endpoint().ok();
        let raw = m["text"]
            .as_str()
            .filter(|s| s.len() <= 8000)
            .ok_or(INVALID)?;
        let text = raw.split_whitespace().collect::<Vec<_>>().join(" ");
        if !clean(&text, 2000, endpoint.as_ref()) {
            return Err("请简述目标，不要提供账号、凭据或私密信息。".into());
        }
        self.host.suggestions.remove(&peer);
        if let Some(local) = local::command(db, &config, &text, endpoint.as_ref())? {
            return Ok(Some(self.host.proposal(peer, revision, local)));
        }
        let messages = catalog::messages(&config, &text);
        self.catalog_extract(peer, m, messages, cx, move |s, reply| {
            let raw = match reply {
                Ok(raw) => raw,
                Err(e) => return error(&e),
            };
            let Some(db) = &s.local else {
                return error(EXPIRED);
            };
            let Ok((now, current)) = snapshot(db) else {
                return error(STALE);
            };
            if now != revision {
                return error(STALE);
            }
            let Ok(content) = catalog::validate(&current, &raw, s.active_endpoint().ok().as_ref())
            else {
                return error(INVALID);
            };
            s.host.proposal(
                peer,
                revision,
                local::Local {
                    content,
                    profile: None,
                },
            )
        });
        Ok(None)
    }
}
