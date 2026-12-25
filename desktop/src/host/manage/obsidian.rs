//! The standalone exporter never writes into the selected vault. Profiles
//! and summary generation have independent consent. Only the original
//! authenticated panel can receive the approved browser download.
use super::*;
use gpui_kit::{PromptButton, PromptLevel};
use markdown::Export;
use profile::{Settings, Style, Vault};
use std::path::PathBuf;
use uuid::Uuid;
mod markdown;
mod profile;
#[cfg(test)]
mod tests;

const EXPIRED: &str = "导出请求或笔记库选择已变化，请重新核对。";
const INVALID: &str = "请通过笔记库设置或对话菜单发起操作。";
const TTL: Duration = Duration::from_secs(120);

pub(in crate::host) struct Pending {
    id: Uuid,
    peer: u64,
    when: Instant,
    stop: Arc<AtomicBool>,
}
impl Drop for Pending {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release)
    }
}
impl Host {
    pub(in crate::host) fn disconnect_notes(&mut self, peer: u64) {
        self.notes.take_if(|p| p.peer == peer);
    }
}

fn response_kind(m: &Value) -> &'static str {
    match m["type"].as_str() {
        Some("thread.export_obsidian") => "thread.exported_obsidian",
        Some("obsidian.pick_vault_folder") => "obsidian.vault_folder_picked",
        Some("obsidian.refresh_profile") => "obsidian.profile_ready",
        _ => "obsidian.status",
    }
}
fn error(m: &Value, reason: &str) -> Value {
    let message = if reason.starts_with("无法读写") {
        "无法读取笔记库设置。"
    } else {
        reason
    };
    json!({"type":response_kind(m),"native":true,"ok":false,"error":message})
}
fn valid(m: &Value) -> bool {
    let export = m["type"] == "thread.export_obsidian";
    let status = m["type"] == "obsidian.status";
    if (!status && m["user_gesture"] != true)
        || !m["id"].as_str().is_some_and(|s| {
            !s.is_empty()
                && s.len() <= 128
                && s.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"-_:".contains(&b))
        })
        || m.get("include_reasoning").is_some_and(|v| !v.is_boolean())
    {
        return false;
    }
    m.as_object().is_some_and(|obj| {
        obj.keys().all(|s| {
            matches!(s.as_str(), "type" | "user_gesture" | "id")
                || if export {
                    matches!(
                        s.as_str(),
                        "scope" | "thread_id" | "anchor_message_id" | "include_reasoning"
                    )
                } else {
                    !status && s == "revision"
                }
        })
    })
}
struct Download {
    doc: Export,
    style: Style,
    lease: u64,
    model: Option<Approval>,
}
impl Download {
    fn new(
        s: &Workspace,
        peer: u64,
        m: &Value,
        settings: &Settings,
        stop: &Arc<AtomicBool>,
    ) -> Result<Self> {
        let db = s.local.as_ref().ok_or(EXPIRED)?;
        let doc = Export::load(db, m)?;
        if !s.host.manageable(peer, &doc.thread) {
            return Err(EXPIRED.into());
        }
        let lease = s.host.browser.revision(&doc.thread).ok_or(EXPIRED)?;
        let model = if doc.scope == "summary" {
            let Some((endpoint, model)) = &s.host.digests.permit else {
                return Err("请先在桌面允许当前面板使用本机模型生成摘要。".into());
            };
            let approval = Approval {
                peer,
                endpoint: endpoint.clone(),
                model: model.clone(),
                stop: stop.clone(),
            };
            if !approval.authorized(s) || s.host.digests.running.is_some() {
                return Err("本机摘要授权不可用或仍有摘要任务在运行。".into());
            }
            approval.check_sources(db, &[doc.thread.as_str()])?;
            Some(approval)
        } else {
            None
        };
        settings.verify_profile(db)?;
        let style = doc.style(settings);
        Ok(Self {
            doc,
            style,
            lease,
            model,
        })
    }
    fn authorized(&self, s: &Workspace, peer: u64) -> bool {
        s.host.manageable(peer, &self.doc.thread)
            && s.host.browser.revision(&self.doc.thread) == Some(self.lease)
            && self.model.as_ref().is_none_or(|a| {
                a.authorized(s)
                    && s.host
                        .digests
                        .running
                        .as_ref()
                        .is_some_and(|b| Arc::ptr_eq(&b.stop, &a.stop))
            })
    }
    fn check(&self, s: &Workspace, peer: u64, m: &Value) -> Result<()> {
        let db = s.local.as_ref().ok_or(EXPIRED)?;
        if !self.authorized(s, peer) || Export::load(db, m)? != self.doc {
            return Err(EXPIRED.into());
        }
        if let Some(model) = &self.model {
            model.check_sources(db, &[self.doc.thread.as_str()])?;
        }
        Ok(())
    }
    fn details(&self) -> String {
        let scope = match self.doc.scope.as_str() {
            "single" => "单条消息",
            "qa_pair" => "一组问答",
            "thread" => "完整对话",
            _ => "摘要和完整对话",
        };
        let mut text = format!(
            "{}\n{} · 共 {} 条消息。仅导出可见正文，不含思考过程、附件原件或工具记录。文件通过已配对面板下载，不写入笔记库。",
            self.doc.title,
            scope,
            self.doc.count()
        );
        if self.doc.omitted > 0 {
            text.push_str(&format!("\n已遮盖 {} 处可能的敏感信息。", self.doc.omitted));
        }
        if let Some(model) = &self.model {
            text.push_str(&format!(
                "\n将前 8,000 字以内的对话摘录交给本机模型 {} 生成摘要。笔记库内容不会发给模型。",
                model.model
            ));
        }
        for (label, items) in [
            ("相关笔记", &self.style.links),
            ("模板小节", &self.style.headings),
            ("标签", &self.style.tags),
        ] {
            if !items.is_empty() {
                text.push_str(&format!("\n{label}  {}", items.join("、")))
            }
        }
        text
    }
}

enum Proposal {
    Select(Vault),
    Forget,
    Scan(Vault),
    Download(Box<Download>),
}
impl Proposal {
    fn prepare(
        s: &Workspace,
        peer: u64,
        m: &Value,
        settings: &Settings,
        stop: &Arc<AtomicBool>,
    ) -> Result<Option<Self>> {
        match m["type"].as_str() {
            Some("thread.export_obsidian") => Ok(Some(Self::Download(Box::new(Download::new(
                s, peer, m, settings, stop,
            )?)))),
            _ if !settings.matches(m) => Err(EXPIRED.into()),
            Some("obsidian.pick_vault_folder") => Ok(None),
            Some("obsidian.forget") => Ok(Some(Self::Forget)),
            Some("obsidian.refresh_profile") => Ok(Some(Self::Scan(
                settings.folder.clone().ok_or("请先选择笔记库文件夹。")?,
            ))),
            _ => Err(INVALID.into()),
        }
    }
    fn review(&self) -> (&'static str, String, &'static str) {
        match self {
            Self::Select(v) => (
                "记住这个笔记库？",
                format!(
                    "{}\n仅保存路径和目录身份，替换之前的档案。路径会在配对扩展的设置中显示。之后需单独确认分析，不自动读取、写入或上传。",
                    v.path.display()
                ),
                "记住选择",
            ),
            Self::Forget => (
                "移除笔记库档案？",
                "只清除本机保存的笔记库路径、标题索引和模板小节。原笔记不变。".into(),
                "清除档案",
            ),
            Self::Scan(v) => (
                "仅在本机分析笔记库？",
                format!(
                    "{}\n读取最多 8 MiB 文本，分析至多 200 篇 Markdown 的标题和开头。将标题、标签、模板小节和检索用指纹保存在本机。笔记正文不存入档案，不发给模型或扩展。",
                    v.path.display()
                ),
                "开始分析",
            ),
            Self::Download(d) => (
                "将这份 Markdown 交给配对面板下载？",
                d.details(),
                "确认导出",
            ),
        }
    }
}

impl Workspace {
    fn notes_current(&self, id: Uuid) -> bool {
        self.host.notes.as_ref().is_some_and(|p| {
            p.id == id
                && p.when.elapsed() < TTL
                && !p.stop.load(Ordering::Acquire)
                && self.host.active(p.peer)
                && self.host.peers.contains(&p.peer)
                && self.host.browser.panel_surface(p.peer)
                && !self.studio.quitting
                && !self.studio.migration.busy()
        })
    }
    pub(in crate::host) fn notes_request(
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
            || !valid(m)
        {
            return Err(INVALID.into());
        }
        let db = self.local.as_ref().ok_or(EXPIRED)?;
        let mut settings = Settings::load(db)?;
        if m["type"] == "obsidian.status" {
            return Ok(Some(settings.view(response_kind(m))));
        }
        if self.host.notes.is_some() {
            return Ok(Some(error(m, "请先完成桌面的笔记库操作。")));
        }
        let id = Uuid::new_v4();
        let stop = Arc::new(AtomicBool::new(false));
        let proposal = match Proposal::prepare(self, peer, m, &settings, &stop) {
            Ok(p) => p,
            Err(e) => return Ok(Some(error(m, &e))),
        };
        let database = db.directory()?.to_path_buf();
        if let Some(Proposal::Download(d)) = &proposal
            && d.model.is_some()
        {
            self.host.digests.running = Some(Batch {
                draft_id: None,
                peer,
                ids: vec![d.doc.thread.clone()],
                stop: stop.clone(),
            });
        }
        self.host.notes = Some(Pending {
            id,
            peer,
            when: Instant::now(),
            stop: stop.clone(),
        });
        let choice = proposal.is_none().then(|| {
            cx.prompt_for_paths(PathPromptOptions {
                files: false,
                directories: true,
                multiple: false,
                prompt: Some("选择只读笔记库".into()),
            })
        });
        let m = m.clone();
        let executor = cx.background_executor().clone();
        cx.spawn_in(w, async move |this, cx| {
            let result: Result<Value> = async {
                let proposal = match proposal {
                    Some(p) => p,
                    None => {
                        let path = match choice.ok_or(INVALID)?.await {
                            Ok(Ok(Some(mut paths))) if paths.len() == 1 => paths.remove(0),
                            _ => return Err("已取消选择笔记库。".into()),
                        };
                        Proposal::Select(Vault::chosen(path, &database)?)
                    }
                };
                let (title, body, button) = proposal.review();
                let answer = crate::update_origin(&this, cx, |s, w, cx| {
                    s.notes_current(id).then(|| {
                        w.prompt(
                            PromptLevel::Warning,
                            title,
                            Some(&body),
                            &[PromptButton::cancel("取消"), PromptButton::new(button)],
                            cx,
                        )
                    })
                })
                .map_err(|_| EXPIRED)?
                .ok_or(EXPIRED)?;
                if answer.await != Ok(1) {
                    return Err("已取消本次笔记操作。".into());
                }
                crate::update_origin(&this, cx, |s, _, _| {
                    if !s.notes_current(id) || !settings.current(s.local.as_ref().ok_or(EXPIRED)?) {
                        return Err(EXPIRED.to_owned());
                    }
                    if let Proposal::Download(d) = &proposal {
                        settings.verify_profile(s.local.as_ref().ok_or(EXPIRED)?)?;
                        d.check(s, peer, &m)?
                    }
                    Ok(())
                })
                .map_err(|_| EXPIRED)??;
                match proposal {
                    Proposal::Select(v) => {
                        settings.folder = Some(v);
                        settings.profile = None;
                    }
                    Proposal::Forget => {
                        settings.folder = None;
                        settings.profile = None;
                    }
                    Proposal::Scan(v) => {
                        let cancel = stop.clone();
                        settings.profile = Some(
                            executor
                                .spawn(async move {
                                    v.verify(&database)?;
                                    v.scan(&cancel)
                                })
                                .await?,
                        );
                    }
                    Proposal::Download(d) => {
                        let summary = if let Some(model) = &d.model {
                            let rx = crate::update_origin(&this, cx, |s, _, _| {
                                let db = s.local.as_ref().ok_or(EXPIRED)?;
                                if !s.notes_current(id) || !d.authorized(s, peer) {
                                    return Err(EXPIRED.to_owned());
                                }
                                model.generate_for_sources(
                                    db,
                                    &[d.doc.thread.as_str()],
                                    d.doc.prompt(),
                                )
                            })
                            .map_err(|_| EXPIRED)??;
                            let start = Instant::now();
                            loop {
                                if start.elapsed() > Duration::from_secs(45)
                                    || !crate::update_origin(&this, cx, |s, _, _| {
                                        s.notes_current(id) && d.authorized(s, peer)
                                    })
                                    .unwrap_or(false)
                                {
                                    stop.store(true, Ordering::Release);
                                    return Err("本机摘要已超时或被撤销。".into());
                                }
                                match rx.try_recv() {
                                    Ok(Ok(text)) => break Some(text),
                                    Err(async_channel::TryRecvError::Empty) => {
                                        executor.timer(Duration::from_millis(60)).await
                                    }
                                    _ => return Err("本机摘要生成失败，请检查模型。".into()),
                                }
                            }
                        } else {
                            None
                        };
                        let (d, markdown) = executor
                            .spawn(async move {
                                let body = d.doc.render(&d.style, summary.as_deref());
                                (d, body)
                            })
                            .await;
                        crate::update_origin(&this, cx, |s, _, _| {
                            if !s.notes_current(id)
                                || !settings.current(s.local.as_ref().ok_or(EXPIRED)?)
                            {
                                return Err(EXPIRED.to_owned());
                            }
                            settings.verify_profile(s.local.as_ref().ok_or(EXPIRED)?)?;
                            d.check(s, peer, &m)
                        })
                        .map_err(|_| EXPIRED)??;
                        return markdown;
                    }
                }
                crate::update_origin(&this, cx, |s, _, _| {
                    if !s.notes_current(id) {
                        return Err(EXPIRED.to_owned());
                    }
                    settings.commit(s.local.as_ref().ok_or(EXPIRED)?)?;
                    Ok(settings.view(response_kind(&m)))
                })
                .map_err(|_| EXPIRED)?
            }
            .await;
            let _ = crate::update_origin(&this, cx, |s, _, cx| {
                s.host
                    .digests
                    .running
                    .take_if(|p| Arc::ptr_eq(&p.stop, &stop));
                if s.host.notes.take_if(|p| p.id == id).is_some()
                    && s.host.active(peer)
                    && s.host.peers.contains(&peer)
                {
                    s.host
                        .response(peer, &m, result.unwrap_or_else(|e| error(&m, &e)));
                }
                cx.notify();
            });
        })
        .detach();
        Ok(None)
    }
}
