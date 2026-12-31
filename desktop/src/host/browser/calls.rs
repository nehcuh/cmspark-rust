use super::{
    Events, error,
    protocol_v2::{
        ActionClass, ApprovalCheck, ApprovalHandleStore, BoundApproval, CAP_ACTIVATE_LINK_V2,
        CAP_FOCUSED_ENTER_V2, CAP_PARTIAL_SNAPSHOT_V2, PeerCapabilities, SingleTabGrant,
    },
    tools::{
        ArticleTabOutcome, Catalog, CreationTabId, PageScope, Request, V2Stage,
        classify_article_tab_outcome, extract_creation_tab_id, has_explicit_unknown_flag,
        is_valid_enclosing_tool_result_frame, tab_id, validate_close_tab_receipt,
    },
};
use async_channel::{Receiver, Sender, bounded};
use chrono::Utc;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicI64, AtomicU8, Ordering},
    },
    time::{Duration, Instant},
};
use uuid::Uuid;

mod outbound;
mod page_reads;
pub(in crate::host) use page_reads::PageReads;
pub(super) const MAX_ACTIVE: usize = 32;
const EXECUTE: Duration = Duration::from_secs(15);
const DRAIN: Duration = Duration::from_secs(30);

type Reply = Result<Value, String>;
pub(in crate::host) type Dispatch = (Events, Receiver<Reply>);

enum Phase {
    Confirm(String),
    Execute,
    // No worker, preview, input, or other payload is retained after cancellation.
    Drain,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TabOpKind {
    CreateTab,
    OpenArticle,
    CloseTab(u64),
}

impl TabOpKind {
    fn is_creation(self) -> bool {
        matches!(self, Self::CreateTab | Self::OpenArticle)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TabCreationDisposition {
    /// Confirmed no live physical tab remains open in Chrome (non-dispatch,
    /// `TASK_TAB_NOT_STARTED`, or confirmed `TASK_TAB_ROLLED_BACK`).
    NoLiveTab { rolled_back_id: Option<u64> },
    /// A live physical tab was created or may remain open (`success: true`,
    /// `TASK_TAB_RETAINED`, `TASK_TAB_UNVERIFIED`, or any contradictory/uncertain receipt).
    MayHaveLiveTab { tab_id: Option<u64> },
}

struct Pending {
    peer: u64,
    thread: String,
    tab: Option<u64>,
    // Kind of physical tab operation (`create_tab`, `navigate(open_article=true)`,
    // or `close_tab(id)`), preserved across `Phase::Execute` and `Phase::Drain` so
    // capacity reconciliation works identically across Execute, expired Execute, and
    // Drain (`R23-P1-05`, `R23-P2-02`, `R24-P1-02`, `R24-P2-02`, `R26-P1-02`, `R26-P2-06`).
    tab_op: Option<TabOpKind>,
    // Tab IDs already known to exist on this peer at creation dispatch time so an
    // uncertain/corrupt receipt can NEVER deduplicate or roll back an unrelated
    // preexisting tab (`R24-P1-02`).
    preexisting_tabs: BTreeSet<u64>,
    // Live tab IDs observed by sibling `list_tabs` calls while this creation or
    // delayed `list_tabs` was in flight (`tab_id -> observed_seq`); reconciled into
    // `self.catalogs[&p.thread]` immediately after settlement so we neither misclassify
    // our own new tab as preexisting nor lose unrelated physical tab capacity (`R35-P1-03`, `R36-P1-05`).
    deferred_observed_tabs: BTreeMap<u64, u64>,
    // Tab IDs invalidated while this call was in flight; value is `true` iff the tab was
    // confirmed closed (`false` = navigated / `open_article` / force-released, still live) (`R22-P2-02`).
    invalidated: BTreeMap<u64, bool>,
    phase: Phase,
    start: Instant,
    start_seq: u64,
    deadline: Instant,
    work: Option<(Request, Sender<Reply>)>,
    cancel: Arc<AtomicBool>,
    sent: Arc<AtomicBool>,
    op_id: Arc<AtomicI64>,
    active_clock: Arc<crate::host::ActiveClock>,
    receiver: Option<crate::store::taints::Receiver>,
    dispatch_gate: Option<Arc<AtomicU8>>,
    stage_gate: Option<Arc<Mutex<Arc<AtomicU8>>>>,
    terminal_outcome: Arc<AtomicU8>,
    remote_notice: Option<String>,
    handback_offered: bool,
    page_offer: Option<page_reads::Offer>,
}

impl Pending {
    fn into_fleet(self, request: Request, reply: Sender<Reply>) -> super::super::fleet::Command {
        super::super::fleet::Command {
            thread: self.thread,
            peer: self.peer,
            tool: request.name,
            args: request.params,
            reply,
            cancel: self.cancel,
            sent: self.sent,
            op_id: self.op_id,
            active_clock: self.active_clock,
            dispatch_gate: self.dispatch_gate,
            terminal_outcome: self.terminal_outcome,
        }
    }

    fn local(&self) -> bool {
        // Drain has no work left, but still holds a real browser tab.
        self.work
            .as_ref()
            .is_some_and(|(req, _)| req.local.is_some())
    }

    fn expired(&self, now: Instant) -> bool {
        self.deadline <= now || self.work.as_ref().is_some_and(|(_, tx)| tx.is_closed())
    }

    fn matches(&self, peer: u64, confirm: bool) -> bool {
        self.peer == peer && matches!(self.phase, Phase::Confirm(_)) == confirm
    }

    fn lock(&self, now: Instant, ms: i64) -> Option<Value> {
        let state = match self.phase {
            Phase::Confirm(_) => "SOFT_RESERVED",
            Phase::Execute => "HARD_HELD",
            Phase::Drain => "FORCE_RELEASING",
        };
        let start = ms - now.saturating_duration_since(self.start).as_millis() as i64;
        let end = ms + self.deadline.saturating_duration_since(now).as_millis() as i64;
        Some(
            json!({"tab_id":self.tab?, "state":state, "holder_thread_id":self.thread,
            "renewed_at":start, "idle_deadline":end, "hard_max_deadline":end,"lease_expires_at":end}),
        )
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct PendingConfirmationView {
    pub can_combine_handback: bool,
    pub can_allow_page_reads: bool,
    pub material_handoff_step: Option<String>,
    pub(in crate::host) peer: u64,
    pub confirmation_id: String,
    pub thread: String,
    pub tool_name: &'static str,
    pub current_only: bool,
    pub action_class: ActionClass,
    pub display_url: Option<String>,
    pub receiver_label: Option<String>,
    pub preview: String,
    pub requires_image_review: bool,
    pub requires_takeover: bool,
}

#[derive(Default)]
pub(super) struct Calls {
    pub(super) memory: super::site::Memory,
    pub(super) approved: Option<super::super::fleet::Command>,
    pending: BTreeMap<String, Pending>,
    catalogs: BTreeMap<String, Catalog>,
    peer_caps: BTreeMap<u64, PeerCapabilities>,
    approvals: ApprovalHandleStore,
    // Recent verified tab creations per peer (`(seq, created_at, tab_id)`) so late `list_tabs`
    // receipts started before a sibling `create_tab`/`open_article` preserve capacity (`R21-P2-02`).
    peer_created_tabs: BTreeMap<u64, Vec<(u64, Instant, Option<u64>)>>,
    // Recent confirmed tab closes / rollbacks per peer (`(seq, at, tab_id)`) so a
    // stale late `list_tabs` cannot re-insert an already closed tab into sibling
    // catalogs (`R34-P1-05`).
    peer_closed_tabs: BTreeMap<u64, Vec<(u64, Instant, u64)>>,
    event_seq: u64,
}

pub(super) fn local_automatic_tier(
    read: super::library::Read,
) -> Option<crate::host::cruise::Tier> {
    matches!(read, super::library::Read::Current).then_some(crate::host::cruise::Tier::Full)
}

pub(super) fn classify_action_class(req: &Request) -> ActionClass {
    match req.name {
        "get_page_text" if req.params.get("review_comparison").is_none() => {
            ActionClass::ScrollAndRead
        }
        "list_tabs"
        | "get_visible_page_structure"
        | "get_interactive_snapshot"
        | "get_element_info"
        | "wait_for"
        | "scroll"
        | "scroll_to" => ActionClass::ScrollAndRead,
        "press_key" if matches!(req.params["key"].as_str(), Some("PageUp" | "PageDown")) => {
            ActionClass::ScrollAndRead
        }
        "press_key" => ActionClass::SubmitOrCommit,
        "navigate" if req.params["open_article"] == true || req.mailto() => {
            ActionClass::ExternalProtocolOrDownload
        }
        "navigate" if req.param_nav_v2 => ActionClass::NavigationNewUrl,
        "navigate" => ActionClass::SameOriginLinkFollow,
        "activate_link" => match &req.v2_stage {
            Some(V2Stage::ActivateLinkExecute {
                same_origin: true, ..
            }) => ActionClass::SameOriginLinkFollow,
            _ => ActionClass::NavigationNewUrl,
        },
        "create_tab" => ActionClass::NavigationNewUrl,
        "type" | "fill_form" | "select_option" => ActionClass::InputEdit,
        "click" => ActionClass::SubmitOrCommit,
        "browser_download" | "downloads_find" => ActionClass::ExternalProtocolOrDownload,
        // Per `docs/ROADMAP.md §3.3C`, `hover`, `dblclick`, `drag_and_drop`, `close_tab`,
        // and any unclassified action default-deny auto-cruise.
        "hover" | "dblclick" | "drag_and_drop" | "close_tab" => {
            ActionClass::UnclassifiedDenyAutoCruise
        }
        _ => ActionClass::UnclassifiedDenyAutoCruise,
    }
}

#[derive(Clone, Copy, Eq, PartialEq, Debug)]
pub(super) struct AutoCruiseRule {
    pub(super) tier: crate::host::cruise::Tier,
    pub(super) single_site_only: bool,
}

pub(super) fn automatic_rule(req: &Request) -> Option<AutoCruiseRule> {
    use crate::host::cruise::Tier::Browser;
    if req.capture.is_some() || req.v2_stage.is_some() {
        return None;
    }
    if let Some(read) = req.local {
        return local_automatic_tier(read).map(|tier| AutoCruiseRule {
            tier,
            single_site_only: false,
        });
    }
    match classify_action_class(req) {
        // Per `docs/ROADMAP.md §3.3C`:
        // - `ScrollAndRead` & already-authorized `SameOriginLinkFollow`: cruise-eligible (`Tier::Browser`).
        // - `NavigationNewUrl` (homepage `create_tab` only): optional SINGLE-SITE session grant ONLY
        //   (`sites.len() == 1`; NEVER unrestricted or multi-site).
        // - `InputEdit` (`type`, `fill_form`, `select_option`), `SubmitOrCommit` (`click`, focused `Enter`),
        //   `ExternalProtocolOrDownload` (`open_article`, `open_mailto`, downloads), &
        //   `UnclassifiedDenyAutoCruise` (`hover`, `dblclick`, `drag_and_drop`, `close_tab`):
        //   ALWAYS per-action confirmation (`None`) because DOM `input`/`change`/`click` listeners
        //   cannot be statically proven not to trigger submission or side effects.
        ActionClass::ScrollAndRead | ActionClass::SameOriginLinkFollow => Some(AutoCruiseRule {
            tier: Browser,
            single_site_only: false,
        }),
        ActionClass::NavigationNewUrl if req.name == "create_tab" && !req.param_nav_v2 => {
            Some(AutoCruiseRule {
                tier: Browser,
                single_site_only: true,
            })
        }
        ActionClass::NavigationNewUrl
        | ActionClass::InputEdit
        | ActionClass::SubmitOrCommit
        | ActionClass::ExternalProtocolOrDownload
        | ActionClass::UnclassifiedDenyAutoCruise => None,
    }
}

/// Shared physical tab disposition classifier aligned 1-to-1 with `Request::receipt`
/// (`has_explicit_unknown_flag`, `extract_creation_tab_id`, `classify_article_tab_outcome`,
/// and `classify_raw_receipt_for_tool`) so contradictory/uncertain receipts can never
/// release a tab reservation or spoof a preexisting tab ID (`R24-P1-02`, `R24-P2-02`,
/// `R27-P1-01`, `R27-P1-02`, `R29-P1-02`, `R29-P1-03`).
fn classify_tab_creation_disposition(
    msg: &Value,
    kind: TabOpKind,
    preexisting_tabs: &BTreeSet<u64>,
) -> TabCreationDisposition {
    let raw_result = &msg["result"];
    let agreed_id = match extract_creation_tab_id(raw_result) {
        CreationTabId::Conflict => {
            // Contradictory creation identities across root/`data`/`task_tab.target`
            // are unconditionally uncertain and retain an anonymous reservation (`R29-P1-03`).
            return TabCreationDisposition::MayHaveLiveTab { tab_id: None };
        }
        CreationTabId::Consistent(id) => Some(id),
        CreationTabId::None => None,
    };
    // A newly created tab can NEVER carry an ID that was already live before or
    // attributed to another creation; treat any colliding ID conservatively as anonymous (`None`).
    let trusted_new_id = agreed_id.filter(|cid| !preexisting_tabs.contains(cid));
    if !is_valid_enclosing_tool_result_frame(msg) || has_explicit_unknown_flag(raw_result) {
        return TabCreationDisposition::MayHaveLiveTab {
            tab_id: trusted_new_id,
        };
    }
    let is_article = matches!(kind, TabOpKind::OpenArticle);
    match classify_article_tab_outcome(raw_result, is_article) {
        ArticleTabOutcome::NotStarted => {
            return TabCreationDisposition::NoLiveTab {
                rolled_back_id: None,
            };
        }
        ArticleTabOutcome::RolledBack => {
            // A rollback claiming a preexisting or sibling-attributed tab ID is
            // contradictory/spoofed: preserve the tab AND retain an anonymous
            // uncertain creation reservation instead of releasing capacity (`R27-P1-02`, `R29-P1-01`).
            if agreed_id.is_some_and(|cid| preexisting_tabs.contains(&cid)) {
                return TabCreationDisposition::MayHaveLiveTab { tab_id: None };
            }
            return TabCreationDisposition::NoLiveTab {
                rolled_back_id: agreed_id,
            };
        }
        ArticleTabOutcome::InvalidOrUncertain => {
            // Exclusive path: recognized `TASK_TAB_*` codes (`TASK_TAB_RETAINED`,
            // `TASK_TAB_UNVERIFIED`, conflicting/nested codes, malformed sentinels)
            // MUST NOT fall through to `ProvenNotDispatched` (`R27-P1-01`, `R29-P1-02`).
            return TabCreationDisposition::MayHaveLiveTab {
                tab_id: trusted_new_id,
            };
        }
        ArticleTabOutcome::NotArticleOutcome => {}
    }
    let tool_name = if is_article {
        "navigate_article"
    } else {
        "create_tab"
    };
    if agreed_id.is_none()
        && crate::inference::classify_raw_receipt_for_tool(raw_result, Some(tool_name))
            == crate::inference::ReceiptClassification::ProvenNotDispatched
    {
        return TabCreationDisposition::NoLiveTab {
            rolled_back_id: None,
        };
    }
    TabCreationDisposition::MayHaveLiveTab {
        tab_id: trusted_new_id,
    }
}

fn receipt_confirms_close_tab(msg: &Value, closed_id: u64) -> bool {
    is_valid_enclosing_tool_result_frame(msg)
        && validate_close_tab_receipt(&msg["result"], closed_id)
}

fn tab_op_kind_for(req: &Request) -> Option<TabOpKind> {
    if req.name == "create_tab" {
        Some(TabOpKind::CreateTab)
    } else if req.name == "navigate" && req.params["open_article"] == true {
        Some(TabOpKind::OpenArticle)
    } else if req.name == "close_tab" {
        req.tab.map(TabOpKind::CloseTab)
    } else {
        None
    }
}

impl Calls {
    pub(super) fn set_peer_caps(&mut self, peer: u64, caps: PeerCapabilities) -> Events {
        let supports_partial = caps.supports(CAP_PARTIAL_SNAPSHOT_V2);
        self.peer_caps.insert(peer, caps);
        let dropped: Vec<String> = self
            .pending
            .iter_mut()
            .filter_map(|(id, p)| {
                if p.peer != peer || !matches!(p.phase, Phase::Confirm(_)) {
                    return None;
                }
                let (req, _) = p.work.as_mut()?;
                req.partial_snapshot_v2 = supports_partial;
                let missing = req
                    .required_v2_cap()
                    .is_some_and(|cap| !self.peer_caps.get(&peer).is_some_and(|c| c.supports(cap)));
                missing.then(|| id.clone())
            })
            .collect();
        let mut out = Vec::new();
        for id in dropped {
            if let Some(mut p) = self.pending.remove(&id) {
                if let Some((_, tx)) = p.work.take() {
                    let _ = tx.try_send(Err("扩展能力已变更，已取消待确认的 v2 操作。".into()));
                }
                out.push((
                    p.peer,
                    json!({
                        "type": "security.confirmation.resolved",
                        "confirmation_id": id,
                        "approved": false
                    }),
                ));
            }
        }
        out
    }
    pub(super) fn drop_thread_catalog(&mut self, peer: u64, thread: &str) -> Events {
        if self.catalogs.get(thread).is_some_and(|c| c.peer == peer) {
            self.catalogs.remove(thread);
        }
        // Cancel unsent confirmations bound to the revoked catalog while preserving
        // already-dispatched `Phase::Execute` writes so their receipt / `OutcomeUnknown`
        // lifecycle settles normally (`P1-10-01`).
        let dropped: Vec<String> = self
            .pending
            .iter()
            .filter(|(_, p)| {
                p.peer == peer
                    && p.thread == thread
                    && p.tab.is_some()
                    && matches!(p.phase, Phase::Confirm(_))
            })
            .map(|(id, _)| id.clone())
            .collect();
        let mut out = Vec::new();
        for id in dropped {
            if let Some(mut p) = self.pending.remove(&id) {
                if let Some((_, tx)) = p.work.take() {
                    let _ = tx.try_send(Err("单标签授权已失效，已取消待确认操作。".into()));
                }
                out.push((
                    p.peer,
                    json!({
                        "type": "security.confirmation.resolved",
                        "confirmation_id": id,
                        "approved": false
                    }),
                ));
            }
        }
        out
    }
    pub(super) fn peer_caps(&self, peer: u64) -> Option<&PeerCapabilities> {
        self.peer_caps.get(&peer)
    }
    pub(super) fn seed_single_tab_catalog(
        &mut self,
        peer: u64,
        thread: &str,
        grant: &SingleTabGrant,
    ) {
        self.catalogs
            .insert(thread.to_owned(), Catalog::from_single_tab(peer, grant));
    }
    pub(super) fn catalog_has_tab(&self, peer: u64, thread: &str, tab: u64) -> bool {
        let now = Instant::now();
        self.catalogs
            .get(thread)
            .is_some_and(|c| c.peer == peer && c.deadline > now && c.tabs.contains_key(&tab))
    }
    pub(super) fn pending_confirmations(
        &self,
        thread: Option<&str>,
    ) -> Vec<PendingConfirmationView> {
        let now = Instant::now();
        self.pending
            .iter()
            .filter_map(|(id, p)| {
                if !matches!(p.phase, Phase::Confirm(_)) || p.expired(now) {
                    return None;
                }
                if let Some(t) = thread
                    && p.thread != t
                {
                    return None;
                }
                let (req, _) = p.work.as_ref()?;
                let requires_image_review = req
                    .capture
                    .as_ref()
                    .is_some_and(|review| review.proof.is_some());
                let requires_takeover = matches!(
                    req.v2_stage,
                    Some(V2Stage::FocusedEnterExecute {
                        requires_takeover: true,
                        ..
                    })
                );
                Some(PendingConfirmationView {
                    can_allow_page_reads: p.page_offer.is_some(),
                    can_combine_handback: p.handback_offered
                        && p.receiver.is_some()
                        && p.remote_notice.is_none()
                        && matches!(req.local, Some(super::library::Read::Fleet))
                        && super::super::fleet::can_combine_handback(req.name, &req.params),
                    material_handoff_step: req.params["approved_material_handoff"]
                        .as_str()
                        .and_then(|_| req.params["plan_task_id"].as_str())
                        .map(str::to_owned),
                    peer: p.peer,
                    confirmation_id: id.clone(),
                    thread: p.thread.clone(),
                    tool_name: req.name,
                    current_only: req.params["current_only"] == true,
                    action_class: classify_action_class(req),
                    display_url: req.display_url.clone(),
                    receiver_label: p
                        .receiver
                        .as_ref()
                        .map(crate::store::taints::Receiver::display_label),
                    preview: req.preview.clone(),
                    requires_image_review,
                    requires_takeover,
                })
            })
            .collect()
    }
    pub(super) fn offer_handback(
        &mut self,
        op: &Arc<AtomicI64>,
        receiver: &crate::store::taints::Receiver,
    ) {
        if let Some(p) = self
            .pending
            .values_mut()
            .find(|p| Arc::ptr_eq(&p.op_id, op))
        {
            p.handback_offered = p.receiver.as_ref() == Some(receiver)
                && p.work.as_ref().is_some_and(|(req, _)| {
                    req.params.get("handoff_receiver").is_none_or(|stamp| {
                        super::super::fleet::handoff_receiver(receiver)
                            .as_ref()
                            .ok()
                            == Some(stamp)
                    })
                });
        }
    }

    // Only ordinary observations or a user-directed background launch may be
    // approved in place. The same one-shot confirmation (including the nonce)
    // remains pending until the user reviews the complete preview.
    pub(super) fn mark_inline_review(&self, frames: &mut Events) {
        for (peer, frame) in frames {
            if frame["type"] != "security.confirmation.request" {
                continue;
            }
            let Some(p) = frame["confirmation_id"]
                .as_str()
                .and_then(|id| self.pending.get(id))
            else {
                continue;
            };
            let (Some((req, _)), Some(receiver), Phase::Confirm(nonce)) =
                (p.work.as_ref(), p.receiver.as_ref(), &p.phase)
            else {
                continue;
            };
            let launch = req.name == "create_tab"
                && req.params["requested_url"] == true
                && req.params["task_window"] == true
                && req.display_url.is_some();
            let observation = matches!(
                req.name,
                "list_tabs"
                    | "get_page_text"
                    | "get_visible_page_structure"
                    | "get_interactive_snapshot"
                    | "get_element_info"
                    | "wait_for"
                    | "scroll"
                    | "scroll_to"
            ) && classify_action_class(req) == ActionClass::ScrollAndRead;
            let local = receiver.provider == crate::inference::Provider::Local.protocol();
            if req.local.is_some()
                || req.outbound.is_some()
                || req.capture.is_some()
                || req.v2_stage.is_some()
                || req.params.get("review_comparison").is_some()
                || local == p.remote_notice.is_some()
                || receiver.model.is_empty()
                || p.peer != *peer
                || frame["thread_id"] != p.thread
                || frame["nonce_challenge"] != nonce.as_str()
                || req.preview.trim().is_empty()
                || frame["full_preview"] != req.preview
            {
                continue;
            }
            if !launch && !observation {
                // Desktop has a separate receiver label. The full-review
                // extension window only renders the preview for these writes.
                if local
                    && matches!(req.name, "click" | "type" | "select_option")
                    && frame["code_preview"] == req.preview
                {
                    let preview = format!(
                        "本机模型 · {}\n本机服务可能转发到远程。\n{}",
                        receiver.display_label(),
                        req.preview
                    );
                    frame["full_preview"] = json!(preview);
                    frame["code_preview"] = json!(preview);
                }
                continue;
            }
            let label = if local {
                "本机模型"
            } else {
                "远程模型"
            };
            frame["browser_receiver"] = json!(format!("{label} · {}", receiver.display_label()));
            frame["browser_inline_review"] = json!(true);
            frame["risk_score"] = json!(35);
            frame["risk_level"] = json!("medium");
            if launch {
                frame["browser_requested_url"] = json!(true);
            }
        }
    }

    // Only consume the just-prepared local request before any frame is emitted.
    // No synthetic response, and the ordinary desktop/Cockpit path remains
    // unchanged for every request without explicit one-shot consent.
    pub(super) fn prepared_handback(
        &mut self,
        id: &str,
        peer: u64,
        parent: &str,
        worker: &str,
    ) -> Option<super::super::fleet::Command> {
        let pending = self.pending.get(id)?;
        let (req, _) = pending.work.as_ref()?;
        if !pending.matches(peer, true)
            || pending.thread != parent
            || pending.expired(Instant::now())
            || pending.remote_notice.is_some()
            || !matches!(req.local, Some(super::library::Read::Fleet))
            || req.name != "collect_handback"
            || req.params != json!({"worker_id":worker})
        {
            return None;
        }
        let mut p = self.pending.remove(id)?;
        let (req, tx) = p.work.take()?;
        p.active_clock.end_approval();
        Some(p.into_fleet(req, tx))
    }

    /// Single-winner settlement invoked by Desktop GPUI inline approval card:
    /// shares the exact same `self.pending.remove(id)` latch as Chrome Cockpit's
    /// `security.confirmation.response` so only the first decision settles!
    pub(super) fn resolve_desktop_confirmation(
        &mut self,
        confirmation_id: &str,
        approved: bool,
        stop_thread: bool,
        page_reads: bool,
        db: Option<&crate::store::Store>,
    ) -> (Events, Option<String>) {
        let Some((peer, thread, nonce, requires_image_review, requires_takeover)) =
            self.pending.get(confirmation_id).and_then(|p| {
                let Phase::Confirm(nonce) = &p.phase else {
                    return None;
                };
                let (req, _) = p.work.as_ref()?;
                let img = req
                    .capture
                    .as_ref()
                    .is_some_and(|review| review.proof.is_some());
                let takeover = matches!(
                    req.v2_stage,
                    Some(V2Stage::FocusedEnterExecute {
                        requires_takeover: true,
                        ..
                    })
                );
                Some((p.peer, p.thread.clone(), nonce.clone(), img, takeover))
            })
        else {
            return (vec![], None);
        };
        // Image review requires viewing the image in Cockpit; sensitive takeover can never approve.
        if approved && (requires_image_review || requires_takeover) {
            return (vec![], None);
        }
        let msg = json!({
            "type": "security.confirmation.response",
            "confirmation_id": confirmation_id,
            "approved": approved && !stop_thread,
            "stop_thread": stop_thread,
            "allow_task_page_reads": page_reads,
            "nonce_response": nonce,
        });
        let events = self.handle_with_store(peer, "security.confirmation.response", &msg, db);
        let stopped = stop_thread.then_some(thread);
        (events, stopped)
    }
    fn next_seq(&mut self) -> u64 {
        self.event_seq = self.event_seq.saturating_add(1);
        self.event_seq
    }
    #[cfg(test)]
    pub fn dispatch(
        &mut self,
        peer: u64,
        thread: &str,
        tool: &str,
        args: Value,
    ) -> Result<Dispatch, String> {
        self.dispatch_scoped(peer, thread, tool, args, None, None)
    }
    pub fn dispatch_scoped(
        &mut self,
        peer: u64,
        thread: &str,
        tool: &str,
        args: Value,
        authority: Option<crate::host::cruise::Authority<'_>>,
        intent: Option<&crate::host::web_intent::Intent>,
    ) -> Result<Dispatch, String> {
        if self
            .catalogs
            .get(thread)
            .is_some_and(|c| c.outbound.is_some())
        {
            return Err("此页面属于外部助手任务，请重新选择。".into());
        }
        let catalog = self.catalogs.get(thread).filter(|c| c.peer == peer);
        let caps = self.peer_caps.get(&peer);
        let mut req = Request::new_with_caps(catalog, caps, tool, args)?;
        let pin = intent.and_then(|i| i.source.as_ref());
        if let Some(source) = pin
            && req.name != "list_tabs"
            && req.local.is_none()
        {
            if req.navigation_key.as_ref() != Some(source) || req.name == "create_tab" {
                return Err("请回到发送消息时的网页，重新核对目标。".into());
            }
            req.page_scope = PageScope::Current;
        }
        if intent.is_some_and(|i| i.task_window()) {
            if !crate::host::web_intent::window_tool(req.name) || req.tab.is_none() {
                return Err("任务窗口仅限操作已核对的网页。".into());
            }
            req.page_scope = PageScope::Task;
            req.preview
                .insert_str(0, "独立任务窗口 · 共用 Chrome 账号与站点数据\n");
        }
        if intent.is_some_and(|i| i.goal == crate::host::web_intent::Goal::Current)
            || pin.is_some() && req.name == "list_tabs"
        {
            match req.name {
                "list_tabs" => {
                    req.preview = "核对 Chrome 当前窗口的活动网页。仅使用标签编号与来源定位页面，不发送其他标签。".into();
                    req.navigation_key = pin.cloned();
                }
                "get_page_text" if req.params.get("review_comparison").is_none() => {}
                _ => return Err("本次仅读取当前网页。".into()),
            }
            req.params["current_only"] = json!(true);
        }
        self.enqueue(peer, thread, req, authority)
    }

    pub(super) fn open_requested(
        &mut self,
        peer: u64,
        thread: &str,
        target: &crate::host::web_intent::Target,
    ) -> Result<Dispatch, String> {
        if self
            .catalogs
            .get(thread)
            .is_some_and(|c| c.outbound.is_some())
        {
            return Err("此页面属于外部助手任务，请重新选择。".into());
        }
        // Never consume a cruise ticket here, even for a previously seen site.
        self.enqueue(peer, thread, Request::requested(target), None)
    }

    fn enqueue(
        &mut self,
        peer: u64,
        thread: &str,
        mut req: Request,
        authority: Option<crate::host::cruise::Authority<'_>>,
    ) -> Result<Dispatch, String> {
        if self.pending.values().any(|p| p.thread == thread) {
            return Err("本对话已有操作等待处理，请先完成或停止。".into());
        }
        let catalog = self.catalogs.get(thread).filter(|c| c.peer == peer);
        let allowed_site = authority.as_ref().is_some_and(|auth| {
            let source = req
                .tab
                .and_then(|id| catalog?.tabs.get(&id))
                .map(|t| t.origin.as_str());
            // Repeat the origin check on the normalized destination, even
            // when Request::new has already required a known HTTPS origin.
            let target = match req.name {
                "create_tab" => req.params["url"].as_str(),
                "navigate" if !req.mailto() => req.params["target_url"].as_str(),
                _ => None,
            };
            auth.state.within_scope(source, target)
        });
        let local = req.local.is_some();
        if self.pending.values().filter(|p| p.local() == local).count() >= MAX_ACTIVE {
            return Err(if local {
                "等待本机确认的任务过多，请先完成或停止。"
            } else {
                "已有浏览器操作等待处理，请先完成或停止。"
            }
            .into());
        }
        if let Some(tab) = req.tab {
            // Sockets have no trustworthy profile identifier. A reconnect or
            // another authenticated socket may refer to the same Chrome tab.
            // Serialize collisions conservatively, even during confirmation.
            if self.pending.values().any(|p| p.tab == Some(tab)) {
                return Err("该标签页正在确认、执行或等待已停止操作的回执，请稍后重试。".into());
            }
            if let Some(page) = catalog.and_then(|c| c.tabs.get(&tab)) {
                self.memory
                    .check(thread, &page.origin, &req, page.isolated_controls)?;
            }
            if !req.is_stage1_v2_resolve() {
                for c in self.catalogs.values_mut() {
                    if let Some(t) = c.tabs.get_mut(&tab) {
                        t.snapshot = None;
                        if req.name == "close_tab" {
                            t.forget_claim();
                        }
                    }
                }
            }
        } else if req.local.is_none() {
            self.catalogs.remove(thread);
            let acquiring = self
                .pending
                .values()
                .filter(|p| p.tab.is_none() && !p.local())
                .count();
            if self.catalogs.len() + acquiring >= MAX_ACTIVE {
                return Err("当前打开的浏览器列表过多，请先结束其他任务。".into());
            }
        }
        let now = Instant::now();
        let timeout = req.deadline.saturating_duration_since(now).as_millis();
        if timeout == 0 {
            return Err("确认已超时，请重新观察页面。".into());
        }
        let (tx, rx) = bounded(1);
        // Stage-1 read-only v2 resolution (`activate_link` resolve / `focused_enter` resolve):
        // dispatches read-only inspection first (NO DOM side effect) and then promotes into
        // Stage-2 `Phase::Confirm` with the resolved redacted destination / submit digest.
        if req.is_stage1_v2_resolve() {
            let p = Pending {
                peer,
                thread: thread.into(),
                tab: req.tab,
                tab_op: None,
                preexisting_tabs: BTreeSet::new(),
                deferred_observed_tabs: BTreeMap::new(),
                invalidated: Default::default(),
                phase: Phase::Execute,
                start: now,
                start_seq: 0,
                deadline: req.deadline,
                work: None,
                cancel: Arc::new(AtomicBool::new(false)),
                sent: Arc::new(AtomicBool::new(false)),
                op_id: Arc::new(AtomicI64::new(0)),
                active_clock: Arc::new(crate::host::ActiveClock::new(now + EXECUTE)),
                receiver: None,
                dispatch_gate: None,
                stage_gate: None,
                terminal_outcome: Arc::new(AtomicU8::new(crate::host::TERMINAL_NONE)),
                remote_notice: None,
                handback_offered: false,
                page_offer: None,
            };
            return Ok((vec![self.issue(p, req, tx, now)], rx));
        }
        // Classify only the validated request. Explicit approvals keep their
        // one-shot nonce and all responses use the same tab/receipt checks.
        let mut protocol_authorized = false;
        if let Some(auth) = authority {
            if req.mailto()
                && req.outbound.is_none()
                && allowed_site
                && let Some(grant_until) = auth.state.live_tier_deadline(
                    peer,
                    Some(auth.ticket),
                    crate::host::cruise::Tier::Protocol,
                    &auth.live,
                )
            {
                req.deadline = req.deadline.min(grant_until);
                protocol_authorized = true;
            }
            if req.outbound.is_none()
                && allowed_site
                && let Some(rule) = automatic_rule(&req)
                && (!rule.single_site_only || auth.state.permits_single_site_home())
                && auth
                    .state
                    .consume(peer, Some(auth.ticket), rule.tier, &auth.live)
            {
                if let Some(read) = req.local {
                    let _ = tx.try_send(read.run(auth.db, thread, &req.params, None, 0));
                    return Ok((vec![], rx));
                }
                if ((req.name == "create_tab" && req.tab.is_some())
                    || (req.name == "navigate" && req.params["open_article"] == true))
                    && !self.can_admit_tab_creation(peer, thread, req.name == "create_tab", now)
                {
                    return Err("临时标签已满，请检查已有页面。".into());
                }
                let p = Pending {
                    peer,
                    thread: thread.into(),
                    tab: req.tab,
                    tab_op: tab_op_kind_for(&req),
                    preexisting_tabs: BTreeSet::new(),
                    deferred_observed_tabs: BTreeMap::new(),
                    invalidated: Default::default(),
                    phase: Phase::Execute,
                    start: now,
                    start_seq: 0,
                    deadline: req.deadline,
                    work: None,
                    cancel: Arc::new(AtomicBool::new(false)),
                    sent: Arc::new(AtomicBool::new(false)),
                    op_id: Arc::new(AtomicI64::new(0)),
                    active_clock: Arc::new(crate::host::ActiveClock::new(now + EXECUTE)),
                    receiver: None,
                    dispatch_gate: None,
                    stage_gate: None,
                    terminal_outcome: Arc::new(AtomicU8::new(crate::host::TERMINAL_NONE)),
                    remote_notice: None,
                    handback_offered: false,
                    page_offer: None,
                };
                return Ok((vec![self.issue(p, req, tx, now)], rx));
            }
        }
        if req.mailto() && !protocol_authorized {
            return Err("仅在桌面端批准「巡航+协议」后可使用邮件链接。".into());
        }
        let timeout = req.deadline.saturating_duration_since(now).as_millis();
        if timeout == 0 {
            return Err("确认已超时，请重新观察页面。".into());
        }
        let clock = Arc::new(crate::host::ActiveClock::new(now + EXECUTE));
        Ok((
            self.confirm_with(
                peer,
                thread,
                req,
                tx,
                now,
                timeout,
                Arc::new(AtomicBool::new(false)),
                Arc::new(AtomicBool::new(false)),
                Arc::new(AtomicI64::new(0)),
                clock,
                None,
                None,
                None,
                Arc::new(AtomicU8::new(crate::host::TERMINAL_NONE)),
                None,
            ),
            rx,
        ))
    }

    fn in_flight_tab_creations(&self, peer: u64) -> usize {
        self.pending
            .values()
            .filter(|other| {
                other.peer == peer
                    && matches!(other.phase, Phase::Execute | Phase::Drain)
                    && other.tab_op.is_some_and(TabOpKind::is_creation)
            })
            .count()
    }

    /// Compute all tab IDs that CANNOT legitimately be attributed to `p`'s creation:
    /// dispatch-time `p.preexisting_tabs` UNION any tab ID attributed to an independently
    /// completed creation recorded in `peer_created_tabs[peer]` after `p.start_seq`
    /// (`R27-P1-02`, `R28-P1-02`). Deliberately excludes IDs merely observed by a
    /// concurrent `list_tabs` so valid `R23-P2-01` sibling deduplication remains intact.
    fn conflicting_tab_ids(&self, peer: u64, p: &Pending) -> BTreeSet<u64> {
        let mut blocked = p.preexisting_tabs.clone();
        if let Some(log) = self.peer_created_tabs.get(&peer) {
            blocked.extend(
                log.iter()
                    .filter(|(seq, _, _)| *seq > p.start_seq)
                    .filter_map(|(_, _, cid)| *cid),
            );
        }
        blocked
    }

    fn collect_preexisting_tabs(&self, peer: u64, req_tab: Option<u64>, out: &mut BTreeSet<u64>) {
        if let Some(tid) = req_tab {
            out.insert(tid);
        }
        for cat in self.catalogs.values().filter(|c| c.peer == peer) {
            out.extend(cat.tabs.keys().copied());
            out.extend(cat.extra_live_tab_ids.iter().copied());
        }
        if let Some(log) = self.peer_created_tabs.get(&peer) {
            out.extend(log.iter().filter_map(|(_, _, cid)| *cid));
        }
    }

    fn record_peer_tab_creation(
        &mut self,
        peer: u64,
        exclude_thread: Option<&str>,
        created_id: Option<u64>,
        now: Instant,
    ) {
        let seq = self.next_seq();
        let cutoff = now.checked_sub(Duration::from_secs(180)).unwrap_or(now);
        let log = self.peer_created_tabs.entry(peer).or_default();
        log.retain(|(_, at, _)| *at >= cutoff);
        if log.len() >= 64 {
            log.remove(0);
        }
        log.push((seq, now, created_id));
        // Monotonically record this independently attributed creation ID on EVERY
        // overlapping in-flight creation for the same peer so an intervening confirmed
        // `close_tab` can never erase attribution before the overlapping creation
        // reconciles (`R29-P1-01`).
        if let Some(cid) = created_id {
            for other in self
                .pending
                .values_mut()
                .filter(|o| o.peer == peer && o.tab_op.is_some_and(TabOpKind::is_creation))
            {
                other.preexisting_tabs.insert(cid);
            }
        }
        for (tid, cat) in self.catalogs.iter_mut() {
            if exclude_thread != Some(tid.as_str())
                && cat.peer == peer
                && !created_id.is_some_and(|cid| cat.contains_live_tab(cid))
            {
                cat.note_live_tab(created_id);
            }
        }
    }

    fn record_peer_tab_closed(&mut self, peer: u64, closed_id: u64, now: Instant) {
        let seq = self.next_seq();
        let cutoff = now.checked_sub(Duration::from_secs(180)).unwrap_or(now);
        let log = self.peer_closed_tabs.entry(peer).or_default();
        log.retain(|(_, at, _)| *at >= cutoff);
        if log.len() >= 64 {
            log.remove(0);
        }
        log.push((seq, now, closed_id));
    }

    fn record_peer_tab_rollback(&mut self, peer: u64, rb_id: u64, now: Instant) {
        // Monotonically record this claimed rollback ID on EVERY overlapping
        // in-flight creation for the same peer (Execute AND Drain) so a second
        // overlapping creation cannot also claim rollback of the same physical
        // tab and double-release slot capacity (`R30-P1-01`).
        for other in self
            .pending
            .values_mut()
            .filter(|o| o.peer == peer && o.tab_op.is_some_and(TabOpKind::is_creation))
        {
            other.preexisting_tabs.insert(rb_id);
        }
        if let Some(log) = self.peer_created_tabs.get_mut(&peer) {
            log.retain(|(_, _, cid)| *cid != Some(rb_id));
        }
        self.record_peer_tab_closed(peer, rb_id, now);
        self.revoke(rb_id, None, None, false, Some(peer));
    }

    /// Reconcile unrelated live tabs observed by sibling `list_tabs` while a creation
    /// or delayed `list_tabs` was in flight into the caller's `extra_live_tab_ids`
    /// capacity tracker (never exposing them in model-visible `tabs`) right after
    /// settlement (`R35-P1-03`, `R36-P1-05`).
    fn reconcile_deferred_observed_tabs(
        &mut self,
        peer: u64,
        thread: &str,
        deferred: &BTreeMap<u64, u64>,
        rolled_back_id: Option<u64>,
    ) {
        if deferred.is_empty() {
            return;
        }
        let closed_log = self.peer_closed_tabs.get(&peer);
        if let Some(cat) = self.catalogs.get_mut(thread)
            && cat.peer == peer
        {
            for (&id, &obs_seq) in deferred {
                if rolled_back_id == Some(id) {
                    continue;
                }
                let closed_after_obs = closed_log.is_some_and(|log| {
                    log.iter()
                        .any(|(close_seq, _, cid)| *cid == id && *close_seq > obs_seq)
                });
                if closed_after_obs {
                    continue;
                }
                if !cat.contains_live_tab(id) {
                    cat.note_live_tab(Some(id));
                }
            }
        }
    }

    fn can_admit_tab_creation(
        &self,
        peer: u64,
        thread: &str,
        require_claim_slot: bool,
        now: Instant,
    ) -> bool {
        let in_flight_creations = self.in_flight_tab_creations(peer);
        self.catalogs.get(thread).is_some_and(|c| {
            c.peer == peer
                && c.deadline > now
                && c.live_tab_count().saturating_add(in_flight_creations) < super::tools::MAX_TABS
                && (!require_claim_slot
                    || c.tabs.values().filter(|t| t.claimed()).count()
                        < super::tools::MAX_TASK_CLAIMS)
        })
    }

    fn issue(
        &mut self,
        mut p: Pending,
        req: Request,
        tx: Sender<Reply>,
        now: Instant,
    ) -> (u64, Value) {
        let peer = p.peer;
        // Never reuse the confirmation id or any id supplied by the model.
        let call = Uuid::new_v4().to_string();
        let mut execute = json!({"type":"tool.execute","tool_call_id":call,
                        "tool_name":req.name,"params":req.params});
        match req.page_scope {
            PageScope::Current => execute["bound_current"] = json!(true),
            PageScope::Task => execute["bound_window"] = json!(true),
            PageScope::Standard => {}
        }
        if req.outbound.is_some() {
            execute["outbound"] = json!(true);
        }
        if let Some(key) = &req.navigation_key {
            execute["navigation_key"] = json!(key);
        }
        if let Some(scope) = &req.scope {
            execute["locator_scope"] = json!({"scope_id":scope,"thread_id":p.thread});
        }
        if let Some(execution) = &req.execution {
            execute["task_context"] = json!({"execution_id":execution,"thread_id":p.thread});
        }
        p.start = now;
        p.start_seq = self.next_seq();
        if p.tab_op.is_some_and(TabOpKind::is_creation) {
            // Preserve monotonically recorded tab IDs already captured at `Phase::Confirm`
            // creation and during confirmation (e.g. an initially existing tab closed before
            // approval or a sibling's confirmed rollback/creation+close), and union all
            // currently live catalog & peer creation IDs (`R31-P1-01`, `R32-P1-01`).
            self.collect_preexisting_tabs(peer, p.tab, &mut p.preexisting_tabs);
        }
        let rem = p.active_clock.remaining_active();
        let exec_window = if rem.is_zero() {
            Duration::from_millis(1)
        } else {
            EXECUTE.min(rem)
        };
        p.deadline = now + exec_window;
        p.phase = Phase::Execute;
        p.work = Some((req, tx));
        self.pending.insert(call, p);
        (peer, execute)
    }

    #[cfg(test)]
    pub(super) fn set_pending_receiver_for_test(
        &mut self,
        thread: &str,
        receiver: crate::store::taints::Receiver,
        display_url: Option<String>,
        preview: Option<String>,
    ) {
        if let Some(p) = self.pending.values_mut().find(|p| p.thread == thread) {
            p.receiver = Some(receiver);
            if let Some((req, _)) = p.work.as_mut() {
                if let Some(url) = display_url {
                    req.display_url = Some(url);
                }
                if let Some(text) = preview {
                    req.preview = text;
                }
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn attach_telemetry(
        &mut self,
        thread: &str,
        cancel: Arc<AtomicBool>,
        sent: Arc<AtomicBool>,
        op_id: Arc<AtomicI64>,
        active_clock: Arc<crate::host::ActiveClock>,
        receiver: Option<crate::store::taints::Receiver>,
        dispatch_gate: Option<Arc<AtomicU8>>,
        stage_gate: Option<Arc<Mutex<Arc<AtomicU8>>>>,
        terminal_outcome: Arc<AtomicU8>,
    ) {
        if let Some(p) = self.pending.values_mut().find(|p| p.thread == thread) {
            p.cancel = cancel;
            p.sent = sent;
            p.op_id = op_id;
            p.active_clock = active_clock;
            p.receiver = receiver;
            p.dispatch_gate = dispatch_gate;
            p.stage_gate = stage_gate;
            p.terminal_outcome = terminal_outcome;
            if matches!(p.phase, Phase::Confirm(_)) {
                p.active_clock.begin_approval();
            } else if matches!(p.phase, Phase::Execute) {
                let rem = p.active_clock.remaining_active();
                let cap = p.start + EXECUTE.min(rem);
                if cap < p.deadline {
                    p.deadline = cap;
                }
            }
        }
    }

    /// Attach remote-receiver warning to the active pending call for `thread`,
    /// immediately decorating any in-flight `Phase::Confirm` preview (so Desktop inline
    /// `approval_card` matches Cockpit) and propagating onto deferred Stage-2 confirmations.
    pub(super) fn attach_remote_notice(&mut self, thread: &str, notice: String) {
        for p in self.pending.values_mut().filter(|p| p.thread == thread) {
            p.remote_notice = Some(notice.clone());
            if matches!(p.phase, Phase::Confirm(_))
                && let Some((req, _)) = p.work.as_mut()
                && !req.preview.starts_with(&notice)
            {
                req.preview = format!("{notice}\n{}", req.preview);
            }
        }
    }

    /// Immediately cancel any pending `open_mailto` confirmation when the required
    /// `Tier::Protocol` grant expires, downgrades, or is revoked (`R3-P1-02`).
    pub(super) fn revoke_pending_mailto(&mut self) -> Events {
        self.cancel(|p| {
            matches!(p.phase, Phase::Confirm(_))
                && p.work.as_ref().is_some_and(|(req, _)| req.mailto())
        })
    }

    /// Final cancellable boundary for prepared `tool.execute` frames (P0-06):
    /// called AFTER SQLite dispatch persistence and BEFORE wire send.
    pub(super) fn commit_prepared_frame(
        &mut self,
        call_id: &str,
    ) -> Result<(), (Option<i64>, &'static str)> {
        let next_seq = self.next_seq();
        let Some(p) = self.pending.get_mut(call_id) else {
            return Ok(());
        };
        let raw_op = p.op_id.load(Ordering::Acquire);
        let op_id = (raw_op > 0).then_some(raw_op);
        let is_stage1_readonly = p.work.as_ref().is_some_and(|(req, _)| {
            (req.name == "browser_download" && req.params.get("native_download").is_none())
                || req.is_stage1_v2_resolve()
        });
        if p.cancel.load(Ordering::Acquire) || p.active_clock.is_expired() {
            return Err((op_id, "本轮执行时间超出时间上限，未向执行器派发。"));
        }
        if is_stage1_readonly {
            // Stage 1 of 2-stage `browser_download` or v2 read-only resolve (`activate_link` /
            // `focused_enter`) is read-only metadata inspection: check if the worker already
            // expired the gate, but NEVER promote `dispatch_gate` to `GATE_DISPATCHED` or set
            // `p.sent = true` so aborting Stage 1 cannot produce false `OutcomeUnknown` (`R22-P2-01`).
            if p.dispatch_gate
                .as_ref()
                .is_some_and(|gate| gate.load(Ordering::Acquire) == crate::host::GATE_EXPIRED)
            {
                return Err((op_id, "本轮执行时间超出时间上限，未向执行器派发。"));
            }
        } else if let Some(gate) = p.dispatch_gate.as_ref()
            && !crate::host::try_commit_dispatch_gate(gate)
        {
            return Err((op_id, "本轮执行时间超出时间上限，未向执行器派发。"));
        }
        let now = Instant::now();
        let rem = p.active_clock.remaining_active();
        p.start = now;
        p.start_seq = next_seq;
        p.deadline = now + EXECUTE.min(rem);
        if !is_stage1_readonly {
            p.sent.store(true, Ordering::Release);
        }
        if let Some((req, _)) = p.work.as_ref()
            && let Some(outbound) = &req.outbound
        {
            let _ = outbound.decision.set(super::Decision::Dispatched);
        }
        Ok(())
    }

    /// Abort a prepared `tool.execute` before its frame is sent on the wire
    /// (e.g. when durable SQLite dispatch recording fails — P0-05A).
    pub(super) fn abort_unsent_call(&mut self, call_id: &str, reason: &str) {
        if let Some(mut p) = self.pending.remove(call_id) {
            p.sent.store(false, Ordering::Release);
            if let Some((_, tx)) = p.work.take() {
                let _ = tx.try_send(Err(reason.to_owned()));
            }
        }
    }

    pub(super) fn thread_for_call_id(&self, id: &str) -> Option<&str> {
        self.pending.get(id).map(|p| p.thread.as_str())
    }

    pub(super) fn in_flight_side_effect(&self, thread: &str) -> Option<&'static str> {
        self.pending.values().find_map(|p| {
            if p.thread != thread || !matches!(p.phase, Phase::Execute) {
                return None;
            }
            let (req, _) = p.work.as_ref()?;
            // Stage 1 of 2-stage `browser_download` or v2 read-only resolve is read-only inspection (`R21-P2-01`).
            if (req.name == "browser_download" && req.params.get("native_download").is_none())
                || req.is_stage1_v2_resolve()
            {
                return None;
            }
            crate::inference::is_side_effect_tool(req.name).then_some(req.name)
        })
    }

    #[allow(clippy::too_many_arguments)]
    fn confirm_with(
        &mut self,
        peer: u64,
        thread: &str,
        mut req: Request,
        tx: Sender<Reply>,
        now: Instant,
        timeout: u128,
        cancel: Arc<AtomicBool>,
        sent: Arc<AtomicBool>,
        op_id: Arc<AtomicI64>,
        active_clock: Arc<crate::host::ActiveClock>,
        receiver: Option<crate::store::taints::Receiver>,
        dispatch_gate: Option<Arc<AtomicU8>>,
        stage_gate: Option<Arc<Mutex<Arc<AtomicU8>>>>,
        terminal_outcome: Arc<AtomicU8>,
        remote_notice: Option<String>,
    ) -> Events {
        active_clock.begin_approval();
        if let Some(notice) = &remote_notice
            && !req.preview.starts_with(notice)
        {
            req.preview = format!("{notice}\n{}", req.preview);
        }
        // Default to full review. The host may offer inline review only after
        // binding the receiver and decorating any remote disclosure notice.
        let nonce = Uuid::new_v4().simple().to_string()[..6].to_ascii_uppercase();
        let id = Uuid::new_v4().to_string();
        // Stopping by confirmation ID is atomic. The UI must not send a second
        // abort that could race a new run on the same thread.
        let action_class = classify_action_class(&req);
        let mut msg = json!({
            "type":"security.confirmation.request", "confirmation_id":id,
            "nonce_challenge":nonce, "tool_name":req.name, "thread_id":thread,
            "atomic_stop":true, "worker_id":thread, "worker_role_label":"浏览器任务",
            "requested_at":Utc::now().to_rfc3339(), "timeout_ms":timeout,
            "dangerous_apis":[req.name], "risk_score":90, "risk_level":"high",
            "risk_category":"browser", "auto_confirm_eligible":false,
            "action_class":action_class.wire(), "action_class_label":action_class.label(),
            "code_preview":req.preview, "full_preview":req.preview
        });
        if remote_notice.is_some() {
            msg["worker_role_label"] = json!("发送到远程模型");
        }
        if let Some(du) = &req.display_url {
            msg["display_url"] = json!(du);
        }
        if req.params["task_window"] == true || req.page_scope == PageScope::Task {
            msg["browser_task_window"] = json!(true);
        }
        if let Some(assistant) = &req.outbound {
            msg["worker_role_label"] = json!(format!("外部助手 · {}", assistant.name));
        }
        if req.local.is_some() {
            msg["worker_role_label"] = json!("本机资料");
            msg["risk_category"] = json!("local_read");
        }
        if matches!(req.local, Some(super::library::Read::Evidence(op)) if op.writes()) {
            msg["worker_role_label"] = json!("记录材料或评语");
            msg["risk_category"] = json!("local_write");
        }
        if matches!(
            req.local,
            Some(super::library::Read::Install | super::library::Read::Experience)
        ) {
            msg["worker_role_label"] = json!("保存到本机资料库");
            msg["risk_category"] = json!("local_write");
        }
        if matches!(req.local, Some(super::library::Read::Fleet)) {
            msg["worker_role_label"] = json!("并行任务");
            msg["risk_category"] = json!("fleet");
        }
        if let Some(tab) = req.tab {
            msg["tab_id"] = json!(tab);
        }
        if let Some(proof) = req
            .capture
            .as_ref()
            .and_then(|review| review.proof.as_ref())
        {
            msg["require_image_review"] = json!(true);
            msg["native_preview"] = proof["ticket"].clone();
        }
        if matches!(
            req.v2_stage,
            Some(V2Stage::FocusedEnterExecute {
                requires_takeover: true,
                ..
            })
        ) {
            msg["requires_takeover"] = json!(true);
        }
        let tab_op = tab_op_kind_for(&req);
        let mut preexisting_tabs = BTreeSet::new();
        if tab_op.is_some_and(TabOpKind::is_creation) {
            // Capture every tab ID already existing when confirmation begins so an
            // intervening confirmed `close_tab` before delayed approval cannot erase
            // preexisting attribution (`R32-P1-01`).
            self.collect_preexisting_tabs(peer, req.tab, &mut preexisting_tabs);
        }
        self.pending.insert(
            id,
            Pending {
                peer,
                thread: thread.into(),
                tab: req.tab,
                tab_op,
                preexisting_tabs,
                deferred_observed_tabs: BTreeMap::new(),
                invalidated: Default::default(),
                phase: Phase::Confirm(nonce),
                start: now,
                start_seq: 0,
                deadline: req.deadline,
                work: Some((req, tx)),
                cancel,
                sent,
                op_id,
                active_clock,
                receiver,
                dispatch_gate,
                stage_gate,
                terminal_outcome,
                remote_notice,
                handback_offered: false,
                page_offer: None,
            },
        );
        vec![(peer, msg)]
    }

    pub fn stop_target(&self, peer: u64, msg: &Value) -> Option<&str> {
        if msg["type"] != "security.confirmation.response" || msg["stop_thread"] != true {
            return None;
        }
        // A stop can still retire the exact pending turn at its deadline.
        // Never turn a stale confirmation into a stop of a successor.
        let p = self.pending.get(msg["confirmation_id"].as_str()?)?;
        let (_, tx) = p.work.as_ref()?;
        (p.matches(peer, true) && !tx.is_closed()).then_some(p.thread.as_str())
    }
    pub fn confirm_target(&self, peer: u64, msg: &Value) -> Option<(&str, &'static str)> {
        let p = self.pending.get(msg["confirmation_id"].as_str()?)?;
        let (req, _) = p.work.as_ref()?;
        (p.matches(peer, true) && !p.expired(Instant::now())).then_some((&p.thread, req.name))
    }

    #[cfg(test)]
    pub fn handle(&mut self, peer: u64, kind: &str, msg: &Value) -> Events {
        self.handle_with_store(peer, kind, msg, None)
    }
    pub fn handle_with_store(
        &mut self,
        peer: u64,
        kind: &str,
        msg: &Value,
        db: Option<&crate::store::Store>,
    ) -> Events {
        match kind {
            "security.confirmation.response" | "tool.result" => {
                let confirmation = kind == "security.confirmation.response";
                let key = if confirmation {
                    "confirmation_id"
                } else {
                    "tool_call_id"
                };
                let Some(id) = msg[key].as_str() else {
                    return vec![];
                };
                if !self
                    .pending
                    .get(id)
                    .is_some_and(|p| p.matches(peer, confirmation))
                {
                    return vec![];
                }
                // Do not consume legitimate calls on wrong-peer or wrong-kind frames.
                let mut p = self.pending.remove(id).unwrap();
                let Some((mut req, tx)) = p.work.take() else {
                    // Drain completed: apply unified headless physical tab reconciliation
                    // for creations, rollbacks, and ordinary `close_tab` (`R23-P2-02`,
                    // `R24-P1-02`, `R24-P2-02`, `R26-P2-06`).
                    self.reconcile_headless_tab_receipt(peer, &p, msg, Instant::now());
                    return vec![];
                }; // drain completed
                let now = Instant::now();
                if let Phase::Confirm(nonce) = &p.phase {
                    let waited = now.saturating_duration_since(p.start);
                    if p.active_clock.in_approval() {
                        p.active_clock.end_approval();
                    } else {
                        p.active_clock.add_approval_wait(waited);
                    }
                    let current = msg.get("stop_thread").is_none_or(|v| v == false)
                        && now < p.deadline
                        && !tx.is_closed();
                    let approved = current
                        && msg["approved"] == true
                        && (!req.capture.as_ref().is_some_and(|r| r.proof.is_some())
                            || msg["image_reviewed"] == true)
                        && msg["nonce_response"] == nonce.as_str();
                    let mut out = vec![(
                        peer,
                        json!({"type":"security.confirmation.resolved",
                        "confirmation_id":id,"approved":approved}),
                    )];
                    if !approved {
                        let is_takeover = matches!(
                            req.v2_stage,
                            Some(V2Stage::FocusedEnterExecute {
                                requires_takeover: true,
                                ..
                            })
                        );
                        // Only an explicit single refusal may produce a final
                        // tool-free response. Mandatory takeovers always terminate
                        // as `HUMAN_TAKEOVER_REQUIRED`. Stops and malformed frames fail.
                        let reply = if is_takeover {
                            if msg.get("stop_thread") == Some(&Value::Bool(true)) {
                                Err("检测到敏感表单或高风险提交覆盖，已停止自动操作并交由人工接管。"
                                    .into())
                            } else {
                                Ok(json!({
                                    "success": false,
                                    "error_code": "HUMAN_TAKEOVER_REQUIRED",
                                    "proven_not_dispatched": true,
                                    "dispatched": false,
                                }))
                            }
                        } else if current && msg["approved"] == false {
                            if let Some(outbound) = &req.outbound {
                                let _ = outbound.decision.set(super::Decision::Denied);
                            }
                            Ok(json!({
                                "success": false,
                                "error_code": "user_denied",
                                "proven_not_dispatched": true,
                                "dispatched": false,
                            }))
                        } else {
                            Err("本次确认未通过，已取消操作。".into())
                        };
                        let _ = tx.try_send(reply);
                        return out;
                    }
                    if matches!(req.local, Some(super::library::Read::Fleet)) {
                        self.approved = Some(p.into_fleet(req, tx));
                        return out;
                    }
                    if let Some(read) = req.local {
                        let side_effect = crate::inference::is_side_effect_tool(req.name);
                        let raw_op = p.op_id.load(Ordering::Acquire);
                        let mut journaled_op: Option<i64> = None;
                        if side_effect && raw_op > 0 {
                            let Some(store) = db else {
                                let _ = tx.try_send(Err("本机资料不可用。".into()));
                                return out;
                            };
                            if let Err(e) =
                                store.mark_operation_dispatched_by_id(raw_op, req.name, true)
                            {
                                let _ = tx.try_send(Err(e));
                                return out;
                            }
                            journaled_op = Some(raw_op);
                        }
                        // Gate local-library mutations/reads behind cancellation,
                        // active clock, and atomic dispatch gate AFTER journaling
                        // and BEFORE executing (P0-06, R6-P0-08).
                        if p.cancel.load(Ordering::Acquire)
                            || p.active_clock.is_expired()
                            || p.dispatch_gate
                                .as_ref()
                                .is_some_and(|gate| !crate::host::try_commit_dispatch_gate(gate))
                        {
                            if let (Some(store), Some(op_id)) = (db, journaled_op) {
                                store.settle_unsent_dispatch(op_id, req.name);
                            }
                            let _ = tx
                                .try_send(Err("本轮执行时间超出时间上限，未向执行器派发。".into()));
                            return out;
                        }
                        p.sent.store(true, Ordering::Release);
                        let reply =
                            db.ok_or_else(|| "本机资料不可用。".to_string())
                                .and_then(|db| {
                                    read.run(
                                        db,
                                        &p.thread,
                                        &req.params,
                                        p.receiver.as_ref(),
                                        p.op_id.load(Ordering::Acquire),
                                    )
                                });
                        // Publish verified local execution outcome atomically BEFORE SQLite
                        // settlement so worker active-clock expiry during SQLite blocking
                        // never misclassifies completed local mutations as `OutcomeUnknown`
                        // (`R26-P2-02`, `R27-P2-03`).
                        if reply.is_ok() {
                            let outcome = crate::store::diagnostics::Outcome::Ok;
                            if let Some(code) = crate::host::encode_terminal_outcome(outcome) {
                                p.terminal_outcome.store(code, Ordering::Release);
                            }
                            if let (Some(store), Some(op_id)) = (db, journaled_op)
                                && store
                                    .settle_verified_operation_by_id(op_id, req.name, outcome)
                                    .is_err()
                            {
                                store.defer_verified_settlement(op_id, req.name, outcome);
                            }
                        }
                        if matches!(
                            read,
                            super::library::Read::Install | super::library::Read::Experience
                        ) && reply.is_ok()
                            && let Some(db) = db
                            && let Ok(list) =
                                db.panel_list(matches!(read, super::library::Read::Install))
                        {
                            out.push((peer, list));
                        }
                        // The panel needs a handle to launch the dedicated report tab.
                        // Never broadcast a report or re-send the original arguments.
                        if matches!(read,super::library::Read::Evidence(op) if op.shows_handle())
                            && let Ok(result) = &reply
                        {
                            let call = Uuid::new_v4().to_string();
                            out.push((
                                peer,
                                json!({"type":"tool.start", "thread_id":p.thread,
                               "tool_call_id":call, "tool_name":req.name,"params":{}}),
                            ));
                            out.push((peer, json!({"type":"tool.result", "thread_id":p.thread,
                               "tool_call_id":call,"tool_name":req.name, "result":{"success":true,"data":{
                               "review_id":result["data"]["review_id"],"identity_state":"requested_only",
                               "coverage":"unknown","review_ready":false,"native_review":true}}})));
                        }
                        let _ = tx.try_send(reply);
                        return out;
                    }
                    // Recheck live catalog capacity at approval time so concurrent `create_tab` /
                    // `open_article` confirmations competing for the final slot cannot exceed `MAX_TABS` (`R22-P2-05`).
                    if ((req.name == "create_tab" && req.tab.is_some())
                        || (req.name == "navigate" && req.params["open_article"] == true))
                        && !self.can_admit_tab_creation(
                            peer,
                            &p.thread,
                            req.name == "create_tab",
                            now,
                        )
                    {
                        let _ = tx.try_send(Err("临时标签已满，请检查已有页面。".into()));
                        return out;
                    }
                    // Stage-2 -> Stage-3 cryptographic `approval_handle` mint + atomic verification/consumption
                    // for `activate_link_v2` and `focused_enter_v2` (`docs/ROADMAP.md §3.4(3)-(4)`).
                    if let Some(req_cap) = req.required_v2_cap()
                        && !self
                            .peer_caps
                            .get(&peer)
                            .is_some_and(|c| c.supports(req_cap))
                    {
                        if let Some((_, resolved)) = out.first_mut() {
                            resolved["approved"] = json!(false);
                        }
                        let _ = tx
                            .try_send(Err("当前连接不再支持该 v2 浏览器能力，已取消操作。".into()));
                        return out;
                    }
                    req.partial_snapshot_v2 = self
                        .peer_caps
                        .get(&peer)
                        .is_some_and(|c| c.supports(CAP_PARTIAL_SNAPSHOT_V2));
                    if let Some(stage) = req.v2_stage.clone() {
                        let Some(tab) = req.tab else {
                            let _ = tx.try_send(Err("页面授权已失效。".into()));
                            return out;
                        };
                        let Some(nav_key) = req.navigation_key.as_deref() else {
                            let _ = tx.try_send(Err("页面指纹绑定已失效。".into()));
                            return out;
                        };
                        match stage {
                            V2Stage::ActivateLinkExecute {
                                element_id,
                                snapshot_id,
                                target_sha256,
                                ext_binding,
                                ..
                            } => {
                                if !self
                                    .peer_caps
                                    .get(&peer)
                                    .is_some_and(|c| c.supports(CAP_ACTIVATE_LINK_V2))
                                {
                                    let _ =
                                        tx.try_send(Err("当前连接不再支持 v2 链接激活。".into()));
                                    return out;
                                }
                                let handle = self.approvals.mint(BoundApproval {
                                    peer,
                                    thread: p.thread.clone(),
                                    tab,
                                    navigation_key: nav_key.to_owned(),
                                    snapshot_id: snapshot_id.clone(),
                                    element_id,
                                    action: "activate_link".into(),
                                    target_sha256: target_sha256.clone(),
                                    ext_binding: ext_binding.clone(),
                                    effective_submit_digest: None,
                                    expires_at: now + Duration::from_secs(60),
                                });
                                let consumed = self.approvals.consume(
                                    &handle,
                                    &ApprovalCheck {
                                        peer,
                                        thread: &p.thread,
                                        tab,
                                        navigation_key: nav_key,
                                        snapshot_id: &snapshot_id,
                                        element_id,
                                        action: "activate_link",
                                        target_sha256: &target_sha256,
                                        ext_binding: &ext_binding,
                                        effective_submit_digest: None,
                                    },
                                );
                                if !consumed {
                                    let _ = tx
                                        .try_send(Err("审批绑定核验失败，未向浏览器派发。".into()));
                                    return out;
                                }
                                for c in self.catalogs.values_mut() {
                                    if let Some(t) = c.tabs.get_mut(&tab) {
                                        t.snapshot = None;
                                    }
                                }
                                req.params = json!({
                                    "tabId": tab,
                                    "snapshot_id": snapshot_id,
                                    "element_id": element_id,
                                    "phase": "execute",
                                    "approval_handle": handle,
                                    "ext_binding": ext_binding,
                                    "target_sha256": target_sha256
                                });
                            }
                            V2Stage::FocusedEnterExecute {
                                element_id,
                                snapshot_id,
                                current_value_sha256,
                                effective_submit_digest,
                                ext_binding,
                                requires_takeover,
                                ..
                            } => {
                                if requires_takeover {
                                    let _ = tx.try_send(Ok(json!({
                                        "success": false,
                                        "error_code": "HUMAN_TAKEOVER_REQUIRED",
                                        "proven_not_dispatched": true,
                                        "dispatched": false
                                    })));
                                    return out;
                                }
                                if !self
                                    .peer_caps
                                    .get(&peer)
                                    .is_some_and(|c| c.supports(CAP_FOCUSED_ENTER_V2))
                                {
                                    let _ =
                                        tx.try_send(Err("当前连接不再支持聚焦回车提交。".into()));
                                    return out;
                                }
                                let handle = self.approvals.mint(BoundApproval {
                                    peer,
                                    thread: p.thread.clone(),
                                    tab,
                                    navigation_key: nav_key.to_owned(),
                                    snapshot_id: snapshot_id.clone(),
                                    element_id,
                                    action: "press_enter".into(),
                                    target_sha256: current_value_sha256.clone(),
                                    ext_binding: ext_binding.clone(),
                                    effective_submit_digest: Some(effective_submit_digest.clone()),
                                    expires_at: now + Duration::from_secs(60),
                                });
                                let consumed = self.approvals.consume(
                                    &handle,
                                    &ApprovalCheck {
                                        peer,
                                        thread: &p.thread,
                                        tab,
                                        navigation_key: nav_key,
                                        snapshot_id: &snapshot_id,
                                        element_id,
                                        action: "press_enter",
                                        target_sha256: &current_value_sha256,
                                        ext_binding: &ext_binding,
                                        effective_submit_digest: Some(&effective_submit_digest),
                                    },
                                );
                                if !consumed {
                                    let _ = tx.try_send(Err(
                                        "聚焦回车审批绑定核验失败，未向浏览器派发。".into(),
                                    ));
                                    return out;
                                }
                                for c in self.catalogs.values_mut() {
                                    if let Some(t) = c.tabs.get_mut(&tab) {
                                        t.snapshot = None;
                                    }
                                }
                                req.params = json!({
                                    "tabId": tab,
                                    "key": "Enter",
                                    "snapshot_id": snapshot_id,
                                    "element_id": element_id,
                                    "phase": "execute_enter",
                                    "approval_handle": handle,
                                    "ext_binding": ext_binding,
                                    "current_value_sha256": current_value_sha256,
                                    "effective_submit_digest": effective_submit_digest
                                });
                            }
                            _ => {}
                        }
                    }
                    // Do NOT commit `dispatch_gate` here — `Host::commit_prepared_frames`
                    // persists the dispatch journal FIRST and atomically commits the gate
                    // right before wire send (P0-06).
                    if let Some(offer) = p.page_offer.take()
                        && msg["allow_task_page_reads"] == true
                    {
                        offer.accept(now);
                    }
                    out.push(self.issue(p, req, tx, now));
                    out
                } else {
                    if !tx.is_closed() && now < p.deadline {
                        let blocked_tabs = self.conflicting_tab_ids(peer, &p);
                        let mut result = req.receipt(
                            msg,
                            peer,
                            &p.thread,
                            p.start,
                            &mut self.catalogs,
                            &p.invalidated,
                            &blocked_tabs,
                        );
                        if let Some(tab) = req.tab
                            && let Some(page) = self
                                .catalogs
                                .get(&p.thread)
                                .filter(|c| c.peer == peer && c.deadline > now)
                                .and_then(|c| c.tabs.get(&tab))
                        {
                            self.memory.record(&p.thread, &page.origin, &req, msg);
                        }
                        let verified_success =
                            result.as_ref().is_ok_and(|value| value["success"] == true);
                        // Reconcile late `list_tabs` receipts started BEFORE a sibling's verified
                        // `create_tab` / `open_article` completed so `extra_live_tabs` never resets
                        // to 0 and misses the newly created tab (`R21-P2-02`).
                        if req.name == "list_tabs" && verified_success {
                            let cutoff = now.checked_sub(Duration::from_secs(180)).unwrap_or(now);
                            if let Some(created) = self.peer_created_tabs.get_mut(&peer) {
                                created.retain(|(_, at, _)| *at >= cutoff);
                                if let Some(cat) = self.catalogs.get_mut(&p.thread) {
                                    for (seq, _, cid) in created.iter() {
                                        if *seq > p.start_seq
                                            && !cid.is_some_and(|id| cat.contains_live_tab(id))
                                        {
                                            cat.note_live_tab(*cid);
                                        }
                                    }
                                }
                            }
                            // Reconcile sibling live-tab observations that completed while this
                            // delayed `list_tabs` was in flight (`R36-P1-05`), keeping them
                            // capacity-only in `extra_live_tab_ids` (never model-visible `tabs`).
                            self.reconcile_deferred_observed_tabs(
                                peer,
                                &p.thread,
                                &p.deferred_observed_tabs,
                                None,
                            );
                            // Monotonically record all live tabs observed in this successful
                            // same-peer `list_tabs` onto:
                            // 1) creation requests STILL in `Phase::Confirm` (not yet dispatched),
                            //    preventing transient sibling catalog loss of preexisting-tab attribution (`R33-P1-02`);
                            // 2) executing/draining creations AND overlapping `list_tabs` requests
                            //    as deferred capacity-only observations (`R35-P1-03`, `R36-P1-05`);
                            // 3) every other live same-peer catalog's internal `extra_live_tab_ids`
                            //    capacity tracker (never granting model access to `tabs`), so approval-time
                            //    `can_admit_tab_creation` reflects newly observed physical tabs even after
                            //    the observing sibling thread finishes (`R34-P1-05`).
                            if let Some(closed) = self.peer_closed_tabs.get_mut(&peer) {
                                closed.retain(|(_, at, _)| *at >= cutoff);
                            }
                            let obs_seq = self.next_seq();
                            let closed_after_start: BTreeSet<u64> = self
                                .peer_closed_tabs
                                .get(&peer)
                                .into_iter()
                                .flatten()
                                .filter(|(seq, _, _)| *seq > p.start_seq)
                                .map(|(_, _, id)| *id)
                                .collect();
                            if let Some(cat) = self.catalogs.get(&p.thread) {
                                let observed: Vec<u64> = cat
                                    .tabs
                                    .keys()
                                    .copied()
                                    .chain(cat.extra_live_tab_ids.iter().copied())
                                    .filter(|id| !closed_after_start.contains(id))
                                    .collect();
                                for other in self.pending.values_mut() {
                                    if other.peer != peer {
                                        continue;
                                    }
                                    if other.tab_op.is_some_and(TabOpKind::is_creation) {
                                        if matches!(other.phase, Phase::Confirm(_)) {
                                            other.preexisting_tabs.extend(observed.iter().copied());
                                        } else {
                                            // Defer unrelated live-tab capacity updates until
                                            // Execute/Drain creation settles (`R35-P1-03`).
                                            for &id in &observed {
                                                other
                                                    .deferred_observed_tabs
                                                    .entry(id)
                                                    .and_modify(|seq| *seq = (*seq).max(obs_seq))
                                                    .or_insert(obs_seq);
                                            }
                                        }
                                    } else if other
                                        .work
                                        .as_ref()
                                        .is_some_and(|(r, _)| r.name == "list_tabs")
                                    {
                                        // Preserve overlapping observations on delayed `list_tabs`
                                        // requests as capacity-only IDs (`R36-P1-05`).
                                        for &id in &observed {
                                            other
                                                .deferred_observed_tabs
                                                .entry(id)
                                                .and_modify(|seq| *seq = (*seq).max(obs_seq))
                                                .or_insert(obs_seq);
                                        }
                                    }
                                }
                                let executing_creation_threads: BTreeSet<String> = self
                                    .pending
                                    .values()
                                    .filter(|o| {
                                        o.peer == peer
                                            && matches!(o.phase, Phase::Execute | Phase::Drain)
                                            && o.tab_op.is_some_and(TabOpKind::is_creation)
                                    })
                                    .map(|o| o.thread.clone())
                                    .collect();
                                for (tid, other_cat) in self.catalogs.iter_mut() {
                                    if tid != &p.thread
                                        && other_cat.peer == peer
                                        && other_cat.deadline > now
                                        && !executing_creation_threads.contains(tid)
                                    {
                                        for &id in &observed {
                                            other_cat.note_live_tab(Some(id));
                                        }
                                    }
                                }
                            }
                        }
                        // Reconcile physical `create_tab` disposition separately from verified
                        // success using the shared classifier: verified creations already added
                        // the tab to the caller's catalog; retained/unverified/uncertain
                        // creations preserve the physical tab on ALL peer catalogs (`R24-P1-02`).
                        if req.name == "create_tab" {
                            let mut rolled_back_id = None;
                            if verified_success {
                                let created_id =
                                    result.as_ref().ok().and_then(|v| v["data"]["id"].as_u64());
                                self.record_peer_tab_creation(
                                    peer,
                                    Some(&p.thread),
                                    created_id,
                                    now,
                                );
                            } else {
                                match classify_tab_creation_disposition(
                                    msg,
                                    TabOpKind::CreateTab,
                                    &blocked_tabs,
                                ) {
                                    TabCreationDisposition::MayHaveLiveTab {
                                        tab_id: created_id,
                                    } => {
                                        self.record_peer_tab_creation(peer, None, created_id, now);
                                    }
                                    TabCreationDisposition::NoLiveTab {
                                        rolled_back_id: Some(rb_id),
                                    } => {
                                        rolled_back_id = Some(rb_id);
                                        self.record_peer_tab_rollback(peer, rb_id, now);
                                    }
                                    TabCreationDisposition::NoLiveTab {
                                        rolled_back_id: None,
                                    } => {}
                                }
                            }
                            self.reconcile_deferred_observed_tabs(
                                peer,
                                &p.thread,
                                &p.deferred_observed_tabs,
                                rolled_back_id,
                            );
                        }
                        if (req.name == "navigate"
                            || (req.name == "activate_link" && !req.is_stage1_v2_resolve())
                            || matches!(req.v2_stage, Some(V2Stage::FocusedEnterExecute { .. }))
                            || (req.name == "close_tab" && verified_success))
                            && let Some(id) = req.tab
                        {
                            if verified_success {
                                self.memory.thaw(&p.thread, id);
                            }
                            let opens_article =
                                req.name == "navigate" && req.params["open_article"] == true;
                            let closed_tab = req.name == "close_tab";
                            if closed_tab {
                                if let Some(log) = self.peer_created_tabs.get_mut(&peer) {
                                    log.retain(|(_, _, cid)| *cid != Some(id));
                                }
                                self.record_peer_tab_closed(peer, id, now);
                            }
                            self.revoke(id, None, None, false, closed_tab.then_some(peer));
                            // Reconcile physical article tab creation across ALL outcomes using
                            // the shared disposition classifier (`R23-P2-01`, `R24-P1-02`, `R24-P2-02`):
                            // - `MayHaveLiveTab` retains physical tab ID (deduped against sibling lists);
                            // - `NoLiveTab { rolled_back_id: Some(rb) }` removes `rb` from sibling catalogs.
                            if opens_article {
                                let mut rolled_back_id = None;
                                if verified_success {
                                    let opened_id = tab_id(&msg["result"]["data"]["id"]);
                                    self.record_peer_tab_creation(peer, None, opened_id, now);
                                } else {
                                    match classify_tab_creation_disposition(
                                        msg,
                                        TabOpKind::OpenArticle,
                                        &blocked_tabs,
                                    ) {
                                        TabCreationDisposition::MayHaveLiveTab {
                                            tab_id: opened_id,
                                        } => {
                                            self.record_peer_tab_creation(
                                                peer, None, opened_id, now,
                                            );
                                        }
                                        TabCreationDisposition::NoLiveTab {
                                            rolled_back_id: Some(rb_id),
                                        } => {
                                            rolled_back_id = Some(rb_id);
                                            self.record_peer_tab_rollback(peer, rb_id, now);
                                        }
                                        TabCreationDisposition::NoLiveTab {
                                            rolled_back_id: None,
                                        } => {}
                                    }
                                }
                                self.reconcile_deferred_observed_tabs(
                                    peer,
                                    &p.thread,
                                    &p.deferred_observed_tabs,
                                    rolled_back_id,
                                );
                            }
                        }
                        // Stage-1 -> Stage-2 promotion for v2 `activate_link` and `focused_enter`:
                        if req.is_stage1_v2_resolve()
                            && let Ok(resolved) = &result
                            && resolved["success"] == true
                        {
                            let Some(catalog) = self.catalogs.get(&p.thread) else {
                                let _ = tx.try_send(Err("页面授权已到期。".into()));
                                return vec![];
                            };
                            let Some(tab) = req.tab else {
                                let _ = tx.try_send(Err("页面授权已到期。".into()));
                                return vec![];
                            };
                            let Some(page) = catalog.tabs.get(&tab) else {
                                let _ = tx.try_send(Err("页面授权已到期。".into()));
                                return vec![];
                            };
                            let d = &resolved["data"];
                            match req.v2_stage.clone() {
                                Some(V2Stage::ActivateLinkResolve {
                                    element_id,
                                    snapshot_id,
                                }) => {
                                    let target_sha256 =
                                        d["target_sha256"].as_str().unwrap_or_default().to_owned();
                                    let ext_binding =
                                        d["ext_binding"].as_str().unwrap_or_default().to_owned();
                                    let display_url =
                                        d["display_url"].as_str().unwrap_or_default().to_owned();
                                    let _origin =
                                        d["origin"].as_str().unwrap_or_default().to_owned();
                                    let same_origin = d["same_origin"].as_bool().unwrap_or(false);
                                    let has_query = d["has_query"].as_bool().unwrap_or(false);
                                    let scope_note = if same_origin {
                                        "同站链接"
                                    } else {
                                        "跨站链接（将跳转到新站点）"
                                    };
                                    let query_note =
                                        if has_query { " · 含查询参数" } else { "" };
                                    req.display_url = Some(display_url.clone());
                                    req.preview = format!(
                                        "Chrome 标签页 #{tab} · {}\n确认激活{scope_note} #{element_id}{query_note}\n脱敏目标：{display_url}\n目标指纹前8位：{}…\n点击确认后才会向扩展签发单次绑定句柄并跳转。",
                                        page.display_url,
                                        &target_sha256[..target_sha256.len().min(8)]
                                    );
                                    req.v2_stage = Some(V2Stage::ActivateLinkExecute {
                                        element_id,
                                        snapshot_id,
                                        target_sha256,
                                        ext_binding,
                                        display_url,
                                        same_origin,
                                    });
                                }
                                Some(V2Stage::FocusedEnterResolve {
                                    element_id,
                                    snapshot_id,
                                }) => {
                                    let requires_takeover =
                                        d["requires_takeover"].as_bool().unwrap_or(true)
                                            || d["cross_origin_or_unsafe_override"]
                                                .as_bool()
                                                .unwrap_or(true);
                                    let current_value_sha256 = d["current_value_sha256"]
                                        .as_str()
                                        .unwrap_or_default()
                                        .to_owned();
                                    let effective_submit_digest = d["effective_submit_digest"]
                                        .as_str()
                                        .unwrap_or_default()
                                        .to_owned();
                                    let ext_binding =
                                        d["ext_binding"].as_str().unwrap_or_default().to_owned();
                                    let display_action_url = d["display_action_url"]
                                        .as_str()
                                        .unwrap_or_default()
                                        .to_owned();
                                    let effective_method = d["effective_method"]
                                        .as_str()
                                        .unwrap_or("get")
                                        .to_ascii_uppercase();
                                    let will_submit = d["will_submit"].as_bool().unwrap_or(true);
                                    req.display_url = Some(display_action_url.clone());
                                    if requires_takeover {
                                        let reason = d["takeover_reason"].as_str().unwrap_or(
                                            "检测到敏感表单或跨源/非安全提交覆盖，强制要求人工接管",
                                        );
                                        req.preview = format!(
                                            "强制人工接管 · Chrome 标签页 #{tab} · {}\n原因：{reason}\n目标提交：{effective_method} {display_action_url}\n检测到敏感输入字段或跨源/非安全提交覆盖。禁止通过自动确认或 Enter 放行，请在 Chrome 亲自完成操作，然后点击「拒绝」或「停止任务」。",
                                            page.display_url
                                        );
                                        req.v2_stage = Some(V2Stage::FocusedEnterExecute {
                                            element_id,
                                            snapshot_id,
                                            current_value_sha256,
                                            effective_submit_digest,
                                            ext_binding,
                                            requires_takeover: true,
                                        });
                                    } else {
                                        let submit_note = if will_submit {
                                            format!(
                                                "提交目标：{effective_method} {display_action_url}"
                                            )
                                        } else {
                                            "按 HTML 规范不会触发表单隐式提交，仅发送 Enter 键事件"
                                                .into()
                                        };
                                        req.preview = format!(
                                            "Chrome 标签页 #{tab} · {}\n确认在聚焦输入框 #{element_id} 发送 Enter\n{submit_note}\n提交摘要前8位：{}…\n若执行前焦点漂移或表单提交目标变化，扩展将自动拒绝且不重新聚焦。",
                                            page.display_url,
                                            &effective_submit_digest
                                                [..effective_submit_digest.len().min(8)]
                                        );
                                        req.v2_stage = Some(V2Stage::FocusedEnterExecute {
                                            element_id,
                                            snapshot_id,
                                            current_value_sha256,
                                            effective_submit_digest,
                                            ext_binding,
                                            requires_takeover: false,
                                        });
                                    }
                                }
                                _ => {}
                            }
                            req.deadline = req
                                .deadline
                                .min(catalog.deadline)
                                .min(now + Duration::from_secs(45));
                            let timeout = req.deadline.saturating_duration_since(now).as_millis();
                            if timeout == 0 {
                                let _ = tx.try_send(Err("页面授权已到期。".into()));
                                return vec![];
                            }
                            if p.cancel.load(Ordering::Acquire) || p.active_clock.is_expired() {
                                let _ = tx.try_send(Err(
                                    "工具执行已达到单轮时间上限，已停止继续执行。".into(),
                                ));
                                return vec![];
                            }
                            let next_gate = Arc::new(AtomicU8::new(crate::host::GATE_PREPARING));
                            if let Some(ref slot) = p.stage_gate {
                                *slot.lock().unwrap_or_else(|e| e.into_inner()) = next_gate.clone();
                            }
                            p.sent.store(false, Ordering::Release);
                            return self.confirm_with(
                                peer,
                                &p.thread,
                                req,
                                tx,
                                now,
                                timeout,
                                p.cancel,
                                p.sent,
                                p.op_id,
                                p.active_clock,
                                p.receiver,
                                Some(next_gate),
                                p.stage_gate,
                                p.terminal_outcome,
                                p.remote_notice,
                            );
                        }
                        if (req
                            .capture
                            .as_ref()
                            .is_some_and(|review| review.proof.is_none())
                            || (req.name == "browser_download"
                                && req.params.get("native_download").is_none()))
                            && let Ok(data) = &result
                            && data["success"] != false
                            && !crate::inference::receipt_proves_not_dispatched(data)
                        {
                            // No picture in a WS confirmation or broadcast. The
                            // Cockpit reads its own preview privately from Chrome.
                            let Some(catalog) = self.catalogs.get(&p.thread) else {
                                let _ = tx.try_send(Err("页面授权已到期。".into()));
                                return vec![];
                            };
                            let Some(tab) = data["tabId"].as_u64() else {
                                let _ = tx.try_send(Err("Chrome 返回了无法核对的回执。".into()));
                                return vec![];
                            };
                            let Some(page) = catalog.tabs.get(&tab) else {
                                let _ = tx.try_send(Err("页面授权已到期。".into()));
                                return vec![];
                            };
                            let origin = &page.origin;
                            let data = data.clone();
                            if let Some(review) = &mut req.capture {
                                req.params = json!({"tabId":tab,"native_preview":data["ticket"]});
                                req.preview = review.review(data, tab, origin);
                            } else {
                                req.request_save(&data, tab, origin);
                            }
                            req.deadline = catalog.deadline.min(now + Duration::from_secs(45));
                            let timeout = req.deadline.saturating_duration_since(now).as_millis();
                            if timeout == 0 {
                                let _ = tx.try_send(Err("页面授权已到期。".into()));
                                return vec![];
                            }
                            if p.cancel.load(Ordering::Acquire) || p.active_clock.is_expired() {
                                let _ = tx.try_send(Err(
                                    "工具执行已达到单轮时间上限，已停止继续执行。".into(),
                                ));
                                return vec![];
                            }
                            // Multi-stage confirmation gets its OWN fresh cancellable
                            // stage dispatch gate so Stage 2 remains cancellable until
                            // its own post-journal dispatch boundary (P0-06).
                            let next_gate = Arc::new(AtomicU8::new(crate::host::GATE_PREPARING));
                            if let Some(ref slot) = p.stage_gate {
                                *slot.lock().unwrap_or_else(|e| e.into_inner()) = next_gate.clone();
                            }
                            p.sent.store(false, Ordering::Release);
                            return self.confirm_with(
                                peer,
                                &p.thread,
                                req,
                                tx,
                                now,
                                timeout,
                                p.cancel,
                                p.sent,
                                p.op_id,
                                p.active_clock,
                                p.receiver,
                                Some(next_gate),
                                p.stage_gate,
                                p.terminal_outcome,
                                p.remote_notice,
                            );
                        }
                        // Classify and atomically publish verified browser execution outcome
                        // BEFORE blocking SQLite persistence (`settle_verified_operation_by_id`
                        // or `note_page`) so a local observation-store error or worker active-clock
                        // deadline cannot misclassify a verified browser receipt as `OutcomeUnknown`
                        // (`R22-P2-06`, `R23-P2-05`, `R23-P2-06`).
                        let is_stage1_readonly = (req.name == "browser_download"
                            && req.params.get("native_download").is_none())
                            || req.is_stage1_v2_resolve();
                        let settle_name = if req.name == "browser_download"
                            && req.params.get("native_download").is_none()
                        {
                            "browser_download_inspect"
                        } else if matches!(req.v2_stage, Some(V2Stage::ActivateLinkResolve { .. }))
                        {
                            "activate_link_resolve"
                        } else if matches!(req.v2_stage, Some(V2Stage::FocusedEnterResolve { .. }))
                        {
                            "press_enter_resolve"
                        } else {
                            req.name
                        };
                        let (executor_uncertain, executor_outcome) =
                            crate::host::settle_tool_outcome(
                                settle_name,
                                p.sent.load(Ordering::Acquire),
                                false,
                                &result,
                            );
                        if !is_stage1_readonly
                            && !executor_uncertain
                            && let Some(code) =
                                crate::host::encode_terminal_outcome(executor_outcome)
                        {
                            p.terminal_outcome.store(code, Ordering::Release);
                        }
                        if let Some(db) = db
                            && !is_stage1_readonly
                            && !executor_uncertain
                        {
                            let raw_op = p.op_id.load(Ordering::Acquire);
                            if raw_op > 0
                                && db
                                    .settle_verified_operation_by_id(
                                        raw_op,
                                        req.name,
                                        executor_outcome,
                                    )
                                    .is_err()
                            {
                                // Retain the verified terminal outcome by operation ID if SQLite
                                // timed out on a write lock so subsequent stop/receipt processing
                                // reconciles durably instead of promoting `OutcomeUnknown` (`R24-P2-04`).
                                db.defer_verified_settlement(raw_op, req.name, executor_outcome);
                            }
                        }
                        if req.outbound.is_none()
                            && matches!(req.name, "create_tab" | "close_tab" | "get_page_text")
                            && verified_success
                            && let (Ok(value), Some(db), Some(execution)) =
                                (&mut result, db, req.execution.as_deref())
                            && let Err(e) = db.note_page(
                                &p.thread,
                                execution,
                                id,
                                req.name,
                                &mut value["data"],
                                msg["result"]["data"]["threats_removed"]
                                    .as_array()
                                    .is_some_and(Vec::is_empty),
                            )
                        {
                            result = Err(e);
                        }
                        if result
                            .as_ref()
                            .is_ok_and(|value| value["data"].get("approved_comparison").is_some())
                        {
                            result = Err("比较记录未获本机确认。".into());
                        }
                        if tx.try_send(result).is_err() {
                            self.catalogs.remove(&p.thread);
                        }
                    } else {
                        // Execute receipt arrived after receiver closed or execution deadline
                        // elapsed (e.g. between `tick()` and `handle_with_store`): reconcile
                        // physical tab state identically to `Phase::Drain` (`R26-P1-02`, `R26-P2-06`).
                        self.reconcile_headless_tab_receipt(peer, &p, msg, now);
                        self.catalogs.remove(&p.thread);
                    }
                    vec![]
                }
            }
            "fleet.status" => vec![(peer, self.fleet(peer))],
            "tab.force_release" => {
                let Some(tab) = tab_id(&msg["tab_id"]) else {
                    return vec![(peer, error("INVALID_TAB_ID"))];
                };
                let (mut out, count, draining) = self.revoke(tab, Some(peer), None, false, None);
                out.push((
                    peer,
                    json!({"type":"tab.force_release_result", "tab_id":tab,
                    "rejected_pending":count, "was_draining":draining,"fleet":self.fleet(peer)}),
                ));
                out
            }
            "tab.navigated" => tab_id(&msg["tabId"]).map_or_else(Vec::new, |id| {
                if msg["outbound_only"] == true {
                    self.revoke(id, Some(peer), None, true, None).0
                } else if msg["closed"] == true {
                    // Confirmed manual tab closure from `chrome.tabs.onRemoved` (`R37-P2-03`):
                    // record the closure sequence so delayed `list_tabs` capacity reconciliation
                    // drops this tab ID and frees the slot.
                    let now = Instant::now();
                    if let Some(log) = self.peer_created_tabs.get_mut(&peer) {
                        log.retain(|(_, _, cid)| *cid != Some(id));
                    }
                    self.record_peer_tab_closed(peer, id, now);
                    self.revoke(id, None, None, false, Some(peer)).0
                } else {
                    self.revoke(id, None, Some((peer, msg["url"].as_str())), false, None)
                        .0
                }
            }),
            _ => vec![],
        }
    }

    pub(super) fn fleet(&self, peer: u64) -> Value {
        let ts = Utc::now();
        let now = Instant::now();
        let locks: Vec<_> = self
            .pending
            .values()
            .filter(|p| p.peer == peer)
            .filter_map(|p| p.lock(now, ts.timestamp_millis()))
            .collect();
        json!({"type":"fleet.status","at":ts.to_rfc3339(),"workers":[],"worker_count":0,
            "locks":locks,"lock_count":locks.len()})
    }

    // A manual release applies only to the caller. Navigation and confirmed
    // closure invalidate all collisions without sharing another peer's fleet.
    fn revoke(
        &mut self,
        tab: u64,
        owner: Option<u64>,
        opening: Option<(u64, Option<&str>)>,
        outbound_only: bool,
        closed_by_peer: Option<u64>,
    ) -> (Events, usize, bool) {
        let applies =
            |peer, outbound| owner.is_none_or(|id| id == peer) && (!outbound_only || outbound);
        for c in self
            .catalogs
            .values_mut()
            .filter(|c| applies(c.peer, c.outbound.is_some()))
        {
            if c.tabs.remove(&tab).is_some() {
                // Separate conservative cross-peer grant invalidation from peer-specific
                // closure accounting: when peer A closes tab 77, peer B's tab 77 stays live
                // in profile B so its internal live identity is preserved (`R23-P2-03`, `R24-P2-01`).
                if closed_by_peer != Some(c.peer) {
                    c.extra_live_tab_ids.insert(tab);
                } else {
                    c.extra_live_tab_ids.remove(&tab);
                }
            } else if closed_by_peer == Some(c.peer) {
                // Only decrement untracked extra count for catalogs on the SAME peer that
                // closed the tab, never for unrelated peers (`R20-P2-05`).
                c.remove_closed_tab(tab);
            }
        }
        for p in self
            .pending
            .values_mut()
            .filter(|p| applies(p.peer, p.outbound()) && matches!(p.phase, Phase::Execute))
        {
            // The browser announces a freshly created tab's first URL before
            // the task claim is returned. Only that exact URL is expected.
            let creating_other_url = p.work.as_ref().is_some_and(|(req, _)| {
                let expected = match req.name {
                    "create_tab" => &req.params["url"],
                    "navigate" if req.params["open_article"] == true => &req.params["target_url"],
                    _ => return false,
                };
                !opening
                    .is_some_and(|(peer, url)| peer == p.peer && url.is_some_and(|u| expected == u))
            });
            let listing = p.tab.is_none()
                && p.work
                    .as_ref()
                    .is_none_or(|(req, _)| req.name != "create_tab");
            if (listing || creating_other_url)
                && (p.invalidated.len() < 128 || p.invalidated.contains_key(&tab))
            {
                let entry = p.invalidated.entry(tab).or_insert(false);
                if closed_by_peer == Some(p.peer) {
                    *entry = true;
                }
            }
        }
        let mut count = 0;
        let mut draining = false;
        let events = self.cancel(|p| {
            if !applies(p.peer, p.outbound()) {
                return false;
            }
            if p.tab == Some(tab) {
                // Grants and snapshots have already been revoked above. Retain
                // only the pending receipt for an in-flight navigation, link
                // activation, or focused Enter submission on the same peer.
                if matches!(p.phase, Phase::Execute)
                    && owner.is_none()
                    && closed_by_peer.is_none()
                    && !outbound_only
                    && opening.is_some_and(|(peer, url)| {
                        peer == p.peer
                            && p.work.as_ref().is_some_and(|(req, _)| {
                                (req.name == "navigate"
                                    && req.params["open_article"] != true
                                    && url.is_some_and(|u| req.params["target_url"] == u))
                                    || matches!(
                                        req.v2_stage,
                                        Some(
                                            V2Stage::ActivateLinkExecute { .. }
                                                | V2Stage::FocusedEnterExecute { .. }
                                        )
                                    )
                            })
                    })
                {
                    return false;
                }
                count += usize::from(p.work.is_some());
                draining = !matches!(p.phase, Phase::Confirm(_));
                true
            } else {
                // A list already in flight may still contain the pre-navigation page.
                p.invalidated.len() >= 128
            }
        });
        (events, count, draining)
    }

    /// Reconcile physical tab creation, rollback, and confirmed `close_tab` for
    /// receipts whose originating worker is no longer listening (`Phase::Drain` OR
    /// `Phase::Execute` after receiver close/deadline expiry) (`R24-P1-02`, `R24-P2-02`,
    /// `R26-P1-02`, `R26-P2-06`).
    fn reconcile_headless_tab_receipt(
        &mut self,
        peer: u64,
        p: &Pending,
        msg: &Value,
        now: Instant,
    ) {
        let Some(op) = p.tab_op else {
            return;
        };
        match op {
            TabOpKind::CreateTab | TabOpKind::OpenArticle => {
                let blocked_tabs = self.conflicting_tab_ids(peer, p);
                let mut rolled_back_id = None;
                match classify_tab_creation_disposition(msg, op, &blocked_tabs) {
                    TabCreationDisposition::MayHaveLiveTab { tab_id: created_id } => {
                        self.record_peer_tab_creation(peer, None, created_id, now);
                    }
                    TabCreationDisposition::NoLiveTab {
                        rolled_back_id: Some(rb_id),
                    } => {
                        rolled_back_id = Some(rb_id);
                        self.record_peer_tab_rollback(peer, rb_id, now);
                    }
                    TabCreationDisposition::NoLiveTab {
                        rolled_back_id: None,
                    } => {}
                }
                self.reconcile_deferred_observed_tabs(
                    peer,
                    &p.thread,
                    &p.deferred_observed_tabs,
                    rolled_back_id,
                );
            }
            TabOpKind::CloseTab(closed_id) => {
                if receipt_confirms_close_tab(msg, closed_id) {
                    if let Some(log) = self.peer_created_tabs.get_mut(&peer) {
                        log.retain(|(_, _, cid)| *cid != Some(closed_id));
                    }
                    self.record_peer_tab_closed(peer, closed_id, now);
                    self.revoke(closed_id, None, None, false, Some(peer));
                }
            }
        }
    }

    pub fn disconnect(&mut self, peer: u64) {
        self.peer_caps.remove(&peer);
        self.approvals.clear_peer(peer);
        self.catalogs.retain(|_, c| c.peer != peer);
        self.peer_created_tabs.remove(&peer);
        self.peer_closed_tabs.remove(&peer);
        self.cancel(|p| p.peer == peer);
        // Clear tab-op flags and drop tabless Drain entries for the disconnected peer
        // so later `tick()` expiry cannot recreate `peer_created_tabs[peer]` (`R24-P2-02`).
        for p in self.pending.values_mut().filter(|p| p.peer == peer) {
            p.tab_op = None;
        }
        self.pending
            .retain(|_, p| !(p.peer == peer && p.tab.is_none()));
    }

    #[cfg(test)]
    pub(super) fn expire_drains_for_test(&mut self) {
        let past = Instant::now()
            .checked_sub(Duration::from_secs(1))
            .unwrap_or_else(Instant::now);
        for p in self.pending.values_mut() {
            if matches!(p.phase, Phase::Drain) {
                p.deadline = past;
            }
        }
    }

    #[cfg(test)]
    pub(super) fn peer_created_tabs_len(&self, peer: u64) -> usize {
        self.peer_created_tabs.get(&peer).map_or(0, Vec::len)
    }

    pub fn stop(&mut self, thread: &str) -> Events {
        self.catalogs.remove(thread);
        self.cancel(|p| p.thread == thread)
    }

    pub(super) fn preflight_state(
        &self,
        peer: Option<u64>,
        thread: &str,
    ) -> super::BrowserPreflightState {
        let now = Instant::now();
        let raw = self.catalogs.get(thread);
        let outbound_blocked = raw.is_some_and(|c| c.outbound.is_some());
        let had_existing_catalog = raw.is_some();
        let catalog = raw
            .filter(|c| peer.is_some_and(|p| c.peer == p) && c.deadline > now)
            .cloned();
        let chrome_live_tabs = catalog.as_ref().map_or(0, Catalog::live_tab_count);
        let in_flight_creations = peer.map_or(0, |p| self.in_flight_tab_creations(p));
        let thread_busy = self.pending.values().any(|p| p.thread == thread);
        let occupied_tabs: Vec<(u64, String, bool)> = self
            .pending
            .values()
            .filter_map(|p| {
                p.tab
                    .map(|tid| (tid, p.thread.clone(), matches!(p.phase, Phase::Confirm(_))))
            })
            .collect();
        let browser_pending_count = self.pending.values().filter(|p| !p.local()).count();
        let local_pending_count = self.pending.values().filter(|p| p.local()).count();
        let catalog_capacity_used = self.catalogs.len().saturating_add(
            self.pending
                .values()
                .filter(|p| p.tab.is_none() && !p.local())
                .count(),
        );
        let peer_caps = peer.and_then(|p| self.peer_caps.get(&p)).cloned();
        super::BrowserPreflightState::new(
            thread.to_owned(),
            catalog,
            peer_caps,
            self.memory.clone(),
            outbound_blocked,
            chrome_live_tabs,
            in_flight_creations,
            thread_busy,
            occupied_tabs,
            browser_pending_count,
            local_pending_count,
            catalog_capacity_used,
            had_existing_catalog,
        )
    }

    pub(super) fn site_busy(&self, peer: u64, thread: &str) -> bool {
        self.pending.values().any(|p| {
            p.thread == thread
                || (p.peer == peer && !p.local() && matches!(p.phase, Phase::Confirm(_)))
        })
    }

    pub(super) fn busy_for(&self, thread: &str) -> bool {
        self.pending.values().any(|p| p.thread == thread)
    }
    pub(super) fn busy(&self) -> bool {
        !self.pending.is_empty()
    }
    pub fn tick(&mut self) -> Events {
        let now = Instant::now();
        self.catalogs.retain(|_, c| c.deadline > now);
        let expired_drain_creations: Vec<(u64, String, BTreeMap<u64, u64>)> = self
            .pending
            .values()
            .filter(|p| {
                p.work.is_none()
                    && p.deadline <= now
                    && p.tab_op.is_some_and(TabOpKind::is_creation)
            })
            .map(|p| (p.peer, p.thread.clone(), p.deferred_observed_tabs.clone()))
            .collect();
        self.pending
            .retain(|_, p| p.work.is_some() || p.deadline > now);
        for (peer, thread, deferred) in expired_drain_creations {
            self.record_peer_tab_creation(peer, None, None, now);
            self.reconcile_deferred_observed_tabs(peer, &thread, &deferred, None);
        }
        self.cancel(|p| p.expired(now))
    }

    fn cancel(&mut self, mut matches: impl FnMut(&Pending) -> bool) -> Events {
        let now = Instant::now();
        let mut events = vec![];
        self.pending.retain(|id, p| {
            if !matches(p) {
                return true;
            }
            let Some((_, tx)) = p.work.take() else {
                return true;
            };
            if matches!(p.phase, Phase::Confirm(_)) {
                // Expire the active stage's dispatch gate on confirmation timeout/cancel
                // so Stage 2 of a 2-stage download/screenshot cleanly settles as unsent (`R19-P2-06`).
                if let Some(ref gate) = p.dispatch_gate {
                    let _ = crate::host::try_expire_dispatch_gate(gate);
                }
                let waited = now.saturating_duration_since(p.start);
                if p.active_clock.in_approval() {
                    p.active_clock.end_approval();
                } else {
                    p.active_clock.add_approval_wait(waited);
                }
                let _ = tx.try_send(Err("操作已停止或确认超时，未向浏览器发送指令。".into()));
                events.push((
                    p.peer,
                    json!({"type":"security.confirmation.expired","confirmation_id":id}),
                ));
                return false;
            }
            let _ = tx.try_send(Err(
                "操作已发出但等待已结束，请人工检查结果，勿自动重试。".into()
            ));
            // BrowserBridge has no in-flight cancel RPC. Retain the `Drain` entry
            // for any occupied tab OR in-flight tab creation (`create_tab` /
            // `open_article`) so reservations survive cancellation until receipt
            // or drain expiry reconciles peer capacity (`R23-P2-02`).
            if p.tab.is_none() && !p.tab_op.is_some_and(TabOpKind::is_creation) {
                return false;
            }
            p.phase = Phase::Drain;
            p.start = now;
            p.deadline = now + DRAIN;
            true
        });
        events
    }

    #[cfg(test)]
    pub(crate) fn pending_confirmation_id_for_test(&self) -> Option<(String, String)> {
        self.pending.iter().find_map(|(id, p)| match &p.phase {
            Phase::Confirm(nonce) => Some((id.clone(), nonce.clone())),
            _ => None,
        })
    }
}

#[cfg(test)]
impl super::Browser {
    pub(in crate::host) fn expire_confirmation_for_test(&mut self, id: &str) {
        let pending = self.calls.pending.get_mut(id).unwrap();
        assert!(matches!(pending.phase, Phase::Confirm(_)));
        pending.deadline = Instant::now();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn combined_launch_needs_a_scope_check_for_this_operation_and_receiver() {
        let mut calls = Calls::default();
        let args = json!({"plan_id":"plan","plan_task_id":"first","plan_task_attempt":1,
            "approved_brief":"核对首份报告"});
        let (_, _rx) = calls.dispatch(1, "chat", "spawn_worker", args).unwrap();
        let receiver = crate::store::taints::Receiver::new(
            crate::inference::Provider::Local,
            "http://127.0.0.1:1234/v1",
            "demo",
        );
        calls.set_pending_receiver_for_test("chat", receiver.clone(), None, None);
        let op = calls.pending.values().next().unwrap().op_id.clone();
        let offered =
            |calls: &Calls| calls.pending_confirmations(Some("chat"))[0].can_combine_handback;
        assert!(!offered(&calls));
        calls.offer_handback(&Arc::default(), &receiver);
        assert!(!offered(&calls));
        let mut other = receiver.clone();
        other.model = "other".into();
        calls.offer_handback(&op, &other);
        assert!(!offered(&calls));
        calls.offer_handback(&op, &receiver);
        assert!(offered(&calls));
    }

    #[test]
    fn summary_handback_needs_the_host_material_stamp_and_exact_recipient() {
        let receiver = crate::store::taints::Receiver::new(
            crate::inference::Provider::Local,
            "http://127.0.0.1:1234/v1",
            "demo",
        );
        let stamp = crate::host::fleet::handoff_receiver(&receiver).unwrap();
        // A regular handoff can have the same task name and prompt text.
        let plain = json!({"plan_id":"plan","plan_task_id":"D","plan_task_attempt":1,
            "approved_brief":"逐项回查原件","handoff_receiver":stamp});
        for (materials, changed_receiver, attempt, expected) in [
            (false, false, 1, false),
            (true, true, 1, false),
            (true, false, 2, false),
            (true, false, 1, true),
        ] {
            let mut args = plain.clone();
            args["plan_task_attempt"] = json!(attempt);
            if materials {
                args["approved_material_handoff"] = json!("a".repeat(64));
            }
            let mut calls = Calls::default();
            let (_, _rx) = calls.dispatch(1, "chat", "spawn_worker", args).unwrap();
            let mut current = receiver.clone();
            if changed_receiver {
                current.model = "changed".into();
            }
            calls.set_pending_receiver_for_test("chat", current.clone(), None, None);
            let op = calls.pending.values().next().unwrap().op_id.clone();
            calls.offer_handback(&op, &current);
            let view = calls.pending_confirmations(Some("chat")).pop().unwrap();
            assert_eq!(view.can_combine_handback, expected);
            assert_eq!(
                view.material_handoff_step.as_deref(),
                materials.then_some("D")
            );
        }
    }

    #[test]
    fn list_tabs_confirmation_matches_dispatched_scope_even_with_identical_previews() {
        let current = crate::host::web_intent::Intent::desktop("帮我总结当前网页");
        for (intent, expected) in [
            (Some(&current), "仅核对 Chrome 当前窗口的活动网页"),
            (None, "向模型提供标签页标题和网站"),
        ] {
            let mut calls = Calls::default();
            let (prompt, _rx) = calls
                .dispatch_scoped(1, "chat", "list_tabs", json!({}), None, intent)
                .unwrap();
            let mut card = calls.pending_confirmations(Some("chat")).pop().unwrap();
            card.preview.clear();
            assert_eq!(card.effect(), expected);
            let execute = calls.handle(
                1,
                "security.confirmation.response",
                &json!({"approved":true,"confirmation_id":card.confirmation_id,
                    "nonce_response":prompt[0].1["nonce_challenge"]}),
            );
            let call = &execute.last().unwrap().1;
            assert_eq!(call["type"], "tool.execute");
            assert_eq!(call["params"]["current_only"] == true, intent.is_some());
        }
    }

    #[test]
    fn local_approval_and_browser_limits_are_independent_but_thread_exclusion_is_shared() {
        for local_first in [true, false] {
            let mut c = Calls::default();
            let mut receivers = Vec::new();
            let mut dispatch = |c: &mut Calls, local: bool, thread: &str| {
                let (name, args) = if local {
                    ("search_threads", json!({"query":"fixture"}))
                } else {
                    ("list_tabs", json!({}))
                };
                let (prompts, rx) = c.dispatch(1, thread, name, args)?;
                assert_eq!(prompts[0].1["auto_confirm_eligible"], false);
                receivers.push(rx);
                Ok::<_, String>(())
            };
            for local in [local_first, !local_first] {
                for n in 0..MAX_ACTIVE {
                    let id = format!("{local}-{n}");
                    dispatch(&mut c, local, &id).unwrap();
                    assert!(c.site_busy(1, &id));
                    assert!(dispatch(&mut c, !local, &id).is_err());
                }
                let error = dispatch(&mut c, local, "overflow").unwrap_err();
                assert_eq!(error.contains("本机"), local);
                assert_eq!(c.site_busy(1, "other"), !local || !local_first);
                assert!(!c.site_busy(2, "other"));
            }
            assert_eq!(c.pending.len(), 2 * MAX_ACTIVE);
            c.disconnect(1);
            assert!(!c.busy());
            assert!(receivers.iter().all(|r| r.try_recv().unwrap().is_err()));
        }
    }

    #[test]
    fn drained_tab_holds_only_a_browser_slot_and_never_blocks_an_unrelated_local_approval() {
        let mut c = Calls::default();
        let execute = |c: &mut Calls, prompt: &Value| {
            c.handle(1,"security.confirmation.response",&json!({"approved":true,
                "confirmation_id":prompt["confirmation_id"],"nonce_response":prompt["nonce_challenge"]}))
                .pop().unwrap().1
        };
        for n in 1..=MAX_ACTIVE {
            let id = format!("page-{n}");
            let (prompt, rx) = c.dispatch(1, &id, "list_tabs", json!({})).unwrap();
            let call = execute(&mut c, &prompt[0].1);
            c.handle(1,"tool.result",&json!({"tool_call_id":call["tool_call_id"],
                "result":{"success":true,"data":[{"id":n,"url":"https://ex.test","navigation_key":"a".repeat(64)}]}}));
            assert!(rx.try_recv().unwrap().is_ok());
            let (prompt, rx) = c
                .dispatch(1, &id, "get_page_text", json!({"tabId":n}))
                .unwrap();
            assert_eq!(execute(&mut c, &prompt[0].1)["type"], "tool.execute");
            c.stop(&id);
            assert!(rx.try_recv().unwrap().is_err());
        }
        assert!(c.pending.values().all(|p| matches!(p.phase, Phase::Drain)));
        assert!(c.dispatch(1, "other", "list_tabs", json!({})).is_err());
        assert!(c.dispatch(1, "page-1", "list_workers", json!({})).is_err());
        let (_, fleet) = c.dispatch(1, "fleet", "list_workers", json!({})).unwrap();
        let (_, read) = c
            .dispatch(1, "docs", "search_knowledge", json!({"query":"topic"}))
            .unwrap();
        assert!(c.site_busy(1, "docs") && c.site_busy(1, "fleet"));
        assert!(!c.site_busy(1, "other"));
        assert_eq!(c.fleet(1)["lock_count"], MAX_ACTIVE);
        c.stop("fleet");
        assert!(fleet.try_recv().unwrap().is_err());
        assert!(read.try_recv().is_err());
    }

    #[test]
    fn monotonic_deadlines_block_late_approval_and_expire_drain_without_a_reply() {
        let mut c = Calls::default();
        let (prompt, rx) = c.dispatch(1, "a", "list_tabs", json!({})).unwrap();
        let approve = |msg: &Value| {
            json!({"type":"security.confirmation.response","approved":true,
            "confirmation_id":msg["confirmation_id"],"nonce_response":msg["nonce_challenge"]})
        };
        let expire = |c: &mut Calls| {
            c.pending.values_mut().next().unwrap().deadline = Instant::now();
            c.tick()
        };
        c.pending.values_mut().next().unwrap().deadline = Instant::now();
        let stop = json!({"type":"security.confirmation.response","confirmation_id":prompt[0].1["confirmation_id"],"approved":false,"stop_thread":true});
        assert!(c.confirm_target(1, &stop).is_none());
        assert_eq!(c.stop_target(1, &stop), Some("a"));
        assert!(c.stop_target(2, &stop).is_none());
        assert_eq!(expire(&mut c)[0].1["type"], "security.confirmation.expired");
        assert!(c.stop_target(1, &stop).is_none());
        let late = approve(&prompt[0].1);
        assert!(
            c.handle(1, late["type"].as_str().unwrap(), &late)
                .is_empty()
        );
        assert!(rx.try_recv().unwrap().is_err());
        let (prompt, rx) = c.dispatch(1, "a", "list_tabs", json!({})).unwrap();
        let call = c
            .handle(1, "security.confirmation.response", &approve(&prompt[0].1))
            .pop()
            .unwrap()
            .1;
        c.handle(
            1,
            "tool.result",
            &json!({"tool_call_id":call["tool_call_id"],
            "result":{"success":true,"data":[{"id":1,"url":"https://ex.test","navigation_key":"a".repeat(64)}]}}),
        );
        assert!(rx.try_recv().unwrap().is_ok());
        let (prompt, rx) = c
            .dispatch(1, "a", "get_page_text", json!({"tabId":1}))
            .unwrap();
        c.handle(1, "security.confirmation.response", &approve(&prompt[0].1));
        assert!(expire(&mut c).is_empty());
        assert!(rx.try_recv().unwrap().is_err());
        assert_eq!(c.fleet(1)["locks"][0]["state"], "FORCE_RELEASING");
        assert!(expire(&mut c).is_empty());
        assert!(c.pending.is_empty());
    }
}
