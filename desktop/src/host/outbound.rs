//! Inbound calls from an external assistant are a separate principal.
//! A registered client may ask to select ONE document. Selection, a reader
//! permit and a confirmed browser operation are independent decisions.
use super::*;
use browser::{Decision, DecisionLatch};
use catalog::Action;
use registry::Registry;
use std::{sync::atomic::Ordering, time::Instant};
use uuid::Uuid;
mod catalog;
#[cfg(any(target_os = "macos", target_os = "linux"))]
mod install;
mod registry;
mod settings;
mod transport;
pub(crate) use registry::ClientKind;
pub(crate) use transport::{Request, cli};
#[cfg(test)]
mod tests;

// An idle stdio owner proves liveness via authenticated status every 2s.
// During an RPC the open connection owns cancellation instead.
const IDLE: Duration = Duration::from_secs(7);
const LIMIT: Duration = Duration::from_secs(120);
const CALL: Duration = Duration::from_secs(110);
const CHANGED: &str = "PAGE_CHANGED_OR_EXPIRED";
const OFFLINE: &str = "OPEN_ONE_PAIRED_CHROME_PANEL";
const REVOKED: &str = "GRANT_REVOKED_OR_EXPIRED";
const UNKNOWN: &str = "结果未确认。请先查看网页，不要重复操作。";

#[derive(Default)]
pub(crate) struct State {
    registry: Registry,
    server: Option<transport::Server>,
    lease: Option<Lease>,
    pub(crate) expanded: bool,
    pub(crate) notice: String,
    pub(crate) adding: Option<ClientKind>,
    pub(crate) interactive: bool,
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    installation: Option<(Uuid, ClientKind, bool, install::Plan)>,
    pub(crate) audit: VecDeque<String>,
}

impl State {
    pub(super) fn owns_thread(&self, thread: &str) -> bool {
        self.lease.as_ref().is_some_and(|l| l.thread == thread)
    }
}

struct Lease {
    peer: u64,
    epoch: u64,
    client: ClientKind,
    session: Uuid,
    hash: String,
    thread: String,
    tab: Option<Value>,
    until: Instant,
    last_seen: Instant,
    expires: i64,
    remaining: u32,
    job: Option<Job>,
}

impl Lease {
    fn lost_owner(&self, now: Instant) -> bool {
        self.job.is_none() && now.saturating_duration_since(self.last_seen) >= IDLE
    }
    fn owns(&self, req: &Request) -> bool {
        self.hash == req.grant_hash && self.session == req.session
    }
    fn heartbeat(&mut self, req: &Request, now: Instant) -> bool {
        if !self.owns(req) || self.lost_owner(now) || now >= self.until {
            return false;
        }
        self.last_seen = now;
        true
    }

    fn still_bound(&self, browser: &browser::Browser) -> bool {
        // Only the receipt of an already dispatched, same-origin navigation
        // may outlive the old document. Browser checks the exact destination.
        if self
            .job
            .as_ref()
            .is_some_and(|j| j.op == Action::Navigate && j.pending_effect())
        {
            return true;
        }
        self.tab.as_ref().is_none_or(|tab| {
            tab["id"]
                .as_u64()
                .is_some_and(|id| browser.outbound_bound(self.peer, &self.thread, id))
        })
    }
}

enum Phase {
    Observe,
    Choose(Vec<Value>),
    Execute,
}
struct Job {
    request: Request,
    op: Action,
    args: Value,
    phase: Phase,
    receiver: async_channel::Receiver<Result<Value>>,
    decision: DecisionLatch,
    deadline: Instant,
    active_clock: Arc<crate::host::ActiveClock>,
    dispatch_gate: Arc<std::sync::atomic::AtomicU8>,
}

impl Job {
    fn finish(self, result: Result<Value>) {
        let _ = self.request.reply.try_send(result.map(catalog::result));
    }
    fn stopped(&self) -> bool {
        self.deadline <= Instant::now()
            || self.request.cancel.load(Ordering::Acquire)
            || self.dispatch_gate.load(Ordering::Acquire) == crate::host::GATE_EXPIRED
    }
    fn pending_effect(&self) -> bool {
        self.op.write()
            && matches!(self.phase, Phase::Execute)
            && self.decision.get() == Some(&Decision::Dispatched)
    }
}

impl State {
    fn record(&mut self, kind: ClientKind, note: &str) {
        let row = format!(
            "{} · {} · {note}",
            chrono::Local::now().format("%H:%M:%S"),
            kind.label()
        );
        self.audit.push_front(row);
        self.audit.truncate(6);
    }
}

impl Host {
    fn outbound_peer(&self) -> Option<(u64, u64)> {
        let server = self.server.as_ref()?;
        if self.peers.len() != 1 || server.extension_id().is_none() {
            return None;
        }
        let &peer = self.peers.iter().next()?;
        let epoch = server.exclusive_epoch(peer)?;
        // A second authenticated socket may have come and gone even when
        // the event loop still sees only the original side panel.
        if !self.browser.unique_panel(peer)
            || self
                .outbound
                .lease
                .as_ref()
                .is_some_and(|l| (l.peer, l.epoch) != (peer, epoch))
        {
            return None;
        }
        Some((peer, epoch))
    }

    pub(crate) fn shutdown_outbound(&mut self) {
        self.outbound_abort("DESKTOP_OFFLINE");
        self.outbound.reset_setup();
        self.outbound.server = None;
    }

    pub(super) fn outbound_abort(&mut self, reason: &str) {
        let Some(lease) = self.outbound.lease.take() else {
            return;
        };
        let frames = self.browser.outbound_stop(&lease.thread);
        self.send_all(frames);
        let notice = if let Some(job) = lease.job {
            let _ = crate::host::try_expire_dispatch_gate(&job.dispatch_gate);
            job.request.cancel_now();
            let (error, summary) = if job.pending_effect() {
                (UNKNOWN, UNKNOWN)
            } else if job.decision.get() == Some(&Decision::Denied) {
                ("USER_DENIED", "用户已拒绝，已停止共享")
            } else {
                let summary = match reason {
                    "NO_ACTIVE_PAGE" => "没有可共享的活动页面，请打开普通网页并检查扩展版本。",
                    "CONTROL_STALE_OR_AMBIGUOUS" => {
                        "控件不存在、不可用或无法唯一定位，已停止共享。"
                    }
                    _ => "已停止请求，未共享后续内容",
                };
                (reason, summary)
            };
            let notice = format!("{} · {summary}", job.op.name());
            job.finish(Err(error.into()));
            notice
        } else {
            "已结束页面共享".into()
        };
        self.outbound.record(lease.client, &notice);
        self.outbound.notice = notice;
    }

    /// Revalidate the COMPLETE outbound lease state immediately before committing
    /// a prepared `tool.execute` frame — mirroring `outbound_reap` so an expired
    /// lease or detached tab can never slip through during journaling (R7-P0-04).
    pub(super) fn owns_active_outbound_lease(&self, thread: &str) -> bool {
        let Some(l) = self.outbound.lease.as_ref() else {
            return false;
        };
        let now = Instant::now();
        l.thread == thread
            && self.outbound.registry.get(&l.hash).is_some()
            && self.outbound_peer().is_some()
            && l.job.as_ref().is_some_and(|j| !j.stopped())
            && !l.lost_owner(now)
            && l.until > now
            && l.expires > chrono::Utc::now().timestamp_millis()
            && l.still_bound(&self.browser)
    }

    #[cfg(test)]
    pub(crate) fn outbound_active_decision_dispatched_for_test(&self) -> bool {
        self.outbound
            .lease
            .as_ref()
            .and_then(|l| l.job.as_ref())
            .is_some_and(|j| j.decision.get() == Some(&Decision::Dispatched))
    }

    #[cfg(test)]
    pub(crate) fn expire_outbound_lease_until_for_test(&mut self) {
        if let Some(l) = self.outbound.lease.as_mut() {
            l.until = Instant::now() - Duration::from_secs(1);
        }
    }

    // Recheck before processing a pending approval and again before releasing data.
    pub(super) fn outbound_reap(&mut self) -> bool {
        let Some(l) = self.outbound.lease.as_ref() else {
            return false;
        };
        let cause = if self.outbound.registry.get(&l.hash).is_none() {
            REVOKED
        } else if self.outbound_peer().is_none() {
            OFFLINE
        } else if l.job.as_ref().is_some_and(Job::stopped) {
            "CANCELLED_OR_TIMED_OUT"
        } else if l.lost_owner(Instant::now()) {
            "CLIENT_CLOSED"
        } else if l.until <= Instant::now()
            || l.expires <= chrono::Utc::now().timestamp_millis()
            || !l.still_bound(&self.browser)
        {
            CHANGED
        } else {
            return false;
        };
        self.outbound_abort(cause);
        true
    }

    fn start_external(&mut self, req: &Request) -> Result<Started> {
        if req.cancel.load(Ordering::Acquire) {
            return Err("CANCELLED".into());
        }
        self.outbound_reap();
        let grant = self.outbound.registry.get(&req.grant_hash).ok_or(REVOKED)?;
        let (client, interactive) = (grant.kind, grant.interactive);
        let owner = self.outbound.lease.as_ref().is_some_and(|l| l.owns(req));
        let peer = self.outbound_peer();
        match req.method.as_str() {
            "status" => {
                let active = self
                    .outbound
                    .lease
                    .as_mut()
                    .is_some_and(|l| l.heartbeat(req, Instant::now()));
                return Ok(Started::Reply(
                    json!({"registered":true,"browser":peer.is_some(),
                "assistant":client.label(),"interactive":interactive,"task_active":active}),
                ));
            }
            "close" => {
                if owner {
                    self.outbound_abort("CLIENT_CLOSED")
                }
                return Ok(Started::Reply(json!({})));
            }
            "tools/list" => {
                return Ok(Started::Reply(if peer.is_some() {
                    catalog::list(interactive)
                } else {
                    json!({"tools":[]})
                }));
            }
            "tools/call" => {}
            _ => return Err("UNSUPPORTED_METHOD".into()),
        }
        let (peer, epoch) = peer.ok_or(OFFLINE)?;
        let (op, args) = catalog::parse(&req.params, interactive)?;
        if let Some(l) = self.outbound.lease.as_mut() {
            if !owner || l.job.is_some() {
                return Err("PAGE_BUSY".into());
            }
            if op == Action::List {
                if !l.heartbeat(req, Instant::now()) {
                    return Err(CHANGED.into());
                }
                let tab = l.tab.as_ref().ok_or(CHANGED)?;
                return Ok(Started::Reply(catalog::result(json!([tab]))));
            }
            if l.tab.as_ref().is_none_or(|t| t["id"] != args["tabId"]) {
                return Err("PAGE_NOT_SHARED".into());
            }
        } else if op != Action::List {
            return Err("CALL_LIST_TABS_AND_SELECT_PAGE".into());
        }
        let thread = self
            .outbound
            .lease
            .as_ref()
            .map(|l| l.thread.clone())
            .unwrap_or_else(|| format!("mcp-{}", Uuid::new_v4()));
        let (name, payload, phase) = if op.write() {
            (
                "get_interactive_snapshot",
                json!({"tabId":args["tabId"]}),
                Phase::Observe,
            )
        } else {
            (op.name(), args.clone(), Phase::Execute)
        };
        let deadline = Instant::now() + CALL;
        let active_clock = Arc::new(crate::host::ActiveClock::new(deadline));
        let dispatch_gate = Arc::new(std::sync::atomic::AtomicU8::new(
            crate::host::GATE_PREPARING,
        ));
        req.bind_dispatch_gate(dispatch_gate.clone());
        let ((frames, receiver), decision) = self
            .browser
            .outbound_start_with_control(
                peer,
                &thread,
                client.label(),
                name,
                payload,
                req.cancel.clone(),
                active_clock.clone(),
                dispatch_gate.clone(),
            )
            .map_err(|_| "BROWSER_BUSY_OR_STALE")?;
        let lease = self.outbound.lease.get_or_insert_with(|| Lease {
            peer,
            epoch,
            client,
            session: req.session,
            hash: req.grant_hash.clone(),
            thread,
            tab: None,
            until: Instant::now() + CALL,
            last_seen: Instant::now(),
            expires: chrono::Utc::now().timestamp_millis() + CALL.as_millis() as i64,
            remaining: 32,
            job: None,
        });
        lease.remaining = lease.remaining.saturating_sub(1);
        Ok(Started::InFlight {
            op,
            args,
            phase,
            decision,
            receiver,
            frames,
            deadline,
            active_clock,
            dispatch_gate,
        })
    }
}

enum Started {
    Reply(Value),
    InFlight {
        op: Action,
        args: Value,
        phase: Phase,
        decision: DecisionLatch,
        receiver: async_channel::Receiver<Result<Value>>,
        frames: Vec<(u64, Value)>,
        deadline: Instant,
        active_clock: Arc<crate::host::ActiveClock>,
        dispatch_gate: Arc<std::sync::atomic::AtomicU8>,
    },
}

impl Workspace {
    pub(crate) fn outbound_request(
        &mut self,
        req: Request,
        _w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let outcome = if self.studio.quitting
            || self.local.is_none()
            || self.host.outbound.server.is_none()
        {
            Err("DESKTOP_OFFLINE".into())
        } else {
            self.host.start_external(&req)
        };
        match outcome {
            Ok(Started::Reply(value)) => {
                let _ = req.reply.try_send(Ok(value));
            }
            Ok(Started::InFlight {
                op,
                args,
                phase,
                decision,
                receiver,
                frames,
                deadline,
                active_clock,
                dispatch_gate,
            }) => {
                if let Some(db) = &self.local {
                    let _ = db.record_diagnostic(
                        None,
                        &crate::store::diagnostics::DiagnosticEvent {
                            entry_surface: crate::store::diagnostics::EntrySurface::Outbound,
                            delivery_mode: crate::store::diagnostics::DeliveryMode::Chrome,
                            routing_reason:
                                crate::store::diagnostics::RoutingReason::ChromeExplicitOrBound,
                            stage: crate::store::diagnostics::DiagnosticStage::Route,
                            toolset_version: "outbound_v1",
                            provider: "outbound_mcp",
                            round: 0,
                            error_code: "none",
                            tool_category: "known",
                            tool_name_for_digest: Some(op.name().to_owned()),
                        },
                    );
                }
                self.host.send_all(frames);
                let s = &mut self.host.outbound;
                s.reset_setup();
                let l = s.lease.as_mut().expect("browser request is bound");
                let kind = l.client;
                l.job = Some(Job {
                    op,
                    args,
                    phase,
                    decision,
                    receiver,
                    request: req,
                    deadline,
                    active_clock,
                    dispatch_gate,
                });
                s.record(kind, &format!("{} · 等待确认", op.name()));
                s.notice = "请在 Chrome 确认台核对本次请求。".into();
            }
            Err(reason) => {
                let reply = if req.method == "tools/list" {
                    Ok(json!({"tools":[]}))
                } else {
                    Err(reason)
                };
                let _ = req.reply.try_send(reply);
            }
        }
        cx.notify();
    }

    pub(crate) fn poll_outbound(&mut self, window: Option<&mut Window>, cx: &mut Context<Self>) {
        if self.host.outbound_reap() {
            cx.notify();
            return;
        }
        let Some(l) = self.host.outbound.lease.as_mut() else {
            return;
        };
        let Some(pending) = l.job.as_ref() else {
            return;
        };
        if matches!(pending.phase, Phase::Choose(_)) {
            return;
        }
        let data = match pending.receiver.try_recv() {
            Err(async_channel::TryRecvError::Empty) => return,
            Ok(Ok(v))
                if pending.decision.get() == Some(&Decision::Dispatched)
                    && v["success"] == true =>
            {
                v["data"].clone()
            }
            _ => {
                self.host.outbound_abort("BROWSER_RECEIPT_INVALID");
                cx.notify();
                return;
            }
        };
        let mut job = l.job.take().expect("pending request");
        match job.phase {
            Phase::Execute if job.op == Action::List => {
                let candidates=data.as_array().into_iter().flatten()
                    .filter(|item|item["active"]==true && item["id"].as_u64().is_some() && item["origin"].as_str().is_some())
                    .map(|item|json!({"id":item["id"],"title":item["title"],"origin":item["origin"]})).collect::<Vec<_>>();
                if candidates.is_empty() {
                    l.job = Some(job);
                    self.host.outbound_abort("NO_ACTIVE_PAGE");
                } else {
                    job.phase = Phase::Choose(candidates);
                    l.job = Some(job);
                    self.host.outbound.expanded = true;
                    self.host.outbound.notice = "请在桌面端选择要分享的页面。".into();
                    if let Some(w) = window
                        && matches!(self.page, Page::Chat | Page::Settings)
                        && self.panel == Panel::None
                        && self.task_models.is_none()
                        && !self.host.book.busy
                        && self.host.chat_setup.is_none()
                        && self.studio.text_review.is_none()
                        && !self.studio.migration.busy()
                    {
                        if self.page != Page::Settings {
                            self.page(Page::Settings, w, cx);
                        }
                        self.host.pair_settings = true;
                        menu::raise(w, cx);
                    }
                }
            }
            Phase::Observe => {
                let exec_gate = Arc::new(std::sync::atomic::AtomicU8::new(
                    crate::host::GATE_PREPARING,
                ));
                job.request.bind_dispatch_gate(exec_gate.clone());
                let next = if data["complete"] == true && !job.stopped() {
                    self.host
                        .browser
                        .outbound_start_with_control(
                            l.peer,
                            &l.thread,
                            l.client.label(),
                            job.op.name(),
                            job.args.clone(),
                            job.request.cancel.clone(),
                            job.active_clock.clone(),
                            exec_gate.clone(),
                        )
                        .ok()
                } else {
                    None
                };
                if let Some(((events, rx), decision)) = next {
                    job.decision = decision;
                    job.receiver = rx;
                    job.dispatch_gate = exec_gate;
                    job.phase = Phase::Execute;
                    l.job = Some(job);
                    self.host.send_all(events);
                } else {
                    l.job = Some(job);
                    self.host.outbound_abort("CONTROL_STALE_OR_AMBIGUOUS");
                }
            }
            Phase::Execute => {
                let kind = l.client;
                let op = job.op;
                let done = l.remaining == 0 || op == Action::Navigate;
                if job.stopped() {
                    l.job = Some(job);
                    self.host.outbound_abort("CANCELLED_OR_TIMED_OUT");
                } else {
                    l.last_seen = Instant::now();
                    job.finish(Ok(data));
                    self.host
                        .outbound
                        .record(kind, &format!("{} · 已收到回执", op.name()));
                    self.host.outbound.notice = "已收到浏览器回执。".into();
                    if done {
                        self.host.outbound_abort("TASK_COMPLETE")
                    }
                }
            }
            Phase::Choose(_) => unreachable!(),
        }
        cx.notify();
    }

    pub(crate) fn choose_outbound(&mut self, request_id: &str, tab: u64, cx: &mut Context<Self>) {
        if self.host.outbound_reap() {
            cx.notify();
            return;
        }
        let Some(lease) = self.host.outbound.lease.as_mut() else {
            return;
        };
        let Some(job) = lease.job.as_ref().filter(|j| j.request.id == request_id) else {
            return;
        };
        let Phase::Choose(ref options) = job.phase else {
            return;
        };
        let Some(selected) = options.iter().find(|v| v["id"] == tab).cloned() else {
            return;
        };
        if !self
            .host
            .browser
            .outbound_bind(lease.peer, &lease.thread, tab)
        {
            self.host.outbound_abort(CHANGED);
            cx.notify();
            return;
        }
        let kind = lease.client;
        lease.tab = Some(selected.clone());
        lease.last_seen = Instant::now();
        lease.until = lease.last_seen + LIMIT;
        lease.expires = chrono::Utc::now().timestamp_millis() + LIMIT.as_millis() as i64;
        lease.job.take().unwrap().finish(Ok(json!([selected])));
        self.host.outbound.record(kind, "已分享一个页面");
        self.host.outbound.notice = "已共享所选页。执行每个操作前仍需确认。".into();
        cx.notify();
    }
}
