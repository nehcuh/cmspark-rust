//! A model listing is one short, credential-free GET against an already
//! named local receiver. No guessed URLs, broad probing or chat key reuse.
use super::*;
use crate::{
    inference::{Endpoint, Provider},
    runtime::Model,
    store::host_config::ModelTask,
};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

pub(super) struct Probe {
    peer: u64,
    id: String,
    base: String,
    start: Instant,
    stop: Arc<AtomicBool>,
    read: Option<JoinHandle<crate::Result<Vec<String>>>>,
}
impl Probe {
    pub(super) fn cancel(&self) {
        self.stop.store(true, Ordering::Release)
    }
    pub(super) fn disconnect(&self, peer: u64) {
        if self.peer == peer {
            self.cancel()
        }
    }
}
impl Drop for Probe {
    fn drop(&mut self) {
        self.cancel()
    }
}
fn error() -> Value {
    json!({"type":"error","error":"MODEL_ENDPOINT_INVALID"})
}
impl Workspace {
    pub(crate) fn text_target(&self, translate: bool) -> crate::Result<Model> {
        if translate {
            self.task_target(ModelTask::Translation)
        } else {
            self.main_target()
        }
    }
    fn main_target(&self) -> crate::Result<Model> {
        if self.chosen.is_empty() {
            return Err("请在设置中选择模型。".into());
        }
        Ok(Model {
            endpoint: self.auxiliary_endpoint()?,
            name: self.chosen.clone(),
            usage: self.request_usage,
        })
    }
    pub(crate) fn unchanged_text_target(&self, model: &Model, translate: bool) -> bool {
        self.text_target(translate)
            .is_ok_and(|m| model.same_target(&m))
    }
    pub(crate) fn unchanged_task_target(&self, model: &Model, task: ModelTask) -> bool {
        self.task_target(task).is_ok_and(|m| model.same_target(&m))
    }
    pub(crate) fn task_target(&self, task: ModelTask) -> crate::Result<Model> {
        match self.pinned_task(task)? {
            Some(model) => Ok(model),
            None => self.task_options(self.main_target()?, task),
        }
    }
    fn task_options(&self, mut model: Model, task: ModelTask) -> crate::Result<Model> {
        use crate::inference::Effort;
        let effort = self.auxiliary_effort()?;
        model.endpoint = match task {
            ModelTask::Translation | ModelTask::ImageTranslation => model
                .endpoint
                .with_translation_effort(&model.name, effort, task == ModelTask::ImageTranslation),
            ModelTask::Visual => model.endpoint.with_effort(Effort::None, true),
            ModelTask::Minutes | ModelTask::Todo => model.endpoint.with_effort(effort, true),
        };
        Ok(model)
    }
    pub(crate) fn pinned_translation(&self) -> crate::Result<Option<Model>> {
        self.pinned_task(ModelTask::Translation)
    }
    pub(crate) fn pinned_task_nonblocking(&self, task: ModelTask) -> crate::Result<Option<Model>> {
        let Some(db) = &self.local else {
            return Ok(None);
        };
        db.with_nonblocking_busy_timeout_ref(|_| self.pinned_task(task))
    }

    // Only an unbound task inherits chat. A damaged or deleted binding must
    // never silently redirect a transcript or image to a different endpoint.
    pub(crate) fn pinned_task(&self, task: ModelTask) -> crate::Result<Option<Model>> {
        let Some(db) = &self.local else {
            return Ok(None);
        };
        let Some((base, name)) = db.task_target(task)? else {
            return Ok(None);
        };
        self.task_options(
            Model {
                endpoint: Endpoint::local(&base, "")?,
                name,
                usage: self.request_usage,
            },
            task,
        )
        .map(Some)
    }
    pub(crate) fn translation_destination(&self) -> String {
        match self.pinned_translation() {
            Ok(Some(m)) => format!(
                "单独翻译接收方 · {} · {}（不使用主对话密钥）。",
                m.name,
                m.endpoint.base()
            ),
            Ok(None) => "翻译跟随本次本机对话模型。".into(),
            Err(_) => "翻译配置不可用，请在模型中心核对。".into(),
        }
    }
    fn can_probe(&self, peer: u64, base: &str) -> bool {
        !self.studio.quitting
            && !self.studio.migration.busy()
            && self.host.active(peer)
            && self.local.as_ref().is_some_and(|db| {
                db.translation_receiver(base)
                    || (!self.chosen.is_empty()
                        && self
                            .active_endpoint()
                            .is_ok_and(|e| e.provider() == Provider::Local && e.base() == base))
            })
    }
    pub(super) fn translation_models(&mut self, peer: u64, m: &Value) -> Option<Value> {
        let (Some(id), Some(base)) = (m["id"].as_str(), m["base_url"].as_str()) else {
            return Some(error());
        };
        if id.is_empty()
            || id.len() > 200
            || id.contains(char::is_control)
            || !self.can_probe(peer, base)
            || !m.as_object().is_some_and(|o| {
                o.keys()
                    .all(|k| matches!(k.as_str(), "type" | "id" | "base_url" | "model_name"))
            })
            || m.get("model_name").is_some_and(|v| {
                v.as_str()
                    .is_none_or(|s| s.len() > 512 || s.contains(char::is_control))
            })
        {
            return Some(error());
        }
        if self.host.meetings.probe.is_some() {
            return Some(json!({"type":"error","error":"MODEL_LIST_BUSY"}));
        }
        let Ok(endpoint) = Endpoint::local(base, "") else {
            return Some(error());
        };
        let stop = Arc::<AtomicBool>::default();
        let signal = stop.clone();
        let Ok(handle) = std::thread::Builder::new()
            .name("translation-models".into())
            .spawn(move || endpoint.models(signal))
        else {
            return Some(error());
        };
        self.host.meetings.probe = Some(Probe {
            peer,
            id: id.into(),
            base: base.into(),
            start: Instant::now(),
            stop,
            read: Some(handle),
        });
        None
    }
    pub(super) fn poll_translation_models(&mut self) {
        let Some(probe) = self.host.meetings.probe.as_ref() else {
            return;
        };
        if !self.can_probe(probe.peer, &probe.base)
            || probe.start.elapsed() > Duration::from_secs(7)
        {
            probe.cancel()
        }
        if !probe.read.as_ref().is_some_and(|h| h.is_finished()) {
            return;
        }
        let mut p = self.host.meetings.probe.take().unwrap();
        let response = if let Ok(Ok(names)) = p.read.take().unwrap().join()
            && !p.stop.load(Ordering::Acquire)
        {
            let names: Vec<_> = names
                .into_iter()
                .filter(|v| !crate::library::policy::sensitive(&v.to_lowercase()))
                .take(64)
                .collect();
            json!({"type":"model.translation.models","models":names,"capabilities":{}})
        } else {
            error()
        };
        if self.host.active(p.peer) {
            self.host.response(p.peer, &json!({"id":p.id}), response)
        }
    }
}
