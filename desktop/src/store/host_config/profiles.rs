//! Named, credential-free local connections. The active connection always lives
//! in the same base/model preferences that GPUI saves and loads.
use super::{
    RESTRICTED, Result, SECRET, STORAGE, Snapshot, Value, json, object, valid_model, validate_base,
};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

const LIMIT: usize = 32;
const INVALID: &str = "INVALID_MODEL_CENTER_ACTION";
const NOT_FOUND: &str = "MODEL_PROFILE_NOT_FOUND";
const DUPLICATE: &str = "MODEL_PROFILE_NAME_IN_USE";

#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Profile {
    pub id: String,
    name: String,
    pub base_url: String,
    pub model_name: String,
}

fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name.trim() == name
        && name.encode_utf16().count() <= 80
        && !name.contains(char::is_control)
}

pub(super) fn read(raw: Option<String>) -> Result<Vec<Profile>> {
    let Some(raw) = raw else { return Ok(vec![]) };
    let profiles: Vec<Profile> = serde_json::from_str(&raw).map_err(|_| STORAGE)?;
    if profiles.len() > LIMIT {
        return Err(STORAGE);
    }
    for (i, p) in profiles.iter().enumerate() {
        if Uuid::parse_str(&p.id).is_err()
            || !valid_name(&p.name)
            || validate_base(&p.base_url).is_err()
            || !valid_model(&p.model_name)
            || profiles[..i]
                .iter()
                .any(|q| q.id == p.id || q.name.to_lowercase() == p.name.to_lowercase())
        {
            return Err(STORAGE);
        }
    }
    Ok(profiles)
}

pub(super) fn task_profile<'a>(profiles: &'a [Profile], id: &str) -> Result<&'a Profile> {
    let profile = profiles.iter().find(|p| p.id == id).ok_or(NOT_FOUND)?;
    if crate::library::policy::sensitive(&profile.model_name.to_lowercase()) {
        return Err("MODEL_ENDPOINT_INVALID");
    }
    Ok(profile)
}

impl Snapshot {
    pub(super) fn center(&self, revision: &str) -> Value {
        let selected = self
            .profiles
            .iter()
            .find(|p| Some(&p.id) == self.selected.as_ref());
        let main = (!self.model.is_empty()).then(|| {
            json!({
                "model_name":self.model,"base_url":self.base,"has_key":false,
                "profile_name":selected.map(|p| &p.name)
            })
        });
        let profiles = self.profiles.iter().map(|p| json!({
            "id":p.id,"name":p.name,"base_url":p.base_url,"model_name":p.model_name,"has_key":false
        })).collect::<Vec<_>>();
        json!({
            "type":"model.center.state","config_revision":revision,
            "model_center":{
                "profiles":profiles, "main_model":main, "chat_profile_id":self.selected,
                "meeting_minutes_profile_id":self.tasks.meeting_minutes,
                "meeting_visual_profile_id":self.tasks.meeting_visual,
                "image_translation_profile_id":self.tasks.image_translation,
                "screenshot_todo_profile_id":self.tasks.screenshot_todo,
                "configured_vision":null,
                "translation":self.translation.view()
            }
        })
    }

    pub(super) fn action(&mut self, data: &Value) -> Result<()> {
        let fields = object(data).map_err(|_| INVALID)?;
        let kind = data["kind"].as_str().ok_or(INVALID)?;
        let allowed: &[&str] = match kind {
            "create" => &["name", "provider"],
            "save_current" => &["name"],
            "rename" => &["profile_id", "name"],
            "remove" => &["profile_id"],
            "bind" => &["scope", "profile_id"],
            "set_translation" => {
                self.translation = super::translation::Binding::parse(data, &self.profiles)?;
                return Ok(());
            }
            _ => return Err(INVALID),
        };
        if allowed.len() + 1 != fields.len() || allowed.iter().any(|k| !fields.contains_key(*k)) {
            return Err(INVALID);
        }
        let position = |id: &Value| -> Result<usize> {
            let id = id.as_str().ok_or(INVALID)?;
            self.profiles
                .iter()
                .position(|p| p.id == id)
                .ok_or(NOT_FOUND)
        };
        let id = &data["profile_id"];
        if kind == "bind" {
            let scope = data["scope"].as_str().ok_or(INVALID)?;
            if scope != "chat" {
                let profile = if id.is_null() {
                    None
                } else {
                    Some(task_profile(&self.profiles, id.as_str().ok_or(INVALID)?)?)
                };
                return self.tasks.bind(scope, profile);
            }
            if id.is_null() {
                self.selected = None;
            } else {
                let p = &self.profiles[position(id)?];
                self.selected = Some(p.id.clone());
                self.base.clone_from(&p.base_url);
                self.model.clone_from(&p.model_name);
            }
            return Ok(());
        }
        if kind == "remove" {
            let index = position(id)?;
            if self.selected.as_ref() == Some(&self.profiles[index].id)
                || self.translation.references(&self.profiles[index].id)
                || self.tasks.references(&self.profiles[index].id)
            {
                return Err("MODEL_PROFILE_IN_USE");
            }
            self.profiles.remove(index);
            return Ok(());
        }
        let name = data["name"]
            .as_str()
            .filter(|v| valid_name(v))
            .ok_or(INVALID)?;
        if self.profiles.iter().any(|p| {
            (kind != "rename" || id != &p.id) && p.name.to_lowercase() == name.to_lowercase()
        }) {
            return Err(DUPLICATE);
        }
        if kind == "rename" {
            let index = position(id)?;
            self.profiles[index].name = name.to_owned();
            return Ok(());
        }
        if self.profiles.len() >= LIMIT {
            return Err("MODEL_PROFILE_LIMIT");
        }
        let (base_url, model_name) = if kind == "create" {
            let provider = &data["provider"];
            if provider.get("api_key").is_some_and(|key| key != "") {
                return Err(SECRET);
            }
            if provider["protocol"] != "openai"
                || object(provider)?.keys().any(|key| {
                    !matches!(
                        key.as_str(),
                        "protocol" | "base_url" | "model_name" | "api_key"
                    )
                })
            {
                return Err(RESTRICTED);
            }
            let base = provider["base_url"].as_str().ok_or(INVALID)?;
            validate_base(base).map_err(|_| "MODEL_ENDPOINT_INVALID")?;
            let model = provider["model_name"]
                .as_str()
                .filter(|v| valid_model(v))
                .ok_or(INVALID)?;
            (base.to_owned(), model.to_owned())
        } else {
            if self.model.is_empty() {
                return Err("MODEL_NOT_CONFIGURED");
            }
            (self.base.clone(), self.model.clone())
        };
        self.profiles.push(Profile {
            id: Uuid::new_v4().to_string(),
            name: name.to_owned(),
            base_url,
            model_name,
        });
        Ok(())
    }
}
