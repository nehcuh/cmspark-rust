//! Settings-only site metadata, never a tab grant. BrowserBridge rechecks the
//! active Chrome tab before and after reading its URL. A reset additionally
//! needs two fresh correlated probes for the last displayed target.
mod memory;
use super::{Browser, Events, tools::valid_key, valid_thread};
use crate::{host::Host, store::Store};
pub(super) use memory::Memory;
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    time::{Duration, Instant},
};
use url::Url;
use uuid::Uuid;

const INVALID: &str = "SITE_COUNTER_INVALID";
const DENIED: &str = "SITE_COUNTER_CALLER_DENIED";
const STALE: &str = "SITE_COUNTER_STALE";
const BUSY: &str = "SITE_COUNTER_BUSY";
const UNAVAILABLE: &str = "SITE_COUNTER_UNAVAILABLE";
const TTL: Duration = Duration::from_millis(1500);
const PREFIX: &str = "site-context-";

#[derive(Default)]
pub(super) struct Settings(BTreeMap<u64, Selection>);
struct Selection {
    thread: String,
    row: i64,
    observed: Option<Target>,
    pending: Option<Probe>,
}
#[derive(Eq, PartialEq)]
struct Target {
    tab: u64,
    origin: String,
    key: String,
}
struct Probe {
    call: String,
    request: Value,
    // Some only for a reset. Remains owned by this selection until consumed.
    expected: Option<Target>,
    second: bool,
    deadline: Instant,
}

fn valid_id(id: &str) -> bool {
    (1..=100).contains(&id.len())
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b":_-".contains(&b))
}
fn error(m: &Value, code: &str) -> Value {
    let mut reply = json!({"type":"site.counter.error","code":code});
    if m["id"].as_str().is_some_and(valid_id) {
        reply["id"] = m["id"].clone()
    }
    if m["thread_id"].as_str().is_some_and(valid_thread) {
        reply["thread_id"] = m["thread_id"].clone()
    }
    reply
}
fn valid(m: &Value, reset: bool) -> bool {
    m.as_object()
        .is_some_and(|o| o.len() == if reset { 7 } else { 5 })
        && m["source"] == "settings"
        && m["id"].as_str().is_some_and(valid_id)
        && m["thread_id"].as_str().is_some_and(valid_thread)
        && m["context_tab_id"]
            .as_u64()
            .is_some_and(|v| v <= i32::MAX as u64)
        && (!reset
            || (m["target_key"].as_str().is_some_and(valid_key) && m["user_gesture"] == true))
}
fn target(reply: &Value, tab: u64) -> Option<Target> {
    let result = &reply["result"];
    if reply.get("error").is_some() || result["success"] != true || result.get("error").is_some() {
        return None;
    }
    let t = &result["data"]["site_target"];
    let raw = t["url"].as_str().filter(|s| s.len() <= 4096)?;
    let url = Url::parse(raw).ok()?;
    let origin = url.origin().ascii_serialization();
    let key = t["navigation_key"].as_str().filter(|s| valid_key(s))?;
    if t["kind"] != "browser"
        || t["tab_id"] != tab
        || !matches!(url.scheme(), "http" | "https")
        || origin.len() > 300
        || t["origin"] != origin
        || t["hostname"] != url.host_str()?
        || t["path"] != url.path()
        || raw != format!("{origin}{}", url.path())
    {
        return None;
    }
    Some(Target {
        tab,
        origin,
        key: key.to_owned(),
    })
}
impl Probe {
    fn send(mut self, selected: &mut Selection) -> Value {
        self.call = format!("{PREFIX}{}", Uuid::new_v4());
        self.deadline = Instant::now() + TTL;
        let frame = json!({"type":"tool.execute","tool_call_id":self.call,"tool_name":"list_tabs",
            "params":{"__thread_id":selected.thread,"__site_context_tab_id":self.request["context_tab_id"],"__site_context_require_active":true}});
        selected.pending = Some(self);
        frame
    }
    fn finish(
        mut self,
        selected: &mut Selection,
        memory: &mut Memory,
        m: &Value,
        alive: bool,
        busy: bool,
    ) -> Value {
        let req = &self.request;
        let reset = self.expected.is_some();
        if !alive {
            return error(req, STALE);
        }
        if reset && busy {
            return error(req, BUSY);
        }
        let tab = req["context_tab_id"].as_u64().unwrap();
        let target = if Instant::now() < self.deadline {
            target(m, tab)
        } else {
            None
        };
        let Some(t) = target else {
            return error(req, if self.second { STALE } else { UNAVAILABLE });
        };
        if let Some(expected) = &self.expected {
            if expected != &t {
                return error(req, STALE);
            }
            if !self.second {
                self.second = true;
                return self.send(selected);
            }
        }
        let (fails, last, locator, frozen) =
            memory.status(&selected.thread, &t.origin, t.tab, reset);
        let reply = json!({"type":"site.counter.state","id":req["id"],"thread_id":selected.thread,"context_tab_id":t.tab,
            "origin":t.origin,"target_key":t.key,"fails":fails,"last_code":last,"threshold":memory::THRESHOLD,
            "health":"unknown","locator_ban":locator,"attach_frozen":frozen,"busy":busy,"reset":reset});
        selected.observed = Some(t);
        reply
    }
}

impl Settings {
    pub(super) fn disconnect(&mut self, peer: u64) {
        self.0.remove(&peer);
    }
    pub(super) fn expire(&mut self) -> Events {
        let now = Instant::now();
        self.0
            .iter_mut()
            .filter_map(|(&peer, selection)| {
                let p = selection.pending.take_if(|p| now >= p.deadline)?;
                Some((peer, error(&p.request, UNAVAILABLE)))
            })
            .collect()
    }
    pub(super) fn navigated(&mut self, peer: u64, tab: u64) -> Events {
        let Some(s) = self.0.get_mut(&peer) else {
            return vec![];
        };
        s.observed.take_if(|t| t.tab == tab);
        s.pending
            .take_if(|p| p.request["context_tab_id"] == tab)
            .map(|p| (peer, error(&p.request, STALE)))
            .into_iter()
            .collect()
    }
}

impl Browser {
    pub(in crate::host) fn forget_site(&mut self, thread: &str) {
        self.site.0.retain(|_, s| s.thread != thread);
        self.calls.memory.forget(thread);
    }
    pub(in crate::host) fn select_site(
        &mut self,
        peer: u64,
        thread: &str,
        row: Option<i64>,
    ) -> Events {
        let cancelled = self.site.0.remove(&peer).and_then(|s| s.pending);
        if let Some(row) = row
            && self.panel_surface(peer)
        {
            self.site.0.insert(
                peer,
                Selection {
                    thread: thread.to_owned(),
                    row,
                    observed: None,
                    pending: None,
                },
            );
        }
        cancelled
            .map(|p| (peer, error(&p.request, STALE)))
            .into_iter()
            .collect()
    }
    pub(super) fn site_response(
        &mut self,
        peer: u64,
        m: &Value,
        row: Option<i64>,
        busy: bool,
    ) -> Option<Value> {
        if m["type"] == "tool.result" {
            let s = self.site.0.get_mut(&peer)?;
            let p = s.pending.take_if(|p| m["tool_call_id"] == p.call)?;
            let alive = Some(s.row) == row;
            return Some(p.finish(s, &mut self.calls.memory, m, alive, busy));
        }
        let reset = m["type"] == "site.counter.reset";
        if !valid(m, reset) {
            return Some(error(m, INVALID));
        }
        if !self.panel_surface(peer) {
            return Some(error(m, DENIED));
        }
        let Some(s) = self
            .site
            .0
            .get_mut(&peer)
            .filter(|s| m["thread_id"] == s.thread && Some(s.row) == row)
        else {
            return Some(error(m, STALE));
        };
        if s.pending.is_some() || (reset && busy) {
            return Some(error(m, BUSY));
        }
        if reset
            && !s
                .observed
                .as_ref()
                .is_some_and(|t| m["target_key"] == t.key && m["context_tab_id"] == t.tab)
        {
            return Some(error(m, STALE));
        }
        let prior = s.observed.take();
        let expected = if reset { prior } else { None };
        Some(
            Probe {
                call: String::new(),
                request: m.clone(),
                expected,
                second: false,
                deadline: Instant::now(),
            }
            .send(s),
        )
    }
}

impl Host {
    pub(in crate::host) fn site_frame(&mut self, db: &Store, peer: u64, m: &Value) -> bool {
        if !matches!(
            m["type"].as_str(),
            Some("site.counter.status" | "site.counter.reset")
        ) && !(m["type"] == "tool.result"
            && m["tool_call_id"]
                .as_str()
                .is_some_and(|s| s.starts_with(PREFIX)))
        {
            return false;
        }
        if !self.active(peer) {
            return true;
        }
        let selected = self.browser.site.0.get(&peer);
        let row = selected.and_then(|s| db.host_id(&s.thread, false).ok());
        let busy = selected.is_some_and(|s| {
            db.ticket_for(s.row).is_some()
                || self.history.pending_for(peer)
                || self.browser.calls.site_busy(peer, &s.thread)
                || !self.board_editor(&s.thread, peer)
                || !self.turn_writer(&s.thread, peer)
                || self.browser.gate(peer, &s.thread).is_err()
                || self.parsing_for(&s.thread)
                || self.plugins.busy_for(&s.thread)
                || self.queued.contains_key(&s.thread)
                || self.loops.contains_key(&s.thread)
        });
        if let Some(value) = self.browser.site_response(peer, m, row, busy) {
            self.send(peer, value)
        }
        true
    }
}
