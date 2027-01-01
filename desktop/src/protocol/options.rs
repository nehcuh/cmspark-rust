//! Bounded, session-local ACP metadata. The transport must check the session
//! before passing updates here. No capability is inferred from an agent name.
use super::{Result, Value, acp::identifier, json};
use crate::library::policy;
use std::collections::HashSet;

#[cfg(test)]
mod tests;

const MAX_CONFIGS: usize = 64;
const MAX_CHOICES: usize = 1024;
const UNAVAILABLE: &str = "助手提供的选项已变化，请重新选择。";
const UNCONFIRMED: &str = "助手没有确认所选设置，本轮问题未发送。";

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Options {
    pub model: Option<Selector>,
    pub mode: Option<Selector>,
    pub usage: Option<Usage>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Usage {
    pub used: u64,
    pub size: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Selector {
    // None denotes the legacy session/set_mode or session/set_model method.
    pub config_id: Option<String>,
    pub current: String,
    pub choices: Vec<Choice>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Choice {
    pub id: String,
    pub name: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Kind {
    Model,
    Mode,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Selection {
    pub kind: Kind,
    pub id: String,
}

#[derive(Clone)]
pub(crate) struct Review {
    pub original: Options,
    pub changes: Vec<Selection>,
}

fn visible(value: &Value) -> Option<&str> {
    identifier(value).filter(|s| {
        !s.chars().any(|c| {
            matches!(c, '\u{00ad}' | '\u{061c}' | '\u{200b}'..='\u{200f}' |
                '\u{2028}'..='\u{202e}' | '\u{2060}'..='\u{206f}' | '\u{feff}')
        }) && !policy::sensitive(&s.to_lowercase())
    })
}

impl Selector {
    pub fn current_name(&self) -> &str {
        self.choices
            .iter()
            .find(|c| c.id == self.current)
            .map_or(&self.current, |c| c.name.as_str())
    }

    fn contains(&self, id: &str) -> bool {
        self.choices.iter().any(|c| c.id == id)
    }

    fn parse(config_id: Option<&str>, current: &Value, items: &Value, key: &str) -> Option<Self> {
        let current = visible(current)?;
        let items = items
            .as_array()
            .filter(|items| items.len() <= MAX_CHOICES)?;
        let mut ids = HashSet::new();
        let mut names = HashSet::new();
        let mut choices = Vec::new();
        let mut add = |item: &Value| {
            let id = visible(&item[key])?;
            let name = visible(&item["name"])?;
            if choices.len() >= MAX_CHOICES || !ids.insert(id.to_owned()) {
                return None;
            }
            names.insert(name.to_lowercase());
            choices.push(Choice {
                id: id.into(),
                name: name.into(),
            });
            Some(())
        };
        for item in items {
            // A grouped select has one level of groups. Its child values,
            // not the group identifiers, are the arguments accepted by ACP.
            if config_id.is_some() && item.get("group").is_some() {
                for child in item["options"].as_array()? {
                    add(child)?;
                }
            } else {
                add(item)?;
            }
        }
        if !ids.contains(current) {
            return None;
        }
        // Two providers may use the same display name. Use exact IDs for
        // the entire list to avoid colliding with another provider's name.
        if names.len() != choices.len() {
            for choice in &mut choices {
                choice.name.clone_from(&choice.id);
            }
        }
        Some(Self {
            config_id: config_id.map(str::to_owned),
            current: current.into(),
            choices,
        })
    }

    fn legacy(&self) -> bool {
        self.config_id.is_none()
    }
}

impl Options {
    pub fn same_settings(&self, other: &Self) -> bool {
        self.model == other.model && self.mode == other.mode
    }

    pub fn select(&mut self, selection: &Selection) -> Result<()> {
        let selector = match selection.kind {
            Kind::Model => &mut self.model,
            Kind::Mode => &mut self.mode,
        };
        selector
            .as_mut()
            .filter(|s| s.contains(&selection.id))
            .ok_or(UNAVAILABLE)?
            .current
            .clone_from(&selection.id);
        Ok(())
    }

    pub fn from_session(result: &Value) -> Self {
        let mut options = Self {
            model: Selector::parse(
                None,
                &result["models"]["currentModelId"],
                &result["models"]["availableModels"],
                "modelId",
            ),
            mode: Selector::parse(
                None,
                &result["modes"]["currentModeId"],
                &result["modes"]["availableModes"],
                "id",
            ),
            usage: None,
        };
        if !result["configOptions"].is_null() {
            options.replace_config(&result["configOptions"]);
        }
        options
    }

    pub fn selector(&self, kind: Kind) -> Option<&Selector> {
        match kind {
            Kind::Model => self.model.as_ref(),
            Kind::Mode => self.mode.as_ref(),
        }
    }

    // A config list replaces the complete previous one. Some agents still
    // report a separate legacy selector for a category absent from the list.
    fn replace_config(&mut self, config: &Value) {
        let replace = |category: &str, old: &mut Option<Selector>| {
            let rows = config.as_array().filter(|rows| rows.len() <= MAX_CONFIGS)?;
            let mut matching = rows.iter().filter(|row| {
                if row["category"].is_null() {
                    row["id"] == category
                } else {
                    row["category"] == category
                }
            });
            let Some(row) = matching.next() else {
                return old.take().filter(Selector::legacy);
            };
            let id = visible(&row["id"])?;
            if row["type"] != "select"
                || matching.next().is_some()
                || rows.iter().filter(|r| r["id"] == id).count() != 1
            {
                return None;
            }
            Selector::parse(Some(id), &row["currentValue"], &row["options"], "value")
        };
        let previous = self.model.as_ref().map(|s| s.current.clone());
        self.model = replace("model", &mut self.model);
        self.mode = replace("mode", &mut self.mode);
        if self.model.as_ref().map(|s| &s.current) != previous.as_ref() {
            self.usage = None;
        }
    }

    /// True for metadata notifications only. Invalid or withdrawn state must
    /// not leave an older selector or usage counter on screen.
    pub fn update(&mut self, update: &Value) -> bool {
        match update["sessionUpdate"].as_str() {
            Some("config_option_update") => self.replace_config(&update["configOptions"]),
            Some("current_mode_update") => {
                self.mode = self.mode.take().and_then(|mut mode| {
                    let id = update["currentModeId"].as_str()?;
                    if !mode.contains(id) {
                        return None;
                    }
                    mode.current = id.into();
                    Some(mode)
                });
            }
            Some("usage_update") => {
                self.usage = update["used"]
                    .as_u64()
                    .zip(update["size"].as_u64())
                    .filter(|(_, size)| *size > 0)
                    .map(|(used, size)| Usage { used, size });
            }
            _ => return false,
        }
        true
    }

    pub fn redact(&mut self, credential: Option<&str>) {
        let Some(key) = credential.filter(|key| !key.is_empty()) else {
            return;
        };
        for slot in [&mut self.model, &mut self.mode] {
            if slot.as_ref().is_some_and(|s| {
                s.config_id.as_ref().is_some_and(|id| id.contains(key))
                    || s.choices
                        .iter()
                        .any(|c| c.id.contains(key) || c.name.contains(key))
            }) {
                *slot = None;
            }
        }
    }

    pub fn request(&self, session: &str, selection: &Selection) -> Result<(&'static str, Value)> {
        let selector = self
            .selector(selection.kind)
            .filter(|s| s.current != selection.id && s.contains(&selection.id))
            .ok_or(UNAVAILABLE)?;
        if let Some(config_id) = &selector.config_id {
            return Ok((
                "session/set_config_option",
                json!({"sessionId":session,"configId":config_id,"value":selection.id}),
            ));
        }
        Ok(match selection.kind {
            Kind::Model => (
                "session/set_model",
                json!({"sessionId":session,"modelId":selection.id}),
            ),
            Kind::Mode => (
                "session/set_mode",
                json!({"sessionId":session,"modeId":selection.id}),
            ),
        })
    }

    pub fn confirm(&mut self, selection: &Selection, result: &Value) -> Result<()> {
        let selector = self
            .selector(selection.kind)
            .filter(|s| s.contains(&selection.id))
            .ok_or(UNCONFIRMED)?;
        if let Some(id) = &selector.config_id {
            let expected = id.clone();
            self.replace_config(&result["configOptions"]);
            if !self.selector(selection.kind).is_some_and(|s| {
                s.config_id.as_ref() == Some(&expected) && s.current == selection.id
            }) {
                return Err(UNCONFIRMED.into());
            }
        } else {
            // Legacy setters have an empty success result. Reject an
            // unexpected echo rather than claiming a different setting.
            if !result
                .as_object()
                .is_some_and(|r| r.keys().all(|k| k == "_meta"))
            {
                return Err(UNCONFIRMED.into());
            }
            let slot = match selection.kind {
                Kind::Model => {
                    self.usage = None;
                    &mut self.model
                }
                Kind::Mode => &mut self.mode,
            };
            slot.as_mut()
                .ok_or(UNCONFIRMED)?
                .current
                .clone_from(&selection.id);
        }
        Ok(())
    }
}
