//! Non-conversation calls use the approved transport and revocation scope.
//! Never redirect a saved key based on a frame or change a saved connection.
use super::*;
use crate::inference::{Endpoint, Picture, Provider};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

const INVALID: &str = "请在桌面设置中启用要测试的模型和地址。";
const STOPPED: &str = "已取消，或模型连接已变化。";
const FAILED: &str = "模型未返回有效内容，请检查模型服务与所选协议。";
const PIXEL: &str =
    "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=";

pub(super) struct Running(Arc<AtomicBool>, Option<String>);
impl Running {
    pub(super) fn cancel(&self) {
        self.0.store(true, Ordering::Release);
    }
    #[cfg(test)]
    pub(super) fn for_test(stop: Arc<AtomicBool>) -> Self {
        Self(stop, None)
    }
}
impl Drop for Running {
    fn drop(&mut self) {
        self.cancel();
    }
}

#[derive(PartialEq, Copy, Clone)]
enum Task {
    Test,
    Image,
    Notebook,
    Extract,
}
impl Task {
    fn kind(self) -> &'static str {
        match self {
            Self::Test => "config.testResult",
            Self::Image => "config.testVisionResult",
            Self::Notebook | Self::Extract => "llm.oneshot_result",
        }
    }
    fn error(self, message: &str) -> Value {
        json!({"type":self.kind(),"ok":false,"error":message})
    }
}
fn field<'a>(v: &'a Value, k: &str, limit: usize) -> Result<&'a str> {
    v[k].as_str()
        .filter(|s| !s.trim().is_empty() && s.len() <= limit && !s.contains('\0'))
        .ok_or_else(|| INVALID.into())
}
struct Request {
    endpoint: Endpoint,
    model: String,
    stop: Arc<AtomicBool>,
    task: Task,
    messages: Vec<Value>,
    fallback: bool,
}
impl Request {
    fn read(w: &Workspace, m: &Value, task: Task) -> Result<Self> {
        let endpoint = if task == Task::Notebook {
            w.auxiliary_endpoint()
        } else {
            w.active_endpoint()
        }
        .map_err(|_| INVALID)?;
        let remote = endpoint.provider() != Provider::Local;
        if remote && !w.host_remote() {
            return Err("请在桌面端明确允许本次扩展连接使用当前远程模型。".into());
        }
        let mut model = w.chosen.clone();
        let messages = if task == Task::Notebook {
            if m.as_object().is_none_or(|o| {
                o.keys().any(|k| {
                    !matches!(k.as_str(), "id" | "type" | "system_prompt" | "user_content")
                })
            }) {
                return Err(INVALID.into());
            }
            let user = field(m, "user_content", 24 * 1024)?;
            let system = if m.get("system_prompt").is_some() {
                field(m, "system_prompt", 4096)?
            } else {
                "给出简短的笔记本标题。"
            };
            vec![
                json!({"role":"system","content":system}),
                json!({"role":"user","content":user}),
            ]
        } else {
            let fields = &m["llm_override"];
            if !fields.is_null() {
                let protocol = if remote {
                    endpoint.provider().protocol()
                } else {
                    "openai"
                };
                for (key, v) in fields.as_object().ok_or(INVALID)? {
                    let s = v.as_str().ok_or(INVALID)?;
                    match key.as_str() {
                        "model_name" if s.trim().is_empty() => {}
                        "model_name" if !remote || s == w.chosen => model = s.to_owned(),
                        "base_url" if s.trim().is_empty() || s == endpoint.base() => {}
                        "api_key" if s.is_empty() || s == "***" => {}
                        "api_key" => return Err("请在桌面端输入凭证后测试。".into()),
                        "protocol" if s == protocol => {}
                        "native_vision" if matches!(s, "auto" | "on" | "off") => {}
                        "client_header_profile" if s == "none" => {}
                        _ => return Err(INVALID.into()),
                    }
                }
            }
            vec![json!({"role":"user","content":"连接测试。请只回复 OK。"})]
        };
        if !store::host_config::valid_model(&model) || endpoint.mentions_credential(&model) {
            return Err(INVALID.into());
        }
        Ok(Self {
            endpoint,
            model,
            task,
            messages,
            stop: Arc::default(),
            fallback: m["test_vision_fallback"] == true,
        })
    }
    fn call(&self, image: bool) -> Result<String> {
        let pictures = if image {
            vec![Picture {
                mime: "image/png".into(),
                data: PIXEL.into(),
            }]
        } else {
            vec![]
        };
        let mut reply = String::new();
        self.endpoint.stream_content(
            &self.model,
            (self.messages.clone(), pictures),
            self.stop.clone(),
            false,
            Some((
                match self.task {
                    Task::Notebook => 4096,
                    Task::Extract => 16384,
                    _ => 2048,
                },
                "output_limit",
            )),
            |s| reply.push_str(&s),
        )?;
        if reply.trim().is_empty() {
            return Err(FAILED.into());
        }
        Ok(reply)
    }
    fn run(self) -> Value {
        if matches!(self.task, Task::Notebook | Task::Extract) {
            return match self.call(false) {
                Ok(text) => json!({"type":self.task.kind(),"ok":true,"text":text}),
                Err(_) => self.task.error(FAILED),
            };
        }
        if self.task == Task::Test && self.call(false).is_err() {
            return self.task.error(FAILED);
        }
        if self.stop.load(Ordering::Acquire) {
            return self.task.error(STOPPED);
        }
        let image = self.call(true).is_ok();
        let vision = if image {
            json!({"ok":true,"model":self.model})
        } else {
            json!({"ok":false,"error":"当前模型未通过图片输入测试。"})
        };
        if self.task == Task::Image {
            let mut reply = vision;
            reply["type"] = json!(self.task.kind());
            return reply;
        }
        let mut reply = json!({"type":self.task.kind(),"ok":true,"model_name":self.model,
            "native_vision":image});
        if self.endpoint.provider() == Provider::Local {
            reply["base_url"] = json!(self.endpoint.base());
        }
        if self.fallback && !image {
            reply["vision_fallback"] = json!({"ok":false,"error":"尚未启用独立视觉模型。"});
        }
        reply
    }
}

impl Workspace {
    pub(super) fn model_request(&mut self, peer: u64, m: &Value, cx: &mut Context<Self>) {
        let task = match m["type"].as_str() {
            Some("llm.oneshot") => Task::Notebook,
            Some("config.testVision") => Task::Image,
            _ => Task::Test,
        };
        if !self.host.browser.panel_surface(peer)
            || self.studio.quitting
            || self.host.probes.contains_key(&peer)
            || self.host.probes.len() >= 4
        {
            self.host.response(
                peer,
                m,
                task.error("请在侧栏操作，等待正在进行的测试完成。"),
            );
            return;
        }
        let job = match Request::read(self, m, task) {
            Ok(v) => v,
            Err(e) => {
                self.host.response(peer, m, task.error(&e));
                return;
            }
        };
        self.dispatch_panel_model(peer, m, job, None, cx, |_, reply| reply)
    }
    fn dispatch_panel_model(
        &mut self,
        peer: u64,
        m: &Value,
        job: Request,
        todo: Option<(crate::runtime::Model, String)>,
        cx: &mut Context<Self>,
        finish: impl FnOnce(&mut Workspace, Value) -> Value + 'static,
    ) {
        let task = job.task;
        let endpoint = job.endpoint.clone();
        let stop = job.stop.clone();
        let original = self.chosen.clone();
        let epoch = self.host.remote_epoch;
        let correlation = json!({"id":m["id"]});
        let (tx, rx) = async_channel::bounded(1);
        if std::thread::Builder::new()
            .name("panel-model".into())
            .spawn(move || {
                let _ = tx.try_send(job.run());
            })
            .is_err()
        {
            let reply = finish(self, task.error(FAILED));
            self.host.response(peer, m, reply);
            return;
        }
        let preview = m["id"]
            .as_str()
            .filter(|s| m["type"] == "knowledge.preview" && s.len() <= 256)
            .map(str::to_owned);
        let previewing = preview.is_some();
        self.host
            .probes
            .insert(peer, Running(stop.clone(), preview));
        let limit = Duration::from_secs(if task == Task::Notebook {
            10
        } else if previewing {
            15
        } else {
            30
        });
        let start = Instant::now();
        let mut finish = Some(finish);
        cx.spawn(async move |this, cx| {
            loop {
                let more = this.update(cx, |w, _| {
                    if !w
                        .host
                        .probes
                        .get(&peer)
                        .is_some_and(|p| Arc::ptr_eq(&p.0, &stop))
                    {
                        return false;
                    }
                    let reply = if stop.load(Ordering::Acquire)
                        || w.studio.quitting
                        || w.host.remote_epoch != epoch
                        || match &todo {
                            Some((model, revision)) => {
                                !w.current_todo_receiver(model, revision)
                                    || !w.host.browser.panel_surface(peer)
                                    || !w.host.active(peer)
                            }
                            None => {
                                w.chosen != original
                                    || !w
                                        .active_endpoint()
                                        .is_ok_and(|current| current.same_connection(&endpoint))
                            }
                        }
                        || (endpoint.provider() != Provider::Local && !w.host_remote())
                    {
                        task.error(STOPPED)
                    } else if start.elapsed() >= limit {
                        task.error("模型响应超时。")
                    } else {
                        match rx.try_recv() {
                            Ok(v) => v,
                            Err(async_channel::TryRecvError::Closed) => task.error(FAILED),
                            Err(async_channel::TryRecvError::Empty) => return true,
                        }
                    };
                    w.host.probes.remove(&peer);
                    if w.host.active(peer)
                        && let Some(finish) = finish.take()
                    {
                        let reply = finish(w, reply);
                        w.host.response(peer, &correlation, reply);
                    }
                    false
                });
                if !more.unwrap_or(false) {
                    break;
                }
                cx.background_executor()
                    .timer(Duration::from_millis(50))
                    .await;
            }
        })
        .detach();
    }
}

mod catalog;
pub(super) mod semantic;
