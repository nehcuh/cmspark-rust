//! ACP only. A picker shares the selected, already-enrolled directory with
//! this one panel and thread. No path hints, history, scans or durable grants.
use super::*;
use std::path::PathBuf;

#[derive(Default)]
pub(super) struct Selections {
    prompt: Option<(Uuid, u64, String)>,
    bound: HashMap<u64, Selection>,
}
struct Selection {
    thread: String,
    row: i64,
    revision: u64,
    path: PathBuf,
    identity: (u64, u64),
}

pub(super) fn allowed(db: &Store, row: i64) -> bool {
    panel::acp_enabled(db).unwrap_or(false)
        && db
            .host_row(row)
            .is_ok_and(|r| r["agent_role"] != "worker" && r["execution_policy"] != "plan_readonly")
}

impl Selections {
    pub(super) fn selecting(&self, thread: &str) -> bool {
        self.prompt.as_ref().is_some_and(|(_, _, t)| t == thread)
    }
    pub(super) fn disconnect(&mut self, peer: u64) {
        self.prompt.take_if(|(_, p, _)| *p == peer);
        self.bound.remove(&peer);
    }
    pub(super) fn revoke(&mut self, thread: &str) {
        self.prompt.take_if(|(_, _, t)| t == thread);
        self.bound.retain(|_, s| s.thread != thread);
    }
    pub(super) fn matches(
        &self,
        peer: u64,
        thread: &str,
        row: i64,
        revision: u64,
        path: Option<&str>,
    ) -> bool {
        self.bound.get(&peer).is_some_and(|s| {
            s.thread == thread
                && s.row == row
                && s.revision == revision
                && path.is_some()
                && s.path.to_str() == path
                && crate::execution::patch::workspace_id(&s.path) == Some(s.identity)
        })
    }
}

impl Workspace {
    pub(super) fn change_plugin_workspace(
        &mut self,
        peer: u64,
        m: &Value,
        cx: &mut Context<Self>,
    ) -> Result<Option<Value>> {
        let db = self.local.as_ref().ok_or(EXPIRED)?;
        let thread = m["thread_id"].as_str().ok_or(EXPIRED)?;
        let row = db.host_id(thread, false)?;
        self.host.browser.gate(peer, thread).map_err(|_| EXPIRED)?;
        let revision = self.host.browser.revision(thread).ok_or(EXPIRED)?;
        let mut receipt = db.host_row(row)?;
        let state = &mut self.host.plugins;
        if m["type"] == "workspace.clear" {
            if m["user_gesture"] != true {
                return Ok(Some(
                    json!({"type":"error","error":"请手动确认解除绑定。","code":"user_gesture_required"}),
                ));
            }
            let selections = &mut state.workspaces;
            selections
                .prompt
                .take_if(|(_, p, t)| *p == peer && t == thread);
            if selections
                .bound
                .get(&peer)
                .is_some_and(|s| s.thread == thread)
            {
                selections.bound.remove(&peer);
            }
            if let Some(p) = state.pending.as_mut()
                && p.peer == peer
                && matches!(&p.action,Action::Agent(s,_) if s.thread == thread)
            {
                p.revoked = true;
            }
            if let Some(p) = state.pending.as_mut()
                && p.peer == peer
                && let Action::Handoff(q) = &p.action
                && q.thread == thread
            {
                q.cancel();
                p.revoked = true;
            }
            if let Some(r) = &state.running
                && r.session.peer == peer
                && r.session.thread == thread
            {
                r.cancel.0.store(true, Ordering::Release);
            }
            state.revoke_previous(Some(peer), thread);
            cx.notify();
            receipt["workspace_root"] = Value::Null;
            return Ok(Some(
                json!({"type":"workspace.clear_result","thread":receipt}),
            ));
        }
        // Only acknowledge the exact live native selection. Never probe a
        // panel-supplied path or grant new filesystem access on workspace.set.
        let path = m["path"].as_str().ok_or(EXPIRED)?;
        if !allowed(db, row)
            || !state
                .workspaces
                .matches(peer, thread, row, revision, Some(path))
            || !panel::shared_workspace(db, path.as_ref())?
        {
            return Err("请重新在桌面选择已分享的工作目录。".into());
        }
        receipt["workspace_root"] = json!(path);
        Ok(Some(
            json!({"type":"workspace.set_result","thread":receipt}),
        ))
    }

    pub(super) fn pick_plugin_workspace(
        &mut self,
        peer: u64,
        m: &Value,
        cx: &mut Context<Self>,
    ) -> Result<Option<Value>> {
        let db = self.local.as_ref().ok_or(EXPIRED)?;
        let thread = m["thread_id"].as_str().ok_or(EXPIRED)?.to_owned();
        let row = db.host_id(&thread, false)?;
        self.host.browser.gate(peer, &thread).map_err(|_| EXPIRED)?;
        let revision = self.host.browser.revision(&thread).ok_or(EXPIRED)?;
        let mut reply = json!({"type":"workspace.pick_result","thread_id":thread});
        for field in ["id", "request_id"] {
            if let Some(id) = m.get(field) {
                let id = id
                    .as_str()
                    .filter(|id| {
                        id.len() <= 128
                            && id
                                .bytes()
                                .all(|c| c.is_ascii_alphanumeric() || b":_-".contains(&c))
                    })
                    .ok_or(EXPIRED)?;
                reply[field] = json!(id);
            }
        }
        let state = &mut self.host.plugins;
        if !allowed(db, row)
            || !profile::list(db)?
                .iter()
                .any(|p| p.shared && !p.disabled && p.mode() == crate::execution::Mode::Agent)
        {
            reply["error"] = json!("请在桌面分享 ACP 连接，并确认此对话允许运行。");
            return Ok(Some(reply));
        }
        if state.workspaces.prompt.is_some()
            || state.retained().is_some()
            || state.pending.is_some()
            || state.running.is_some()
            || !self.studio.tools.plugin_idle()
            || self.studio.runtime.busy(Service::Tools)
        {
            reply["error"] = json!(BUSY);
            return Ok(Some(reply));
        }
        let ticket = Uuid::new_v4();
        let when = Instant::now();
        state.workspaces.bound.remove(&peer);
        state.previous.take_if(|p| p.session.peer == peer);
        state.workspaces.prompt = Some((ticket, peer, thread.clone()));
        let choice = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("向 Chrome 分享此 ACP 工作目录路径".into()),
        });
        cx.spawn(async move |this, cx| {
            let result = choice.await;
            let _ = this.update(cx, |s, _| {
                if !s.host.active(peer) || !s.host.peers.contains(&peer) {
                    return;
                }
                let Some(_) = s
                    .host
                    .plugins
                    .workspaces
                    .prompt
                    .take_if(|(id, _, _)| *id == ticket)
                else {
                    return;
                };
                let current = s.local.as_ref().is_some_and(|db| {
                    allowed(db, row) && db.host_id(&thread, false).ok() == Some(row)
                }) && !s.studio.quitting
                    && !s.studio.migration.busy()
                    && when.elapsed() < TTL
                    && s.host.browser.gate(peer, &thread).is_ok()
                    && s.host.browser.revision(&thread) == Some(revision);
                match result {
                    _ if !current => reply["error"] = json!(EXPIRED),
                    Ok(Ok(None)) => reply["cancelled"] = json!(true),
                    Ok(Ok(Some(mut paths)))
                        if paths.len() == 1
                            && s.local.as_ref().is_some_and(|db| {
                                panel::shared_workspace(db, &paths[0]).unwrap_or(false)
                            }) =>
                    {
                        let path = paths.remove(0);
                        let Some(identity) = crate::execution::patch::workspace_id(&path) else {
                            reply["error"] =
                                json!("请重新选择本机工作目录，不支持链接或网络路径。");
                            s.host.send(peer, reply);
                            return;
                        };
                        let Some(mut receipt) =
                            s.local.as_ref().and_then(|db| db.host_row(row).ok())
                        else {
                            reply["error"] = json!(EXPIRED);
                            s.host.send(peer, reply);
                            return;
                        };
                        reply["path"] = json!(path);
                        reply["bound"] = json!(true);
                        receipt["workspace_root"] = json!(path);
                        reply["thread"] = receipt;
                        s.host.plugins.workspaces.bound.insert(
                            peer,
                            Selection {
                                thread,
                                row,
                                revision,
                                path,
                                identity,
                            },
                        );
                    }
                    _ => reply["error"] = json!("请选择已在桌面分享的 ACP 连接所对应的工作目录。"),
                }
                s.host.send(peer, reply);
            });
        })
        .detach();
        Ok(None)
    }
}
