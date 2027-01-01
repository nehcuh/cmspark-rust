//! Paired extension settings. Only the saved local connection crosses this boundary.
//! Neither a remote approval nor any in-memory credential is a Store preference.
use super::{Connection, Store, Value, db_error, json};
use crate::inference::{Effort, validate_base};
use serde::Deserialize;

mod data;
pub(crate) use data::{MAX_DOC, UploadLimits};
mod profiles;
pub(crate) mod restore;
mod tasks;
mod translation;
use profiles::Profile;
pub(crate) use tasks::ModelTask;
#[cfg(test)]
mod tests;

type Result<T> = std::result::Result<T, &'static str>;
const STORAGE: &str = "CONFIG_STORAGE_ERROR";
const INVALID: &str = "INVALID_CONFIG";
const RESTRICTED: &str = "独立版不支持从扩展修改此设置。请在桌面端检查可用功能。";
const SECRET: &str = "请在桌面设置中输入凭证。默认仅本次有效，也可以选择加密保存在本机。";
const REVISION: &str = "INVALID_CONFIG_REVISION";

pub(crate) struct Reply {
    pub response: Value,
    pub broadcast: Option<Value>,
    pub model_changed: bool,
    pub minutes_changed: bool,
    pub old_pinned_minutes_fp: Option<String>,
    pub committed_base: String,
    pub committed_model: String,
}

impl Reply {
    fn only(response: Value) -> Self {
        Self {
            response,
            broadcast: None,
            model_changed: false,
            minutes_changed: false,
            old_pinned_minutes_fp: None,
            committed_base: String::new(),
            committed_model: String::new(),
        }
    }
}

// A Store owns the only writer for its directory. TEMP gives each open a new
// epoch; rollbacks also undo its sequence and invalidate no outstanding drafts.
// Observe GPUI writes too, including A -> B -> A and INSERT OR REPLACE.
pub(super) fn init(db: &Connection) -> super::Result<()> {
    db.execute_batch(
        "CREATE TEMP TABLE host_revision(
           epoch TEXT NOT NULL, seq INTEGER NOT NULL CHECK(seq BETWEEN 0 AND 9007199254740991)
         );
         INSERT INTO host_revision VALUES (lower(hex(randomblob(16))),0);
         CREATE TEMP TRIGGER host_insert AFTER INSERT ON main.preferences
         WHEN NEW.k IN ('base','model','conversation_font_size','send_shortcut','local_profiles','chat_profile','host_data','chat_output_limit','reasoning_effort','auxiliary_reasoning_effort','native_translation','native_task_profiles','native-shared-workspace-enabled-v1','native-shared-acp-enabled-v1','native-shared-mcp-enabled-v1','native-tool-profiles-v1')
         BEGIN
           UPDATE host_revision SET seq=seq+1;
           DELETE FROM preferences WHERE NEW.k IN ('base','model') AND k='chat_profile';
         END;
         CREATE TEMP TRIGGER host_update AFTER UPDATE OF v ON main.preferences
         WHEN NEW.v<>OLD.v AND NEW.k IN ('base','model','native_task_profiles','reasoning_effort','auxiliary_reasoning_effort')
         BEGIN
           UPDATE host_revision SET seq=seq+1;
           DELETE FROM preferences WHERE NEW.k IN ('base','model') AND k='chat_profile';
         END;
         CREATE TEMP TRIGGER host_delete AFTER DELETE ON main.preferences
         WHEN OLD.k IN ('base','model','conversation_font_size','send_shortcut','local_profiles','chat_profile','host_data','chat_output_limit','reasoning_effort','auxiliary_reasoning_effort','native_translation','native_task_profiles','native-shared-workspace-enabled-v1','native-shared-acp-enabled-v1','native-shared-mcp-enabled-v1','native-tool-profiles-v1')
         BEGIN
           UPDATE host_revision SET seq=seq+1;
           DELETE FROM preferences WHERE OLD.k IN ('base','model') AND k='chat_profile';
         END;"
    ).map_err(db_error)
}

#[derive(Clone, PartialEq)]
struct Snapshot {
    translation: translation::Binding,
    tasks: tasks::Bindings,
    base: String,
    model: String,
    output_limit: u64,
    chat_effort: Effort,
    auxiliary_effort: Effort,
    font: String,
    shortcut: String,
    profiles: Vec<Profile>,
    data: data::Data,
    selected: Option<String>,
}

const CHAT_EFFORT: &str = "reasoning_effort";
const AUX_EFFORT: &str = "auxiliary_reasoning_effort";

// Each preference has its own default. Only a missing setting uses it.
fn parse_effort(key: &str, value: &Value) -> Result<Effort> {
    let invalid = if key == AUX_EFFORT {
        "INVALID_AUXILIARY_REASONING_EFFORT"
    } else {
        "INVALID_REASONING_EFFORT"
    };
    // Serde's external-tag enum format also accepts {"low": null}.
    if !value.is_string() {
        return Err(invalid);
    }
    let effort = Effort::deserialize(value).map_err(|_| invalid)?;
    if key == AUX_EFFORT && !matches!(effort, Effort::None | Effort::Low) {
        return Err(invalid);
    }
    Ok(effort)
}

fn revision(db: &Connection) -> Result<String> {
    db.query_row(
        "SELECT epoch || ':' || seq FROM temp.host_revision",
        [],
        |row| row.get(0),
    )
    .map_err(|_| STORAGE)
}

impl Store {
    pub(crate) fn host_config_revision(&self) -> super::Result<String> {
        revision(&self.db).map_err(str::to_owned)
    }
    pub(crate) fn reasoning_efforts(&self) -> crate::Result<(Effort, Effort)> {
        let read = |key, default| match self.get(key)? {
            None => Ok(default),
            Some(raw) => parse_effort(key, &Value::String(raw)).map_err(str::to_owned),
        };
        Ok((
            read(CHAT_EFFORT, Effort::Medium)?,
            read(AUX_EFFORT, Effort::Low)?,
        ))
    }
    pub(crate) fn chat_output_limit(&self) -> Result<u64> {
        match self.get("chat_output_limit").map_err(|_| STORAGE)? {
            None => Ok(0),
            Some(s) => s
                .parse::<u64>()
                .ok()
                .filter(|&n| n <= crate::inference::CHAT_OUTPUT_LIMIT_MAX)
                .ok_or(STORAGE),
        }
    }
    pub(crate) fn host_config(&self, request: &Value) -> Reply {
        self.host_config_for_active_chat(request, None)
    }

    /// Transactional configuration update carrying the caller's live active chat receiver
    /// fingerprint (`active_chat_fp_override = Some(current_chat_fp)`) so a Minutes rebind
    /// while a Remote chat is active atomically revokes a retired Local Minutes fingerprint
    /// that happens to match the saved startup local model (`R27-P1-01`).
    pub(crate) fn host_config_for_active_chat(
        &self,
        request: &Value,
        active_chat_fp_override: Option<Option<&str>>,
    ) -> Reply {
        let id = request.get("id");
        if id.is_some_and(|id| {
            !id.as_str().is_some_and(|id| {
                (1..=100).contains(&id.len())
                    && id
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b":_-".contains(&b))
            })
        }) {
            return Reply::only(json!({"type":"error","error":"INVALID_CONFIG_REQUEST_ID"}));
        }
        let mut reply = self
            .config_transaction(request, active_chat_fp_override)
            .unwrap_or_else(|error| Reply::only(json!({"type":"error","error":error})));
        for frame in std::iter::once(&mut reply.response).chain(reply.broadcast.iter_mut()) {
            if frame["type"] == "config.updated" || frame["type"] == "config.conflict" {
                frame["config"]["mcp"]["enabled"] =
                    json!(crate::execution::profile::panel::enabled(self).unwrap_or(false));
                frame["config"]["acp"]["enabled"] = json!(
                    crate::execution::profile::public_list(self, "acp.list")
                        .is_ok_and(|a| a["enabled"] == true)
                );
            }
        }
        if let Some(id) = id {
            reply.response["id"] = id.clone();
        }
        reply
    }

    fn config_transaction(
        &self,
        request: &Value,
        active_chat_fp_override: Option<Option<&str>>,
    ) -> Result<Reply> {
        let kind = request["type"].as_str().ok_or(INVALID)?;
        let patch = match kind {
            "config.get" | "settings.get" | "model.center.get" => None,
            "config.set" => Some("config"),
            "settings.set" => Some("settings"),
            "model.center.save" => Some("action"),
            _ => return Err(RESTRICTED),
        };
        if request.as_object().ok_or(INVALID)?.keys().any(|k| {
            k != "type"
                && k != "id"
                && patch.is_none_or(|field| k != field && k != "config_revision")
        }) {
            return Err(RESTRICTED);
        }
        let tx = self.db.unchecked_transaction().map_err(|_| STORAGE)?;
        let before = Snapshot::read(self)?;
        let current = revision(&tx)?;
        let Some(field) = patch else {
            return Ok(Reply::only(before.response(kind, &current)));
        };
        let data = &request[field];
        let expected = request.get("config_revision");
        if let Some(expected) = expected {
            let expected = expected
                .as_str()
                .filter(|s| (1..=128).contains(&s.len()))
                .ok_or(REVISION)?;
            if expected != current {
                if kind != "config.set" {
                    return Err("CONFIG_REVISION_CONFLICT");
                }
                let mut conflict = before.config(&current);
                conflict["type"] = json!("config.conflict");
                return Ok(Reply::only(conflict));
            }
        } else if kind != "config.set" || request.get("id").is_some() {
            return Err(REVISION);
        }
        let mut next = before.clone();
        match kind {
            "model.center.save" => next.action(data)?,
            "settings.set" => next.llm(object(data)?.iter())?,
            _ => next.patch(data, expected.is_some())?,
        }
        let before_minutes_fp = before.pinned_minutes_fingerprint();
        let next_minutes_fp = next.pinned_minutes_fingerprint();
        let minutes_changed = before_minutes_fp != next_minutes_fp;
        let model_changed = before.base != next.base || before.model != next.model;
        // Resolve & durably persist any outstanding deferred `clear_connection()` revocations
        // against the PRE-CHANGE pinned Minutes binding (`before_minutes_fp`) BEFORE committing
        // another binding change (`R28-P1-01`), so rebinding Minutes M -> A can NEVER exempt
        // retired chat receiver A!
        let materialized = self
            .materialize_pending_unresolved_clears_in(&tx, before_minutes_fp.as_deref())
            .map_err(|_| STORAGE)?;
        let mut recorded_seq = None;
        if model_changed {
            if kind != "model.center.save" {
                next.selected = None;
            }
            let keep_minutes = (!minutes_changed)
                .then_some(next_minutes_fp.as_deref())
                .flatten();
            recorded_seq = Self::write_connection_in_with_keep(
                &tx,
                &next.base,
                &next.model,
                keep_minutes,
                self.in_memory_grant_seq.get(),
                false,
            )
            .map_err(|_| STORAGE)?;
        }
        if !model_changed
            && minutes_changed
            && let Some(old_m_fp) = before_minutes_fp.as_deref()
        {
            // Keep grants for the unchanged chat receiver ONLY if the ACTUAL active chat
            // receiver (including Remote overrides, `R27-P1-01`) shares `old_m_fp`;
            // otherwise record a durable `for_fingerprint` revocation atomically INSIDE
            // this configuration transaction (`R26-P1-02`, `R26-P1-03`, `R26-P1-05`)!
            let persisted_chat_fp = (!before.model.is_empty()).then(|| {
                crate::store::taints::Receiver::new(
                    crate::inference::Provider::Local,
                    &before.base,
                    &before.model,
                )
                .fingerprint()
            });
            let effective_chat_fp = match active_chat_fp_override {
                Some(live_fp) => live_fp,
                None => persisted_chat_fp.as_deref(),
            };
            if effective_chat_fp != Some(old_m_fp) {
                let cutoff = Self::record_durable_receiver_revocation_in(
                    &tx,
                    "for_fingerprint",
                    old_m_fp,
                    &[],
                    self.in_memory_grant_seq.get(),
                )
                .map_err(|_| STORAGE)?;
                recorded_seq = Some(recorded_seq.map_or(cutoff, |prev| prev.max(cutoff)));
            }
        }
        if before.font != next.font {
            self.set("conversation_font_size", &next.font)
                .map_err(|_| STORAGE)?;
        }
        if before.shortcut != next.shortcut {
            self.set("send_shortcut", &next.shortcut)
                .map_err(|_| STORAGE)?;
        }
        if before.output_limit != next.output_limit {
            self.set("chat_output_limit", &next.output_limit.to_string())
                .map_err(|_| STORAGE)?;
        }
        for (key, old, new) in [
            (CHAT_EFFORT, before.chat_effort, next.chat_effort),
            (AUX_EFFORT, before.auxiliary_effort, next.auxiliary_effort),
        ] {
            if old != new {
                self.set(key, json!(new).as_str().ok_or(STORAGE)?)
                    .map_err(|_| STORAGE)?;
            }
        }
        if before.data != next.data {
            next.data.save(self)?;
        }
        if before.translation != next.translation {
            next.translation.save(self)?;
        }
        if before.tasks != next.tasks {
            next.tasks.save(self)?;
        }
        if before.profiles != next.profiles {
            let value = serde_json::to_string(&next.profiles).map_err(|_| STORAGE)?;
            self.set("local_profiles", &value).map_err(|_| STORAGE)?;
        }
        if before.selected != next.selected {
            if let Some(id) = &next.selected {
                self.set("chat_profile", id).map_err(|_| STORAGE)?;
            } else {
                tx.execute("DELETE FROM preferences WHERE k='chat_profile'", [])
                    .map_err(|_| STORAGE)?;
            }
        }
        let saved = revision(&tx)?;
        if (before != next && saved == current) || Snapshot::read(self)? != next {
            return Err(STORAGE);
        }
        tx.commit().map_err(|_| STORAGE)?;
        self.commit_materialized_unresolved_clears(&materialized);
        if let Some(seq) = recorded_seq {
            self.in_memory_grant_seq
                .set(self.in_memory_grant_seq.get().max(seq));
        }
        #[cfg(all(test, feature = "native-runtime"))]
        if let Some(mut hook) = self.after_config_commit_hook.borrow_mut().take() {
            hook();
        }
        let mut response = next.response(kind, &saved);
        if kind == "config.set" && expected.is_some() {
            response["config_applied_revision"] = json!(saved);
        }
        Ok(Reply {
            response,
            broadcast: (current != saved).then(|| next.config(&saved)),
            model_changed,
            minutes_changed,
            old_pinned_minutes_fp: before_minutes_fp,
            committed_base: next.base,
            committed_model: next.model,
        })
    }
}

impl Snapshot {
    fn pinned_minutes_fingerprint(&self) -> Option<String> {
        let id = self.tasks.meeting_minutes.as_deref()?;
        let p = self.profiles.iter().find(|p| p.id == id)?;
        Some(
            crate::store::taints::Receiver::new(
                crate::inference::Provider::Local,
                &p.base_url,
                &p.model_name,
            )
            .fingerprint(),
        )
    }

    fn read(store: &Store) -> Result<Self> {
        let get = |key| store.get(key).map_err(|_| STORAGE);
        let base = get("base")?;
        let model = if base.is_some() {
            get("model")?.unwrap_or_default()
        } else {
            String::new()
        };
        let base = base.unwrap_or_else(|| crate::DEFAULT_BASE.into());
        let font = get("conversation_font_size")?.unwrap_or_else(|| "standard".into());
        let shortcut = get("send_shortcut")?.unwrap_or_else(|| "Enter".into());
        let profiles = profiles::read(get("local_profiles")?)?;
        let selected = get("chat_profile")?;
        let (chat_effort, auxiliary_effort) = store.reasoning_efforts().map_err(|_| STORAGE)?;
        if validate_base(&base).is_err()
            || (!model.is_empty() && !valid_model(&model))
            || !valid_font(&font)
            || !valid_shortcut(&shortcut)
            || selected.as_ref().is_some_and(|id| {
                !profiles
                    .iter()
                    .any(|p| p.id == *id && p.base_url == base && p.model_name == model)
            })
        {
            return Err(STORAGE);
        }
        Ok(Self {
            translation: translation::Binding::read(store, &profiles)?,
            tasks: tasks::Bindings::read(store, &profiles)?,
            base,
            model,
            font,
            shortcut,
            profiles,
            output_limit: store.chat_output_limit()?,
            chat_effort,
            auxiliary_effort,
            data: data::Data::read(store)?,
            selected,
        })
    }

    fn settings(&self) -> Value {
        json!({
            "base_url":self.base, "model_name":self.model, "api_key":"",
            "reasoning_effort":self.chat_effort, "auxiliary_reasoning_effort":self.auxiliary_effort,
            "protocol":"openai", "max_tokens":self.output_limit, "client_header_profile":"none", "auth_style":"auto",
            "native_vision":"off", "context_compaction":"off", "context_compaction_m2":false
        })
    }

    fn config(&self, revision: &str) -> Value {
        // Explicit projection, never serialize the preferences map or a request.
        json!({
            "type":"config.updated", "source":"companion", "config_revision":revision,
            "config":{
                "llm":self.settings(),
                "file_upload":self.data.file_upload,
                "thread_digest":self.data.thread_digest,
                "summoner":{"conversation_font_size":self.font, "send_shortcut":self.shortcut},
                "native_approval_policy":if cfg!(target_os = "macos") {"manual_with_app_launch"} else {"manual"},
                "security":{"auto_approve_dangerous":false, "auto_approve_enterprise_tools":false, "allow_all_schemes":false},
                "trusted_domains":[], "auto_approved_domains":[],
                "vision":{"enabled":false,"api_key":"","base_url":"","model_name":"","reuse_main_model":false},
                "acp":{"enabled":false}, "mcp":{"enabled":false}, "embedded_terminal":{"enabled":false}
            }
        })
    }

    fn response(&self, kind: &str, revision: &str) -> Value {
        match kind {
            "settings.get" | "settings.set" => json!({
                "type": if kind == "settings.get" {"settings.result"} else {"settings.saved"},
                "settings": self.settings(), "config_revision":revision
            }),
            "model.center.get" | "model.center.save" => self.center(revision),
            _ => self.config(revision),
        }
    }

    fn patch(&mut self, patch: &Value, has_revision: bool) -> Result<()> {
        let fields = object(patch)?;
        self.data.patch(fields, has_revision)?;
        let mut flat = Vec::new();
        for (key, value) in fields {
            match key.as_str() {
                "summoner" => {
                    for (key, value) in object(value)? {
                        match key.as_str() {
                            "conversation_font_size" => {
                                self.font = value
                                    .as_str()
                                    .filter(|v| valid_font(v))
                                    .ok_or("INVALID_CONVERSATION_FONT_SIZE")?
                                    .into()
                            }
                            "send_shortcut" => {
                                self.shortcut = value
                                    .as_str()
                                    .filter(|v| valid_shortcut(v))
                                    .ok_or("INVALID_SEND_SHORTCUT")?
                                    .into()
                            }
                            _ => return Err(RESTRICTED),
                        }
                    }
                }
                "security" => {
                    for (key, value) in object(value)? {
                        disarm(key, value)?;
                    }
                }
                "auto_approve_dangerous"
                | "auto_approve_enterprise_tools"
                | "allow_all_schemes" => disarm(key, value)?,
                "project_directory" => return Err("PROJECT_DIRECTORY_PICKER_REQUIRED"),
                "file_upload" | "thread_digest" => (),
                k if k.starts_with("file_upload_") || k.starts_with("thread_digest_") => (),
                "llm" => (),
                _ => {
                    flat.push((key, value));
                }
            }
        }
        // Legacy disarm + shortcut writes are unversioned. A destination change
        // always requires the config.get revision, including flat model fields.
        if let Some(llm) = fields.get("llm") {
            if !flat.is_empty() {
                return Err(INVALID);
            }
            self.llm(object(llm)?.iter())?;
        } else if !flat.is_empty() {
            self.llm(flat.into_iter())?;
        } else {
            return Ok(());
        }
        has_revision.then_some(()).ok_or(REVISION)
    }

    fn llm<'a>(&mut self, fields: impl Iterator<Item = (&'a String, &'a Value)>) -> Result<()> {
        let current = self.settings();
        let mut needs_model = false;
        for (key, value) in fields {
            // Output limits and effort also apply to an approved remote session
            // or a standalone task before any loopback default has been saved.
            needs_model |= !matches!(key.as_str(), CHAT_EFFORT | AUX_EFFORT | "max_tokens");
            match key.as_str() {
                CHAT_EFFORT => self.chat_effort = parse_effort(key, value)?,
                AUX_EFFORT => self.auxiliary_effort = parse_effort(key, value)?,
                "base_url" => {
                    let base = value.as_str().ok_or("MODEL_ENDPOINT_INVALID")?;
                    validate_base(base)
                        .map_err(|_| "仅支持本机模型地址。远端服务需要在桌面端单独授权。")?;
                    self.base = base.into();
                }
                "model_name" => {
                    self.model = value
                        .as_str()
                        .filter(|v| valid_model(v))
                        .ok_or("MODEL_NOT_CONFIGURED")?
                        .into()
                }
                "max_tokens" => {
                    self.output_limit = value
                        .as_u64()
                        .filter(|&n| n <= crate::inference::CHAT_OUTPUT_LIMIT_MAX)
                        .ok_or("INVALID_OUTPUT_LIMIT")?
                }
                "api_key" if matches!(value.as_str(), Some("" | "***")) => (),
                "api_key" | "extra_headers" => return Err(SECRET),
                _ if current.get(key) == Some(value) => (),
                _ => return Err(RESTRICTED),
            }
        }
        if needs_model && self.model.is_empty() {
            return Err("MODEL_NOT_CONFIGURED");
        }
        Ok(())
    }
}

fn object(data: &Value) -> Result<&serde_json::Map<String, Value>> {
    let fields = data
        .as_object()
        .filter(|fields| !fields.is_empty())
        .ok_or(INVALID)?;
    if fields
        .keys()
        .any(|k| matches!(k.as_str(), "__proto__" | "prototype" | "constructor"))
    {
        return Err("Invalid config keys detected");
    }
    Ok(fields)
}

fn disarm(key: &str, value: &Value) -> Result<()> {
    if matches!(
        key,
        "auto_approve_dangerous" | "auto_approve_enterprise_tools" | "allow_all_schemes"
    ) && value == false
    {
        Ok(())
    } else {
        Err(RESTRICTED)
    }
}

fn valid_font(value: &str) -> bool {
    matches!(value, "small" | "standard" | "large")
}

fn valid_shortcut(value: &str) -> bool {
    matches!(value, "Enter" | "Cmd+Enter" | "Ctrl+Enter")
}

pub(crate) fn valid_model(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 512
        && value.trim() == value
        && !value.contains(char::is_control)
}

impl Store {
    // A material may select another saved model, never another connection,
    // key, protocol or URL. Resolve again before each send. Only expose names
    // we can show verbatim in the approval and its receipt.
    pub(crate) fn brief_models(
        &self,
        endpoint: &crate::inference::Endpoint,
        current: &str,
    ) -> super::Result<Vec<String>> {
        let mut names = Vec::new();
        if endpoint.provider() != crate::inference::Provider::Local
            || endpoint.is_revoked()
            || current.trim().is_empty()
        {
            return Ok(names);
        }
        for p in profiles::read(self.get("local_profiles")?).map_err(str::to_owned)? {
            let model = p.model_name;
            if p.base_url.trim_end_matches('/') == endpoint.base().trim_end_matches('/')
                && model != current
                && !model.contains("://")
                && model
                    .chars()
                    .all(|c| c.is_alphanumeric() || "._:/-+".contains(c))
                && !endpoint.mentions_credential(&model)
                && !crate::library::policy::sensitive(&model.to_lowercase())
                && super::host_search::redact(&model).1 == 0
                && !names.contains(&model)
            {
                names.push(model);
            }
        }
        Ok(names)
    }

    // A thread override cannot supply an arbitrary URL, key or protocol. Resolve
    // the ID every time, including after a profile is deleted or replaced.
    pub(crate) fn panel_model(&self, value: &Value) -> super::Result<Option<(String, String)>> {
        if value.is_null() || value == &json!({}) {
            return Ok(None);
        }
        let id = value["profile_id"]
            .as_str()
            .filter(|_| value.as_object().is_some_and(|m| m.len() == 1))
            .ok_or("请选择已保存的本机模型方案")?;
        let profile = profiles::read(self.get("local_profiles")?)
            .map_err(str::to_owned)?
            .into_iter()
            .find(|p| p.id == id)
            .ok_or("所选模型方案已删除")?;
        Ok(Some((profile.base_url, profile.model_name)))
    }
}
