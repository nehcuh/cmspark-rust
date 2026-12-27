//! Only the foreground paired panel can initiate a catalog model action.
//! A refresh and opening a graph never send data to a model.
use super::*;

impl Workspace {
    fn local_catalog_model(&self) -> Option<Endpoint> {
        self.auxiliary_endpoint().ok().filter(|e| {
            e.provider() == Provider::Local && store::host_config::valid_model(&self.chosen)
        })
    }
    pub(in crate::host) fn catalog_extract(
        &mut self,
        peer: u64,
        m: &Value,
        messages: Vec<Value>,
        cx: &mut Context<Self>,
        finish: impl FnOnce(&mut Workspace, Result<String>) -> Value + 'static,
    ) {
        self.catalog_extract_for(peer, m, messages, None, cx, finish)
    }
    pub(in crate::host) fn catalog_extract_for(
        &mut self,
        peer: u64,
        m: &Value,
        messages: Vec<Value>,
        todo: Option<(crate::runtime::Model, String)>,
        cx: &mut Context<Self>,
        finish: impl FnOnce(&mut Workspace, Result<String>) -> Value + 'static,
    ) {
        let receiver = match &todo {
            Some((model, revision)) => (model.endpoint.provider() == Provider::Local
                && self.current_todo_receiver(model, revision)
                && self.host.active(peer))
            .then(|| (model.endpoint.clone(), model.name.clone())),
            None => self
                .local_catalog_model()
                .map(|endpoint| (endpoint, self.chosen.clone())),
        }
        .filter(|_| {
            self.host.browser.panel_surface(peer)
                && !self.studio.quitting
                && !self.host.probes.contains_key(&peer)
                && self.host.probes.len() < 4
        });
        let Some((endpoint, model)) = receiver else {
            let reply = finish(
                self,
                Err("请先选定本机模型，等待正在处理的请求完成。".into()),
            );
            self.host.response(peer, m, reply);
            return;
        };
        let job = Request {
            endpoint,
            messages,
            model,
            task: Task::Extract,
            stop: Arc::default(),
            fallback: false,
        };
        self.dispatch_panel_model(peer, m, job, todo, cx, move |w, reply| {
            let text = if w.studio.migration.busy() || !w.host.browser.panel_surface(peer) {
                Err(STOPPED.to_string())
            } else if reply["ok"] == true {
                reply["text"]
                    .as_str()
                    .map(str::to_owned)
                    .ok_or_else(|| FAILED.to_owned())
            } else {
                Err(reply["error"].as_str().unwrap_or(FAILED).to_owned())
            };
            finish(w, text)
        });
    }
    pub(in crate::host) fn graph_request(
        &mut self,
        peer: u64,
        m: &Value,
        cx: &mut Context<Self>,
    ) -> Result<()> {
        if !self.host.browser.panel_surface(peer) {
            return Err("知识图谱仅供侧栏使用。".into());
        }
        let db = self.local.as_ref().ok_or("offline")?;
        let (frame, review) = db.knowledge_graph(m, self.local_catalog_model().is_some())?;
        self.host.response(peer, m, frame);
        if let Some(mut job) = review {
            let messages = std::mem::take(&mut job.messages);
            let options = json!({"llm_labels":m["llm_labels"]==true});
            self.catalog_extract(peer,m,messages,cx,move |w,result|{
                let db=w.local.as_ref().filter(|_|!w.studio.migration.busy());
                db.and_then(|db|job.finish(db,&options,result,w.local_catalog_model().is_some()).ok())
                    .unwrap_or_else(||json!({"type":"knowledge.graph","status":"rebuilding","nodes":[],"edges":[],"labels":{},"organizing":false,"organize_error":"资料库已切换，请刷新。"}))
            });
        }
        Ok(())
    }
}

impl Workspace {
    pub(in crate::host) fn suggest_catalog(
        &mut self,
        peer: u64,
        m: &Value,
        cx: &mut Context<Self>,
    ) -> Result<()> {
        use store::host_resources::suggestions::failure;
        if !self.host.browser.panel_surface(peer) {
            return Err("请在配对侧栏操作。".into());
        }
        let db = self.local.as_ref().ok_or("offline")?;
        if m["type"] == "knowledge.preview_cancel" {
            let reply = db.host_resources(m)?.response;
            if let Some(running) = self.host.probes.get(&peer)
                && running.1.as_deref().is_some_and(|id| m["id"] == id)
            {
                running.cancel();
            }
            self.host.response(peer, m, reply);
            return Ok(());
        }
        // Older extensions set user_gesture for the file picker itself.
        // Previewing a file is not consent to send its body to a model.
        if m["type"] == "knowledge.preview" && m["suggest_metadata"] != true {
            let preview = db.host_resources(m)?.response;
            self.host.response(peer, m, preview);
            return Ok(());
        }
        let mut plan = db.suggestion(m);
        if m["type"] == "knowledge.preview" {
            let mut preview = db.host_resources(m)?.response;
            let permitted = self.local_catalog_model().is_some_and(|endpoint| {
                let receiver = store::taints::Receiver::from_endpoint(&endpoint, &self.chosen);
                db.check_receiver_disclosure(
                    &receiver,
                    &store::taints::TaintSet::singleton(store::taints::TaintClass::PrivateLocal),
                    false,
                )
                .is_ok()
            });
            if plan.is_err() || !permitted {
                self.host.response(peer, m, preview);
                return Ok(());
            }
            preview["extract_pending"] = json!(true);
            self.host.response(peer, m, preview);
        }
        if let Ok(job) = &mut plan {
            let messages = std::mem::take(&mut job.messages);
            let job = plan?;
            self.catalog_extract(peer, m, messages, cx, move |w, result| {
                job.finish(
                    w.local.as_ref().filter(|_| !w.studio.migration.busy()),
                    result,
                )
            });
        } else if let Err(e) = plan {
            self.host.response(peer, m, failure(m, &e));
        }
        Ok(())
    }
}
