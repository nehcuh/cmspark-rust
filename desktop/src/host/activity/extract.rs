//! One confirmation for one OCR source. Pin the model, address, approval
//! generation and authenticated connection before OCR, then recheck on send.
use super::*;
use host_activity::extract::unavailable;
use ring::hmac;

impl Workspace {
    pub(super) fn extraction_target(&self, peer: u64) -> Option<(String, String)> {
        let nonce = self.host.activity.approval_nonce.get(&peer)?;
        if self.studio.quitting
            || self.studio.migration.busy()
            || !self.host.active(peer)
            || !self.host.browser.panel_surface(peer)
            || !store::host_config::valid_model(&self.chosen)
        {
            return None;
        }
        let endpoint = self.active_endpoint().ok()?;
        if endpoint.provider() != inference::Provider::Local
            || endpoint.mentions_credential(&self.chosen)
            || store::host_search::redact(&self.chosen).1 > 0
            || self.chosen.encode_utf16().count() > 160
        {
            return None;
        }
        let scope = json!([
            "activity.ocr.once",
            peer,
            nonce.to_string(),
            self.host.remote_epoch,
            endpoint.base(),
            self.chosen
        ]);
        let tag = hmac::sign(&self.host.followup_key, scope.to_string().as_bytes());
        let label = format!("本机模型 {} · {}", self.chosen, endpoint.base());
        Some((hex::encode(tag.as_ref()), label))
    }
    pub(super) fn describe_activity_model(&mut self, peer: u64, reply: &mut Value) {
        if !reply["state"]["runtime"].is_object() {
            return;
        }
        self.host
            .activity
            .approval_nonce
            .entry(peer)
            .or_insert_with(uuid::Uuid::new_v4);
        if let Some((receiver, label)) = self.extraction_target(peer) {
            let runtime = &mut reply["state"]["runtime"];
            runtime.as_object_mut().unwrap().remove("model_unavailable");
            runtime["model_target"] = json!(label);
            runtime["model_target_id"] = json!("ocr");
            runtime["model_receiver"] = json!(label);
            runtime["model_receiver_id"] = json!(receiver);
            runtime["coverage"] = json!(
                "手动导入截图。本机识别文字后，只有你单独确认本次提取，才会把文字交给选定的本机模型。候选需核对后才能加入待办。"
            );
        }
        #[cfg(target_os = "macos")]
        if self.host.single_panel() == Some(peer) && host_activity::picker_available() {
            self.host.activity.windows.describe(&mut reply["state"]);
        }
    }
    pub(super) fn analyze_screenshot(&mut self, peer: u64, m: &Value, cx: &mut Context<Self>) {
        let Some(db) = &self.local else {
            return;
        };
        if !self
            .extraction_target(peer)
            .is_some_and(|(token, _)| m["expected_model_target"] == token)
            || self.host.probes.contains_key(&peer)
            || self.host.activity.importing
        {
            self.host.send(peer, unavailable(m));
            return;
        }
        let work = match db.prepare_analysis(m) {
            Ok(work) => work,
            Err(error) => {
                self.host.send(peer, error);
                return;
            }
        };
        let messages = work.messages();
        if self.active_endpoint().ok().is_none_or(|e| {
            messages
                .iter()
                .filter_map(|m| m["content"].as_str())
                .any(|v| e.mentions_credential(v))
        }) {
            self.host.send(peer, unavailable(m));
            return;
        }
        self.host.activity.approval_nonce.remove(&peer);
        self.catalog_extract(peer, m, messages, cx, move |w, result| {
            let Some(db) = &w.local else {
                return unavailable(&json!({"id":work.id}));
            };
            let valid = result
                .as_deref()
                .ok()
                .filter(|s| w.active_endpoint().is_ok_and(|e| !e.mentions_credential(s)));
            let mut reply = db.finish_analysis(work, valid);
            w.describe_activity_model(peer, &mut reply);
            reply
        })
    }
}
