//! GPUI adapter for the subset of desktop/capabilities.ts used by this host.
//! Keep the Companion actors authoritative for content, rights and revisions.
use super::reads::{DOCUMENT, FILE, LIST, ReadViews, STATE};
use ring::hmac;
use serde::{
    Deserialize, Deserializer,
    de::{Error, MapAccess, Visitor},
};
use serde_json::{Map, Value, json};
use std::{collections::HashMap, fmt};
use uuid::Uuid;
use zeroize::Zeroizing;

pub(super) const BOOT_MAX: usize = 4096;
pub(super) const METHOD_VERSION: u8 = 10;
pub(super) const MAX_MESSAGE: usize = 10 * 1024 * 1024;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Bootstrap<'a> {
    capability_id: &'a str,
    secret: &'a str,
    url: &'a str,
    protocol_version: u8,
    issued_method_set_version: u8,
}

// No Debug/Serialize implementation: neither logs nor renderer messages can
// accidentally contain the bootstrap. The key is dropped before desktop.ready.
pub(super) struct Grant {
    pub port: u16,
    capability: String,
    key: Zeroizing<[u8; 32]>,
}

pub(super) fn lower_hex(s: &str, n: usize) -> bool {
    s.len() == n && s.bytes().all(|b| matches!(b, b'0'..=b'9'|b'a'..=b'f'))
}

pub(super) fn exact(f: &Value, fields: &[&str]) -> bool {
    f.as_object()
        .is_some_and(|o| o.len() == fields.len() && fields.iter().all(|k| o.contains_key(*k)))
}

impl Grant {
    pub fn parse(raw: &[u8]) -> Option<Self> {
        if raw.len() > BOOT_MAX {
            return None;
        }
        // Deriving a struct also rejects duplicate decoded field names.
        let boot: Bootstrap<'_> = serde_json::from_slice(raw).ok()?;
        if boot.protocol_version != 1
            || boot.issued_method_set_version != METHOD_VERSION
            || !lower_hex(boot.capability_id, 32)
            || !lower_hex(boot.secret, 64)
        {
            return None;
        }
        let port = boot
            .url
            .strip_prefix("ws://127.0.0.1:")?
            .strip_suffix("/desktop")?;
        if port.len() > 5 || !port.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        let port = port.parse::<u16>().ok().filter(|&p| p > 0)?;
        let mut key = Zeroizing::new([0; 32]);
        hex::decode_to_slice(boot.secret, &mut *key).ok()?;
        Some(Self {
            port,
            capability: boot.capability_id.to_owned(),
            key,
        })
    }

    pub fn hello(&self, request: &Value) -> Option<Value> {
        (exact(request, &["type"]) && request["type"] == "desktop.challenge.request").then(
            || json!({"type":"desktop.hello","capability_id":self.capability,"protocol_version":1}),
        )
    }

    pub fn prove(self, challenge: &Value) -> Option<Value> {
        let cid = challenge["connection_id"].as_str()?;
        let nonce = challenge["nonce"].as_str()?;
        if !exact(
            challenge,
            &[
                "type",
                "capability_id",
                "connection_id",
                "protocol_version",
                "nonce",
            ],
        ) || challenge["type"] != "desktop.challenge"
            || challenge["capability_id"] != self.capability
            || challenge["protocol_version"] != 1
            || !lower_hex(cid, 32)
            || !lower_hex(nonce, 64)
        {
            return None;
        }
        let input =
            serde_json::to_vec(&("cmspark.desktop.auth.v1", &self.capability, cid, 1, nonce))
                .ok()?;
        let key = hmac::Key::new(hmac::HMAC_SHA256, &*self.key);
        let proof = hex::encode(hmac::sign(&key, &input));
        Some(
            json!({"type":"desktop.authenticate","capability_id":self.capability,"protocol_version":1,"proof":proof}),
        )
    }
}

// Untrusted top-level fields identify controller frames, authority and replies.
// Value alone would silently accept repeated (including escaped) JSON keys.
pub(super) fn decode(raw: &str) -> Option<Value> {
    struct Object;
    impl<'de> Visitor<'de> for Object {
        type Value = Value;
        fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.write_str("desktop frame")
        }
        fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Value, A::Error> {
            let mut frame = Map::new();
            while let Some((k, v)) = map.next_entry::<String, Value>()? {
                if frame.insert(k, v).is_some() {
                    return Err(A::Error::custom("duplicate field"));
                }
            }
            Ok(Value::Object(frame))
        }
    }
    let mut de = serde_json::Deserializer::from_str(raw);
    let f = de.deserialize_map(Object).ok()?;
    de.end().ok()?;
    f["type"].as_str()?;
    Some(f)
}

fn font(f: &Value) -> &str {
    match f["conversation_font_size"].as_str() {
        Some(size @ ("small" | "large")) => size,
        _ => "standard",
    }
}

pub(super) fn ready(f: &Value) -> Option<Value> {
    (exact(f, &["type", "protocol_version", "conversation_font_size"])
        && f["type"] == "desktop.ready"
        && f["protocol_version"] == 1
        && f["conversation_font_size"].is_string())
    .then(|| json!({"type":"desktop.ready","protocol_version":1,"conversation_font_size":font(f)}))
}

fn thread_id(v: &Value) -> bool {
    v.as_str().is_some_and(|s| {
        (1..=64).contains(&s.len())
            && s.bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
    })
}

const SEND: &str = "desktop.chat.send";
const STOP: &str = "desktop.chat.stop";
const CREATE: &str = "desktop.thread.create";
const OPEN: &str = "desktop.thread.open";
const TASKS: &str = "desktop.browser.tasks";

fn valid_request(f: &Value, method: &str) -> bool {
    let shape = |fields: &[&str]| {
        f.as_object().is_some_and(|o| {
            o.len() == fields.len() + 2 && fields.iter().all(|k| o.contains_key(*k))
        })
    };
    let revision = || f["revision"].as_str().is_some_and(|v| lower_hex(v, 64));
    let query = || {
        f["query"]
            .as_str()
            .is_some_and(|s| s.encode_utf16().count() <= 120)
    };
    let nonempty = |key: &str| f[key].as_str().is_some_and(|s| !s.trim().is_empty());
    if !f["id"]
        .as_str()
        .is_some_and(|s| !s.is_empty() && s.encode_utf16().count() <= 200)
        || (f.get("thread_id").is_some() && !thread_id(&f["thread_id"]))
    {
        return false;
    }
    match method {
        "system.ping"
        | "thread.list"
        | "mcp.list"
        | "skill.list"
        | "knowledge.list"
        | "desktop.browser.status"
        | CREATE => shape(&[]),
        "thread.search" => {
            query()
                && (shape(&["query"])
                    || (shape(&["query", "limit"]) && matches!(f["limit"].as_u64(), Some(1..=20))))
        }
        "thread.peek"
        | OPEN
        | TASKS
        | STATE
        | "desktop.archive.state"
        | "desktop.thread.metadata.edit" => shape(&["thread_id"]),
        SEND => shape(&["thread_id", "message"]) && nonempty("message"),
        STOP => shape(&["thread_id", "run_id"]) && nonempty("run_id"),
        "desktop.archive.list" => shape(&[]) || (shape(&["query"]) && query()),
        "desktop.archive.set" => {
            shape(&["thread_id", "revision", "archived"])
                && revision()
                && f["archived"].is_boolean()
        }
        "desktop.thread.metadata.save" => {
            shape(&["thread_id", "payload_json"]) && nonempty("payload_json")
        }
        DOCUMENT => {
            shape(&["kind", "resource_id"])
                && f["id"].as_str().is_some_and(|id| {
                    id.len() <= 128
                        && id
                            .bytes()
                            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
                })
        }
        LIST | FILE => {
            revision()
                && ((method == LIST && shape(&["thread_id", "revision"]))
                    || (shape(&["thread_id", "revision", "path"]) && f["path"].is_string()))
        }
        // No renderer path to confirmations, native picker, browser retirement,
        // terminal/agent, bootstrap, general WS or unimplemented mutation APIs.
        _ => false,
    }
}

struct Pending {
    native: String,
    ui: String,
    thread: Option<String>,
}

#[derive(Default)]
pub(super) struct Session {
    pending: HashMap<String, Pending>,
    browser: Option<(String, String)>,
    reads: ReadViews,
}

impl Session {
    /// Own only the newest read of each kind. Like DesktopHost.swift, use a fresh
    /// native ID, even if a view reuses an ID or the user switches threads.
    pub fn submit(&mut self, mut f: Value) -> Option<Vec<Value>> {
        let method = f["type"].as_str()?.to_owned();
        if !valid_request(&f, &method) {
            return None;
        }
        let ui = f["id"].as_str()?.to_owned();
        let native = Uuid::new_v4().to_string();
        f["id"] = json!(native);
        let thread = f["thread_id"].as_str().map(str::to_owned);
        match method.as_str() {
            SEND | STOP | CREATE | "desktop.archive.set" | "desktop.thread.metadata.save"
                if self.pending.contains_key(&method) =>
            {
                return None;
            }
            STOP => {
                let run = self.pending.get(SEND)?;
                if run.thread != thread || f["run_id"] != run.ui {
                    return None;
                }
                f["run_id"] = json!(run.native);
            }
            _ => {}
        }
        if f.to_string().len() > MAX_MESSAGE {
            return None;
        }
        self.reads.request(&method, &f)?;
        if method == LIST {
            self.pending.remove(FILE);
        }
        if matches!(method.as_str(), "skill.list" | "knowledge.list") {
            self.pending.remove(DOCUMENT);
        }
        let bound = self
            .reads
            .workspace_thread()
            .or_else(|| self.pending.get(STATE).and_then(|p| p.thread.as_deref()));
        if matches!(method.as_str(), CREATE | STATE)
            || (matches!(method.as_str(), OPEN | SEND) && bound != thread.as_deref())
        {
            self.reads.retire_workspace();
            for key in [STATE, LIST, FILE] {
                self.pending.remove(key);
            }
        }
        let mut out = Vec::new();
        let changes_thread = matches!(method.as_str(), "thread.peek" | OPEN | SEND);
        let all = method == CREATE
            || (changes_thread
                && self
                    .browser
                    .as_ref()
                    .is_some_and(|(_, owner)| Some(owner) != thread.as_ref()));
        if all
            || changes_thread
            || matches!(
                method.as_str(),
                "thread.list"
                    | "mcp.list"
                    | "skill.list"
                    | "knowledge.list"
                    | "desktop.browser.status"
                    | TASKS
            )
        {
            self.pending.remove(TASKS);
            if let Some((parent, _)) = &self.browser {
                out.push(json!({"type":"desktop.browser.retire","context_request_id":parent,"scope":if all {"all"} else {"view"}}));
            }
            if all {
                self.browser = None;
            }
        }
        if method == TASKS {
            self.browser = Some((native.clone(), thread.clone()?));
        }
        self.pending.insert(method, Pending { native, ui, thread });
        out.push(f);
        Some(out)
    }

    pub fn receive(&mut self, mut f: Value) -> Option<Value> {
        let ty = f["type"].as_str()?;
        match ty {
            "desktop.window"
                if exact(&f, &["type", "view"])
                    && matches!(f["view"].as_str(), Some("compact" | "workspace")) =>
            {
                return Some(f);
            }
            "desktop.settings"
                if exact(&f, &["type", "conversation_font_size"])
                    && f["conversation_font_size"].is_string() =>
            {
                return Some(json!({"type":"desktop.settings","conversation_font_size":font(&f)}));
            }
            _ => {}
        }
        let id = f["id"].as_str()?;
        let (method, p) = self.pending.iter().find(|(_, p)| p.native == id)?;
        let method = method.clone();
        if ty == "desktop.error" {
            if !exact(&f, &["type", "id", "error_code"]) || !f["error_code"].is_string() {
                return None;
            }
            let error = json!({"type":"desktop.error","id":p.ui,"error_code":f["error_code"]});
            self.pending.remove(&method);
            return Some(error);
        }
        if let Some(thread) = &p.thread
            && f["thread_id"] != *thread
        {
            return None;
        }
        let mut finished = true;
        match method.as_str() {
            SEND => {
                if f.get("run_id").is_some() && f["run_id"] != p.native {
                    return None;
                }
                match ty {
                    "desktop.chat.event" if f["run_id"] == p.native => {
                        finished = match f["kind"].as_str()? {
                            "terminal" => true,
                            "user"
                            | "snapshot"
                            | "assistant"
                            | "done"
                            | "aborted"
                            | "error"
                            | "confirmation_unavailable" => false,
                            _ => return None,
                        };
                    }
                    "desktop.chat.send.result" => {
                        finished = !f["ok"].as_bool()?;
                        if !finished && f["run_id"] != p.native {
                            return None;
                        }
                    }
                    _ => return None,
                }
                if f.get("run_id").is_some() {
                    f["run_id"] = json!(p.ui);
                }
            }
            STOP if ty == "desktop.chat.stop.result" => {
                if f.get("run_id").is_some() {
                    let active = self.pending.get(SEND)?;
                    if active.thread != p.thread || f["run_id"] != active.native {
                        return None;
                    }
                    f["run_id"] = json!(active.ui);
                }
            }
            OPEN if ty == "desktop.thread.open.result" => {
                if f.get("owned_run_id").is_some() {
                    let owned = self
                        .pending
                        .get(SEND)
                        .filter(|run| run.thread == p.thread && f["owned_run_id"] == run.native);
                    f["owned_run_id"] = json!(owned.map(|r| &r.ui));
                }
            }
            "system.ping" if ty == "system.pong" => {}
            "thread.search" if ty == "thread.search_result" => {}
            "thread.peek" if ty == "thread.peek_result" => {}
            "thread.list" | "mcp.list" | "skill.list" | "knowledge.list" if ty == method => {}
            m if m.starts_with("desktop.") && ty.strip_suffix(".result") == Some(m) => {}
            _ => return None,
        }
        if self.reads.project(&method, &mut f).is_none() {
            // The expected verb and native ID have already matched. Retire a
            // malformed projection without leaving the reader waiting forever.
            f = json!({"type":"desktop.error","error_code":"DESKTOP_READ_FAILED"});
        }
        f["id"] = json!(p.ui);
        if finished {
            self.pending.remove(&method);
            if method == SEND {
                self.pending.remove(STOP);
            }
        }
        Some(f)
    }
}
