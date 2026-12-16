//! Composer CAS and one-shot browser calls for authenticated extension sockets.
//! All transitions run on the host's event loop. Only the model dispatcher or
//! a separately authorized external task can start an operation. Socket frames
//! can only answer an existing one.
mod calls;

// A browser result can never manufacture the user's decision. Only the
// confirmation handler and local dispatch can settle this per-call latch.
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
mod tests;
mod tools;

use cmspark_lease::{Error, Holder, Registry, State};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::time::{Duration, Instant};

const RECONNECT_TTL: Duration = Duration::from_secs(60);

struct WorkerControl {
    peer: u64,
    parent: String,
    revision: u64,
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

    pub(super) fn disconnect(&mut self, peer: u64) -> Events {
        let Some(client) = self.peers.remove(&peer) else {
            return vec![];
        };
        self.reconnect.take_if(|r| r.peer == peer);
        self.workers.retain(|_, grant| grant.peer != peer);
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

    pub(super) fn stop(&mut self, thread: &str) -> Events {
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
}
