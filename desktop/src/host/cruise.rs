//! A grant is local to this process, model and paired connection. The panel
//! can request a review or reduce access, never approve one. A turn snapshots
//! the grant id at start, so prior questions cannot inherit a later escalation.
use super::*;
use std::time::Instant;
use uuid::Uuid;

const REVIEW: Duration = Duration::from_secs(90);
const LEASE: Duration = Duration::from_secs(8 * 60 * 60);
const LIMIT: u32 = 300;
/// Protocol v2 action-granularity cruise grant version (`docs/ROADMAP.md §3.3C`).
/// Any grant issued before v2 (`version < CRUISE_GRANT_VERSION`) is invalid with
/// zero silent inheritance across upgrades.
pub(crate) const CRUISE_GRANT_VERSION: u32 = 2;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Tier {
    #[default]
    Off,
    Browser,
    Full,
    Protocol,
}

impl Tier {
    fn wire(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Browser => "browser",
            Self::Full => "full",
            Self::Protocol => "full_protocol",
        }
    }
    fn parse(value: &Value) -> Result<Self> {
        [Self::Off, Self::Browser, Self::Full, Self::Protocol]
            .into_iter()
            .find(|tier| value.as_str() == Some(tier.wire()))
            .ok_or_else(|| "不支持该权限档位。".into())
    }
    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Off => "每次确认",
            Self::Browser => "网页巡航",
            Self::Full => "全自动巡航",
            Self::Protocol => "全自动+协议",
        }
    }
}

fn parse_sites(raw: Option<&Value>) -> Result<Vec<String>> {
    let invalid = "请填写 1 至 8 个完整 HTTPS 站点，不含路径、通配符、账号或参数。";
    let raw = raw.ok_or(invalid)?;
    let list = raw
        .as_array()
        .filter(|v| (1..=8).contains(&v.len()))
        .ok_or(invalid)?;
    let mut sites = vec![];
    for site in list {
        let site = site.as_str().filter(|s| s.len() <= 255).ok_or(invalid)?;
        let url = url::Url::parse(site).map_err(|_| invalid)?;
        if url.scheme() != "https"
            || url.origin().ascii_serialization() != site
            || !site.is_ascii()
            || site.contains('*')
            || sites.iter().any(|other| other == site)
        {
            return Err(invalid.into());
        }
        sites.push(site.to_owned());
    }
    Ok(sites)
}

/// Identity approved by the desktop. Only the live workspace can construct
/// it, never a browser frame or a model-supplied argument.
#[derive(PartialEq, Eq)]
pub(super) struct Binding {
    peer: u64,
    model: String,
    endpoint: String,
    epoch: u64,
}
impl Binding {
    #[cfg(test)]
    pub(super) fn for_test(peer: u64, model: &str, endpoint: &str, epoch: u64) -> Self {
        Self {
            peer,
            model: model.to_owned(),
            endpoint: endpoint.to_owned(),
            epoch,
        }
    }

    pub(super) fn still_exclusive(&self, host: &Host) -> bool {
        host.tools
            && host.peers.len() == 1
            && host.peers.contains(&self.peer)
            && host.browser.unique_panel(self.peer)
            && host
                .server
                .as_ref()
                .and_then(|s| s.exclusive_epoch(self.peer))
                == Some(self.epoch)
    }
}

struct Review {
    sites: Vec<String>,
    binding: Binding,
    tier: Tier,
    until: Instant,
}

struct Grant {
    version: u32,
    sites: Vec<String>,
    id: Uuid,
    binding: Binding,
    tier: Tier,
    until: Instant,
    wall_deadline: i64,
    remaining: u32,
}

impl Grant {
    fn current(&self) -> bool {
        self.version == CRUISE_GRANT_VERSION
            && self.remaining > 0
            && Instant::now() < self.until
            && chrono::Utc::now().timestamp_millis() < self.wall_deadline
    }
}

pub(super) struct Authority<'a> {
    pub ticket: Uuid,
    pub live: Binding,
    pub state: &'a mut State,
    pub db: &'a Store,
}

/// Side-effect-free snapshot of an active Cruise authorization used by whole-batch
/// preflight to verify `Tier::Protocol` (e.g. `open_mailto`) and remaining-use
/// limits without consuming the live grant (`R17-P1-03`).
#[derive(Clone)]
pub(super) struct PreflightCruise {
    tier: Tier,
    remaining: u32,
    sites: Vec<String>,
}

impl PreflightCruise {
    pub(super) fn try_consume(
        &mut self,
        need: Tier,
        source: Option<&str>,
        target: Option<&str>,
    ) -> bool {
        self.try_consume_rule(need, false, source, target)
    }

    pub(super) fn try_consume_rule(
        &mut self,
        need: Tier,
        single_site_only: bool,
        source: Option<&str>,
        target: Option<&str>,
    ) -> bool {
        if need == Tier::Off || self.tier < need || self.remaining == 0 {
            return false;
        }
        if single_site_only && self.sites.len() != 1 {
            return false;
        }
        let in_scope = !self.sites.is_empty()
            && source.is_some_and(|s| self.sites.iter().any(|item| item == s))
            && target.is_none_or(|t| {
                url::Url::parse(t)
                    .is_ok_and(|url| self.sites.contains(&url.origin().ascii_serialization()))
            });
        if !in_scope {
            return false;
        }
        self.remaining -= 1;
        true
    }

    pub(super) fn permits_protocol(&self, source: Option<&str>) -> bool {
        if self.tier < Tier::Protocol || self.remaining == 0 {
            return false;
        }
        !self.sites.is_empty() && source.is_some_and(|s| self.sites.iter().any(|item| item == s))
    }
}

pub(crate) struct State {
    usage_changed: bool,
    revision: Uuid,
    review: Option<Review>,
    active: Option<Grant>,
    reason: &'static str,
}

impl Default for State {
    fn default() -> Self {
        Self {
            usage_changed: false,
            revision: Uuid::new_v4(),
            review: None,
            active: None,
            reason: "",
        }
    }
}

impl State {
    fn changed(&mut self, reason: &'static str) {
        self.revision = Uuid::new_v4();
        self.reason = reason;
    }
    pub(super) fn reset(&mut self) {
        *self = Self::default();
    }
    pub(crate) fn tier(&self) -> Tier {
        self.active
            .as_ref()
            .filter(|g| g.current())
            .map_or(Tier::Off, |g| g.tier)
    }
    pub(crate) fn review(&self) -> Option<(Uuid, Tier)> {
        self.review.as_ref().map(|r| (self.revision, r.tier))
    }
    fn ticket(&self, live: &Binding) -> Option<Uuid> {
        self.active
            .as_ref()
            .filter(|g| g.binding == *live && g.current())
            .map(|g| g.id)
    }
    fn reconcile(&mut self, live: Option<&Binding>, tools: bool) {
        if self
            .active
            .as_ref()
            .is_some_and(|g| !tools || Some(&g.binding) != live)
            || self
                .review
                .as_ref()
                .is_some_and(|r| Some(&r.binding) != live)
        {
            self.reset();
            self.usage_changed = true;
        }
    }
    pub(crate) fn review_scope(&self) -> String {
        self.review
            .as_ref()
            .filter(|r| !r.sites.is_empty())
            .map_or_else(
                || "未指定限定站点（禁止无站点限制的全局巡航）".into(),
                |r| format!("仅以下站点（列出标签仍逐次确认） · {}", r.sites.join("、")),
            )
    }
    pub(crate) fn active_sites(&self) -> &[String] {
        self.active
            .as_ref()
            .filter(|g| g.current())
            .map_or(&[], |g| g.sites.as_slice())
    }
    pub(super) fn within_scope(&self, source: Option<&str>, target: Option<&str>) -> bool {
        let sites = self.active_sites();
        !sites.is_empty()
            && source.is_some_and(|s| sites.iter().any(|item| item == s))
            && target.is_none_or(|t| {
                url::Url::parse(t)
                    .is_ok_and(|url| sites.contains(&url.origin().ascii_serialization()))
            })
    }
    pub(super) fn preflight_snapshot(
        &self,
        peer: u64,
        ticket: Option<Uuid>,
        live: Option<&Binding>,
    ) -> Option<PreflightCruise> {
        let live = live?;
        let grant = self.active.as_ref()?;
        if live.peer != peer
            || grant.binding != *live
            || Some(grant.id) != ticket
            || !grant.current()
        {
            return None;
        }
        Some(PreflightCruise {
            tier: grant.tier,
            remaining: grant.remaining,
            sites: grant.sites.clone(),
        })
    }

    #[cfg(test)]
    pub(super) fn revision_for_test(&self) -> String {
        self.revision.to_string()
    }
    #[cfg(test)]
    pub(super) fn request_for_test(&mut self, binding: Binding, msg: &Value) -> Result<()> {
        self.request(binding, msg)
    }
    #[cfg(test)]
    pub(super) fn approve_for_test(&mut self, live: &Binding) -> bool {
        self.review_decision(self.revision, true, Some(live))
    }
    #[cfg(test)]
    pub(super) fn ticket_for_test(&self, live: &Binding) -> Option<Uuid> {
        self.ticket(live)
    }

    #[cfg(test)]
    pub(crate) fn arm_for_test(
        &mut self,
        peer: u64,
        model: &str,
        endpoint: &str,
        epoch: u64,
        tier: Tier,
        remaining: u32,
    ) -> Uuid {
        let id = Uuid::new_v4();
        let now = Instant::now();
        self.active = Some(Grant {
            version: CRUISE_GRANT_VERSION,
            sites: vec!["https://ex.test".into()],
            id,
            binding: Binding {
                peer,
                model: model.to_owned(),
                endpoint: endpoint.to_owned(),
                epoch,
            },
            tier,
            until: now + LEASE,
            wall_deadline: chrono::Utc::now().timestamp_millis() + (LEASE.as_millis() as i64),
            remaining,
        });
        id
    }

    #[cfg(test)]
    pub(crate) fn arm_legacy_v1_for_test(
        &mut self,
        peer: u64,
        model: &str,
        endpoint: &str,
        epoch: u64,
        tier: Tier,
        remaining: u32,
    ) -> Uuid {
        let id = Uuid::new_v4();
        let now = Instant::now();
        self.active = Some(Grant {
            version: 1,
            sites: vec![],
            id,
            binding: Binding {
                peer,
                model: model.to_owned(),
                endpoint: endpoint.to_owned(),
                epoch,
            },
            tier,
            until: now + LEASE,
            wall_deadline: chrono::Utc::now().timestamp_millis() + (LEASE.as_millis() as i64),
            remaining,
        });
        id
    }
    pub(super) fn live_tier_deadline(
        &self,
        peer: u64,
        ticket: Option<Uuid>,
        need: Tier,
        live: &Binding,
    ) -> Option<Instant> {
        let grant = self.active.as_ref()?;
        (need != Tier::Off
            && grant.tier >= need
            && live.peer == peer
            && grant.binding == *live
            && Some(grant.id) == ticket
            && grant.current())
        .then_some(grant.until)
    }
    pub(super) fn consume(
        &mut self,
        peer: u64,
        ticket: Option<Uuid>,
        need: Tier,
        live: &Binding,
    ) -> bool {
        let Some(grant) = &mut self.active else {
            return false;
        };
        if need == Tier::Off
            || grant.tier < need
            || live.peer != peer
            || grant.binding != *live
            || Some(grant.id) != ticket
            || !grant.current()
        {
            return false;
        }
        grant.remaining -= 1;
        self.usage_changed = true;
        true
    }
    pub(super) fn changed_since_tick(&mut self) -> bool {
        self.reap() || std::mem::take(&mut self.usage_changed)
    }
    fn reap(&mut self) -> bool {
        if self.active.as_ref().is_some_and(|g| !g.current()) {
            self.reset();
            self.reason = "巡航时限或次数已用完，已恢复每次确认。";
            true
        } else if self
            .review
            .as_ref()
            .is_some_and(|r| r.until <= Instant::now())
        {
            self.review = None;
            self.changed("桌面确认已超时，未增加权限。");
            true
        } else {
            false
        }
    }
    fn request(&mut self, binding: Binding, m: &Value) -> Result<()> {
        let tier = Tier::parse(&m["tier"])?;
        let up = tier > self.tier();
        if m["user_gesture"] != true
            || !m.as_object().is_some_and(|obj| {
                obj.keys().all(|k| {
                    matches!(
                        k.as_str(),
                        "type" | "id" | "tier" | "user_gesture" | "expected_revision"
                    ) || up && matches!(k.as_str(), "confirmation_phrase" | "sites")
                })
            })
        {
            return Err("请从侧栏的权限菜单操作。".into());
        }
        if m["expected_revision"] != self.revision.to_string() {
            return Err("授权状态已变化，请刷新后重试。".into());
        }
        if up {
            if self.review.is_some() {
                return Err("请先完成或取消待确认的申请。".into());
            }
            if m["confirmation_phrase"] != "我了解风险" {
                return Err("请核对风险并输入确认短语。".into());
            }
            self.review = Some(Review {
                sites: parse_sites(m.get("sites"))?,
                binding,
                tier,
                until: Instant::now() + REVIEW,
            });
            self.changed("请在 90 秒内到桌面端确认。");
        } else {
            self.review = None;
            if tier == Tier::Off {
                self.active = None;
            } else if let Some(grant) = &mut self.active {
                grant.tier = tier;
            }
            self.changed("");
        }
        Ok(())
    }
    fn revoke_off(&mut self, m: &Value) -> Result<()> {
        let tier = Tier::parse(&m["tier"])?;
        if tier != Tier::Off
            || m["user_gesture"] != true
            || !m.as_object().is_some_and(|obj| {
                obj.keys().all(|k| {
                    matches!(
                        k.as_str(),
                        "type" | "id" | "tier" | "user_gesture" | "expected_revision"
                    )
                })
            })
        {
            return Err("请从侧栏的权限菜单操作。".into());
        }
        if m["expected_revision"] != self.revision.to_string() {
            return Err("授权状态已变化，请刷新后重试。".into());
        }
        self.review = None;
        self.active = None;
        self.changed("");
        Ok(())
    }
    fn review_decision(&mut self, id: Uuid, allow: bool, live: Option<&Binding>) -> bool {
        if self.reap() || id != self.revision {
            return false;
        }
        let Some(request) = self.review.take() else {
            return false;
        };
        if !allow || Some(&request.binding) != live {
            self.changed("未批准本次申请。");
            return false;
        }
        self.active = Some(Grant {
            version: CRUISE_GRANT_VERSION,
            sites: request.sites,
            id: Uuid::new_v4(),
            binding: request.binding,
            tier: request.tier,
            remaining: LIMIT,
            until: Instant::now() + LEASE,
            wall_deadline: chrono::Utc::now().timestamp_millis() + LEASE.as_millis() as i64,
        });
        self.changed("");
        true
    }
}

impl Workspace {
    fn cruise_binding(&self) -> Option<Binding> {
        if !self.local_host_tools()
            || self.chosen.is_empty()
            || self.active_endpoint().is_err()
            || self.studio.quitting
            || self.local.is_none()
            || self.linked()
            || self.disconnected
            || self.host.peers.len() != 1
            || self.host.server.as_ref()?.extension_id().is_none()
        {
            return None;
        }
        let peer = *self.host.peers.iter().next()?;
        if !self.host.browser.unique_panel(peer)
            || !self
                .host
                .browser
                .peer_supports_v2(peer, crate::host::browser::protocol_v2::CAP_ACTION_CLASS_V2)
        {
            return None;
        }
        Some(Binding {
            peer,
            epoch: self.host.server.as_ref()?.exclusive_epoch(peer)?,
            model: self.chosen.clone(),
            endpoint: self.endpoint.clone(),
        })
    }

    /// Revalidate at the point where a tool request leaves the UI thread,
    /// independently of the connection/model change notifications.
    pub(super) fn validate_cruise(&mut self) -> Option<Binding> {
        let had_state = self.host.cruise.active.is_some() || self.host.cruise.review.is_some();
        let live = if had_state {
            let live = self.cruise_binding();
            self.host.cruise.reconcile(live.as_ref(), self.host.tools);
            live.filter(|_| self.host.tools)
        } else {
            None
        };
        if self.host.cruise.tier() < Tier::Protocol {
            let events = self.host.browser.revoke_pending_mailto();
            self.host.send_all(events);
        }
        live
    }
    pub(super) fn current_cruise_ticket(&self, peer: u64) -> Option<Uuid> {
        if !self.host.tools || self.host.cruise.active.is_none() {
            return None;
        }
        let live = self.cruise_binding().filter(|l| l.peer == peer)?;
        self.host.cruise.ticket(&live)
    }
    pub(super) fn cruise_snapshot(&self) -> Value {
        let state = &self.host.cruise;
        let live = self.cruise_binding();
        let grant = state
            .active
            .as_ref()
            .filter(|g| self.host.tools && g.current() && Some(&g.binding) == live.as_ref());
        let pending = state
            .review
            .as_ref()
            .filter(|r| Some(&r.binding) == live.as_ref() && r.until > Instant::now());
        let single_peer = (self.host.peers.len() == 1)
            .then(|| self.host.peers.iter().next().copied())
            .flatten();
        let v2_peer = single_peer.is_some_and(|p| {
            self.host.browser.unique_panel(p)
                && self
                    .host
                    .browser
                    .peer_supports_v2(p, crate::host::browser::protocol_v2::CAP_ACTION_CLASS_V2)
        });
        let reason = if !self.local_host_tools() || self.chosen.is_empty() {
            "请在桌面端启用支持工具调用的本机模型。"
        } else if single_peer.is_some_and(|p| self.host.browser.unique_panel(p)) && !v2_peer {
            "当前 Chrome 扩展未协商 ActionClass v2，请更新扩展后再开启巡航。"
        } else if live.is_none() {
            "请只保留一个已配对的 Chrome 扩展连接。"
        } else {
            state.reason
        };
        let mut snap = json!({"sites":grant.map_or(&[][..],|g|g.sites.as_slice()),"tier":grant.map_or("off",|g|g.tier.wire()),
            "pending":pending.map(|r|r.tier.wire()), "remaining":grant.map_or(0,|g|g.remaining),
            "expires_at":grant.map_or(0,|g|g.wall_deadline),"revision":state.revision.to_string(),
            "action_class_v2":v2_peer,
            "available":live.is_some(),"tools_enabled":self.host.tools,"reason":reason});
        if v2_peer {
            snap["grant_version"] = json!(CRUISE_GRANT_VERSION);
        }
        snap
    }
    fn cruise_message(&self) -> Value {
        let mut status = self.cruise_snapshot();
        status["type"] = json!("native.cruise.status");
        status
    }
    pub(crate) fn broadcast_cruise(&self) {
        self.host.broadcast(self.cruise_message());
    }
    pub(super) fn publish_cruise_to_watchers(&self) {
        for peer in &self.host.cruise_watchers {
            self.host.send(*peer, self.cruise_message());
        }
    }
    pub(super) fn cruise_rpc(
        &mut self,
        peer: u64,
        m: &Value,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<Value> {
        self.host.cruise.reap();
        self.validate_cruise();
        if !m["id"].as_str().is_some_and(|s| {
            (1..=100).contains(&s.len())
                && s.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"_-:".contains(&b))
        }) {
            return Err("请求标识无效。".into());
        }
        if m["type"] == "native.cruise.get" && m.as_object().is_some_and(|o| o.len() == 2) {
            self.host.cruise_watchers.insert(peer);
            return Ok(self.cruise_message());
        }
        if m["type"] != "native.cruise.set" {
            return Err("请检查配对连接和本机模型。".into());
        }
        let requested_tier = Tier::parse(&m["tier"])?;
        if requested_tier == Tier::Off
            && self.host.peers.contains(&peer)
            && self.host.browser.unique_panel(peer)
        {
            self.host.cruise_watchers.insert(peer);
            self.host.cruise.revoke_off(m)?;
            let events = self.host.browser.revoke_pending_mailto();
            self.host.send_all(events);
            cx.notify();
            return Ok(self.cruise_message());
        }
        let Some(binding) = self.cruise_binding().filter(|b| b.peer == peer) else {
            return Err("请检查配对连接、扩展版本（需支持 ActionClass v2）和本机模型。".into());
        };
        self.host.cruise_watchers.insert(peer);
        let up = requested_tier > self.host.cruise.tier();
        if up
            && (!matches!(self.page, Page::Chat | Page::Settings)
                || self.panel != Panel::None
                || self.task_models.is_some()
                || self.host.book.busy
                || self.host.chat_setup.is_some()
                || self.studio.text_review.is_some()
                || self.studio.migration.busy())
        {
            return Err("请先在桌面端完成当前操作并回到对话。".into());
        }
        self.host.cruise.request(binding, m)?;
        if self.host.cruise.tier() < Tier::Protocol {
            let events = self.host.browser.revoke_pending_mailto();
            self.host.send_all(events);
        }
        if up {
            if self.page != Page::Settings {
                self.page(Page::Settings, w, cx);
            }
            self.host.pair_settings = true;
            menu::raise(w, cx);
        }
        cx.notify();
        Ok(self.cruise_message())
    }
    pub(crate) fn review_cruise(&mut self, id: Uuid, allow: bool, cx: &mut Context<Self>) {
        let live = self.cruise_binding();
        self.host.cruise.reconcile(live.as_ref(), self.host.tools);
        if self.host.cruise.review_decision(id, allow, live.as_ref()) {
            self.host.tools = true;
        }
        if self.host.cruise.tier() < Tier::Protocol {
            let events = self.host.browser.revoke_pending_mailto();
            self.host.send_all(events);
        }
        self.broadcast_cruise();
        cx.notify();
    }
    pub(crate) fn stop_cruise(&mut self, cx: &mut Context<Self>) {
        self.host.cruise.reset();
        let events = self.host.browser.revoke_pending_mailto();
        self.host.send_all(events);
        self.broadcast_cruise();
        cx.notify();
    }
}
#[cfg(test)]
mod tests;
