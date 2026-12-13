//! Native document preferences and a resumable, non-destructive migration.
//! Only a native picker can originate a reference. Each step consumes one
//! panel request and one local approval; a stored plan never starts any work.
use super::*;
use gpui_kit::{PromptButton, PromptLevel};
use std::path::{Path, PathBuf};
mod copy;
mod record;
use record::*;
#[cfg(test)]
mod tests;

const CANCELLED: &str = "PROJECT_DIRECTORY_PICK_CANCELLED";
const COPYING: &str = "已有目录确认待处理，请回到桌面核对。";
const INVALID: &str = "请使用本机目录选择器，不接受外部路径或命令。";
#[derive(Default)]
pub(super) struct State(Option<Pending>);
struct Pending {
    ticket: Uuid,
    peer: u64,
    thread: Option<(String, i64, u64)>,
    when: Instant,
    stop: Cancel,
}
impl State {
    pub(super) fn selecting(&self, thread: &str) -> bool {
        self.0
            .as_ref()
            .and_then(|p| p.thread.as_ref())
            .is_some_and(|(id, _, _)| id == thread)
    }
    pub(super) fn disconnect(&mut self, peer: u64) {
        self.0.take_if(|p| p.peer == peer);
    }
    pub(super) fn revoke(&mut self, thread: &str) {
        if self.selecting(thread) {
            self.0.take();
        }
    }
}
pub(super) fn clear(db: &Store, thread: &str) -> Result<()> {
    Record::load(db)?.unbind(db, thread)
}
fn check_request(m: &Value, record: &Record) -> Result<()> {
    let kind = m["type"].as_str().ok_or(INVALID)?;
    for key in m.as_object().ok_or(INVALID)?.keys() {
        let allowed = match kind {
            "workspace.pick" => matches!(key.as_str(), "purpose" | "thread_id"),
            "project_directory.pick" | "project_directory.use_builtin" => key == "config_revision",
            "project_directory.migration.confirm" => {
                matches!(key.as_str(), "migration_id" | "revision" | "stage")
            }
            "project_directory.migration.cancel" => {
                matches!(key.as_str(), "migration_id" | "revision")
            }
            _ => false,
        };
        if !allowed && !matches!(key.as_str(), "id" | "type") {
            return Err(INVALID.into());
        }
    }
    match kind {
        "project_directory.get" | "project_directory.migration.status" => Ok(()),
        "workspace.pick" if m["purpose"] == "documents" => Ok(()),
        "project_directory.pick" | "project_directory.use_builtin" => {
            let revision = m["config_revision"]
                .as_str()
                .ok_or("INVALID_CONFIG_REVISION")?;
            if revision != record.revision {
                return Err(STALE.into());
            }
            if record.plan.is_some() {
                return Err("MIGRATION_ALREADY_ACTIVE".into());
            }
            Ok(())
        }
        "project_directory.migration.confirm" | "project_directory.migration.cancel" => record
            .plan
            .as_ref()
            .ok_or("MIGRATION_CANCEL_STALE")?
            .confirm(m, kind.ends_with(".cancel")),
        _ => Err(INVALID.into()),
    }
}

fn response(db: &Store, m: &Value, err: Option<String>) -> Value {
    if m["type"] == "workspace.pick" {
        let mut reply = json!({"type":"workspace.pick_result","thread_id":m["thread_id"]});
        if let Some(e) = err {
            if e == CANCELLED {
                reply["cancelled"] = json!(true)
            } else {
                reply["error"] = json!(e)
            }
        }
        return reply;
    }
    match Record::load(db) {
        Ok(r) => r.view(err),
        Err(_) => {
            json!({"type":"project_directory.state","ok":false,"error":"请核对本机目录设置。"})
        }
    }
}
fn protect_database(path: &Path, database: &Path) -> Result<()> {
    let folded = |p: &Path| PathBuf::from(p.to_string_lossy().to_lowercase());
    let folder = folded(path);
    let db = folded(database);
    if folder.starts_with(&db) || db.starts_with(&folder) {
        return Err("不能使用应用数据目录或其上级目录。".into());
    }
    Ok(())
}

impl Workspace {
    pub(crate) fn project_document_paths(&mut self, peer: u64, reply: &mut Value) {
        if !self.host.browser.panel_surface(peer) {
            return;
        }
        let selecting = match reply["type"].as_str() {
            Some("thread.list" | "thread.updated") => None,
            Some("thread.messages") => Some(reply["thread_id"].as_str().unwrap_or_default()),
            Some("thread.created" | "thread.forked") => {
                Some(reply["thread"]["id"].as_str().unwrap_or_default())
            }
            _ => return,
        };
        if let Some(id) = selecting {
            self.host.plugins.documents.0.take_if(|p| {
                p.peer == peer && p.thread.as_ref().is_some_and(|(thread, _, _)| thread != id)
            });
        }
        let Some(db) = &self.local else { return };
        let Ok(r) = Record::load(db) else { return };
        if let Some(list) = reply["threads"].as_array_mut() {
            for thread in list {
                r.decorate(db, thread)
            }
        } else if reply["thread"].is_object() {
            r.decorate(db, &mut reply["thread"])
        }
    }
    pub(crate) fn project_folder(&self) -> Result<(PathBuf, (u64, u64))> {
        let db = self.local.as_ref().ok_or(EXPIRED)?;
        let r = Record::load(db)?;
        let folder = db
            .public_id(db.selected)
            .ok()
            .and_then(|selected| r.binding(&selected, db.selected))
            .or(r.preferred.as_ref())
            .ok_or("先在扩展的设置中选定默认资料目录，或为当前对话选择资料目录。")?;
        protect_database(&folder.path, db.directory()?)?;
        folder.check()?;
        Ok((folder.path.clone(), folder.id))
    }
    fn valid_documents(&self, ticket: Uuid, revision: &str) -> bool {
        let Some(p) = &self.host.plugins.documents.0 else {
            return false;
        };
        let Some(db) = &self.local else { return false };
        p.ticket == ticket
            && p.when.elapsed() < TTL
            && !p.stop.0.load(Ordering::Acquire)
            && self.host.active(p.peer)
            && self.host.peers.contains(&p.peer)
            && self.host.browser.panel_surface(p.peer)
            && !self.studio.quitting
            && !self.studio.migration.busy()
            && Record::load(db).is_ok_and(|r| r.revision == revision)
            && p.thread.as_ref().is_none_or(|(thread, row, rev)| {
                db.host_id(thread, false).ok() == Some(*row)
                    && self.host.browser.gate(p.peer, thread).is_ok()
                    && self.host.browser.revision(thread) == Some(*rev)
                    && !self.host.plugins.workspaces.selecting(thread)
            })
    }
    pub(super) fn handle_directories(
        &mut self,
        peer: u64,
        m: &Value,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<Option<Value>> {
        if !self.host.browser.panel_surface(peer) {
            return Err(EXPIRED.into());
        }
        let db = self.local.as_ref().ok_or(EXPIRED)?;
        let record = Record::load(db)?;
        let kind = m["type"].as_str().ok_or(INVALID)?;
        if let Err(e) = check_request(m, &record) {
            return Ok(Some(response(db, m, Some(e))));
        }
        if matches!(
            kind,
            "project_directory.get" | "project_directory.migration.status"
        ) {
            return Ok(Some(record.view(None)));
        }
        if self.host.plugins.documents.0.is_some() {
            return Ok(Some(response(db, m, Some(COPYING.into()))));
        }
        let documents = kind == "workspace.pick";
        let thread = if documents {
            let thread = m["thread_id"].as_str().ok_or(EXPIRED)?;
            let row = db.host_id(thread, false)?;
            self.host.browser.gate(peer, thread).map_err(|_| EXPIRED)?;
            let revision = self.host.browser.revision(thread).ok_or(EXPIRED)?;
            if self.host.plugins.busy_for(thread) {
                return Ok(Some(response(db, m, Some(BUSY.into()))));
            }
            Some((thread.to_owned(), row, revision))
        } else {
            None
        };
        let database = db.directory()?.to_path_buf();
        let ticket = Uuid::new_v4();
        let stop = Arc::new(AtomicBool::new(false));
        self.host.plugins.documents.0 = Some(Pending {
            ticket,
            peer,
            thread,
            when: Instant::now(),
            stop: Cancel(stop.clone()),
        });
        let choice = kind.ends_with(".pick").then(|| {
            cx.prompt_for_paths(PathPromptOptions {
                files: false,
                directories: true,
                multiple: false,
                prompt: Some(
                    if documents {
                        "为此对话选择资料目录并向面板显示路径"
                    } else {
                        "选择默认资料目录"
                    }
                    .into(),
                ),
            })
        });
        let revision = record.revision.clone();
        let mut m = m.clone();
        if !m["id"].as_str().is_some_and(|id| id.len() <= 256) {
            m.as_object_mut().unwrap().remove("id");
        }
        let executor = cx.background_executor().clone();
        cx.spawn_in(w, async move |this, cx| {
            let result: Result<Decision> = async {
                let path = match choice {
                    Some(choice) => match choice.await {
                        Ok(Ok(Some(mut paths))) if paths.len() == 1 => Some(paths.remove(0)),
                        Ok(Ok(None)) => return Err(CANCELLED.into()),
                        _ => return Err(CHANGED.into()),
                    },
                    None => None,
                };
                if stop.load(Ordering::Acquire) {
                    return Err(EXPIRED.into());
                }
                let proposal = Proposal::new(&m, &record, path, &database)?;
                let prompt = this
                    .update_in(cx, |s, w, cx| {
                        if !s.valid_documents(ticket, &revision) {
                            return Err(EXPIRED.to_owned());
                        }
                        Ok(proposal.prompt(&record, w, cx))
                    })
                    .map_err(|_| EXPIRED)??;
                let decision = prompt.await.ok_or(CANCELLED)?;
                if decision == 0 {
                    return Err(CANCELLED.into());
                }
                this.update_in(cx, |s, _, _| {
                    if !s.valid_documents(ticket, &revision) {
                        return Err(EXPIRED.to_owned());
                    }
                    if matches!(proposal, Proposal::Advance)
                        && let Some(plan) = &record.plan
                        && plan.stage != Stage::Keep
                    {
                        let mut migration = record.view(None)["migration"].clone();
                        migration["phase"] = json!(if plan.stage == Stage::Copy {
                            "copying"
                        } else {
                            "switching"
                        });
                        s.host.response(
                            peer,
                            &m,
                            json!({
                                "type":"project_directory.progress","migration":migration
                            }),
                        );
                    }
                    Ok(())
                })
                .map_err(|_| EXPIRED)??;
                executor
                    .spawn(async move { proposal.apply(record, decision, &stop) })
                    .await
            }
            .await;
            let _ = this.update_in(cx, |s, _, cx| {
                let valid = s.valid_documents(ticket, &revision);
                let pending = s.host.plugins.documents.0.take_if(|p| p.ticket == ticket);
                let Some(db) = s.local.as_ref() else { return };
                if !s.host.active(peer) || !s.host.peers.contains(&peer) {
                    return;
                }
                let reply = result.and_then(|decision| {
                    let p = pending.filter(|_| valid).ok_or(EXPIRED)?;
                    match (p.thread, decision) {
                        (Some((key, row, _)), Decision::Bind(selected)) => {
                            let mut r = Record::load(db)?;
                            let mut thread = db.host_row(row)?;
                            r.bind(db, &key, row, selected.clone())?;
                            s.host.plugins.stop_thread(&key);
                            r.decorate(db, &mut thread);
                            Ok(json!({
                                "type":"workspace.pick_result","thread_id":key,"path":selected.path,
                                "thread":thread,"bound":true,"workspace_scope":"documents"
                            }))
                        }
                        (None, Decision::Save(mut r)) => {
                            r.commit(db)?;
                            Ok(r.view(None))
                        }
                        _ => Err(EXPIRED.into()),
                    }
                });
                s.host.response(
                    peer,
                    &m,
                    reply.unwrap_or_else(|e| response(db, &m, Some(e))),
                );
                cx.notify();
            });
        })
        .detach();
        Ok(None)
    }
}

enum Proposal {
    Bind { folder: Folder, thread: String },
    Select(Folder),
    Builtin(PathBuf),
    Advance,
    Cancel,
}
enum Decision {
    Bind(Folder),
    Save(Box<Record>),
}
impl Proposal {
    fn new(m: &Value, r: &Record, path: Option<PathBuf>, database: &Path) -> Result<Self> {
        if let Some(path) = path {
            protect_database(&path, database)?;
            let folder = Folder::select(path)?;
            if m["type"] != "workspace.pick"
                && let Some(old) = &r.preferred
            {
                protect_database(&old.path, database)?;
            }
            if m["type"] == "workspace.pick" {
                return Ok(Self::Bind {
                    folder,
                    thread: m["thread_id"].as_str().ok_or(EXPIRED)?.to_owned(),
                });
            }
            return Ok(Self::Select(folder));
        }
        if m["type"] == "project_directory.use_builtin" {
            let dir = builtin()?;
            protect_database(&dir, database)?;
            return Ok(Self::Builtin(dir));
        }
        let plan = r.plan.as_ref().ok_or(EXPIRED)?;
        if m["type"] == "project_directory.migration.cancel" {
            return Ok(Self::Cancel);
        }
        protect_database(&plan.target.path, database)?;
        protect_database(&plan.source.path, database)?;
        Ok(Self::Advance)
    }
    fn prompt(
        &self,
        r: &Record,
        w: &mut Window,
        cx: &mut Context<Workspace>,
    ) -> impl Future<Output = Option<usize>> + use<> {
        let mut buttons = vec![PromptButton::cancel("取消")];
        let (title, detail) = match self {
            Self::Bind { folder, thread } => {
                buttons.push(PromptButton::new("绑定资料目录"));
                (
                    "为此对话选择资料目录？",
                    format!(
                        "对话 {thread}\n{}\n向已配对的面板显示路径。撤销该对话旧的程序工作区授权。仅供桌面手动读取，不允许程序、终端或模型访问。",
                        folder.path.display()
                    ),
                )
            }
            Self::Select(folder) => {
                buttons.push(PromptButton::new("只切换目录"));
                let mut detail = format!(
                    "{}\n路径将显示在已配对的扩展设置中。资料仅供桌面手动读取，单独绑定的对话不变。",
                    folder.path.display()
                );
                if let Some(old) = &r.preferred
                    && old.id != folder.id
                {
                    buttons.push(PromptButton::new("预检文本资料"));
                    detail.push_str(&format!("\n可选预检原目录 {}\n仅支持普通 TXT、Markdown，合计 8 MiB。预检只读取，复制和切换需分别确认。",old.path.display()));
                }
                ("选择默认资料目录？", detail)
            }
            Self::Builtin(path) => {
                buttons.push(PromptButton::new("使用内置目录"));
                (
                    "恢复内置资料目录？",
                    format!(
                        "{}\n不存在时创建，已存在时只更新引用。目录路径会显示在配对扩展中。保留原件和对话绑定。",
                        path.display()
                    ),
                )
            }
            Self::Cancel | Self::Advance => {
                let plan = r.plan.as_ref().expect("verified current proposal");
                let (title, action) = if matches!(self, Self::Cancel) {
                    ("取消迁移并保留所有文件？", "取消迁移")
                } else {
                    match plan.stage {
                        Stage::Copy => ("新建独立目录并复制资料？", "复制资料"),
                        Stage::Switch => ("核验原件和副本后切换默认目录？", "核验并切换"),
                        Stage::Keep => ("结束迁移并保留原件？", "完成并保留原件"),
                    }
                };
                buttons.push(PromptButton::new(action));
                (
                    title,
                    format!(
                        "原件 {}\n副本 {}\n共 {} 个文件，{} 字节。不会覆盖、移动或删除原件，不改变单独绑定的对话。",
                        plan.source.path.display(),
                        plan.destination().display(),
                        plan.snapshot.files,
                        plan.snapshot.bytes
                    ),
                )
            }
        };
        let answer = w.prompt(PromptLevel::Warning, title, Some(&detail), &buttons, cx);
        async move { answer.await.ok() }
    }
    fn apply(self, mut r: Record, choice: usize, stop: &AtomicBool) -> Result<Decision> {
        if stop.load(Ordering::Acquire) {
            return Err(EXPIRED.into());
        }
        match (self, choice) {
            (Self::Bind { folder, .. }, 1) => return Ok(Decision::Bind(folder)),
            (Self::Select(folder), 1) => {
                folder.check()?;
                r.preferred = Some(folder);
            }
            (Self::Select(folder), 2) => {
                let source = r.preferred.clone().ok_or(EXPIRED)?;
                r.plan = Some(copy::prepare(source, folder, stop)?)
            }
            (Self::Builtin(path), 1) => r.preferred = Some(copy::use_builtin(path)?),
            (Self::Cancel, 1) => {
                r.plan = None;
            }
            (Self::Advance, 1) => {
                let plan = r.plan.take().ok_or(EXPIRED)?;
                if plan.stage != Stage::Keep {
                    let plan = copy::advance(plan, stop)?;
                    if plan.stage == Stage::Keep {
                        r.preferred = plan.output.clone();
                    }
                    r.plan = Some(plan)
                }
            }
            _ => return Err(CANCELLED.into()),
        }
        Ok(Decision::Save(Box::new(r)))
    }
}
