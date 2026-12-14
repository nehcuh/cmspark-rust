//! A grant is local to this process, model and paired connection. The panel
//! can request a review or reduce access, never approve one. A turn snapshots
//! the grant id at start, so prior questions cannot inherit a later escalation.
use super::*;
use std::time::Instant;
use uuid::Uuid;

const REVIEW: Duration = Duration::from_secs(90);
const LEASE: Duration = Duration::from_secs(8 * 60 * 60);
const LIMIT: u32 = 300;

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
    let Some(raw) = raw else { return Ok(vec![]) };
    let invalid = "请填写 1 至 8 个完整 HTTPS 站点，不含路径、通配符、账号或参数。";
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

struct Review {
    sites: Vec<String>,
    peer: u64,
    tier: Tier,
    until: Instant,
    model: String,
    endpoint: String,
}

struct Grant {
    sites: Vec<String>,
    id: Uuid,
    peer: u64,
    tier: Tier,
    until: Instant,
    wall_deadline: i64,
    remaining: u32,
}

impl Grant {
    fn current(&self) -> bool {
        self.remaining > 0
            && Instant::now() < self.until
            && chrono::Utc::now().timestamp_millis() < self.wall_deadline
    }
}

pub(super) struct Authority<'a> {
    pub ticket: Uuid,
    pub state: &'a mut State,
    pub db: &'a Store,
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
    pub(super) fn ticket(&self, peer: u64) -> Option<Uuid> {
        self.active
            .as_ref()
            .filter(|g| g.peer == peer && g.current())
            .map(|g| g.id)
    }
    pub(crate) fn review_scope(&self) -> String {
        self.review
            .as_ref()
            .filter(|r| !r.sites.is_empty())
            .map_or_else(
                || "所有支持的网页".into(),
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
        sites.is_empty()
            || (source.is_some_and(|s| sites.iter().any(|item| item == s))
                && target.is_none_or(|t| {
                    url::Url::parse(t)
                        .is_ok_and(|url| sites.contains(&url.origin().ascii_serialization()))
                }))
    }
    pub(super) fn consume(&mut self, peer: u64, ticket: Option<Uuid>, need: Tier) -> bool {
        let Some(grant) = &mut self.active else {
            return false;
        };
        if need == Tier::Off
            || grant.tier < need
            || grant.peer != peer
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
    fn request(&mut self, peer: u64, m: &Value, model: &str, endpoint: &str) -> Result<()> {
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
                peer,
                tier,
                until: Instant::now() + REVIEW,
                model: model.to_owned(),
                endpoint: endpoint.to_owned(),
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
    fn review_decision(
        &mut self,
        id: Uuid,
        allow: bool,
        peer: Option<u64>,
        model: &str,
        endpoint: &str,
    ) -> bool {
        if self.reap() || id != self.revision {
            return false;
        }
        let Some(request) = self.review.take() else {
            return false;
        };
        if !allow
            || peer != Some(request.peer)
            || request.model != model
            || request.endpoint != endpoint
        {
            self.changed("未批准本次申请。");
            return false;
        }
        self.active = Some(Grant {
            sites: request.sites,
            id: Uuid::new_v4(),
            peer: request.peer,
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
    fn cruise_peer(&self) -> Option<u64> {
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
        (self.host.active(peer) && self.host.browser.unique_panel(peer)).then_some(peer)
    }
    pub(super) fn cruise_snapshot(&self) -> Value {
        let state = &self.host.cruise;
        let peer = self.cruise_peer();
        let grant = state
            .active
            .as_ref()
            .filter(|g| self.host.tools && g.current() && Some(g.peer) == peer);
        let pending = state
            .review
            .as_ref()
            .filter(|r| Some(r.peer) == peer && r.until > Instant::now());
        let reason = if !self.local_host_tools() || self.chosen.is_empty() {
            "请在桌面端启用支持工具调用的本机模型。"
        } else if peer.is_none() {
            "请只保留一个已配对的 Chrome 扩展连接。"
        } else {
            state.reason
        };
        json!({"sites":grant.map_or(&[][..],|g|g.sites.as_slice()),"tier":grant.map_or("off",|g|g.tier.wire()),
            "pending":pending.map(|r|r.tier.wire()), "remaining":grant.map_or(0,|g|g.remaining),
            "expires_at":grant.map_or(0,|g|g.wall_deadline),"revision":state.revision.to_string(),
            "available":peer.is_some(),"tools_enabled":self.host.tools,"reason":reason})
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
        if m["type"] != "native.cruise.set" || self.cruise_peer() != Some(peer) {
            return Err("请检查配对连接和本机模型。".into());
        }
        self.host.cruise_watchers.insert(peer);
        let up = Tier::parse(&m["tier"])? > self.host.cruise.tier();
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
        self.host
            .cruise
            .request(peer, m, &self.chosen, &self.endpoint)?;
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
        let peer = self.cruise_peer();
        if self
            .host
            .cruise
            .review_decision(id, allow, peer, &self.chosen, &self.endpoint)
        {
            self.host.tools = true;
        }
        self.broadcast_cruise();
        cx.notify();
    }
    pub(crate) fn stop_cruise(&mut self, cx: &mut Context<Self>) {
        self.host.cruise.reset();
        self.broadcast_cruise();
        cx.notify();
    }
}
#[cfg(test)]
mod tests;
