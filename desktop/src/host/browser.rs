//! Composer CAS and one-shot browser calls for authenticated extension sockets.
//! All transitions run on the host's event loop. Only the model dispatcher or
//! a separately authorized external task can start an operation. Socket frames
//! can only answer an existing one.
mod calls;
pub(crate) mod protocol_v2;
pub(super) use calls::PageReads;
pub(crate) use calls::PendingConfirmationView;

// A browser result can never manufacture the user's decision. Only the
// confirmation handler and local dispatch can settle this per-call latch.
// Side-effect-free runtime-equivalent browser preflight simulator sharing
// `tools::Request::new`, `site::Memory::check`, and `cruise::PreflightCruise`
// against a cloned live catalog (`R16-P1-01..02`, `R17-P1-01..04`, `R17-P2-06`).
pub(crate) struct BrowserPreflightState {
    thread: String,
    catalog: Option<tools::Catalog>,
    peer_caps: Option<protocol_v2::PeerCapabilities>,
    memory: site::Memory,
    outbound_blocked: bool,
    relisted: bool,
    thread_busy: bool,
    // `(tab_id, holder_thread_id, is_confirm_only)` so simulated `worker_cancel` releases
    // unsent `Phase::Confirm` locks while preserving `Phase::Execute`/`Drain` locks (`R23-P2-04`).
    occupied_tabs: Vec<(u64, String, bool)>,
    browser_pending_count: usize,
    local_pending_count: usize,
    catalog_capacity_used: usize,
    had_existing_catalog: bool,
    permanently_closed_tabs: std::collections::HashSet<u64>,
    navigated_tabs: std::collections::HashSet<u64>,
    invalidated_snapshot_tabs: std::collections::HashSet<u64>,
    in_flight_creations: usize,
    added_catalog_tabs: usize,
    added_claims: usize,
    chrome_live_tabs: usize,
    created_origins: Vec<String>,
}

impl BrowserPreflightState {
    #[allow(clippy::too_many_arguments)]
    pub(in crate::host::browser) fn new(
        thread: String,
        catalog: Option<tools::Catalog>,
        peer_caps: Option<protocol_v2::PeerCapabilities>,
        memory: site::Memory,
        outbound_blocked: bool,
        chrome_live_tabs: usize,
        in_flight_creations: usize,
        thread_busy: bool,
        occupied_tabs: Vec<(u64, String, bool)>,
        browser_pending_count: usize,
        local_pending_count: usize,
        catalog_capacity_used: usize,
        had_existing_catalog: bool,
    ) -> Self {
        Self {
            thread,
            catalog,
            peer_caps,
            memory,
            outbound_blocked,
            relisted: false,
            thread_busy,
            occupied_tabs,
            browser_pending_count,
            local_pending_count,
            catalog_capacity_used,
            had_existing_catalog,
            permanently_closed_tabs: std::collections::HashSet::new(),
            navigated_tabs: std::collections::HashSet::new(),
            invalidated_snapshot_tabs: std::collections::HashSet::new(),
            in_flight_creations,
            added_catalog_tabs: 0,
            added_claims: 0,
            chrome_live_tabs: chrome_live_tabs.saturating_add(in_flight_creations),
            created_origins: Vec::new(),
        }
    }

    fn is_tab_occupied(&self, tid: u64) -> bool {
        self.occupied_tabs.iter().any(|(t, _, _)| *t == tid)
    }

    /// Release unsent `Phase::Confirm` locks held by a cancelled worker during whole-batch
    /// preflight while preserving `Phase::Execute`/`Drain` locks (`R23-P2-04`).
    pub(crate) fn release_confirm_only_locks_for_thread(&mut self, thread_id: &str) {
        self.occupied_tabs
            .retain(|(_, holder, confirm_only)| !(holder == thread_id && *confirm_only));
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn validate_and_advance(
        &mut self,
        db: &crate::store::Store,
        thread_row: i64,
        call_idx: usize,
        name: &str,
        args: &Value,
        receiver: Option<&crate::store::taints::Receiver>,
        web_intent: Option<&crate::host::web_intent::Intent>,
        requested_create_allowed: bool,
        cruise: &mut Option<crate::host::cruise::PreflightCruise>,
    ) -> Result<(), String> {
        if !tools::is_browser_tool(name) {
            tools::validate_deterministic_args_with_caps(name, args, self.peer_caps.as_ref())?;
            // Share same-thread lock (`Drain` / pending), local-tool pending capacity,
            // `thread_recall` cursor existence, and cruise consumption with runtime
            // (`calls::enqueue` — `R18-P1-01`, `R18-P1-03`, `R19-P1-04`, `R19-P1-05`).
            if library::Read::is_enqueued_tool(name) {
                if self.thread_busy {
                    return Err("本对话已有操作等待处理，请先完成或停止。".into());
                }
                if self.local_pending_count >= calls::MAX_ACTIVE {
                    return Err("等待本机确认的任务过多，请先完成或停止。".into());
                }
                if name == "thread_recall" {
                    db.validate_recall_cursor(thread_row, args)?;
                    if let Some(c) = cruise.as_mut()
                        && let Some(tier) = calls::local_automatic_tier(library::Read::Current)
                    {
                        let _ = c.try_consume(tier, None, None);
                    }
                }
                // Execute EVERY non-Fleet local library read/write (`skill_install`,
                // `record_experience`, `use_skill`, `search_knowledge`, `search_threads`,
                // `thread_recall`, `browser_sources`, and all 8 `Evidence` tools) through
                // exact production `Read::run` inside `SAVEPOINT preflight_batch` so
                // duplicate bodies/names, missing skills, receiver-filtered searches,
                // artifact provenance, and 64KiB/512KiB response ceilings match runtime
                // with ZERO persisted writes (`R23-P0-02`, `R23-P1-01`, `R23-P1-02`, `R23-P1-06`).
                if !super::fleet::is_command(name)
                    && let Some((read, _, _)) = library::Read::parse(name, args)?
                    && !matches!(read, library::Read::Fleet)
                {
                    let _ = read.run(db, &self.thread, args, receiver, 0)?;
                }
            }
            return Ok(());
        }
        if self.thread_busy {
            return Err("本对话已有操作等待处理，请先完成或停止。".into());
        }
        if self.browser_pending_count >= calls::MAX_ACTIVE {
            return Err("已有浏览器操作等待处理，请先完成或停止。".into());
        }
        if self.outbound_blocked {
            return Err("此页面属于外部助手任务，请重新选择。".into());
        }
        // User-requested direct navigation via `open_requested` bypasses the catalog (`host.rs:1779`).
        if name == "create_tab"
            && let Some(target) = web_intent.and_then(|i| i.target.as_ref())
        {
            if !requested_create_allowed || args != &json!({"url": target.address()}) {
                return Err("请重新核对打开目标。".into());
            }
            self.chrome_live_tabs = self.chrome_live_tabs.saturating_add(1);
            let origin = url::Url::parse(target.address())
                .ok()
                .map(|u| u.origin().ascii_serialization())
                .unwrap_or_else(|| target.address().to_owned());
            db.simulate_observation_preflight(thread_row, call_idx, None, None, &origin, false)?;
            return Ok(());
        }
        tools::validate_deterministic_args_with_caps(name, args, self.peer_caps.as_ref())?;
        let tab = args.get("tabId").and_then(Value::as_u64);
        if name != "list_tabs"
            && name != "create_tab"
            && tab.is_some_and(|tid| {
                self.permanently_closed_tabs.contains(&tid) || self.navigated_tabs.contains(&tid)
            })
        {
            return Err(
                "同批次前序关闭或导航操作已移除该标签页授权，请分轮重新列出标签页后再操作。".into(),
            );
        }
        if self.relisted {
            if name == "list_tabs" {
                return Ok(());
            }
            if name == "close_tab" {
                return Err(
                    "同批次 list_tabs 已清除任务临时标签页归属，无法在同批次继续关闭标签页。"
                        .into(),
                );
            }
            if name == "create_tab" {
                return Err(
                    "同批次 list_tabs 后目录与容量尚未核实，请分轮后再创建新标签页。".into(),
                );
            }
            if tools::requires_snapshot(name, args) {
                return Err(
                    "同批次前序页面操作已使该标签页快照失效，请分轮重新获取快照后再操作。".into(),
                );
            }
            // Any browser operation after `list_tabs` in the same batch depends on the
            // unresolved list result (tab membership, pin navigation key, saved download
            // reset, capability flags) and MUST wait for the next model round (`R17-P1-01`, `R17-P1-02`).
            return Err(
                "同批次 list_tabs 后的标签目录与状态尚未核实，请分轮后再操作标签页。".into(),
            );
        }
        if name == "list_tabs" {
            let effective_catalogs = self
                .catalog_capacity_used
                .saturating_sub(usize::from(self.had_existing_catalog));
            if effective_catalogs >= calls::MAX_ACTIVE {
                return Err("当前打开的浏览器列表过多，请先结束其他任务。".into());
            }
            let req = tools::Request::new(self.catalog.as_ref(), "list_tabs", args.clone())?;
            if let Some(c) = cruise.as_mut()
                && let Some(rule) = calls::automatic_rule(&req)
            {
                let _ = c.try_consume_rule(rule.tier, rule.single_site_only, None, None);
            }
            self.relisted = true;
            self.catalog = None;
            self.navigated_tabs.clear();
            // Never clear `permanently_closed_tabs`: a closed tab cannot reappear on relist (`R16-P1-02`).
            self.invalidated_snapshot_tabs.clear();
            self.added_catalog_tabs = 0;
            self.added_claims = 0;
            self.created_origins.clear();
            return Ok(());
        }
        if name == "create_tab" {
            let Some(cat) = self
                .catalog
                .as_mut()
                .filter(|c| c.deadline > Instant::now())
            else {
                return Err("请先调用 list_tabs 确认当前标签页。".into());
            };
            if web_intent.and_then(|i| i.source.as_ref()).is_some() {
                return Err("请回到发送消息时的网页，重新核对目标。".into());
            }
            if web_intent.is_some_and(|i| i.goal == crate::host::web_intent::Goal::Current) {
                return Err("本次仅读取当前网页。".into());
            }
            let existing_claims = cat.tabs.values().filter(|t| t.claimed()).count();
            if cat
                .live_tab_count()
                .saturating_add(self.in_flight_creations)
                .saturating_add(self.added_catalog_tabs)
                >= tools::MAX_TABS
                || self.chrome_live_tabs >= tools::MAX_TABS
                || existing_claims.saturating_add(self.added_claims) >= tools::MAX_TASK_CLAIMS
            {
                return Err("临时标签已满，请检查已有页面。".into());
            }
            let exec_id = cat.execution.clone();
            let raw_url = args["url"].as_str().ok_or("浏览器工具参数无效，已拒绝。")?;
            let origin = if let Some(home) = tools::https_homepage_origin(raw_url) {
                home.to_owned()
            } else if self
                .peer_caps
                .as_ref()
                .is_some_and(|c| c.supports(protocol_v2::CAP_PARAM_NAV_V2))
            {
                protocol_v2::parse_controlled_nav_url(raw_url, true)?.origin
            } else {
                return Err("浏览器工具参数无效，已拒绝。".into());
            };
            if cat.tabs.values().any(|t| t.origin == origin) {
                let req = tools::Request::new_with_caps(
                    Some(cat),
                    self.peer_caps.as_ref(),
                    "create_tab",
                    args.clone(),
                )?;
                if req
                    .tab
                    .is_some_and(|tid| self.occupied_tabs.iter().any(|(t, _, _)| *t == tid))
                {
                    return Err("该标签页正在确认、执行或等待已停止操作的回执，请稍后重试。".into());
                }
                if let Some(c) = cruise.as_mut()
                    && let Some(rule) = calls::automatic_rule(&req)
                {
                    let _ = c.try_consume_rule(
                        rule.tier,
                        rule.single_site_only,
                        Some(origin.as_str()),
                        req.params["url"].as_str(),
                    );
                }
                if let Some(src) = req.tab {
                    if let Some(t) = cat.tabs.get_mut(&src) {
                        t.snapshot = None;
                    }
                    self.invalidated_snapshot_tabs.insert(src);
                }
            } else if self.created_origins.iter().any(|o| o == &origin) {
                if let Some(c) = cruise.as_mut() {
                    let target = format!("{origin}/");
                    let _ = c.try_consume_rule(
                        crate::host::cruise::Tier::Browser,
                        true,
                        Some(origin.as_str()),
                        Some(target.as_str()),
                    );
                }
            } else {
                return Err(
                    "只允许打开已确认标签的 HTTPS 站点首页，前序操作已移除或缺少同源标签页。"
                        .into(),
                );
            }
            // Track newly created tabs anonymously — never expose synthetic numeric IDs (`R16-P1-02`).
            self.added_catalog_tabs = self.added_catalog_tabs.saturating_add(1);
            self.added_claims = self.added_claims.saturating_add(1);
            self.chrome_live_tabs = self.chrome_live_tabs.saturating_add(1);
            self.created_origins.push(origin.clone());
            db.simulate_observation_preflight(
                thread_row,
                call_idx,
                Some(&exec_id),
                None,
                &origin,
                false,
            )?;
            return Ok(());
        }
        if tools::requires_snapshot(name, args)
            && tab.is_some_and(|tid| self.invalidated_snapshot_tabs.contains(&tid))
        {
            return Err(
                "同批次前序页面操作已使该标签页快照失效，请分轮重新获取快照后再操作。".into(),
            );
        }
        let mut params = args.clone();
        if matches!(name, "screenshot" | "analyze_image") {
            let (model, base) = receiver
                .map(|r| (r.model.as_str(), r.normalized_base.as_str()))
                .unwrap_or(("preflight", "http://127.0.0.1:11434/v1"));
            params["__receiver"] = json!([model, base]);
        }
        let req = tools::Request::new_with_caps(
            self.catalog.as_ref(),
            self.peer_caps.as_ref(),
            name,
            params,
        )?;
        if req.tab.is_some_and(|tid| self.is_tab_occupied(tid)) {
            return Err("该标签页正在确认、执行或等待已停止操作的回执，请稍后重试。".into());
        }
        if let Some(source) = web_intent.and_then(|i| i.source.as_ref())
            && req.navigation_key.as_ref() != Some(source)
        {
            return Err("请回到发送消息时的网页，重新核对目标。".into());
        }
        if web_intent.is_some_and(|i| i.goal == crate::host::web_intent::Goal::Current)
            && !(req.name == "get_page_text" && req.params.get("review_comparison").is_none())
        {
            return Err("本次仅读取当前网页。".into());
        }
        // Enforce existing site-memory restrictions (freezes, read/action thresholds,
        // repeated-locator failures) identically to `Calls::enqueue` (`R17-P1-04`).
        let source_origin = req
            .tab
            .and_then(|tid| self.catalog.as_ref()?.tabs.get(&tid))
            .map(|t| (t.origin.clone(), t.isolated_controls));
        if let Some((ref origin, isolated_controls)) = source_origin {
            self.memory
                .check(&self.thread, origin, &req, isolated_controls)?;
        }
        // Enforce `Tier::Protocol` authorization for `open_mailto` and simulate cruise
        // consumption across siblings without mutating the live grant (`R17-P1-03`).
        let cruise_target = match req.name {
            "create_tab" => req.params["url"].as_str(),
            "navigate" if !req.mailto() => req.params["target_url"].as_str(),
            _ => None,
        };
        let protocol_permitted = cruise
            .as_ref()
            .is_some_and(|c| c.permits_protocol(source_origin.as_ref().map(|(o, _)| o.as_str())));
        let _cruise_granted = cruise.as_mut().is_some_and(|c| {
            calls::automatic_rule(&req).is_some_and(|rule| {
                c.try_consume_rule(
                    rule.tier,
                    rule.single_site_only,
                    source_origin.as_ref().map(|(o, _)| o.as_str()),
                    cruise_target,
                )
            })
        });
        if req.mailto() && !protocol_permitted {
            return Err("仅在桌面端批准「巡航+协议」后可使用邮件链接。".into());
        }
        let opens_article = name == "navigate" && args["open_article"] == true;
        if opens_article {
            let catalog_live = self
                .catalog
                .as_ref()
                .map_or(0, tools::Catalog::live_tab_count);
            if catalog_live
                .saturating_add(self.in_flight_creations)
                .saturating_add(self.added_catalog_tabs)
                >= tools::MAX_TABS
                || self.chrome_live_tabs >= tools::MAX_TABS
            {
                return Err("临时标签已满，请检查已有页面。".into());
            }
        }
        if name == "get_page_text" {
            let exec_id = self.catalog.as_ref().map(|c| c.execution.as_str());
            let page_origin = source_origin
                .as_ref()
                .map(|(o, _)| o.as_str())
                .unwrap_or("https://preflight.invalid");
            db.simulate_observation_preflight(
                thread_row,
                call_idx,
                exec_id,
                req.tab,
                page_origin,
                true,
            )?;
        }
        if let Some(tid) = req.tab {
            self.invalidated_snapshot_tabs.insert(tid);
            if let Some(cat) = self.catalog.as_mut() {
                if let Some(t) = cat.tabs.get_mut(&tid) {
                    t.snapshot = None;
                    // Runtime `browser_download` replaces the tab's single most-recent
                    // `saved` record (`R17-P1-02`).
                    if name == "browser_download"
                        && let Some(filename) = args["filenameHint"].as_str()
                    {
                        t.simulate_download(filename);
                    }
                }
                if name == "close_tab" {
                    let exec_id = Some(cat.execution.as_str());
                    db.simulate_close_observation_preflight(thread_row, exec_id, tid)?;
                    self.memory.thaw(&self.thread, tid);
                    cat.tabs.remove(&tid);
                    self.permanently_closed_tabs.insert(tid);
                    self.chrome_live_tabs = self.chrome_live_tabs.saturating_sub(1);
                } else if matches!(name, "navigate" | "activate_link")
                    || (name == "press_key" && args["key"] == "Enter")
                {
                    self.memory.thaw(&self.thread, tid);
                    cat.tabs.remove(&tid);
                    self.navigated_tabs.insert(tid);
                    if opens_article {
                        self.chrome_live_tabs = self.chrome_live_tabs.saturating_add(1);
                    }
                }
            }
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Eq, PartialEq, Debug)]
pub(in crate::host) enum Decision {
    Denied,
    Dispatched,
}
pub(in crate::host) type DecisionLatch = std::sync::Arc<std::sync::OnceLock<Decision>>;

struct External {
    name: String,
    decision: DecisionLatch,
}
mod library;
mod site;
pub(super) fn local_tools() -> Vec<Value> {
    library::Read::definitions()
}
#[cfg(test)]
mod phase1b_tests;
#[cfg(test)]
mod tests;
mod tools;
#[cfg(test)]
pub(super) use tools::validate_deterministic_args;

use cmspark_lease::{Error, Holder, Registry, State};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::time::{Duration, Instant};

const RECONNECT_TTL: Duration = Duration::from_secs(60);

struct WorkerControl {
    peer: u64,
    parent: String,
    revision: u64,
    handback_once: Option<super::fleet::HandbackOnce>,
}

pub(super) struct Reconnect {
    pub peer: u64,
    pub nonce: uuid::Uuid,
    pub parent: String,
    pub since: Instant,
    pub request: Value,
    pub _window: gpui_kit::Subscription,
    pub _visibility: gpui_kit::Subscription,
    pub _answer: gpui_kit::Task<()>,
}

impl Reconnect {
    fn denied(self) -> (u64, Value) {
        let mut response = error("WORKER_NOT_OWNED");
        response["request_type"] = self.request["type"].clone();
        if let Some(id) = self.request.get("id") {
            response["id"] = id.clone();
        }
        (self.peer, response)
    }
}

type Events = Vec<(u64, Value)>;

pub(super) fn tools() -> Vec<Value> {
    tools::definitions()
}

#[derive(Clone, Copy, Eq, PartialEq)]
enum Surface {
    Panel,
    Tray,
    Summoner,
}

impl Surface {
    fn holder(self) -> Holder {
        match self {
            Self::Panel | Self::Tray => Holder::Panel,
            Self::Summoner => Holder::Overlay,
        }
    }
}

struct Client {
    surface: Surface,
    instance: String,
}

#[derive(Default)]
pub(super) struct Browser {
    peers: BTreeMap<u64, Client>,
    registry: Registry,
    overlay_owner: Option<String>,
    calls: calls::Calls,
    site: site::Settings,
    // A grant outlives the last token, but never the issuing socket or the
    // parent lease. Looking up the child alone must not bypass that lease.
    workers: BTreeMap<String, WorkerControl>,
    single_tab_grants: BTreeMap<String, protocol_v2::SingleTabGrant>,
    pub(super) reconnect: Option<Reconnect>,
}

fn name(holder: Holder) -> &'static str {
    match holder {
        Holder::Panel => "panel",
        Holder::Overlay => "overlay",
    }
}

fn state_value(s: &State) -> Value {
    json!({"thread_id":s.thread_id, "holder":name(s.holder), "rev":s.rev})
}

fn notification(s: &State) -> Value {
    let mut msg = state_value(s);
    msg["type"] = json!("composer.lease");
    msg
}

fn error(code: &str) -> Value {
    json!({"type":"error", "error":code, "error_code":code})
}

fn lease_error(err: Error) -> Value {
    match err {
        Error::EmptyThread => error("INVALID_THREAD_ID"),
        Error::RevisionExhausted => error("LEASE_REV_EXHAUSTED"),
        Error::RevisionMismatch(state) => {
            let mut msg = state_value(&state);
            msg["type"] = json!("composer.lease.error");
            msg["error"] = json!("LEASE_REV_MISMATCH");
            msg["error_code"] = json!("LEASE_REV_MISMATCH");
            msg
        }
    }
}

fn valid_thread(id: &str) -> bool {
    !id.is_empty() && id.len() <= 128 && id.trim() == id && !id.contains(char::is_control)
}

impl Browser {
    pub(super) fn new() -> Self {
        Self::default()
    }

    /// The transport assigns a unique peer and instance id *after* authentication.
    /// Never update the owner of a pending operation using client-supplied fields.
    pub(super) fn connect(&mut self, peer: u64, surface: &str, client_instance_id: &str) {
        let surface = match surface {
            "panel" => Surface::Panel,
            "tray" => Surface::Tray,
            "summoner" => Surface::Summoner,
            _ => return,
        };
        if !client_instance_id.is_empty() {
            self.peers.entry(peer).or_insert_with(|| Client {
                surface,
                instance: client_instance_id.into(),
            });
        }
    }

    /// Transport-authenticated instance ID for `peer`, used to scope browser-local
    /// `OutcomeUnknown` recovery tab IDs strictly to their originating profile (`R46-P1-09`).
    pub(super) fn peer_instance(&self, peer: u64) -> Option<&str> {
        self.peers
            .get(&peer)
            .map(|c| c.instance.as_str())
            .filter(|s| !s.is_empty())
    }

    pub(super) fn disconnect(&mut self, peer: u64) -> Events {
        let Some(client) = self.peers.remove(&peer) else {
            return vec![];
        };
        self.reconnect.take_if(|r| r.peer == peer);
        self.workers.retain(|_, grant| grant.peer != peer);
        self.single_tab_grants.retain(|_, g| g.peer != peer);
        self.site.disconnect(peer);
        self.calls.disconnect(peer);
        if !self.owns_overlay(&client) || self.peers.values().any(|p| self.owns_overlay(p)) {
            return vec![];
        }
        let mut events = vec![];
        let _ = self.release_overlay(&mut events);
        events
    }

    fn owns_overlay(&self, client: &Client) -> bool {
        client.surface == Surface::Summoner && self.overlay_owner.as_ref() == Some(&client.instance)
    }

    pub(super) fn panel_surface(&self, peer: u64) -> bool {
        self.peers
            .get(&peer)
            .is_some_and(|c| c.surface == Surface::Panel)
    }

    pub(super) fn project_surface(&self, peer: u64) -> bool {
        self.peers
            .get(&peer)
            .is_some_and(|client| matches!(client.surface, Surface::Panel | Surface::Summoner))
    }

    pub(super) fn unique_panel(&self, peer: u64) -> bool {
        self.panel_surface(peer)
            && self
                .peers
                .iter()
                .all(|(&other, c)| other == peer || c.surface != Surface::Panel)
    }

    pub(super) fn cancel_reconnect(&mut self) -> Events {
        self.reconnect
            .take()
            .map(Reconnect::denied)
            .into_iter()
            .collect()
    }

    pub(super) fn expire_reconnect(&mut self) -> Events {
        if self
            .reconnect
            .as_ref()
            .is_some_and(|r| r.since.elapsed() >= RECONNECT_TTL || !self.unique_panel(r.peer))
        {
            return self.cancel_reconnect();
        }
        vec![]
    }

    pub(super) fn orphaned(&self, worker: &str) -> bool {
        !self.workers.contains_key(worker)
    }

    pub(super) fn track_worker(&mut self, worker: &str, parent: &str, peer: u64) {
        if let Some(revision) = self.revision(parent)
            && self.project_surface(peer)
            && self.gate(peer, parent).is_ok()
        {
            self.workers.insert(
                worker.to_owned(),
                WorkerControl {
                    peer,
                    parent: parent.to_owned(),
                    revision,
                    handback_once: None,
                },
            );
        }
    }

    pub(super) fn controls_worker(&self, worker: &str, peer: u64) -> bool {
        self.workers.get(worker).is_some_and(|grant| {
            grant.peer == peer
                && self.revision(&grant.parent) == Some(grant.revision)
                && self.gate(peer, &grant.parent).is_ok()
        })
    }

    pub(super) fn forget_parent_grants(&mut self, parent: &str) {
        self.workers.retain(|_, grant| grant.parent != parent);
    }
    pub(super) fn forget_worker(&mut self, worker: &str) {
        self.workers.remove(worker);
    }

    pub(super) fn allow_handback_once(
        &mut self,
        worker: &str,
        peer: u64,
        parent: &str,
        grant: super::fleet::HandbackOnce,
    ) -> bool {
        if self.controls_worker(worker, peer)
            && let Some(control) = self.workers.get_mut(worker)
            && control.parent == parent
        {
            control.handback_once = Some(grant);
            return true;
        }
        false
    }

    pub(super) fn take_handback_once(
        &mut self,
        worker: &str,
        peer: u64,
        parent: &str,
    ) -> Option<super::fleet::HandbackOnce> {
        if !self.controls_worker(worker, peer) {
            return None;
        }
        let control = self.workers.get_mut(worker)?;
        if control.parent != parent {
            return None;
        }
        control.handback_once.take()
    }

    pub(super) fn revoke_handbacks(&mut self) {
        for control in self.workers.values_mut() {
            control.handback_once = None;
        }
    }

    pub(super) fn offer_handback(
        &mut self,
        op: &std::sync::Arc<std::sync::atomic::AtomicI64>,
        receiver: &crate::store::taints::Receiver,
    ) {
        self.calls.offer_handback(op, receiver);
    }

    pub(super) fn prepared_handback(
        &mut self,
        frames: &Events,
        peer: u64,
        parent: &str,
        worker: &str,
    ) -> Option<super::fleet::Command> {
        let [(target, frame)] = frames.as_slice() else {
            return None;
        };
        if *target != peer || frame["type"] != "security.confirmation.request" {
            return None;
        }
        self.calls
            .prepared_handback(frame["confirmation_id"].as_str()?, peer, parent, worker)
    }

    #[cfg(test)]
    pub(crate) fn pending_confirmation_id_for_test(&self) -> Option<(String, String)> {
        self.calls.pending_confirmation_id_for_test()
    }

    pub(super) fn revision(&self, thread: &str) -> Option<u64> {
        self.registry.get(thread).ok().map(|state| state.rev)
    }
    pub(super) fn gate(&self, peer: u64, thread: &str) -> Result<(), Value> {
        let client = self
            .peers
            .get(&peer)
            .ok_or_else(|| error("PEER_NOT_CONNECTED"))?;
        if !valid_thread(thread) {
            return Err(error("INVALID_THREAD_ID"));
        }
        let state = self.registry.get(thread).map_err(lease_error)?;
        if client.surface == Surface::Summoner
            && (state.holder != Holder::Overlay || !self.owns_overlay(client))
        {
            return Err(error("OVERLAY_THREAD_MISMATCH"));
        }
        if state.holder != client.surface.holder() {
            return Err(json!({"type":"chat.error", "thread_id":thread,
                "error":"OVERLAY_STANDBY: composer is on the other surface",
                "data":{"error_code":"OVERLAY_STANDBY","holder":name(state.holder)}}));
        }
        Ok(())
    }

    fn changed(&mut self, state: &State, except: Option<u64>, events: &mut Events) {
        self.workers
            .retain(|_, grant| grant.parent != state.thread_id);
        if self
            .reconnect
            .as_ref()
            .is_some_and(|r| r.parent == state.thread_id)
        {
            events.extend(self.cancel_reconnect());
        }
        events.extend(self.stop(&state.thread_id));
        let msg = notification(state);
        events.extend(
            self.peers
                .keys()
                .filter(|&&id| Some(id) != except)
                .map(|&id| (id, msg.clone())),
        );
    }

    fn release_overlay(&mut self, events: &mut Events) -> Result<Value, Value> {
        let released = self
            .registry
            .release_all_overlay(None)
            .map_err(lease_error)?;
        self.overlay_owner = None;
        if let Some(state) = &released {
            self.changed(state, None, events);
        }
        Ok(
            json!({"type":"composer.lease.released", "released":released.iter().map(state_value).collect::<Vec<_>>()}),
        )
    }

    fn composer(
        &mut self,
        peer: u64,
        kind: &str,
        msg: &Value,
        events: &mut Events,
    ) -> Result<Value, Value> {
        let client = &self.peers[&peer];
        if kind == "composer.lease.release_overlay" {
            if client.surface == Surface::Summoner
                && !self.owns_overlay(client)
                && self.overlay_owner.is_some()
            {
                return Err(error("OVERLAY_THREAD_MISMATCH"));
            }
            return self.release_overlay(events);
        }
        let id = msg["thread_id"]
            .as_str()
            .filter(|id| valid_thread(id))
            .ok_or_else(|| error("INVALID_THREAD_ID"))?;
        let current = self.registry.get(id).map_err(lease_error)?;
        if kind == "composer.lease.get" {
            return Ok(notification(&current));
        }
        let rev = msg["rev"]
            .as_u64()
            .ok_or_else(|| error("LEASE_REV_REQUIRED"))?;
        let holder = client.surface.holder();
        if holder == Holder::Overlay && self.overlay_owner.is_some() && !self.owns_overlay(client) {
            return Err(error("OVERLAY_THREAD_MISMATCH"));
        }
        let change = match kind {
            "composer.lease.claim" if msg["holder"] == name(holder) => {
                self.registry.claim(id, holder, rev)
            }
            "composer.lease.claim" => return Err(error("LEASE_HOLDER_SURFACE_MISMATCH")),
            "composer.lease.release"
                if holder == Holder::Overlay && current.holder != Holder::Overlay =>
            {
                return Err(error("OVERLAY_THREAD_MISMATCH"));
            }
            "composer.lease.release" => self.registry.release(id, rev),
            _ => return Err(error("UNSUPPORTED_LEASE_METHOD")),
        }
        .map_err(lease_error)?;
        if change.state.holder == Holder::Overlay {
            self.overlay_owner = Some(client.instance.clone());
        } else if current.holder == Holder::Overlay {
            self.overlay_owner = None;
        }
        self.changed(&change.state, Some(peer), events);
        if let Some(state) = &change.released {
            self.changed(state, None, events);
        }
        let mut response = notification(&change.state);
        if kind == "composer.lease.claim" {
            response["released_siblings"] =
                json!(change.released.iter().map(state_value).collect::<Vec<_>>());
        }
        Ok(response)
    }

    #[cfg(test)]
    pub(super) fn handle(&mut self, peer: u64, msg: &Value) -> Events {
        self.handle_with_store(peer, msg, None)
    }
    /// Directly deliver a frame to `Calls::handle_with_store` without a preceding
    /// `Calls::tick()` sweep so tests can deterministically exercise the
    /// Execute-to-Drain timing gap (`R26-P1-02`, `R27-P2-01`).
    #[cfg(test)]
    pub(super) fn handle_without_tick_for_test(
        &mut self,
        peer: u64,
        msg: &Value,
        db: Option<&crate::store::Store>,
    ) -> Events {
        let Some(client) = self.peers.get(&peer) else {
            return vec![];
        };
        if client.surface != Surface::Panel {
            return vec![];
        }
        let kind = msg["type"].as_str().unwrap_or("");
        self.calls.handle_with_store(peer, kind, msg, db)
    }
    pub(super) fn handle_with_store(
        &mut self,
        peer: u64,
        msg: &Value,
        db: Option<&crate::store::Store>,
    ) -> Events {
        let Some(client) = self.peers.get(&peer) else {
            return vec![];
        };
        let kind = msg["type"].as_str().unwrap_or("");
        // The route signals worker cancellation before acknowledging an
        // explicit stop. A fast worker may already have dropped its receiver.
        // Consume only this refusal before reaping closed receivers, never an
        // approval. Calls::handle still checks the peer and confirmation id.
        if client.surface == Surface::Panel
            && kind == "security.confirmation.response"
            && msg["stop_thread"] == true
        {
            let mut events = self.calls.handle_with_store(peer, kind, msg, db);
            events.extend(self.calls.tick());
            return events;
        }
        let mut events = self.calls.tick();
        if client.surface == Surface::Panel && !self.unique_panel(peer) {
            events.extend(self.calls.cancel_outbound());
        }
        if kind.starts_with("composer.lease.") {
            let mut reply = self
                .composer(peer, kind, msg, &mut events)
                .unwrap_or_else(|v| v);
            if let Some(id) = msg["id"].as_str().filter(|s| s.len() <= 128) {
                reply["id"] = json!(id);
            }
            events.push((peer, reply));
        } else if client.surface == Surface::Panel {
            if kind == "tab.navigated"
                && msg["outbound_only"] != true
                && let Some(tab) = msg["tabId"].as_u64()
            {
                events.extend(self.site.navigated(peer, tab));
            }
            events.extend(self.calls.handle_with_store(peer, kind, msg, db));
        }
        events
    }

    pub(super) fn take_approved(&mut self) -> Option<super::fleet::Command> {
        self.calls.approved.take()
    }
    pub(super) fn confirm_target(&self, peer: u64, msg: &Value) -> Option<(&str, &'static str)> {
        self.calls.confirm_target(peer, msg)
    }
    pub(super) fn busy_for(&self, thread: &str) -> bool {
        self.calls.busy_for(thread)
    }
    pub(super) fn stop_target(&self, peer: u64, msg: &Value) -> Option<&str> {
        self.calls.stop_target(peer, msg)
    }

    #[cfg(test)]
    pub(super) fn negotiate_capabilities(
        &mut self,
        peer: u64,
        msg: &Value,
    ) -> Result<Value, String> {
        self.negotiate_capabilities_with_events(peer, msg)
            .map(|(reply, _)| reply)
    }

    pub(super) fn negotiate_capabilities_with_events(
        &mut self,
        peer: u64,
        msg: &Value,
    ) -> Result<(Value, Events), String> {
        if !self.peers.contains_key(&peer) {
            return Err("PEER_NOT_CONNECTED".into());
        }
        let client_caps = protocol_v2::parse_client_capabilities(msg)?;
        let negotiated = protocol_v2::PeerCapabilities::negotiate(&client_caps);
        let reply = protocol_v2::capabilities_ok_reply(&negotiated);
        let mut cancelled = self.calls.set_peer_caps(peer, negotiated);
        if !self.peer_supports_v2(peer, protocol_v2::CAP_SINGLE_TAB_AUTH_V2) {
            let revoked_threads: Vec<String> = self
                .single_tab_grants
                .iter()
                .filter(|(_, grant)| grant.peer == peer)
                .map(|(thread, _)| thread.clone())
                .collect();
            for thread in revoked_threads {
                self.single_tab_grants.remove(&thread);
                cancelled.extend(self.calls.drop_thread_catalog(peer, &thread));
            }
        }
        Ok((reply, cancelled))
    }

    pub(super) fn peer_supports_v2(&self, peer: u64, cap: &str) -> bool {
        self.calls
            .peer_caps(peer)
            .is_some_and(|caps| caps.supports(cap))
    }

    pub(super) fn tools_for_peer(&self, peer: u64) -> Vec<Value> {
        tools::definitions_for_caps(self.calls.peer_caps(peer))
    }

    pub(super) fn authorize_single_tab(
        &mut self,
        peer: u64,
        thread: &str,
        msg: &Value,
    ) -> Result<Value, String> {
        if !self.panel_surface(peer) || self.gate(peer, thread).is_err() {
            return Err("请从持有当前对话编辑权的已配对 Chrome 侧栏发起单标签授权。".into());
        }
        if !self.peer_supports_v2(peer, protocol_v2::CAP_SINGLE_TAB_AUTH_V2) {
            return Err("当前扩展版本不支持单标签授权，请更新扩展。".into());
        }
        let grant = protocol_v2::SingleTabGrant::parse(peer, msg)?;
        let reply = json!({
            "type": "browser.tab.authorized",
            "thread_id": thread,
            "tab_id": grant.tab_id,
            "origin": grant.origin,
            "display_url": grant.display_url,
        });
        self.calls.seed_single_tab_catalog(peer, thread, &grant);
        self.single_tab_grants.insert(thread.to_owned(), grant);
        Ok(reply)
    }

    pub(super) fn single_tab_grant_info(
        &self,
        peer: u64,
        thread: &str,
    ) -> Option<(u64, String, String)> {
        if !self.peer_supports_v2(peer, protocol_v2::CAP_SINGLE_TAB_AUTH_V2) {
            return None;
        }
        let now = Instant::now();
        let g = self.single_tab_grants.get(thread)?;
        if g.is_live(peer, now) && self.calls.catalog_has_tab(peer, thread, g.tab_id) {
            Some((g.tab_id, g.origin.clone(), g.display_url.clone()))
        } else {
            None
        }
    }

    pub(super) fn has_live_single_tab_grant(&self, peer: u64, thread: &str) -> bool {
        self.single_tab_grant_info(peer, thread).is_some()
    }

    #[cfg(test)]
    pub(super) fn set_pending_receiver_for_test(
        &mut self,
        thread: &str,
        receiver: crate::store::taints::Receiver,
        display_url: Option<String>,
        preview: Option<String>,
    ) {
        self.calls
            .set_pending_receiver_for_test(thread, receiver, display_url, preview);
    }

    pub(super) fn pending_confirmations(
        &self,
        thread: Option<&str>,
    ) -> Vec<PendingConfirmationView> {
        self.calls.pending_confirmations(thread)
    }

    #[cfg(test)]
    pub(super) fn resolve_desktop_confirmation(
        &mut self,
        confirmation_id: &str,
        approved: bool,
        stop_thread: bool,
        db: Option<&crate::store::Store>,
    ) -> (Events, Option<String>) {
        self.resolve_desktop_choice(confirmation_id, approved, stop_thread, false, db)
    }

    pub(super) fn resolve_desktop_choice(
        &mut self,
        confirmation_id: &str,
        approved: bool,
        stop_thread: bool,
        reads: bool,
        db: Option<&crate::store::Store>,
    ) -> (Events, Option<String>) {
        self.calls
            .resolve_desktop_confirmation(confirmation_id, approved, stop_thread, reads, db)
    }

    pub(super) fn stop(&mut self, thread: &str) -> Events {
        self.single_tab_grants.remove(thread);
        self.calls.stop(thread)
    }

    // Only the native window can be an overlay. Wire peers start at one and
    // cannot set their surface through a message field.
    pub(super) fn take_overlay(&mut self, thread: &str) -> Result<Events, String> {
        let rev = self.registry.get(thread).map_err(|_| "对话不可用")?.rev;
        self.connect(0, "summoner", "native");
        let mut events = vec![];
        self.composer(
            0,
            "composer.lease.claim",
            &json!({"thread_id":thread,"holder":"overlay","rev":rev}),
            &mut events,
        )
        .map_err(|_| "暂时无法切换到浮窗")?;
        Ok(events)
    }
    pub(super) fn in_overlay(&self, thread: &str) -> bool {
        self.gate(0, thread).is_ok()
    }
    pub(super) fn list_locks(&self, peer: u64) -> Value {
        self.calls.fleet(peer)["locks"].take()
    }
    pub(super) fn busy(&self) -> bool {
        self.calls.busy()
    }
    pub(super) fn tick(&mut self) -> Events {
        let mut events = self.calls.tick();
        events.extend(self.site.expire());
        events.extend(self.expire_reconnect());
        events
    }

    #[cfg(test)]
    pub(super) fn dispatch(
        &mut self,
        peer: u64,
        thread: &str,
        tool_name: &str,
        args: Value,
    ) -> Result<calls::Dispatch, String> {
        self.dispatch_scoped(peer, thread, tool_name, args, None)
    }
    pub(super) fn prepare_page_reads(&mut self, frames: &mut Events, reads: &PageReads) {
        self.calls.prepare_page_reads(frames, reads)
    }
    pub(super) fn mark_inline_review(&self, frames: &mut Events) {
        self.calls.mark_inline_review(frames);
    }
    pub(super) fn open_requested(
        &mut self,
        peer: u64,
        thread: &str,
        target: &super::web_intent::Target,
    ) -> Result<calls::Dispatch, String> {
        if !self.panel_surface(peer) || self.gate(peer, thread).is_err() {
            return Err("请从持有当前对话编辑权的已配对 Chrome 侧栏发起浏览器任务。".into());
        }
        self.calls.open_requested(peer, thread, target)
    }
    #[cfg(test)]
    pub(super) fn dispatch_scoped(
        &mut self,
        peer: u64,
        thread: &str,
        tool_name: &str,
        args: Value,
        authority: Option<super::cruise::Authority<'_>>,
    ) -> Result<calls::Dispatch, String> {
        self.dispatch_chat(peer, thread, tool_name, args, authority, None)
    }
    pub(super) fn dispatch_chat(
        &mut self,
        peer: u64,
        thread: &str,
        tool_name: &str,
        args: Value,
        authority: Option<super::cruise::Authority<'_>>,
        intent: Option<&super::web_intent::Intent>,
    ) -> Result<calls::Dispatch, String> {
        if self
            .peers
            .get(&peer)
            .is_none_or(|p| p.surface != Surface::Panel)
            || self.gate(peer, thread).is_err()
        {
            return Err("请从持有当前对话编辑权的已配对 Chrome 侧栏发起浏览器任务。".into());
        }
        self.calls
            .dispatch_scoped(peer, thread, tool_name, args, authority, intent)
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn attach_telemetry(
        &mut self,
        thread: &str,
        cancel: std::sync::Arc<std::sync::atomic::AtomicBool>,
        sent: std::sync::Arc<std::sync::atomic::AtomicBool>,
        op_id: std::sync::Arc<std::sync::atomic::AtomicI64>,
        active_clock: std::sync::Arc<crate::host::ActiveClock>,
        receiver: Option<crate::store::taints::Receiver>,
        dispatch_gate: Option<std::sync::Arc<std::sync::atomic::AtomicU8>>,
        stage_gate: Option<
            std::sync::Arc<std::sync::Mutex<std::sync::Arc<std::sync::atomic::AtomicU8>>>,
        >,
        terminal_outcome: std::sync::Arc<std::sync::atomic::AtomicU8>,
    ) {
        self.calls.attach_telemetry(
            thread,
            cancel,
            sent,
            op_id,
            active_clock,
            receiver,
            dispatch_gate,
            stage_gate,
            terminal_outcome,
        );
    }

    pub(super) fn attach_remote_notice(&mut self, thread: &str, notice: String) {
        self.calls.attach_remote_notice(thread, notice);
    }

    pub(super) fn revoke_pending_mailto(&mut self) -> Events {
        self.calls.revoke_pending_mailto()
    }

    pub(super) fn commit_prepared_frame(
        &mut self,
        call_id: &str,
    ) -> Result<(), (Option<i64>, &'static str)> {
        self.calls.commit_prepared_frame(call_id)
    }

    pub(super) fn abort_unsent_call(&mut self, call_id: &str, reason: &str) {
        self.calls.abort_unsent_call(call_id, reason);
    }

    pub(super) fn thread_for_call_id(&self, id: &str) -> Option<&str> {
        self.calls.thread_for_call_id(id)
    }
    #[cfg(test)]
    pub(crate) fn peer_created_tabs_len_for_test(&self, peer: u64) -> usize {
        self.calls.peer_created_tabs_len(peer)
    }

    #[cfg(test)]
    pub(crate) fn expire_drains_for_test(&mut self) {
        self.calls.expire_drains_for_test();
    }

    pub(super) fn in_flight_side_effect(&self, thread: &str) -> Option<&'static str> {
        self.calls.in_flight_side_effect(thread)
    }
    pub(super) fn preflight_state(&self, peer: Option<u64>, thread: &str) -> BrowserPreflightState {
        self.calls.preflight_state(peer, thread)
    }
}
