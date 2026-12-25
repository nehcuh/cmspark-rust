//! The panel can review a desktop-selected scope but cannot enroll a
//! program, decide an approval, or supply launch arguments or file paths.
mod catalog;
pub(crate) mod control;
mod grants;
mod window;
use super::{Context, Outcome, Result, Value, Workspace, json};
use crate::desktop::{LaunchReceipt, Target};
pub(super) use grants::Scope;
use grants::{Grants, Kind};
use uuid::Uuid;

const DENIED: &str = "请先在桌面设置中核对应用并授权本次连接。";

#[derive(Clone, Copy, serde::Serialize)]
#[serde(rename_all = "snake_case")]
enum LaunchBlocker {
    LocalModelRequired,
    ToolsDisabled,
    NoApps,
    AppsIneligible,
    Busy,
}

impl LaunchBlocker {
    fn guidance(self) -> &'static str {
        match self {
            Self::LocalModelRequired => "请在桌面「设置」选择本机服务，保存主对话模型后再检查。",
            Self::ToolsDisabled => "请在桌面「设置 → 浏览器扩展」启用浏览器工具，再重新检查。",
            Self::NoApps => "请在桌面「设置 → 浏览器扩展」选择至少一个允许申请启动的应用。",
            Self::AppsIneligible => {
                "请在「应用」面板启用应用，选择「允许模型申请启动」，并在桌面确认清单变更。"
            }
            Self::Busy => "请先在桌面处理待确认的应用请求或撤销已有启动授权，再重新检查。",
        }
    }
}

pub(crate) struct LaunchPermit(Target);
impl LaunchPermit {
    pub(crate) fn target(self) -> Target {
        self.0
    }
}
#[derive(Default)]
pub(crate) struct Apps {
    grants: Grants,
    catalog: catalog::Catalog,
    windows: window::Windows,
    chosen: Vec<(Target, String)>,
    running: Option<Waiting>,
}
struct Waiting {
    peer: u64,
    ticket: u64,
    token: String,
    grant: Uuid,
    launched_new_process: bool,
    check: LaunchReceipt,
    reply: async_channel::Sender<Outcome>,
}
impl Apps {
    pub(crate) fn selected(&self, t: Target) -> bool {
        self.chosen.iter().any(|(v, _)| *v == t)
    }
    fn list(&self, kind: &str) -> Value {
        let entries: Vec<_> = self
            .chosen
            .iter()
            .map(|(t, added)| {
                json!({
                    "token":t.token(),"display_name":t.label(),"kind":"gui","bundleId":t.bundle(),
                    "added_at":added,"source":"user","enabled":self.catalog.enabled(*t),"policy":if self.catalog.manual(*t){"manual"}else{"ai"},"max_policy":"ai",
                    "coordinateAllowed":false
                })
            })
            .collect();
        let modes: serde_json::Map<String, Value> = self
            .chosen
            .iter()
            .map(|(t, _)| (t.token().to_owned(), json!("unsupported")))
            .collect();
        json!({"type":kind,"platform":"darwin","enabled":true,"entries":entries,"presets":[],"coordinate_modes":modes,"scope":"launch_only"})
    }
    pub(super) fn disconnect(&mut self, peer: u64) {
        self.catalog.disconnect(peer);
        self.windows.disconnect(peer);
        self.grants.disconnect(peer);
        self.running.take_if(|w| w.peer == peer);
    }
    pub(super) fn cancel(&mut self, ticket: u64) {
        self.running.take_if(|w| w.ticket == ticket);
    }
    pub(crate) fn owner(&self) -> Option<u64> {
        self.grants.owner().map(|(p, _)| p)
    }
    pub(super) fn tool(&self, peer: u64, scope: &Scope) -> Option<(Uuid, Value)> {
        let (owner, id) = self.grants.owner()?;
        if peer != owner || !self.grants.available() {
            return None;
        }
        let names: Vec<_> = scope
            .apps
            .iter()
            .filter(|(token, _)| self.grants.permits(peer, scope, token))
            .map(|(k, _)| k)
            .collect();
        if names.is_empty() {
            return None;
        }
        Some((
            id,
            json!({"type":"function","function":{
                "name":"host_app","description":"仅用户明确要求时启动已授权的本机应用。已在运行则只确认状态。不能访问文件、输入、点击或截图。",
                "parameters":{"type":"object","properties":{"action":{"type":"string","enum":["launch"]},"app":{"type":"string","enum":names}},
                "additionalProperties":false,"required":["app","action"]}
            }}),
        ))
    }
    pub(super) fn validate_preflight(
        &self,
        peer: u64,
        grant: Uuid,
        scope: &Scope,
        args: &Value,
        prior_launches: u64,
    ) -> Result<()> {
        if self.running.is_some()
            || self.windows.busy()
            || self.catalog.busy()
            || args.as_object().is_none_or(|m| m.len() != 2)
            || args["action"] != "launch"
        {
            return Err(DENIED.into());
        }
        let token = args["app"].as_str().ok_or(DENIED)?;
        let _target = Target::ALL
            .into_iter()
            .find(|&t| t.token() == token && self.allowed(t))
            .ok_or(DENIED)?;
        if self.grants.remaining_actions(grant, peer, scope, token) <= prior_launches {
            return Err(DENIED.into());
        }
        Ok(())
    }
    pub(super) fn validate(
        &mut self,
        peer: u64,
        grant: Uuid,
        scope: &Scope,
        args: &Value,
    ) -> Result<LaunchPermit> {
        if self.running.is_some()
            || self.windows.busy()
            || self.catalog.busy()
            || args.as_object().is_none_or(|m| m.len() != 2)
            || args["action"] != "launch"
        {
            return Err(DENIED.into());
        }
        let token = args["app"].as_str().ok_or(DENIED)?;
        let target = Target::ALL
            .into_iter()
            .find(|&t| t.token() == token && self.allowed(t))
            .ok_or(DENIED)?;
        if !self.grants.take_action(grant, peer, scope, token) {
            return Err(DENIED.into());
        }
        Ok(LaunchPermit(target))
    }
    /// Pre-launch validation + AppKit probe with ZERO quota consumption or OS launch (`R31-P1-03`).
    pub(super) fn prepare_launch(
        &self,
        peer: u64,
        grant: Uuid,
        scope: &Scope,
        args: &Value,
    ) -> Result<crate::desktop::PreparedLaunch> {
        self.validate_preflight(peer, grant, scope, args, 0)?;
        let token = args["app"].as_str().ok_or(DENIED)?;
        let target = Target::ALL
            .into_iter()
            .find(|&t| t.token() == token && self.allowed(t))
            .ok_or(DENIED)?;
        LaunchReceipt::prepare(target).map_err(str::to_owned)
    }
    pub(super) fn commit_launch(
        &mut self,
        ticket: u64,
        peer: u64,
        grant: Uuid,
        scope: &Scope,
        args: &Value,
        prepared: crate::desktop::PreparedLaunch,
    ) -> Result<async_channel::Receiver<Outcome>> {
        let launched_new_process = prepared.will_launch_new_process();
        let permit = self.validate(peer, grant, scope, args)?;
        let token = permit.0.token().to_owned();
        let check = match LaunchReceipt::commit(prepared, permit) {
            Ok(check) => check,
            Err(e) => {
                // `LaunchReceipt::commit` only fails BEFORE `openApplicationAtURL`; refund quota.
                self.grants.refund_action(grant);
                return Err(e.into());
            }
        };
        let (reply, rx) = async_channel::bounded(1);
        self.running = Some(Waiting {
            peer,
            ticket,
            token,
            grant,
            launched_new_process,
            check,
            reply,
        });
        Ok(rx)
    }
}

impl Workspace {
    pub(crate) fn launch_model_ready(&self) -> bool {
        !self.chosen.is_empty()
            && self
                .active_endpoint()
                .is_ok_and(|e| e.provider() == crate::inference::Provider::Local)
    }
    pub(super) fn app_scope(&self) -> Scope {
        let model = if self.host.tools && self.launch_model_ready() {
            format!("{}\n{}", self.chosen, self.endpoint)
        } else {
            String::new()
        };
        let apps = self
            .host
            .apps
            .chosen
            .iter()
            .filter(|(t, _)| self.host.apps.allowed(*t))
            .map(|(t, _)| (t.token().to_owned(), t.label().to_owned()))
            .collect();
        Scope { model, apps }
    }
    // Only enum values cross the wire. The model and address remain on the desktop.
    fn launch_blockers(&self, scope: &Scope) -> Vec<LaunchBlocker> {
        let apps = &self.host.apps;
        let mut blockers = vec![];
        if !self.launch_model_ready() {
            blockers.push(LaunchBlocker::LocalModelRequired);
        }
        if !self.host.tools {
            blockers.push(LaunchBlocker::ToolsDisabled);
        }
        if apps.chosen.is_empty() {
            blockers.push(LaunchBlocker::NoApps);
        } else if scope.apps.is_empty() {
            blockers.push(LaunchBlocker::AppsIneligible);
        }
        if apps.catalog.busy() || apps.windows.busy() || apps.grants.occupied() {
            blockers.push(LaunchBlocker::Busy);
        }
        blockers
    }
    pub(crate) fn select_launch_target(&mut self, t: Target, cx: &mut Context<Self>) {
        self.revoke_launch_grant();
        let apps = &mut self.host.apps;
        apps.catalog.clear(t);
        if apps.selected(t) {
            apps.chosen.retain(|(other, _)| *other != t);
        } else {
            apps.chosen.push((t, chrono::Utc::now().to_rfc3339()));
        }
        self.host.broadcast(self.host.apps.list("apps.updated"));
        cx.notify();
    }
    pub(crate) fn revoke_launch_grant(&mut self) {
        self.cancel_window();
        if let Some((peer, reply)) = self.host.apps.catalog.cancel() {
            self.host.send(peer, reply);
        }
        let mut retired = self.host.apps.grants.owner().map(|(p, _)| p);
        if let Some((p, _, _, _)) = self.host.apps.grants.pending() {
            retired = Some(p);
        }
        self.host.apps.grants = Default::default();
        self.host.apps.running = None;
        if let Some(p) = retired {
            let scope = self.app_scope();
            for method in ["computer.maximum.get", "security.unattended.status"] {
                let status = self
                    .host
                    .apps
                    .grants
                    .request(p, &json!({"type":method}), &scope);
                self.host.send(p, status);
            }
        }
    }
    pub(super) fn app_request(&mut self, peer: u64, m: &Value, cx: &mut Context<Self>) -> Value {
        let kind = m["type"].as_str().unwrap_or("");
        if !self.host.browser.panel_surface(peer)
            && (kind.starts_with("apps.")
                || matches!(kind, "computer.task.abort" | "computer.evidence.open"))
        {
            return json!({"type":"error","family":"apps","error":"请在配对侧栏操作。"});
        }
        if kind == "apps.list" {
            return self.host.apps.list("apps.list");
        }
        if kind == "apps.enumerate" {
            return catalog::candidates();
        }
        if matches!(
            kind,
            "apps.window" | "computer.task.abort" | "computer.evidence.open"
        ) {
            return self.window_request(peer, m, cx);
        }
        if kind.starts_with("apps.") {
            let scope = self.app_scope();
            let reply = self.host.apps.propose(peer, m, scope);
            if reply["type"] == "native.approval.pending" {
                self.host.status = "请在下方核对应用清单变更。".into();
                cx.notify();
            }
            return reply;
        }
        let scope = self.app_scope();
        let frames = self.host.apps.grants.tick(&scope);
        if !frames.is_empty() {
            self.host.send_all(frames);
            cx.notify();
        }
        if kind == "computer.maximum.review" || kind.ends_with(".arm") {
            let blockers = self.launch_blockers(&scope);
            if kind == "computer.maximum.review" {
                return self.host.apps.grants.review(peer, &scope, &blockers);
            }
            if let Some(reason) = blockers.first() {
                if kind == "computer.maximum.arm" {
                    self.host.apps.grants.discard_review(peer);
                }
                return json!({
                    "type": if kind.starts_with("computer.") { "computer.maximum.error" } else { "security.unattended.error" },
                    "error": reason.guidance()
                });
            }
        }
        let frame = self.host.apps.grants.request(peer, m, &scope);
        if frame["type"] == "native.approval.pending" {
            self.host.status = "请在下方核对应用启动授权。".into();
        }
        if self.host.apps.grants.owner().is_none() {
            self.host.apps.running = None;
        }
        cx.notify();
        frame
    }
    pub(crate) fn app_review(&self) -> Option<(Uuid, String)> {
        if let Some(review) = self.host.apps.windows.review() {
            return Some(review);
        }
        if let Some(review) = self.host.apps.catalog.review() {
            return Some(review);
        }
        let (_, kind, id, scope) = self.host.apps.grants.pending()?;
        let label = match kind {
            Kind::Maximum => "桌面应用",
            Kind::Unattended => "无人值守",
        };
        let names = scope
            .apps
            .iter()
            .map(|(_, n)| n.as_str())
            .collect::<Vec<_>>()
            .join("、");
        Some((
            id,
            format!(
                "{label} · {names}\n{}\n仅限此连接和模型，无参数启动，最长 8 小时。不授权点击、输入、截图或读取文件。应用启动后可能显示上次的窗口。",
                scope.model
            ),
        ))
    }
    pub(crate) fn confirm_launch(&mut self, id: Uuid, approve: bool, cx: &mut Context<Self>) {
        if self.answer_window(id, approve, cx) || self.finish_catalog(id, approve, cx) {
            return;
        }
        let scope = self.app_scope();
        if let Some((peer, frame)) = self.host.apps.grants.confirm(id, &scope, approve) {
            if self.host.active(peer) {
                self.host.send(peer, frame);
                self.host.status = if self.host.apps.owner() == Some(peer) {
                    "已批准本次应用启动权限。"
                } else {
                    "已拒绝或授权已过期。"
                }
                .into();
            } else {
                self.host.apps.disconnect(peer);
            }
        }
        cx.notify();
    }
    pub(super) fn app_tick(&mut self, cx: &mut Context<Self>) {
        self.window_tick(cx);
        self.catalog_tick(cx);
        if self.host.apps.running.is_none() && self.host.apps.grants.idle() {
            return;
        }
        let scope = self.app_scope();
        let events = self.host.apps.grants.tick(&scope);
        if !events.is_empty() {
            self.host.status = "启动授权已过期或范围已更改。".into();
            self.host.send_all(events);
            cx.notify();
        }
        let Some(mut w) = self.host.apps.running.take() else {
            return;
        };
        if !self.host.active(w.peer)
            || !self.host.live.contains_key(&w.ticket)
            || self.host.apps.grants.owner() != Some((w.peer, w.grant))
            || !self.host.apps.grants.permits(w.peer, &scope, &w.token)
        {
            return;
        }
        match w.check.poll() {
            Ok(None) => self.host.apps.running = Some(w),
            Ok(Some(_)) => {
                let _ = w.reply.try_send(Ok(
                    json!({"success":true,"data":{"app":w.token,"running":true}}),
                ));
            }
            Err(_) if !w.launched_new_process => {
                // Already-running app verification failed (exit, timeout, or probe error):
                // no new OS launch occurred, so return proven_not_dispatched with honest
                // non-dispatched wording instead of asserting process exit or launch (`R32-P2-01`, `R33-P2-02`, `R34-P2-02`).
                let _ = w.reply.try_send(Ok(json!({
                    "success": false,
                    "proven_not_dispatched": true,
                    "dispatched": false,
                    "error": "未能核实应用运行状态，本次未启动新进程，请在桌面核对。"
                })));
            }
            Err(e) => {
                let _ = w.reply.try_send(Err(e.into()));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_launch_for_the_exact_approved_peer_scope_and_ticket_can_reach_appkit() {
        let mut apps = Apps::default();
        apps.chosen.push((Target::Calculator, "test".into()));
        let key = Target::Calculator.token();
        let scope = Scope {
            model: "local".into(),
            apps: vec![(key.into(), "计算器".into())],
        };
        let action = json!({"action":"launch","app":key});
        assert!(apps.tool(1, &scope).is_none());
        let ask = json!({"type":"security.unattended.arm","confirmation_phrase":"我了解风险","ack_desktop":true,"ack_session":true});
        apps.grants.request(1, &ask, &scope);
        let (_, _, id, _) = apps.grants.pending().unwrap();
        assert!(apps.validate(1, id, &scope, &action).is_err());
        apps.grants.confirm(id, &scope, true);
        let (lease, definition) = apps.tool(1, &scope).unwrap();
        assert_eq!(
            definition["function"]["parameters"]["properties"]["app"]["enum"],
            json!([key])
        );
        assert!(apps.tool(2, &scope).is_none());
        for bad in [
            json!({"action":"launch","app":key,"params":{}}),
            json!({"action":"launch","app":"mac.app.finder"}),
            json!({"action":"run_template","app":key}),
        ] {
            assert!(apps.validate(1, lease, &scope, &bad).is_err());
        }
        assert_eq!(
            apps.validate(1, lease, &scope, &action).unwrap().target(),
            Target::Calculator
        );
        apps.disconnect(1);
        assert!(apps.validate(1, lease, &scope, &action).is_err());
    }
}
