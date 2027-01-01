//! A picker binds a shared ACP directory to one panel and thread. Requests
//! to read that directory still require separate local approval.
use super::*;
use std::path::PathBuf;

#[derive(Default)]
pub(super) struct Selections {
    prompt: Option<(Uuid, u64, String)>,
    bound: HashMap<u64, Selection>,
}
pub(super) struct Selection {
    pub(super) ticket: Uuid,
    pub(super) window: Option<u64>,
    thread: String,
    row: i64,
    revision: u64,
    pub(super) path: PathBuf,
    pub(super) identity: (u64, u64),
}

// Browser windows share the extension's socket. A window id narrows an
// existing picker grant, and never substitutes for the grant or the peer.
pub(super) fn window_id(m: &Value) -> Option<u64> {
    m["acp_window_id"]
        .as_u64()
        .filter(|id| (1..=i32::MAX as u64).contains(id))
}

pub(super) fn allowed(db: &Store, row: i64) -> bool {
    allowed_project(db, row).is_ok()
}

pub(super) fn allowed_project(db: &Store, row: i64) -> Result<Option<String>> {
    if !panel::acp_enabled(db).unwrap_or(false) {
        return Err(EXPIRED.into());
    }
    let r = db.host_row(row).map_err(|_| EXPIRED)?;
    if r["agent_role"] == "worker" || r["execution_policy"] == "plan_readonly" {
        return Err(EXPIRED.into());
    }
    Ok(r["project_id"].as_str().map(str::to_owned))
}

impl Selections {
    pub(super) fn for_read(&self, peer: u64, thread: &str, grant: Uuid) -> Option<&Selection> {
        self.bound
            .get(&peer)
            .filter(|s| s.ticket == grant && s.thread == thread)
    }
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
    #[cfg(target_os = "macos")]
    pub(crate) fn terminal_reply(&self, peer: u64, msg: Value) {
        if self.host.active(peer) && self.host.peers.contains(&peer) {
            self.host.send(peer, msg);
        }
    }

    // The PTY poll runs even while idle. Keep this check entirely in memory.
    pub(crate) fn panel_grant(&self, peer: u64, thread: &str) -> Option<Uuid> {
        let selected = self.host.plugins.workspaces.bound.get(&peer)?;
        (self.host.active(peer)
            && self.host.peers.contains(&peer)
            && self.host.browser.panel_surface(peer)
            && selected.thread == thread
            && self.host.browser.gate(peer, thread).is_ok()
            && self.host.browser.revision(thread) == Some(selected.revision))
        .then_some(selected.ticket)
    }

    /// Only the peer and conversation that received this picker grant may
    /// ask about the directory. A caller-supplied path is never opened.
    pub(crate) fn panel_directory(&self, peer: u64, thread: &str) -> Option<(Uuid, PathBuf)> {
        let selected = self.checked_selection(peer, thread)?;
        Some((selected.ticket, selected.path.clone()))
    }
    pub(super) fn checked_selection(&self, peer: u64, thread: &str) -> Option<&Selection> {
        self.panel_grant(peer, thread)?;
        let db = self.local.as_ref()?;
        let selected = self.host.plugins.workspaces.bound.get(&peer)?;
        (db.host_id(thread, false).ok() == Some(selected.row)
            && allowed(db, selected.row)
            && panel::shared_workspace(db, &selected.path).unwrap_or(false)
            && crate::execution::patch::workspace_id(&selected.path) == Some(selected.identity))
        .then_some(selected)
    }

    pub(super) fn panel_git_status(&self, peer: u64, m: &Value) -> Result<Value> {
        let thread = m["thread_id"].as_str().ok_or(EXPIRED)?;
        let (token, path) = self.panel_directory(peer, thread).ok_or(EXPIRED)?;
        for field in ["workspace_root", "workspace"] {
            if let Some(hint) = m.get(field)
                && hint.as_str() != path.to_str()
            {
                return Err(EXPIRED.into());
            }
        }
        // Never launch git, inspect arbitrary ancestors, follow worktree
        // pointers or execute project-defined filters to compute a hint.
        let mut frame = json!({"type":"coding.git_status","thread_id":thread,
            "workspace_root":path,"agent_cwd_is_workspace":true,"is_repo":false,
            "dirty_count":null});
        match branch(&path) {
            Ok(Some(name)) => {
                frame["is_repo"] = json!(true);
                frame["branch"] = json!(name);
            }
            Ok(None) => {}
            Err(()) => frame["error"] = json!("workspace_status_unavailable"),
        }
        if self
            .panel_directory(peer, thread)
            .is_none_or(|(current, _)| current != token)
        {
            return Err(EXPIRED.into());
        }
        Ok(frame)
    }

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
            state.documents.revoke(thread);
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
            // Revoke even if a damaged preference blocks the persistent edit.
            directories::clear(db, thread)?;
            receipt["workspace_root"] = Value::Null;
            receipt["workspace_scope"] = Value::Null;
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
        let window = window_id(m);
        if m.get("acp_window_id").is_some() && window.is_none() {
            return Err(EXPIRED.into());
        }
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
        if state.documents.selecting(&thread)
            || state.workspaces.prompt.is_some()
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
            prompt: Some("向当前对话分享 ACP 目录路径，读取需另行确认".into()),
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
                                ticket,
                                window,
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

fn branch(path: &std::path::Path) -> std::result::Result<Option<String>, ()> {
    use std::io::Read;
    let git = path.join(".git");
    match git.symlink_metadata() {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Ok(meta) if meta.is_dir() && !meta.is_symlink() => {}
        _ => return Err(()),
    }
    let file = crate::library::directory::selected(&git.join("HEAD"), false).map_err(|_| ())?;
    let mut head = String::new();
    file.take(513).read_to_string(&mut head).map_err(|_| ())?;
    if head.len() > 512 {
        return Err(());
    }
    let head = head.strip_suffix('\n').unwrap_or(&head);
    if matches!(head.len(), 40 | 64) && head.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Ok(Some("HEAD".into()));
    }
    let name = head.strip_prefix("ref: refs/heads/").ok_or(())?;
    if name.is_empty()
        || name.len() > 180
        || name.starts_with('-')
        || name.contains("..")
        || name
            .split('/')
            .any(|s| s.is_empty() || s.starts_with('.') || s.ends_with(".lock"))
        || !name
            .chars()
            .all(|c| c.is_alphanumeric() || "-_./".contains(c))
    {
        return Err(());
    }
    Ok(Some(name.into()))
}

#[cfg(test)]
mod tests {
    #[test]
    fn status_reads_only_an_ordinary_local_head() {
        let temp = crate::store::private_test_dir();
        let root = temp.path().canonicalize().unwrap();
        assert_eq!(super::branch(&root), Ok(None));
        let git = root.join(".git");
        std::fs::write(&git, "gitdir: /unknown").unwrap();
        assert!(super::branch(&root).is_err());
        std::fs::remove_file(&git).unwrap();
        std::fs::create_dir(&git).unwrap();
        let head = git.join("HEAD");
        std::fs::write(&head, "ref: refs/heads/topic/演示\n").unwrap();
        assert_eq!(super::branch(&root), Ok(Some("topic/演示".into())));
        for bad in [
            "ref: refs/heads/../x",
            "ref: refs/heads/fake\nextra",
            "garbage",
        ] {
            std::fs::write(&head, bad).unwrap();
            assert!(super::branch(&root).is_err());
        }
        std::fs::write(&head, "1".repeat(40)).unwrap();
        assert_eq!(super::branch(&root), Ok(Some("HEAD".into())));
        #[cfg(unix)]
        {
            std::fs::remove_file(&head).unwrap();
            std::os::unix::fs::symlink(root.join("outside"), &head).unwrap();
            assert!(super::branch(&root).is_err());
        }
    }
}
