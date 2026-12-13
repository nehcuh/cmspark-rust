//! The app picker exposes the four existing system targets, never the
//! installation inventory, paths or argv. All edits are local proposals.
use super::{Apps, Scope, Target, Uuid, Value, Workspace, json};
use crate::desktop::{REVIEW_DELAY, TTL};
use gpui_kit::Context;
use std::time::Instant;

#[derive(Default)]
pub(super) struct Catalog {
    disabled: Vec<Target>,
    manual: Vec<Target>,
    pending: Option<Change>,
}
struct Change {
    peer: u64,
    ticket: Uuid,
    since: Instant,
    ready: bool,
    scope: Scope,
    operation: Operation,
    target: Target,
}
#[derive(Clone, Copy)]
enum Operation {
    Add(bool),
    Remove,
    Enable(bool),
    Manual(bool),
}
fn flag(list: &mut Vec<Target>, app: Target, value: bool) {
    list.retain(|&v| v != app);
    if value {
        list.push(app);
    }
}
fn reject(reason: &str) -> Value {
    json!({"type":"error","family":"apps","error":reason})
}
const REFUSED: &str =
    "该操作不在桌面授权范围内。只能选择固定系统应用，不接受路径、参数或自动执行。";
const EXPIRED: &str = "桌面未批准或授权已变化，应用清单未修改。";

impl Catalog {
    pub(super) fn enabled(&self, t: Target) -> bool {
        !self.disabled.contains(&t)
    }
    pub(super) fn manual(&self, t: Target) -> bool {
        self.manual.contains(&t)
    }
    pub(super) fn clear(&mut self, t: Target) {
        flag(&mut self.disabled, t, false);
        flag(&mut self.manual, t, false);
    }
    pub(super) fn busy(&self) -> bool {
        self.pending.is_some()
    }
    pub(super) fn disconnect(&mut self, peer: u64) {
        self.pending.take_if(|c| c.peer == peer);
    }
    pub(super) fn cancel(&mut self) -> Option<(u64, Value)> {
        self.pending.take().map(|p| (p.peer, reject(EXPIRED)))
    }
    pub(super) fn review(&self) -> Option<(Uuid, String)> {
        let p = self.pending.as_ref()?;
        let action = match p.operation {
            Operation::Add(true) => "添加为仅手动使用",
            Operation::Add(false) => "添加为可申请启动",
            Operation::Remove => "从清单移除",
            Operation::Enable(false) => "停用",
            Operation::Enable(true) => "启用",
            Operation::Manual(true) => "改为仅手动使用",
            Operation::Manual(false) => "允许本机模型申请启动",
        };
        Some((
            p.ticket,
            format!(
                "修改本次应用清单 · {} · {action}\n{}\n更改会立即撤销旧启动授权。仅更新清单，不执行应用。所有已配对面板可查看清单。",
                p.target.label(),
                p.target.bundle()
            ),
        ))
    }
    pub(super) fn ready(&self) -> bool {
        self.pending
            .as_ref()
            .is_some_and(|p| p.ready && (REVIEW_DELAY..TTL).contains(&p.since.elapsed()))
    }
}
impl Apps {
    pub(super) fn allowed(&self, t: Target) -> bool {
        self.selected(t) && self.catalog.enabled(t) && !self.catalog.manual(t)
    }
    fn parse_change(&self, m: &Value) -> Option<(Target, Operation)> {
        let only = |keys: &[&str]| {
            m.as_object().is_some_and(|o| {
                o.keys()
                    .all(|k| matches!(k.as_str(), "type" | "id") || keys.contains(&k.as_str()))
            })
        };
        let manual = || match m["policy"].as_str()? {
            "manual" => Some(true),
            "ai" => Some(false),
            _ => None,
        };
        if m["type"] == "apps.add" {
            if !only(&["kind", "origin", "bundleId", "display_name", "policy"])
                || m["kind"] != "gui"
                || m["origin"] != "enumerate"
            {
                return None;
            }
            let t = Target::ALL
                .into_iter()
                .find(|t| m["bundleId"] == t.bundle() && m["display_name"] == t.label())?;
            return (!self.selected(t)).then_some((t, Operation::Add(manual()?)));
        }
        let t = Target::ALL
            .into_iter()
            .find(|&t| m["token"] == t.token() && self.selected(t))?;
        let op = match m["type"].as_str()? {
            "apps.set_policy" if only(&["token", "policy"]) => Operation::Manual(manual()?),
            "apps.set_enabled" if only(&["token", "enabled"]) => {
                Operation::Enable(m["enabled"].as_bool()?)
            }
            "apps.remove" if only(&["token"]) => Operation::Remove,
            _ => return None,
        };
        Some((t, op))
    }
    pub(super) fn propose(&mut self, peer: u64, m: &Value, scope: Scope) -> Value {
        let Some((target, operation)) = self.parse_change(m) else {
            return reject(REFUSED);
        };
        if scope.model.is_empty() {
            return reject("请在桌面「设置」启用本机模型和扩展工具。");
        }
        if self.catalog.busy()
            || self.windows.busy()
            || self.grants.pending().is_some()
            || self.running.is_some()
        {
            return reject("请先完成当前桌面请求。");
        }
        let ticket = Uuid::new_v4();
        self.catalog.pending = Some(Change {
            ticket,
            peer,
            target,
            operation,
            since: Instant::now(),
            scope,
            ready: false,
        });
        json!({"type":"native.approval.pending","scope":"application_catalog","request_id":ticket})
    }
    fn apply(&mut self, p: Change) {
        let t = p.target;
        match p.operation {
            Operation::Add(manual) => {
                self.catalog.clear(t);
                self.chosen.push((t, chrono::Utc::now().to_rfc3339()));
                flag(&mut self.catalog.manual, t, manual);
            }
            Operation::Remove => {
                self.chosen.retain(|(a, _)| *a != t);
                self.catalog.clear(t);
            }
            Operation::Enable(active) => flag(&mut self.catalog.disabled, t, !active),
            Operation::Manual(manual) => flag(&mut self.catalog.manual, t, manual),
        }
    }
}
pub(super) fn candidates() -> Value {
    let rows:Vec<_>=Target::ALL.into_iter().map(|t|json!({"name":t.label(),"bundleId":t.bundle(),"source":"installed","blocked":false})).collect();
    json!({"type":"apps.enumerate.result","candidates":rows,"scope":"system_targets"})
}
impl Workspace {
    pub(crate) fn app_approval_ready(&self) -> bool {
        let catalog = &self.host.apps.catalog;
        self.host.apps.window_ready() && (!catalog.busy() || catalog.ready())
    }
    pub(super) fn finish_catalog(
        &mut self,
        id: Uuid,
        approve: bool,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(p) = self.host.apps.catalog.pending.take_if(|p| p.ticket == id) else {
            return false;
        };
        if self.host.active(p.peer) {
            if approve
                && p.ready
                && (REVIEW_DELAY..TTL).contains(&p.since.elapsed())
                && !self.studio.quitting
                && !self.studio.migration.busy()
                && self.host.peers.contains(&p.peer)
                && p.scope == self.app_scope()
            {
                self.revoke_launch_grant();
                self.host.apps.apply(p);
                self.host.broadcast(self.host.apps.list("apps.updated"));
                self.host.status = "本次应用清单已更新。".into();
            } else {
                self.host.send(p.peer, reject(EXPIRED));
                self.host.status = EXPIRED.into();
            }
        }
        cx.notify();
        true
    }
    pub(super) fn catalog_tick(&mut self, cx: &mut Context<Self>) {
        let Some(p) = &self.host.apps.catalog.pending else {
            return;
        };
        if !self.host.active(p.peer) || p.since.elapsed() >= TTL || p.scope != self.app_scope() {
            self.finish_catalog(p.ticket, false, cx);
        } else if !p.ready
            && p.since.elapsed() >= REVIEW_DELAY
            && let Some(p) = self.host.apps.catalog.pending.as_mut()
        {
            p.ready = true;
            cx.notify();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Apps, Scope, Target, json};
    #[test]
    fn picker_is_fixed_private_and_never_implicitly_authorizes_launch() {
        let app = Target::Calculator;
        let mut apps = Apps::default();
        let request = json!({"type":"apps.add","kind":"gui","origin":"enumerate","display_name":app.label(),"bundleId":app.bundle(),"policy":"manual"});
        let scope = Scope {
            model: "test".into(),
            apps: vec![],
        };
        for key in [
            "argv",
            "path",
            "template",
            "exe",
            "policy",
            "origin",
            "display_name",
            "bundleId",
        ] {
            let mut bad = request.clone();
            bad[key] = json!("other");
            assert_eq!(apps.propose(4, &bad, scope.clone())["family"], "apps");
        }
        assert_eq!(
            apps.propose(4, &request, scope.clone())["type"],
            "native.approval.pending"
        );
        assert!(!apps.selected(app) && !apps.catalog.ready());
        apps.disconnect(4);
        assert!(!apps.catalog.busy());
        for (msg, allowed) in [
            (request, false),
            (
                json!({"type":"apps.set_policy","token":app.token(),"policy":"ai"}),
                true,
            ),
            (
                json!({"type":"apps.set_enabled","token":app.token(),"enabled":false}),
                false,
            ),
            (
                json!({"type":"apps.set_enabled","token":app.token(),"enabled":true}),
                true,
            ),
            (json!({"type":"apps.remove","token":app.token()}), false),
        ] {
            assert_eq!(
                apps.propose(4, &msg, scope.clone())["type"],
                "native.approval.pending"
            );
            let op = apps.catalog.pending.take().unwrap();
            apps.apply(op);
            assert_eq!(apps.allowed(app), allowed);
        }
        assert!(!apps.selected(app));
    }
}
