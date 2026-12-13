//! One manually selected Windows executable per explicit owner request.
//! The registry records identity only. No tool, launch or install route uses it.
mod registry;
#[cfg(test)]
mod tests;
mod verify;

use super::{Host, Workspace};
use gpui_kit::{
    AsyncWindowContext, Context, PathPromptOptions, PromptButton, PromptLevel, Task, WeakEntity,
    Window,
};
use registry::{Action, Catalog, Request};
use serde_json::{Value, json};
use std::{
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};
use uuid::Uuid;

type Checked<T> = Result<T, &'static str>;
const INVALID: &str = "INVALID_APP_DRIFT_REQUEST";
const STALE: &str = "APP_DRIFT_REVIEW_STALE";
const FAILED: &str = "APP_DRIFT_COMMIT_UNCERTAIN";
const TTL: Duration = Duration::from_secs(120);

fn error(reason: &str) -> Value {
    let message = match reason {
        FAILED => "登记状态未知，请刷新列表核对。不会自动重试。",
        STALE => "确认已取消、过期或范围已变化，请刷新后重新申请。",
        "BIOMETRIC_DENIED" => "Windows Hello 未通过验证，未登记新指纹。",
        "APP_DRIFT_SIGNER_UNSUPPORTED" => {
            "无法离线验证此应用的签名，或签名证书已变化。请核对原始来源。"
        }
        "APP_DRIFT_MEASUREMENT_FAILED" => {
            "请选择本机固定磁盘上的已签名图形应用，不支持链接、共享文件或大于 256 MiB 的文件。"
        }
        "APPROVAL_PENDING" => "请先处理桌面上已有的应用核查请求。",
        _ => "应用核查未完成。请刷新后从已配对侧栏发起，仅接受桌面选择的文件。",
    };
    let mut frame = json!({"type":"error","code":reason,"family":"apps","error":message});
    if reason == FAILED {
        frame["outcome"] = json!("unknown")
    }
    frame
}

pub(super) struct Pending {
    peer: u64,
    ticket: Uuid,
    since: Instant,
    request: Value,
    stop: Arc<AtomicBool>,
    _task: Task<()>,
    _closed: gpui_kit::Subscription,
}
impl Drop for Pending {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release)
    }
}
impl Host {
    pub(crate) fn cancel_identity(&mut self) {
        if let Some(p) = self.identity.take() {
            self.response(p.peer, &p.request, error(STALE));
        }
    }
    pub(super) fn expire_identity(&mut self) {
        if self
            .identity
            .as_ref()
            .is_some_and(|p| p.since.elapsed() >= TTL || !self.active(p.peer))
        {
            self.cancel_identity()
        }
    }
    pub(super) fn disconnect_identity(&mut self, peer: u64) {
        self.identity.take_if(|p| p.peer == peer);
    }
}

struct Review {
    peer: u64,
    ticket: Uuid,
    dir: PathBuf,
    before: Catalog,
    message: Value,
    stop: Arc<AtomicBool>,
}

struct Decision {
    after: Catalog,
    response: Value,
    proof: Option<verify::Proof>,
}

impl Review {
    fn valid(&self, s: &Workspace) -> Checked<()> {
        if self.stop.load(Ordering::Acquire)
            || s.studio.quitting
            || s.studio.migration.busy()
            || !s.host.active(self.peer)
            || !s.host.peers.contains(&self.peer)
            || !s.host.browser.panel_surface(self.peer)
            || !s
                .host
                .identity
                .as_ref()
                .is_some_and(|p| p.ticket == self.ticket && p.since.elapsed() < TTL)
            || s.local.as_ref().and_then(|db| db.directory().ok()) != Some(self.dir.as_path())
            || self.before != Catalog::load(&self.dir)?
        {
            return Err(STALE);
        }
        Ok(())
    }
    async fn confirm(
        &self,
        app: &WeakEntity<Workspace>,
        cx: &mut AsyncWindowContext,
        title: &str,
        detail: &str,
    ) -> Checked<()> {
        let ask = app
            .update_in(cx, |s, w, cx| {
                self.valid(s)?;
                Ok::<_, &'static str>(w.prompt(
                    PromptLevel::Warning,
                    title,
                    Some(detail),
                    &[PromptButton::cancel("取消"), PromptButton::new("确认")],
                    cx,
                ))
            })
            .map_err(|_| STALE)??;
        if ask.await != Ok(1) {
            return Err(STALE);
        }
        app.update_in(cx, |s, _, _| self.valid(s))
            .map_err(|_| STALE)?
    }
    async fn measure(&self, path: PathBuf, cx: &AsyncWindowContext) -> Checked<verify::Proof> {
        let dir = self.dir.clone();
        let stop = self.stop.clone();
        cx.background_executor()
            .spawn(async move { verify::measure(path, &dir, &stop) })
            .await
    }
    async fn resolve(
        &self,
        action: Action,
        app: &WeakEntity<Workspace>,
        cx: &mut AsyncWindowContext,
    ) -> Checked<Decision> {
        let mut after = self.before.clone();
        let mut proof = None;
        let mut result = None;
        if action == Action::Enroll {
            let picker = app
                .update_in(cx, |s, _, cx| {
                    self.valid(s)?;
                    Ok::<_, &'static str>(cx.prompt_for_paths(PathPromptOptions {
                        files: true,
                        directories: false,
                        multiple: false,
                        prompt: Some("选择要核查指纹的已签名图形应用（.exe）".into()),
                    }))
                })
                .map_err(|_| STALE)??;
            let path = match picker.await {
                Ok(Ok(Some(mut paths))) if paths.len() == 1 => paths.remove(0),
                _ => return Err(STALE),
            };
            app.update_in(cx, |s, _, _| self.valid(s))
                .map_err(|_| STALE)??;
            let first = self.measure(path.clone(), cx).await?;
            self.confirm(app,cx,"登记此应用的指纹？",&format!(
                "{}\n文件 SHA-256\n{}\n签名证书 SHA-256\n{}\n\n已配对侧栏可查看文件名及指纹。完整路径只保存在本机。此操作不启动程序，也不授权模型使用它。",
                path.display(),first.hash,first.signer)).await?;
            let last = self.measure(path.clone(), cx).await?;
            if !first.matches(&last) {
                return Err(STALE);
            }
            after.enroll(path, last.hash.clone(), last.signer.clone())?;
            proof = Some(last);
        } else {
            let index = after.index(&self.message)?;
            let entry = &mut after.entries[index];
            let path = entry.path.clone();
            let title = match action {
                Action::Check => "检查登记文件并向侧栏显示指纹？",
                Action::Approve => "重新核对已变更的文件？",
                Action::Remove => "移除此登记？不会删除文件。",
                Action::Enable(true) => "允许再次申请检查此文件？",
                Action::Enable(false) => "停用此登记的检查功能？",
                Action::Enroll => unreachable!(),
            };
            self.confirm(
                app,
                cx,
                title,
                &format!(
                    "{}\n登记 SHA-256\n{}\n\n只管理指纹，不启动程序。",
                    path.display(),
                    entry.pin
                ),
            )
            .await?;
            match action {
                Action::Remove => {
                    after.entries.remove(index);
                }
                Action::Enable(enabled) => entry.enable(enabled),
                Action::Check => {
                    let checked = self.measure(path, cx).await?;
                    result = Some(entry.inspect(&checked.hash, &checked.signer)?.0);
                    proof = Some(checked);
                }
                Action::Approve => {
                    let first = self.measure(path.clone(), cx).await?;
                    entry.check_review(&self.message, &first.hash, &first.signer)?;
                    self.confirm(app,cx,"用 Windows Hello 重新批准此指纹？",&format!(
                        "{}\n原指纹\n{}\n新指纹\n{}\n同一签名证书\n{}\n\n仅恢复手工核查状态，不授予启动权限。",
                        path.display(),entry.pin,first.hash,first.signer)).await?;
                    let hello = app
                        .update_in(cx, |s, w, _| {
                            self.valid(s)?;
                            verify::hello(
                                w,
                                &format!(
                                    "CMspark 重新登记应用指纹 {}…，仅手工核查",
                                    &first.hash[..12]
                                ),
                            )
                        })
                        .map_err(|_| STALE)??;
                    verify::verified(hello).await?;
                    app.update_in(cx, |s, _, _| self.valid(s))
                        .map_err(|_| STALE)??;
                    let last = self.measure(path, cx).await?;
                    if !first.matches(&last) {
                        return Err(STALE);
                    }
                    result = Some(entry.reapprove(&self.message, &last.hash, &last.signer)?);
                    proof = Some(last);
                }
                Action::Enroll => unreachable!(),
            }
        }
        Ok(Decision {
            response: result.unwrap_or_else(|| after.list("apps.updated")),
            after,
            proof,
        })
    }
    fn commit(&self, s: &mut Workspace, mut decision: Decision) -> Checked<Value> {
        self.valid(s)?;
        if decision.proof.as_ref().is_some_and(|p| !p.current()) {
            return Err(STALE);
        }
        if decision.after != self.before {
            decision.after.commit(&self.dir, &self.before)?;
            for &other in &s.host.peers {
                if s.host.browser.panel_surface(other)
                    && (other != self.peer || decision.response["type"] != "apps.updated")
                {
                    s.host.send(other, decision.after.list("apps.updated"));
                }
            }
        }
        Ok(decision.response)
    }
}

impl Workspace {
    pub(super) fn identity_request(
        &mut self,
        peer: u64,
        m: &Value,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Value> {
        self.host.expire_identity();
        let request = (|| {
            if !self.host.browser.panel_surface(peer)
                || !self.host.active(peer)
                || !self.host.peers.contains(&peer)
                || self.studio.quitting
                || self.studio.migration.busy()
            {
                return Err(STALE);
            }
            let dir = self
                .local
                .as_ref()
                .and_then(|db| db.directory().ok())
                .ok_or(STALE)?
                .to_path_buf();
            let before = Catalog::load(&dir)?;
            let action = match before.parse(m)? {
                Request::Reply(reply) => return Ok(Some(reply)),
                Request::Action(action) => action,
            };
            if self.host.identity.is_some() {
                return Err("APPROVAL_PENDING");
            }
            let ticket = Uuid::new_v4();
            let stop = Arc::new(AtomicBool::new(false));
            let review = Review {
                peer,
                ticket,
                dir,
                before,
                message: m.clone(),
                stop: stop.clone(),
            };
            let window = w.window_handle().window_id();
            let weak = cx.weak_entity();
            let closed = cx.on_window_closed(move |cx, id| {
                if window == id {
                    let weak = weak.clone();
                    cx.defer(move |cx| {
                        let _ = weak.update(cx, |s, _| {
                            if s.host.identity.as_ref().is_some_and(|p| p.ticket == ticket) {
                                s.host.cancel_identity()
                            }
                        });
                    });
                }
            });
            let task = cx.spawn_in(w, async move |app, cx| {
                let decision = review.resolve(action, &app, cx).await;
                let _ = app.update(cx, |s, _| {
                    if s.host.identity.as_ref().is_none_or(|p| p.ticket != ticket) {
                        return;
                    }
                    let response = decision
                        .and_then(|d| review.commit(s, d))
                        .unwrap_or_else(error);
                    s.host.identity = None;
                    s.host.response(peer, &review.message, response);
                });
            });
            self.host.identity = Some(Pending {
                peer,
                ticket,
                since: Instant::now(),
                request: m.clone(),
                stop,
                _task: task,
                _closed: closed,
            });
            Ok(None)
        })();
        request.unwrap_or_else(|e| Some(error(e)))
    }
}
