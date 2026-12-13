use super::*;
use ring::hmac;

const DENIED: &str = "请回到原侧栏，等待主对话空闲后再操作。";

impl Workspace {
    pub(in crate::host) fn fleet_followup(
        &mut self,
        peer: u64,
        m: &Value,
        choose: bool,
    ) -> Result<Value> {
        if !self.host.browser.panel_surface(peer) || !self.host.active(peer) {
            return Err(DENIED.into());
        }
        let db = self.local.as_ref().ok_or("offline")?;
        let public = label(m, if choose { "thread_id" } else { "followup_for" }, 64)?;
        let selection = m
            .get("selection_revision")
            .map(|v| {
                v.as_u64()
                    .filter(|&n| n <= 9_007_199_254_740_991)
                    .ok_or(INVALID)
            })
            .transpose()?;
        let mut frame = self
            .host
            .browser
            .handle_with_store(peer, &json!({"type":"fleet.status"}), Some(db))
            .pop()
            .ok_or(INVALID)?
            .1;
        enrich(db, &mut frame)?;
        let render = |apply: bool| -> Result<Value> {
            let parent = db.host_id(public, false)?;
            let writable = self.board_writable(parent, public, peer)
                && self.host.template_idle(public)
                && db.ticket_for(parent).is_none();
            let choice = if apply {
                if !writable
                    || m["user_gesture"] != true
                    || m.as_object().is_none_or(|o| {
                        o.keys().any(|k| {
                            !matches!(
                                k.as_str(),
                                "type"
                                    | "id"
                                    | "thread_id"
                                    | "offer_id"
                                    | "action"
                                    | "user_gesture"
                                    | "selection_revision"
                            )
                        })
                    })
                {
                    return Err(DENIED.into());
                }
                Some((label(m, "action", 20)?, label(m, "offer_id", 64)?))
            } else {
                None
            };
            let revision = self.host.browser.revision(public).ok_or(DENIED)?;
            let editor = self.host.board_editors.get(public).map(|e| e.2.to_string());
            let owns = self
                .host
                .board_editors
                .get(public)
                .is_some_and(|e| e.0 == peer && e.1 == revision)
                && self.host.browser.gate(peer, public).is_ok();
            if let Some((action, _)) = choice
                && (action == "claim") == owns
            {
                return Err(DENIED.into());
            }
            let mut view = db.followup(
                public,
                |value| {
                    let data = json!([peer, revision, editor, selection, value]).to_string();
                    hex::encode(hmac::sign(&self.host.followup_key, data.as_bytes()).as_ref())
                },
                choice,
            )?;
            let claim = view.as_object_mut().and_then(|obj| obj.remove("claim_id"));
            // Do not disclose excerpts or signed choices on another surface.
            // Claiming a released board requires a separate explicit gesture.
            if !owns && !view.is_null() {
                return if writable {
                    Ok(json!({"phase":"claim","offer_id":claim,"pending":0}))
                } else {
                    Ok(json!({"phase":"claim","readonly":true,"pending":0}))
                };
            }
            if !writable && let Some(obj) = view.as_object_mut() {
                obj.remove("offer_id");
                obj.remove("control_id");
                obj.insert("readonly".into(), json!(true));
            }
            Ok(view)
        };
        let view = match render(choose) {
            Ok(_) if choose && m["action"] == "claim" => {
                self.host.claim_board(public, peer);
                let mut next = json!({"followup_for":public});
                if let Some(selection) = selection {
                    next["selection_revision"] = json!(selection);
                }
                return self.fleet_followup(peer, &next, false);
            }
            Ok(v) => v,
            Err(e) => {
                if choose {
                    frame["followup_error"] = json!({"thread_id":public,"message":if e==DENIED{DENIED}else{"子任务状态已更新，请核对后重试。"}});
                    render(false).unwrap_or(Value::Null)
                } else {
                    Value::Null
                }
            }
        };
        frame["native_followup"] =
            json!({"thread_id":public,"selection_revision":selection,"view":view});
        Ok(frame)
    }
}
