//! A task stores only an ID. Never copy credentials, an endpoint or the
//! session's current chat authorization into a task preference.
use super::{Profile, RESTRICTED, Result, STORAGE, Store, profiles};
use serde::{Deserialize, Serialize};

const KEY: &str = "native_task_profiles";

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum ModelTask {
    Minutes,
    Visual,
    ImageTranslation,
    Todo,
    Translation,
}

impl ModelTask {
    pub(crate) fn accepts_model(self, name: &str) -> bool {
        super::valid_model(name)
            && !name
                .chars()
                .any(|c| matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}'))
            && (self != Self::Todo || name.encode_utf16().count() <= 160)
            && (!matches!(self, Self::Todo | Self::ImageTranslation)
                || crate::store::host_search::redact(name).1 == 0)
    }

    pub(crate) fn scope(self) -> &'static str {
        match self {
            Self::Minutes => "meeting_minutes",
            Self::Visual => "meeting_visual",
            Self::ImageTranslation => "image_translation",
            Self::Todo => "screenshot_todo",
            Self::Translation => "translation",
        }
    }
}

#[derive(Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Bindings {
    pub(super) meeting_minutes: Option<String>,
    pub(super) meeting_visual: Option<String>,
    pub(super) image_translation: Option<String>,
    pub(super) screenshot_todo: Option<String>,
}

impl Bindings {
    fn ids(&self) -> impl Iterator<Item = &str> {
        [
            self.meeting_minutes.as_deref(),
            self.meeting_visual.as_deref(),
            self.image_translation.as_deref(),
            self.screenshot_todo.as_deref(),
        ]
        .into_iter()
        .flatten()
    }

    pub(super) fn references(&self, id: &str) -> bool {
        self.ids().any(|bound| bound == id)
    }

    pub(super) fn bind(&mut self, scope: &str, profile: Option<&Profile>) -> Result<()> {
        let (task, slot) = [
            (ModelTask::Minutes, &mut self.meeting_minutes),
            (ModelTask::Visual, &mut self.meeting_visual),
            (ModelTask::ImageTranslation, &mut self.image_translation),
            (ModelTask::Todo, &mut self.screenshot_todo),
        ]
        .into_iter()
        .find(|(task, _)| task.scope() == scope)
        .ok_or(RESTRICTED)?;
        if profile.is_some_and(|p| !task.accepts_model(&p.model_name)) {
            return Err("INVALID_TASK_MODEL_NAME");
        }
        *slot = profile.map(|p| p.id.clone());
        Ok(())
    }

    fn load(store: &Store) -> Result<Self> {
        let Some(raw) = store.get(KEY).map_err(|_| STORAGE)? else {
            return Ok(Self::default());
        };
        if raw.len() > 1024 {
            return Err(STORAGE);
        }
        serde_json::from_str(&raw).map_err(|_| STORAGE)
    }

    pub(super) fn read(store: &Store, profiles: &[Profile]) -> Result<Self> {
        let bindings = Self::load(store)?;
        for id in bindings.ids() {
            profiles::task_profile(profiles, id)?;
        }
        Ok(bindings)
    }

    pub(super) fn save(&self, store: &Store) -> Result<()> {
        store
            .set(KEY, &serde_json::to_string(self).map_err(|_| STORAGE)?)
            .map_err(|_| STORAGE)
    }
}

impl Store {
    /// Read the independently pinned Minutes receiver fingerprint directly from an open
    /// SQLite connection/transaction (`R26-P1-03`): returns `Err` on storage/corrupt-profile
    /// failure instead of silently treating an unavailable lookup as `None`!
    pub(crate) fn pinned_minutes_fingerprint_in(
        db: &crate::store::Connection,
    ) -> crate::Result<Option<String>> {
        use rusqlite::OptionalExtension as _;
        let read_pref = |key: &str| -> crate::Result<Option<String>> {
            db.query_row("SELECT v FROM preferences WHERE k=?1", [key], |r| r.get(0))
                .optional()
                .map_err(crate::store::db_error)
        };
        let Some(raw) = read_pref(KEY)? else {
            return Ok(None);
        };
        if raw.len() > 1024 {
            return Err(STORAGE.into());
        }
        let bindings: Bindings = serde_json::from_str(&raw).map_err(|_| STORAGE.to_owned())?;
        let Some(id) = bindings.meeting_minutes else {
            return Ok(None);
        };
        let profiles = profiles::read(read_pref("local_profiles")?).map_err(str::to_owned)?;
        let p = profiles::task_profile(&profiles, &id).map_err(str::to_owned)?;
        if !ModelTask::Minutes.accepts_model(&p.model_name) {
            return Err("INVALID_TASK_MODEL_NAME".into());
        }
        Ok(Some(
            crate::store::taints::Receiver::new(
                crate::inference::Provider::Local,
                &p.base_url,
                &p.model_name,
            )
            .fingerprint(),
        ))
    }

    /// None means the task has no independent receiver. A broken reference
    /// must fail before the caller can consider inheriting a chat endpoint.
    pub(crate) fn task_target(&self, task: ModelTask) -> crate::Result<Option<(String, String)>> {
        let load = || Bindings::load(self).map_err(str::to_owned);
        let id = match task {
            ModelTask::Minutes => load()?.meeting_minutes,
            ModelTask::Visual => load()?.meeting_visual,
            ModelTask::ImageTranslation => load()?.image_translation,
            ModelTask::Todo => load()?.screenshot_todo,
            ModelTask::Translation => return self.translation_target(),
        };
        let Some(id) = id else { return Ok(None) };
        let profiles = profiles::read(self.get("local_profiles")?).map_err(str::to_owned)?;
        let p = profiles::task_profile(&profiles, &id).map_err(str::to_owned)?;
        if !task.accepts_model(&p.model_name) {
            return Err("INVALID_TASK_MODEL_NAME".into());
        }
        Ok(Some((p.base_url.clone(), p.model_name.clone())))
    }
}
