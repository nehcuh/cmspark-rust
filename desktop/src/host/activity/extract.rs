//! One confirmation for one OCR source. Pin the model, address, approval
//! generation and authenticated connection before OCR, then recheck on send.
use super::*;
use crate::{runtime::Model, store::host_config::ModelTask};
use host_activity::extract::unavailable;
use ring::hmac;

impl Workspace {
    // Mini is manual until explicitly bound. Only the paired panel may fall
    // back to the main connection, and only if it is itself a local model.
    pub(crate) fn todo_receiver(&self, pinned_only: bool) -> Option<(Model, String)> {
        if self.studio.quitting || self.studio.migration.busy() {
            return None;
        }
        let model = if pinned_only {
            self.pinned_task(ModelTask::Todo).ok()??
        } else {
            self.task_target(ModelTask::Todo).ok()?
        };
        if model.endpoint.provider() != inference::Provider::Local
            || !ModelTask::Todo.accepts_model(&model.name)
            || self.todo_contains_key(&model.name)
        {
            return None;
        }
        Some((model, self.local.as_ref()?.host_config_revision().ok()?))
    }
    pub(crate) fn todo_contains_key(&self, text: &str) -> bool {
        self.active_endpoint()
            .is_ok_and(|e| e.mentions_credential(text))
            || (!self.secret.is_empty() && text.contains(self.secret.as_str()))
    }
    pub(crate) fn current_todo_receiver(&self, model: &Model, revision: &str) -> bool {
        !self.studio.quitting
            && !self.studio.migration.busy()
            && self
                .local
                .as_ref()
                .is_some_and(|db| db.host_config_revision().is_ok_and(|r| r == revision))
            && self.unchanged_task_target(model, ModelTask::Todo)
    }
    fn extraction_approval(&self, peer: u64) -> Option<(String, Model, String)> {
        let nonce = self.host.activity.approval_nonce.get(&peer)?;
        if !self.host.active(peer) || !self.host.browser.panel_surface(peer) {
            return None;
        }
        let (model, revision) = self.todo_receiver(false)?;
        let scope = json!([
            "activity.ocr.once",
            peer,
            nonce.to_string(),
            self.host.remote_epoch,
            revision,
            model.endpoint.base(),
            model.name,
            model.usage,
        ]);
        let tag = hmac::sign(&self.host.followup_key, scope.to_string().as_bytes());
        Some((hex::encode(tag.as_ref()), model, revision))
    }
    pub(super) fn extraction_target(&self, peer: u64) -> Option<(String, String)> {
        let (token, model, _) = self.extraction_approval(peer)?;
        let label = format!("本机模型 {} · {}", model.name, model.endpoint.base());
        Some((token, label))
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
        let Some((_, model, revision)) = self
            .extraction_approval(peer)
            .filter(|(token, ..)| m["expected_model_target"] == *token)
        else {
            self.host.send(peer, unavailable(m));
            return;
        };
        if self.host.probes.contains_key(&peer) || self.host.activity.importing {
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
        if messages
            .iter()
            .filter_map(|m| m["content"].as_str())
            .any(|v| self.todo_contains_key(v))
        {
            self.host.send(peer, unavailable(m));
            return;
        }
        self.host.activity.approval_nonce.remove(&peer);
        self.catalog_extract_for(
            peer,
            m,
            messages,
            Some((model, revision)),
            cx,
            move |w, result| {
                let Some(db) = &w.local else {
                    return unavailable(&json!({"id":work.id}));
                };
                let valid = result.as_deref().ok().filter(|s| !w.todo_contains_key(s));
                let mut reply = db.finish_analysis(work, valid);
                w.describe_activity_model(peer, &mut reply);
                reply
            },
        )
    }
}

#[cfg(test)]
mod tests {
    use crate::{
        host::wire::fixture::{paired, read},
        inference::Provider,
        store::host_activity::{
            MiniTodo,
            extract::fixture::{TEXT, bind, install, receiver},
        },
    };
    use gpui_kit::{AppContext, TestAppContext};
    use serde_json::{Value, json};
    use std::time::{Duration, Instant};

    #[gpui_kit::test]
    fn paired_todo_ticket_is_local_single_use_and_binds_the_model_actually_called(
        cx: &mut TestAppContext,
    ) {
        let dir = crate::store::private_test_dir();
        let (server, mut socket, peer, _rx) = paired(dir.path(), false);
        let (win, app) = crate::tests::fixture(cx, false);
        let (base, model_server) = receiver();
        let mut request = Value::Null;
        cx.update_window(win, |_, w, cx| {
            app.update(cx, |s, cx| {
                s.select_provider(Provider::OpenAi, w, cx);
                s.base
                    .update(cx, |b, cx| b.set_value("https://example.test/v1", w, cx));
                s.address_changed(w, cx);
                s.key
                    .update(cx, |k, cx| k.set_value("chat-only-credential", w, cx));
                s.model.update(cx, |m, cx| m.set_value("other-chat", w, cx));
                s.toggle_approval(w, cx);
                s.settings(true, w, cx);
                assert_eq!(s.active_endpoint().unwrap().provider(), Provider::OpenAi);
                s.host.server = Some(server);
                s.host.peers.insert(peer);
                s.host.browser.connect(peer, "panel", "ocr");
                assert!(s.todo_receiver(false).is_none());
                let db = s.local.as_ref().unwrap();
                MiniTodo::fixture(0, TEXT).save(db, "旧待办").unwrap();
                let mut reply =
                    db.host_activity(&json!({"id":"state","type":"activity.state"}), || true);
                let id = install(db, &base);
                s.describe_activity_model(peer, &mut reply);
                let runtime = &reply["state"]["runtime"];
                assert_eq!(
                    runtime["model_receiver"],
                    format!("本机模型 todo-local · {base}")
                );
                assert!(!reply.to_string().contains("chat-only-credential"));
                let db = s.local.as_ref().unwrap();
                bind(db, &Value::Null);
                bind(db, &id);
                let (token, _) = s.extraction_target(peer).unwrap();
                assert_ne!(runtime["model_receiver_id"], token);
                request = json!({
                    "id": "review", "type": "activity.analyze", "once": true, "queue_only": true,
                    "source_id": reply["state"]["sources"][0]["id"],
                    "expected_model_target": runtime["model_receiver_id"]
                });
                s.analyze_screenshot(peer, &request, cx);
                assert_eq!(read(&mut socket)["error_code"], "MODEL_TARGET_CHANGED");
                request["expected_model_target"] = json!(token);
                s.analyze_screenshot(peer, &request, cx);
                assert!(s.extraction_target(peer).is_none());
            });
        })
        .unwrap();
        let deadline = Instant::now() + Duration::from_secs(4);
        while app.read_with(cx, |s, _| s.host.probes.contains_key(&peer)) {
            cx.executor().advance_clock(Duration::from_millis(100));
            cx.run_until_parked();
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(1));
        }
        let reply = read(&mut socket);
        assert_eq!(reply["ok"], true, "{reply}");
        assert_eq!(reply["state"]["candidates"][0]["title"], "提交发票");
        assert_eq!(reply["state"]["todos"].as_array().unwrap().len(), 1);
        assert_ne!(
            reply["state"]["runtime"]["model_receiver_id"],
            request["expected_model_target"]
        );
        model_server.join().unwrap();
        cx.update(|cx| app.update(cx, |s, cx| s.analyze_screenshot(peer, &request, cx)));
        assert_eq!(read(&mut socket)["error_code"], "MODEL_TARGET_CHANGED");
    }
}
