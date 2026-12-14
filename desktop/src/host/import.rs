//! Only the desktop can choose files. Preparation runs in the background,
//! and the immutable, limited preview goes to the matching local approver.
//! A request cannot authorize another connection, an executable or a path.
use super::*;
use gpui_kit::{PromptButton, PromptLevel};
use std::{
    path::PathBuf,
    sync::atomic::{AtomicBool, Ordering},
    time::Instant,
};
use store::host_resources::import::Prepared;
use uuid::Uuid;
mod local;
pub(crate) use local::read_minutes_file;
pub(super) use local::selected_attachment;
#[cfg(test)]
mod tests;

const CANCELLED: &str = "cancelled";
const REJECT: &str = "请从已连接的面板发起导入，再在桌面选择本机资料。不能通过消息指定路径。";
const EXPIRED: &str = "本次导入已失效，请重新选择。";
const TTL: Duration = Duration::from_secs(120);

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    KnowledgeFile,
    KnowledgeDir,
    SkillDir,
    SkillZip,
    PackFile,
    PackFolder,
    RemovePack,
}
impl Kind {
    fn title(self) -> &'static str {
        match self {
            Self::KnowledgeFile => "在本机解析文档并核对预览",
            Self::KnowledgeDir => "在本机扫描知识文档并核对导入",
            Self::SkillDir => "只读取此文件夹中的 SKILL.md",
            Self::SkillZip => "从 ZIP 中只读取 SKILL.md",
            Self::PackFile => "选择 pack.yaml 或纯文本模板 ZIP",
            Self::PackFolder => "选择含 pack.yaml 的文件夹",
            Self::RemovePack => "卸载已安装模板",
        }
    }
    fn error(self, message: &str) -> Value {
        let error = if message.starts_with("无法读写") {
            "资料保存失败，请核对本机存储。"
        } else {
            message
        };
        match self {
            Self::PackFile | Self::PackFolder | Self::RemovePack => {
                json!({"type":"error","family":"pack",
                "request_type":if self==Self::RemovePack{"pack.uninstall"}else{"pack.install"},
                "error":if error==CANCELLED{"已取消模板操作。"}else{error}})
            }
            Self::KnowledgeDir => json!({"type":"knowledge.import_directory_result","error":error}),
            Self::KnowledgeFile if error == CANCELLED => {
                json!({"type":"knowledge.import_local_file_result","error":error})
            }
            Self::KnowledgeFile => {
                json!({"type":"knowledge.preview","preview":format!("预览失败：{error}"),"char_count":0,"title":"","description":""})
            }
            _ => {
                json!({"type":"error","family":"skill","error":if error==CANCELLED{"已取消导入技能。"}else{error}})
            }
        }
    }
    fn verify(self, m: &Value) -> Result<Option<Source>> {
        if m["user_gesture"] != true
            || m.as_object().ok_or(REJECT)?.keys().any(|k| {
                !matches!(k.as_str(), "type" | "user_gesture" | "id")
                    && !matches!(
                        (self, k.as_str()),
                        (Self::SkillZip, "zip_data")
                            | (Self::PackFolder | Self::PackFile, "selection")
                            | (Self::RemovePack, "pack_id" | "pack_revision")
                    )
            })
        {
            return Err(REJECT.into());
        }
        if let Some(id) = m.get("id")
            && !id
                .as_str()
                .is_some_and(|s| !s.is_empty() && s.len() <= 256 && !s.contains(char::is_control))
        {
            return Err(REJECT.into());
        }
        if let Some(data) = m.get("zip_data") {
            let raw = data
                .as_str()
                .filter(|s| !s.is_empty() && s.len() <= 4 * 1024 * 1024)
                .ok_or("请在桌面选择 ZIP 文件。")?;
            return Ok(Some(Source::Zip(raw.into())));
        }
        Ok(None)
    }
}
enum Source {
    Selection(PathBuf),
    Zip(String),
    Removal(store::packs::install::Change),
}
pub(super) struct Pending {
    peer: u64,
    ticket: Uuid,
    kind: Kind,
    request: Value,
    started: Instant,
    stop: Arc<AtomicBool>,
}
impl Drop for Pending {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
    }
}
impl Host {
    pub(super) fn cancel_import(&mut self, peer: u64, preview: Option<&Value>) {
        self.import.take_if(|p| {
            p.peer == peer
                && preview.is_none_or(|id| {
                    p.kind == Kind::KnowledgeFile && id.is_string() && p.request["id"] == *id
                })
        });
    }
}

impl Workspace {
    fn import_current(&self, ticket: Uuid) -> bool {
        self.host.import.as_ref().is_some_and(|p| {
            p.ticket == ticket
                && p.started.elapsed() < TTL
                && !p.stop.load(Ordering::Acquire)
                && self.host.active(p.peer)
                && self.host.peers.contains(&p.peer)
                && self.host.browser.panel_surface(p.peer)
                && !self.studio.quitting
                && !self.studio.migration.busy()
        })
    }
    pub(super) fn import_documents(
        &mut self,
        peer: u64,
        m: &Value,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<Option<Value>> {
        let kind = match m["type"].as_str() {
            Some("pack.install") if m["selection"] == "folder" => Kind::PackFolder,
            Some("pack.install") if m["selection"] == "file" => Kind::PackFile,
            Some("pack.uninstall") => Kind::RemovePack,
            Some("knowledge.import_directory") => Kind::KnowledgeDir,
            Some("knowledge.import_local_file") => Kind::KnowledgeFile,
            Some("skill.import-folder") => Kind::SkillZip,
            Some("skill.import-path") => Kind::SkillDir,
            _ => return Err(REJECT.into()),
        };
        if !self.host.active(peer)
            || !self.host.peers.contains(&peer)
            || !self.host.browser.panel_surface(peer)
            || self.studio.quitting
            || self.studio.migration.busy()
        {
            return Err(REJECT.into());
        }
        let selected = match kind.verify(m) {
            Err(e) => return Ok(Some(kind.error(&e))),
            Ok(_) if kind == Kind::RemovePack => {
                match self.local.as_ref().ok_or(EXPIRED)?.review_uninstall(m) {
                    Ok(change) => Some(Source::Removal(change)),
                    Err(e) => return Ok(Some(kind.error(&e))),
                }
            }
            Ok(source) => source,
        };
        self.host.import.take_if(|p| p.started.elapsed() >= TTL);
        if self.host.import.is_some() {
            return Ok(Some(kind.error("请先完成桌面上的资料导入。")));
        }
        let db = self
            .local
            .as_ref()
            .ok_or(EXPIRED)?
            .directory()?
            .to_path_buf();
        let ticket = Uuid::new_v4();
        let started = Instant::now();
        let stop = Arc::new(AtomicBool::new(false));
        self.host.import = Some(Pending {
            peer,
            ticket,
            started,
            kind,
            request: json!({"id":m["id"]}),
            stop: stop.clone(),
        });
        let choice = selected.is_none().then(|| {
            let folders = matches!(kind, Kind::KnowledgeDir | Kind::SkillDir | Kind::PackFolder);
            cx.prompt_for_paths(PathPromptOptions {
                files: !folders,
                directories: folders,
                multiple: false,
                prompt: Some(kind.title().into()),
            })
        });
        let worker = cx.background_executor().clone();
        cx.spawn_in(w, async move |this, cx| {
            let prepared: Result<Prepared> = async {
                let (source, display) = if let Some(data) = selected {
                    (
                        data,
                        if kind == Kind::RemovePack {
                            "本机已安装模板"
                        } else {
                            "已配对的扩展提交的 ZIP 文件"
                        }
                        .to_owned(),
                    )
                } else {
                    let path = match choice.ok_or(REJECT)?.await {
                        Ok(Ok(Some(mut paths))) if paths.len() == 1 => paths.remove(0),
                        Ok(Ok(None)) => return Err(CANCELLED.into()),
                        _ => return Err("未能选择本机资料。".into()),
                    };
                    if !local::allowed(&path, &db, kind) {
                        return Err(REJECT.into());
                    }
                    let display = path.display().to_string();
                    (Source::Selection(path), display)
                };
                if !crate::update_origin(&this, cx, |s, _, _| s.import_current(ticket))
                    .unwrap_or(false)
                {
                    return Err(EXPIRED.into());
                }
                let prepared = worker
                    .spawn(async move { local::prepare(source, kind, &stop, started) })
                    .await?;
                let (title, detail, action) = prepared.review();
                let answer = crate::update_origin(&this, cx, |s, w, cx| {
                    s.import_current(ticket).then(|| {
                        w.prompt(
                            PromptLevel::Warning,
                            title,
                            Some(&format!("来源 {display}\n{detail}")),
                            &[PromptButton::cancel("取消"), PromptButton::new(action)],
                            cx,
                        )
                    })
                })
                .map_err(|_| EXPIRED)?
                .ok_or(EXPIRED)?;
                if answer.await != Ok(1) {
                    return Err(CANCELLED.into());
                }
                Ok(prepared)
            }
            .await;
            let _ = crate::update_origin(&this, cx, |s, _, cx| {
                let valid = s.import_current(ticket);
                let Some(p) = s.host.import.take_if(|p| p.ticket == ticket) else {
                    return;
                };
                if !s.host.active(peer) || !s.host.peers.contains(&peer) {
                    return;
                }
                let result = prepared.and_then(|batch| {
                    if !valid {
                        return Err(EXPIRED.into());
                    }
                    s.local.as_ref().ok_or(EXPIRED)?.import_reviewed(batch)
                });
                match result {
                    Ok(reply) => {
                        s.host.response(peer, &p.request, reply.response);
                        for update in reply.broadcast {
                            s.host.broadcast(update)
                        }
                    }
                    Err(e) => s.host.response(peer, &p.request, kind.error(&e)),
                }
                cx.notify();
            });
        })
        .detach();
        Ok(None)
    }
}
