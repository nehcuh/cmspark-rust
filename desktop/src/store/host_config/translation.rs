//! A translation can inherit the approved chat model or use a separate,
//! credential-free loopback receiver. Never carry chat credentials over.
use super::*;
use serde::{Deserialize, Serialize};
const KEY: &str = "native_translation";
const BAD: &str = "MODEL_ENDPOINT_INVALID";

#[derive(Default, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "mode", rename_all = "snake_case", deny_unknown_fields)]
pub(super) enum Binding {
    #[default]
    Inherit,
    Profile {
        profile_id: String,
    },
    Local {
        base_url: String,
        model_name: String,
    },
}
impl Binding {
    pub(super) fn parse(m: &Value, profiles: &[Profile]) -> Result<Self> {
        if m["layout_receiver"] != "vision" || !m["layout_timeout_ms"].is_null() {
            return Err(RESTRICTED);
        }
        let fields = object(m)?;
        let allowed = |rest: &[&str]| {
            fields.keys().all(|k| {
                matches!(
                    k.as_str(),
                    "kind" | "mode" | "layout_receiver" | "layout_timeout_ms"
                ) || rest.contains(&k.as_str())
            })
        };
        let next = match m["mode"].as_str() {
            Some("inherit") if allowed(&["inherit_target"]) && m["inherit_target"] == "chat" => {
                Self::Inherit
            }
            Some("profile") if allowed(&["profile_id"]) => Self::Profile {
                profile_id: m["profile_id"].as_str().ok_or(BAD)?.into(),
            },
            Some("local")
                if allowed(&[
                    "base_url",
                    "model_name",
                    "temperature",
                    "reasoning_effort",
                    "reasoning_wire",
                ]) && ["temperature", "reasoning_effort", "reasoning_wire"]
                    .iter()
                    .all(|f| m[*f].is_null()) =>
            {
                Self::Local {
                    base_url: m["base_url"].as_str().ok_or(BAD)?.into(),
                    model_name: m["model_name"].as_str().ok_or(BAD)?.into(),
                }
            }
            _ => return Err(RESTRICTED),
        };
        next.resolve(profiles)?;
        Ok(next)
    }
    fn resolve(&self, profiles: &[Profile]) -> Result<Option<(String, String)>> {
        let (base, model) = match self {
            Self::Inherit => return Ok(None),
            Self::Local {
                base_url,
                model_name,
            } => (base_url, model_name),
            Self::Profile { profile_id } => {
                let p = profiles
                    .iter()
                    .find(|p| p.id == *profile_id)
                    .ok_or("MODEL_PROFILE_NOT_FOUND")?;
                (&p.base_url, &p.model_name)
            }
        };
        if validate_base(base).is_err()
            || !valid_model(model)
            || crate::library::policy::sensitive(&model.to_lowercase())
        {
            return Err(BAD);
        }
        Ok(Some((base.clone(), model.clone())))
    }
    pub(super) fn read(store: &Store, profiles: &[Profile]) -> Result<Self> {
        let Some(raw) = store.get(KEY).map_err(|_| STORAGE)? else {
            return Ok(Self::default());
        };
        let binding: Self = serde_json::from_str(&raw).map_err(|_| STORAGE)?;
        binding.resolve(profiles)?;
        Ok(binding)
    }
    pub(super) fn save(&self, store: &Store) -> Result<()> {
        store
            .set(KEY, &serde_json::to_string(self).map_err(|_| STORAGE)?)
            .map_err(|_| STORAGE)
    }
    pub(super) fn references(&self, id: &str) -> bool {
        matches!(self,Self::Profile{profile_id}if profile_id==id)
    }
    pub(super) fn view(&self) -> Value {
        let mut out = json!({"mode":"inherit","inherit_target":"chat","profile_id":null,"local":null,"custom":null,"layout_receiver":"vision","layout_timeout_ms":null});
        match self {
            Self::Inherit => {}
            Self::Profile { profile_id } => {
                out["mode"] = json!("profile");
                out["profile_id"] = json!(profile_id)
            }
            Self::Local {
                base_url,
                model_name,
            } => {
                out["mode"] = json!("local");
                out["local"] = json!({"base_url":base_url,"model_name":model_name,"temperature":null,"reasoning_effort":null,"reasoning_wire":null});
            }
        }
        out
    }
}
impl Store {
    pub(crate) fn translation_target(&self) -> super::super::Result<Option<(String, String)>> {
        let load = || -> Result<_> {
            if self.get(KEY).map_err(|_| STORAGE)?.is_none() {
                return Ok(None);
            }
            let list = profiles::read(self.get("local_profiles").map_err(|_| STORAGE)?)?;
            Binding::read(self, &list)?.resolve(&list)
        };
        load().map_err(str::to_owned)
    }
    pub(crate) fn translation_receiver(&self, base: &str) -> bool {
        validate_base(base).is_ok()
            && Snapshot::read(self).is_ok_and(|s| {
                (!s.model.is_empty() && s.base == base)
                    || s.profiles.iter().any(|p| p.base_url == base)
                    || s.translation
                        .resolve(&s.profiles)
                        .is_ok_and(|t| t.is_some_and(|(b, _)| b == base))
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn submit(db: &Store, action: Value) -> Value {
        let version =
            db.host_config(&json!({"type":"model.center.get"})).response["config_revision"].clone();
        db.host_config(&json!({"type":"model.center.save","id":"model-center-binding","config_revision":version,"action":action})).response
    }
    #[test]
    fn only_the_local_translation_lane_changes_and_used_profiles_are_guarded() {
        let db = Store::memory();
        let base = "http://127.0.0.1:25137/v1";
        let action = json!({"kind":"set_translation","mode":"local","model_name":"translate",
            "base_url":base,"temperature":null,"layout_receiver":"vision","layout_timeout_ms":null});
        assert!(!db.translation_receiver(base));
        let saved = submit(&db, action.clone());
        assert_eq!(
            saved["model_center"]["translation"]["local"]["model_name"],
            "translate"
        );
        assert!(db.translation_receiver(base));
        for (field, value) in [
            ("base_url", json!("https://outside.invalid")),
            ("api_key", json!("synthetic")),
            ("layout_receiver", json!("local")),
            ("temperature", json!(1.0)),
            ("reasoning_wire", json!("custom")),
        ] {
            let mut changed = action.clone();
            changed[field] = value;
            assert_eq!(submit(&db, changed)["type"], "error")
        }
        assert_eq!(
            db.translation_target().unwrap(),
            Some((base.into(), "translate".into()))
        );
        let created = submit(
            &db,
            json!({"kind":"create","name":"local fixture","provider":{"protocol":"openai","base_url":base,"model_name":"saved"}}),
        );
        let id = &created["model_center"]["profiles"][0]["id"];
        let bound = submit(
            &db,
            json!({"kind":"set_translation","mode":"profile","profile_id":id,"layout_receiver":"vision"}),
        );
        assert_eq!(bound["model_center"]["translation"]["profile_id"], *id);
        assert_eq!(
            db.translation_target().unwrap(),
            Some((base.into(), "saved".into()))
        );
        assert_eq!(
            submit(&db, json!({"kind":"remove","profile_id":id}))["error"],
            "MODEL_PROFILE_IN_USE"
        );
        assert!(db.get("model").unwrap().is_none());
        assert!(db.get("base").unwrap().is_none());
        submit(
            &db,
            json!({"kind":"set_translation","mode":"inherit","inherit_target":"chat","layout_receiver":"vision"}),
        );
        assert_eq!(db.translation_target().unwrap(), None);
        assert_eq!(
            submit(&db, json!({"kind":"remove","profile_id":id}))["type"],
            "model.center.state"
        );
    }
}
