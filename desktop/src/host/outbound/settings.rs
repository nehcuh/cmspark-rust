use super::{ClientKind, Phase, Registry, State, transport};
use crate::{Result, Workspace};
use gpui_kit::Context;

impl State {
    pub(crate) fn cancel_install(&mut self) {
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        {
            self.installation = None;
        }
    }
    pub(crate) fn reset_setup(&mut self) {
        self.cancel_install();
        self.adding = None;
        self.interactive = false;
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    pub(crate) fn installation_target(&self) -> Option<(uuid::Uuid, String)> {
        let (id, _, _, plan) = self.installation.as_ref()?;
        Some((*id, plan.path().display().to_string()))
    }
    pub(crate) fn available(&self) -> bool {
        self.server.is_some()
    }
    pub(crate) fn paused(&self) -> bool {
        self.registry.paused
    }
    pub(crate) fn clients(&self) -> Vec<(ClientKind, bool, String)> {
        self.registry
            .grants
            .iter()
            .filter(|g| g.valid())
            .map(|g| {
                let expires = chrono::DateTime::from_timestamp(g.expires(), 0)
                    .map(|t| {
                        t.with_timezone(&chrono::Local)
                            .format("%m-%d %H:%M")
                            .to_string()
                    })
                    .unwrap_or_default();
                (g.kind, g.interactive, expires)
            })
            .collect()
    }
    pub(crate) fn task(&self) -> Option<String> {
        let lease = self.lease.as_ref()?;
        let site = lease
            .tab
            .as_ref()
            .and_then(|t| t["origin"].as_str())
            .unwrap_or("等待选择页面");
        Some(format!(
            "{} · {site} · 最多还可请求 {} 次",
            lease.client.label(),
            lease.remaining
        ))
    }
    pub(crate) fn choices(&self) -> Option<(&str, &[serde_json::Value])> {
        let job = self.lease.as_ref()?.job.as_ref()?;
        if let Phase::Choose(choices) = &job.phase {
            Some((&job.request.id, choices))
        } else {
            None
        }
    }
}
impl Workspace {
    fn serve_outbound(&mut self) -> Result<()> {
        if self.host.outbound.server.is_none() {
            let dir = self.local.as_ref().ok_or("工作区不可用。")?.directory()?;
            self.host.outbound.server = Some(transport::Server::start(dir, self.tx.clone())?);
        }
        Ok(())
    }
    // Called from the existing desktop clock even when no Chrome panel
    // is running. Authentication also checks expiry on every request.
    pub(crate) fn expire_outbound(&mut self, cx: &mut Context<Self>) {
        let grants = &mut self.host.outbound.registry.grants;
        let count = grants.len();
        grants.retain(|g| g.valid());
        if grants.len() == count {
            return;
        }
        self.host.outbound_reap();
        if self.host.outbound.registry.grants.is_empty() {
            self.host.outbound.server = None;
        }
        cx.notify();
    }

    pub(crate) fn restore_outbound(&mut self) {
        self.host.shutdown_outbound();
        let Some(db) = self.local.as_ref() else {
            return;
        };
        match Registry::load(db) {
            Ok(registry) => {
                let ready = !registry.paused && registry.grants.iter().any(|g| g.valid());
                self.host.outbound.registry = registry;
                if ready && let Err(e) = self.serve_outbound() {
                    self.host.outbound.notice = e
                }
            }
            Err(e) => {
                self.host.outbound.notice = e;
                self.host.outbound.registry = Registry {
                    paused: true,
                    ..Registry::default()
                };
            }
        }
    }
    pub(crate) fn outbound_health(&self) -> &'static str {
        let s = &self.host.outbound;
        if s.paused() {
            "所有外部助手已暂停"
        } else if !s.registry.grants.iter().any(|g| g.valid()) {
            "尚无有效登记"
        } else if !s.available() {
            "服务未启动，请点检查连接"
        } else if self.host.outbound_peer().is_none() {
            "请只连接一个已配对的 Chrome 侧栏"
        } else if s.task().is_some() {
            "共享中"
        } else {
            "服务可用 · 等待助手请求"
        }
    }
    pub(crate) fn check_outbound(&mut self, cx: &mut Context<Self>) {
        if self.studio.quitting {
            return;
        }
        let result = if !self.host.outbound.paused()
            && self.host.outbound.registry.grants.iter().any(|g| g.valid())
        {
            self.serve_outbound()
        } else {
            Ok(())
        };
        self.host.outbound.notice = match result {
            Ok(()) => format!(
                "本机检查 · {}。外部客户端请执行 mcp-check 或在客户端刷新工具。",
                self.outbound_health()
            ),
            Err(e) => e,
        };
        cx.notify();
    }
    fn can_add_client(&self, kind: ClientKind) -> bool {
        self.page == crate::Page::Settings
            && self.host.outbound.adding == Some(kind)
            && self.host.outbound.expanded
            && !self.studio.quitting
            && !self.host.outbound.paused()
            && self.host.outbound.lease.is_none()
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    pub(crate) fn prepare_outbound_setup(&mut self, kind: ClientKind, cx: &mut Context<Self>) {
        if !self.can_add_client(kind) {
            return;
        }
        let path = match kind {
            ClientKind::Codex => ".codex/config.toml",
            ClientKind::Claude => ".claude.json",
            _ => return,
        };
        let state = &mut self.host.outbound;
        state.cancel_install();
        state.notice.clear();
        match std::env::home_dir()
            .ok_or_else(|| "无法定位用户目录。".to_owned())
            .and_then(|home| super::install::prepare(&home.join(path), kind))
        {
            Ok(plan) => {
                state.installation = Some((uuid::Uuid::new_v4(), kind, state.interactive, plan))
            }
            Err(e) => state.notice = e,
        }
        cx.notify()
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    pub(crate) fn install_outbound(
        &mut self,
        kind: ClientKind,
        id: uuid::Uuid,
        cx: &mut Context<Self>,
    ) {
        if !self.can_add_client(kind) {
            return;
        }
        let state = &mut self.host.outbound;
        let Some((nonce, expected, scope, plan)) = state.installation.take() else {
            return;
        };
        if nonce != id || expected != kind || scope != state.interactive {
            cx.notify();
            return;
        }
        let mut written = false;
        let outcome = (|| {
            let exe = std::env::current_exe().map_err(|_| "无法定位程序。")?;
            self.serve_outbound()?;
            let db = self.local.as_ref().ok_or("工作区不可用。")?;
            self.host
                .outbound
                .registry
                .provision(db, kind, scope, &exe, |config| {
                    plan.apply(config)?;
                    written = true;
                    Ok(())
                })
                .map(|_| ())
        })();
        let state = &mut self.host.outbound;
        match outcome {
            Ok(()) => {
                state.reset_setup();
                state.record(kind, "已写入私人配置");
                state.notice = format!(
                    "已为 {} 添加 cmspark。请重新启动该助手并刷新工具。撤销后可手动移除配置项。",
                    kind.label()
                );
            }
            Err(error) => {
                if !state.registry.grants.iter().any(|g| g.valid()) {
                    state.server = None
                }
                state.notice = if written {
                    "已写入文件，但未能保存登记。请核对并删除新增的 cmspark 项后重试。".into()
                } else {
                    error
                };
            }
        }
        cx.notify()
    }

    pub(crate) fn copy_outbound(&mut self, kind: ClientKind, cx: &mut Context<Self>) {
        if !self.can_add_client(kind) {
            return;
        }
        let interactive = self.host.outbound.interactive;
        let mut copied = false;
        let issue = (|| {
            let exe = std::env::current_exe().map_err(|_| "无法读取程序位置。")?;
            self.serve_outbound()?;
            let db = self.local.as_ref().ok_or("工作区不可用。")?;
            self.host
                .outbound
                .registry
                .provision(db, kind, interactive, &exe, |config| {
                    copied = crate::ui::clipboard::copy_text(config, cx);
                    if copied {
                        Ok(())
                    } else {
                        Err("无法确认配置已写入剪贴板，本次未登记。请稍后点「登记并复制配置」重试。".into())
                    }
                })
        })();
        let state = &mut self.host.outbound;
        match issue {
            Ok(_) => {
                state.reset_setup();
                state.record(kind, "已登记");
                state.notice = format!(
                    "已复制 {} 的专用配置。仅这次可复制，请粘贴到该助手的私人配置并清空剪贴板。换机、泄露或丢失时请撤销重建。",
                    kind.label()
                );
            }
            Err(error) => {
                state.notice = if copied {
                    "已写入剪贴板，但登记失败。该配置无效，请勿粘贴，稍后重试。".into()
                } else {
                    error
                };
                if !state.registry.grants.iter().any(|g| g.valid()) {
                    state.server = None
                }
            }
        }
        cx.notify()
    }

    pub(crate) fn stop_outbound(&mut self, cx: &mut Context<Self>) {
        self.host.outbound_abort("STOPPED_BY_USER");
        cx.notify();
    }

    pub(crate) fn change_outbound(&mut self, revoke: Option<ClientKind>, cx: &mut Context<Self>) {
        if self.studio.quitting {
            return;
        }
        let Some(db) = self.local.as_ref() else {
            return;
        };
        let state = &mut self.host.outbound;
        state.registry.grants.retain(|g| g.valid());
        let pause = if let Some(kind) = revoke {
            state.registry.grants.retain(|g| g.kind != kind);
            state.registry.paused
        } else {
            !state.registry.paused
        };
        state.registry.paused = pause;
        state.reset_setup();
        let saved = state.registry.save(db);
        let stop = state
            .lease
            .as_ref()
            .is_some_and(|l| revoke.is_none_or(|k| l.client == k))
            || saved.is_err();
        let uncertain = stop
            && state
                .lease
                .as_ref()
                .and_then(|l| l.job.as_ref())
                .is_some_and(super::Job::pending_effect);
        if stop {
            self.host.outbound_abort("REVOKED_BY_USER")
        }
        let state = &mut self.host.outbound;
        state.notice = if saved.is_err() {
            state.registry.paused = true;
            "保存失败，已在本次运行中暂停。重启前请重新保存撤销状态。".into()
        } else if let Some(kind) = revoke {
            state.record(kind, "已撤销");
            format!(
                "已撤销 {}。已发出的操作无法撤回，请核对网页。",
                kind.label()
            )
        } else if pause {
            "已暂停。重启后仍保持暂停。".into()
        } else {
            "已恢复服务，页面需要重新授权。".into()
        };
        if state.paused() || !state.registry.grants.iter().any(|g| g.valid()) {
            state.server = None
        } else if let Err(e) = self.serve_outbound() {
            self.host.outbound.notice = e
        }
        if uncertain {
            self.host.outbound.notice.push_str(super::UNKNOWN)
        }
        cx.notify();
    }
}
