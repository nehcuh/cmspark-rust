//! External assistants share the normal tab locks, one-use locators, nonce
//! confirmations and receipt validation. Only an explicit host grant may enter
//! here. A string that looks like a task ID never makes a panel call external.
use super::{Calls, Dispatch, Pending};
use crate::host::browser::{
    Browser, Events,
    tools::{Catalog, Request, safe_text, tab_id},
};
use crate::host::browser::{DecisionLatch, External};
use serde_json::Value;
use std::time::Instant;

const INVALID: &str = "外部助手请求超出授权范围。";
const STALE: &str = "页面授权已失效，请重新选择页面。";

impl Pending {
    pub(super) fn outbound(&self) -> bool {
        self.work
            .as_ref()
            .is_some_and(|(req, _)| req.outbound.is_some())
    }
}
impl Calls {
    pub(in crate::host::browser) fn cancel_outbound(&mut self) -> Events {
        self.catalogs.retain(|_, c| c.outbound.is_none());
        self.cancel(Pending::outbound)
    }
}

impl Catalog {
    fn bound(&self, peer: u64, tab: u64) -> bool {
        self.peer == peer
            && self.deadline > Instant::now()
            && self.tabs.len() == 1
            && self.tabs.contains_key(&tab)
            && self
                .outbound
                .as_ref()
                .is_some_and(|grant| grant.selected == Some(tab))
    }
}

impl Browser {
    pub(in crate::host) fn outbound_bind(&mut self, peer: u64, thread: &str, tab: u64) -> bool {
        if !self.unique_panel(peer) || self.calls.busy_for(thread) {
            return false;
        }
        let Some(catalog) = self.calls.catalogs.get_mut(thread) else {
            return false;
        };
        let Some(assistant) = catalog.outbound.as_mut() else {
            return false;
        };
        if catalog.peer != peer
            || catalog.deadline <= Instant::now()
            || assistant.selected.is_some()
            || !catalog.tabs.contains_key(&tab)
        {
            return false;
        }
        // The outbound list admits only active pages with verified navigation
        // keys. All other candidates are discarded once the user selects one.
        catalog.tabs.retain(|&id, _| id == tab);
        assistant.selected = Some(tab);
        true
    }
    pub(in crate::host) fn outbound_bound(&self, peer: u64, thread: &str, tab: u64) -> bool {
        self.unique_panel(peer)
            && self
                .calls
                .catalogs
                .get(thread)
                .is_some_and(|c| c.bound(peer, tab))
    }
    pub(in crate::host) fn outbound_stop(&mut self, thread: &str) -> Events {
        if self
            .calls
            .catalogs
            .get(thread)
            .is_some_and(|c| c.outbound.is_some())
            || self
                .calls
                .pending
                .values()
                .any(|p| p.thread == thread && p.outbound())
        {
            self.forget_site(thread);
            self.stop(thread)
        } else {
            vec![]
        }
    }
    #[cfg(test)]
    pub(in crate::host) fn outbound_start(
        &mut self,
        peer: u64,
        thread: &str,
        assistant: &str,
        tool: &str,
        args: Value,
    ) -> Result<(Dispatch, DecisionLatch), String> {
        let cancel = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let active_clock = std::sync::Arc::new(crate::host::ActiveClock::new(
            std::time::Instant::now() + std::time::Duration::from_secs(120),
        ));
        let dispatch_gate = std::sync::Arc::new(std::sync::atomic::AtomicU8::new(
            crate::host::GATE_PREPARING,
        ));
        self.outbound_start_with_control(
            peer,
            thread,
            assistant,
            tool,
            args,
            cancel,
            active_clock,
            dispatch_gate,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub(in crate::host) fn outbound_start_with_control(
        &mut self,
        peer: u64,
        thread: &str,
        assistant: &str,
        tool: &str,
        args: Value,
        cancel: std::sync::Arc<std::sync::atomic::AtomicBool>,
        active_clock: std::sync::Arc<crate::host::ActiveClock>,
        dispatch_gate: std::sync::Arc<std::sync::atomic::AtomicU8>,
    ) -> Result<(Dispatch, DecisionLatch), String> {
        if !self.unique_panel(peer)
            || assistant.trim().is_empty()
            || assistant.chars().count() > 96
            || !safe_text(assistant)
            || !thread.strip_prefix("mcp-").is_some_and(|id| {
                uuid::Uuid::parse_str(id)
                    .is_ok_and(|v| v.get_version_num() == 4 && id == v.to_string())
            })
        {
            return Err(INVALID.into());
        }
        let catalog = self.calls.catalogs.get(thread);
        if tool == "list_tabs" {
            if catalog.is_some() {
                return Err("请先结束上次选页。".into());
            }
        } else {
            let tab = tab_id(&args["tabId"]).ok_or(INVALID)?;
            if !self.outbound_bound(peer, thread, tab)
                || catalog
                    .and_then(|c| c.outbound.as_ref())
                    .is_none_or(|g| g.assistant != assistant)
            {
                return Err(STALE.into());
            }
            let allowed = match tool {
                "get_page_text" | "wait_for" | "get_interactive_snapshot" => {
                    args.as_object().is_some_and(|map| map.len() == 1)
                }
                "click" | "type" => args["text"].is_string(),
                "navigate" => args["text"].is_string() && args["url"].is_string(),
                _ => false,
            };
            if !allowed {
                return Err(INVALID.into());
            }
        }
        let mut request = Request::new(catalog, tool, args)?;
        if request.local.is_some()
            || request.capture.is_some()
            || request.mailto()
            || request.params.get("open_article").is_some()
        {
            return Err(INVALID.into());
        }
        let detail = match request.name {
            "list_tabs" => {
                "只在桌面端列出各窗口当前网页的编号、站点与标题。仅将所选网页的编号、站点和标题交给助手。".into()
            }
            "get_page_text" | "get_interactive_snapshot" => {
                let tab = request.tab.ok_or(INVALID)?;
                let page = catalog.and_then(|c| c.tabs.get(&tab)).ok_or(STALE)?;
                let detail = if request.name == "get_page_text" {
                    "将当前页面的正文摘录（最多 24 KiB）和站点交给外部助手。不写入本机对话。请勿批准含有敏感信息的页面。"
                } else {
                    "仅在本机核对可见控件，用于精确定位。不会返回控件清单给外部助手。操作该控件需另行确认。"
                };
                format!("Chrome 标签页 #{tab} · {}\n{detail}", page.origin)
            }
            _ => format!("{}\n返回本次操作状态。", request.preview),
        };
        request.preview = format!(
            "外部助手「{assistant}」申请本次操作。返回信息可能被发送至对方服务。\n{detail}"
        );
        let decision = DecisionLatch::default();
        request.outbound = Some(External {
            name: assistant.to_owned(),
            decision: decision.clone(),
        });
        let dispatched = self.calls.enqueue(peer, thread, request, None)?;
        self.calls.attach_telemetry(
            thread,
            cancel,
            std::sync::Arc::default(),
            std::sync::Arc::default(),
            active_clock,
            None,
            Some(dispatch_gate),
            None,
            std::sync::Arc::new(std::sync::atomic::AtomicU8::new(crate::host::TERMINAL_NONE)),
        );
        Ok((dispatched, decision))
    }
}
