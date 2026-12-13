//! User-selected Windows identities. A pin has no executable capability.
//! Persist under the private desktop store. Never disclose the path on the wire.
use super::{Checked, FAILED, INVALID, STALE, verify};
use crate::host::wire::key;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use uuid::Uuid;
use zeroize::Zeroizing;

pub(super) const STORE: &str = "application-pins-v1";
const LIMIT: usize = 64;
const BAD: &str = "APP_DRIFT_STATE_INVALID";
const CHANGED: &str = "APP_DRIFT_CHANGED_AGAIN";
const SIGNER: &str = "APP_DRIFT_SIGNER_UNSUPPORTED";

#[derive(Serialize, Deserialize, Clone, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(super) struct Catalog {
    version: u8,
    revision: String,
    pub entries: Vec<Entry>,
}

#[derive(Serialize, Deserialize, Clone, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(super) struct Entry {
    pub token: String,
    pub path: PathBuf,
    pub enabled: bool,
    added: String,
    pub pin: String,
    pub signer: String,
    observed: Option<String>,
    invalidated: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Action {
    Enroll,
    Remove,
    Enable(bool),
    Check,
    Approve,
}

pub(super) enum Request {
    Reply(Value),
    Action(Action),
}

fn valid_hash(s: &str) -> bool {
    s.len() == 64
        && s.bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
}

impl Entry {
    fn valid(&self) -> bool {
        self.token.strip_prefix("win.app.").is_some_and(|id| {
            id.len() == 32
                && id
                    .bytes()
                    .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
        }) && verify::supported(&self.path)
            && chrono::DateTime::parse_from_rfc3339(&self.added).is_ok()
            && valid_hash(&self.pin)
            && valid_hash(&self.signer)
            && self.observed.as_deref().is_none_or(valid_hash)
            && (!self.invalidated || self.observed.is_some())
    }
    fn name(&self) -> &str {
        self.path.file_name().and_then(|n| n.to_str()).unwrap_or("")
    }
    fn view(&self) -> Value {
        let mut v = json!({
            "kind":"gui","token":self.token,"display_name":self.name(),"source":"user",
            "added_at":self.added,"policy":"manual","enabled":self.enabled,
            "exe":{"path":"","sha256":self.pin,"signer":self.signer,"user_writable_dir":true},
            "coordinateAllowed":false
        });
        if let Some(observed) = &self.observed {
            // Match the original subject format. The path is part of the digest,
            // not part of the public listing.
            let subject = json!([
                true,
                self.token,
                "gui",
                "user",
                self.name(),
                self.added,
                "manual",
                self.enabled,
                self.path,
                self.pin,
                self.signer,
                true,
                null,
                null,
                false,
                null,
                null
            ]);
            let digest =
                ring::digest::digest(&ring::digest::SHA256, subject.to_string().as_bytes());
            v["binary_drift"] = json!({
                "schema_version":1,"status":if self.invalidated{"invalidated"}else{"suspended"},
                "approved_sha256":self.pin,"observed_sha256":observed,"restore_policy":"manual",
                "subject_digest":hex::encode(digest.as_ref())
            });
        }
        v
    }
    pub fn status(&self) -> Value {
        let state = if self.observed.is_none() {
            "not_checked"
        } else if self.invalidated || !self.enabled {
            "review_again"
        } else {
            "suspended"
        };
        let mut result = json!({"type":"apps.drift.result","family":"apps","status":state,
            "token":self.token,"registered_sha256":self.pin});
        if let Some(observed) = &self.observed {
            result["last_observed_sha256"] = json!(observed);
            result["restore_policy"] = json!("manual");
        }
        result
    }

    fn validate_review(&self, m: &Value) -> Checked<()> {
        let observed = self
            .observed
            .as_deref()
            .filter(|_| !self.invalidated && self.enabled)
            .ok_or(STALE)?;
        let expected = |name: &str, value: &str| {
            m[name]
                .as_str()
                .is_some_and(|s| s.eq_ignore_ascii_case(value))
        };
        if !expected("expected_old_sha256", &self.pin)
            || !expected("expected_observed_sha256", observed)
        {
            return Err(CHANGED);
        }
        Ok(())
    }
    pub fn check_signer(&self, signer: &str) -> Checked<()> {
        if self.signer != signer {
            return Err(SIGNER);
        }
        Ok(())
    }
    pub fn check_review(&self, m: &Value, hash: &str, signer: &str) -> Checked<()> {
        self.validate_review(m)?;
        self.check_signer(signer)?;
        if self.observed.as_deref() != Some(hash) {
            return Err(CHANGED);
        }
        Ok(())
    }
    pub fn inspect(&mut self, hash: &str, signer: &str) -> Checked<(Value, bool)> {
        self.check_signer(signer)?;
        if !self.enabled || !valid_hash(hash) {
            return Err(INVALID);
        }
        if self.observed.is_none() && self.pin == hash {
            let mut same = self.status();
            same["status"] = json!("matches_pin");
            same["measured_sha256"] = json!(hash);
            return Ok((same, false));
        }
        // A rollback to the original bytes never implicitly clears suspension.
        self.observed = Some(hash.to_owned());
        self.invalidated = false;
        Ok((self.status(), true))
    }
    pub fn reapprove(&mut self, m: &Value, hash: &str, signer: &str) -> Checked<Value> {
        self.check_review(m, hash, signer)?;
        self.pin = hash.to_owned();
        self.observed = None;
        Ok(
            json!({"type":"apps.drift.result","family":"apps","token":self.token,
            "status":"reapproved","registered_sha256":self.pin,"policy":"manual","outcome":"committed"}),
        )
    }
    pub fn enable(&mut self, enabled: bool) {
        self.enabled = enabled;
        self.invalidated = self.observed.is_some();
    }
}

impl Catalog {
    fn valid(&self) -> bool {
        self.version == 1
            && Uuid::parse_str(&self.revision).is_ok()
            && self.entries.len() <= LIMIT
            && self.entries.iter().enumerate().all(|(i, e)| {
                e.valid()
                    && self.entries[..i]
                        .iter()
                        .all(|prev| prev.token != e.token && prev.path != e.path)
            })
    }
    pub fn load(dir: &Path) -> Checked<Self> {
        let Some(data) = key::read_limited(dir, STORE, 256 * 1024).map_err(|_| BAD)? else {
            return Ok(Self {
                version: 1,
                revision: Uuid::nil().to_string(),
                entries: vec![],
            });
        };
        let catalog: Self = serde_json::from_slice(&data).map_err(|_| BAD)?;
        catalog.valid().then_some(catalog).ok_or(BAD)
    }
    pub fn commit(&mut self, dir: &Path, before: &Self) -> Checked<()> {
        if !self.valid() || &Self::load(dir)? != before {
            return Err(STALE);
        }
        let replace = before.revision != Uuid::nil().to_string();
        self.revision = Uuid::new_v4().to_string();
        let data = Zeroizing::new(serde_json::to_vec(self).map_err(|_| BAD)?);
        if data.len() > 240 * 1024 {
            return Err(BAD);
        }
        key::save_named(dir, STORE, data, replace).map_err(|_| FAILED)
    }
    pub fn list(&self, kind: &str) -> Value {
        json!({"type":kind,"scope":"identity_only","platform":"win32","enabled":true,
            "entries":self.entries.iter().map(Entry::view).collect::<Vec<_>>(),"presets":[]})
    }
    pub fn index(&self, m: &Value) -> Checked<usize> {
        let key = m["token"].as_str().ok_or(INVALID)?;
        self.entries
            .iter()
            .position(|e| e.token == key)
            .ok_or("NOT_FOUND")
    }
    pub fn enroll(&mut self, path: PathBuf, pin: String, signer: String) -> Checked<()> {
        if self.entries.len() >= LIMIT || self.entries.iter().any(|e| e.path == path) {
            return Err(INVALID);
        }
        let entry = Entry {
            path,
            pin,
            signer,
            added: chrono::Utc::now().to_rfc3339(),
            enabled: true,
            token: format!("win.app.{}", Uuid::new_v4().simple()),
            observed: None,
            invalidated: false,
        };
        if !entry.valid() {
            return Err(BAD);
        }
        self.entries.push(entry);
        Ok(())
    }
    pub fn parse(&self, m: &Value) -> Checked<Request> {
        let kind = m["type"].as_str().ok_or(INVALID)?;
        let allowed: &[&str] = match kind {
            "apps.list" => &[],
            "apps.add" => &["origin", "kind", "policy"],
            "apps.remove" | "apps.drift_status" | "apps.check_drift" => &["token"],
            "apps.reapprove" => &["token", "expected_old_sha256", "expected_observed_sha256"],
            "apps.set_enabled" => &["token", "enabled"],
            _ => return Err(INVALID),
        };
        if m.as_object().is_none_or(|obj| {
            obj.keys()
                .any(|k| !matches!(k.as_str(), "id" | "type") && !allowed.contains(&k.as_str()))
        }) || m.get("id").is_some_and(|v| {
            v.as_str()
                .is_none_or(|id| id.len() > 200 || id.contains(char::is_control))
        }) {
            return Err(INVALID);
        }
        if kind == "apps.list" {
            return Ok(Request::Reply(self.list(kind)));
        }
        if kind == "apps.add" {
            if m["origin"] != "desktop-picker"
                || m["kind"] != "gui"
                || m["policy"] != "manual"
                || self.entries.len() >= LIMIT
            {
                return Err(INVALID);
            }
            return Ok(Request::Action(Action::Enroll));
        }
        let e = &self.entries[self.index(m)?];
        Ok(Request::Action(match kind {
            "apps.remove" => Action::Remove,
            "apps.set_enabled" => Action::Enable(m["enabled"].as_bool().ok_or(INVALID)?),
            "apps.drift_status" => return Ok(Request::Reply(e.status())),
            _ if !e.enabled => return Err("APP_DRIFT_DISABLED"),
            "apps.check_drift" => Action::Check,
            "apps.reapprove" => {
                e.validate_review(m)?;
                Action::Approve
            }
            _ => return Err(INVALID),
        }))
    }
}
