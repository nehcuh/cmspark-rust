//! Document references only. None of these paths authorize a program, a
//! terminal, a model tool or a read by an extension.
use super::*;
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, path::Path};

const KEY: &str = "native.document-folders.v1";
const LIMIT: usize = 512 * 1024;
const INVALID: &str = "本机资料目录设置无效。";
pub(super) const STALE: &str = "CONFIG_REVISION_CONFLICT";
pub(super) const CHANGED: &str = "目录不可用或已更换，请重新选择本机普通目录。";
const CAP: usize = 100;
pub(super) fn builtin() -> Result<PathBuf> {
    std::env::home_dir()
        .map(|p| p.join("CMspark-project"))
        .ok_or(CHANGED.into())
}
fn valid(path: &Path) -> bool {
    path.to_str().is_some_and(|s| s.len() <= 4096) && crate::library::policy::root(path).is_some()
}
#[derive(Serialize, Deserialize, Clone, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(super) struct Folder {
    pub path: PathBuf,
    pub id: (u64, u64),
}
impl Folder {
    pub fn select(path: PathBuf) -> Result<Self> {
        if !valid(&path) {
            return Err(CHANGED.into());
        }
        let id = crate::execution::patch::workspace_id(&path).ok_or(CHANGED)?;
        Ok(Self { path, id })
    }
    pub fn check(&self) -> Result<()> {
        if !valid(&self.path) || crate::execution::patch::workspace_id(&self.path) != Some(self.id)
        {
            return Err(CHANGED.into());
        }
        Ok(())
    }
}
#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq)]
pub(super) enum Stage {
    Copy,
    Switch,
    Keep,
}
impl Stage {
    pub fn key(&self) -> &'static str {
        match self {
            Self::Copy => "copy",
            Self::Switch => "switch",
            Self::Keep => "keep",
        }
    }
    fn phase(&self) -> &'static str {
        match self {
            Self::Copy => "awaiting_copy_confirmation",
            Self::Switch => "awaiting_switch_confirmation",
            Self::Keep => "awaiting_keep_confirmation",
        }
    }
}
#[derive(Serialize, Deserialize, Clone)]
#[serde(deny_unknown_fields)]
pub(super) struct Plan {
    pub id: String,
    pub stage: Stage,
    pub revision: u64,
    pub source: Folder,
    pub target: Folder,
    pub output: Option<Folder>,
    pub snapshot: copy::Snapshot,
}
impl Plan {
    pub fn destination(&self) -> PathBuf {
        self.target.path.join(format!("CMspark-{}", self.id))
    }
    pub fn confirm(&self, m: &Value, cancel: bool) -> Result<()> {
        if m["migration_id"] != self.id
            || m["revision"].as_u64() != Some(self.revision)
            || (if cancel {
                self.stage == Stage::Keep
            } else {
                m["stage"] != self.stage.key()
            })
        {
            return Err("MIGRATION_CANCEL_STALE".into());
        }
        Ok(())
    }
    fn view(&self) -> Value {
        json!({"id":self.id,"revision":self.revision,"phase":self.stage.phase(),"source":self.source.path,
          "destination":self.destination(),"total_files":self.snapshot.files,"total_bytes":self.snapshot.bytes,
          "thread_count":0})
    }
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Record {
    pub revision: String,
    pub preferred: Option<Folder>,
    pub plan: Option<Plan>,
    bindings: BTreeMap<String, (i64, Folder)>,
}
impl Record {
    pub fn load(db: &Store) -> Result<Self> {
        let Some(raw) = db.get(KEY)? else {
            return Ok(Self {
                revision: "builtin-v1".into(),
                preferred: None,
                plan: None,
                bindings: BTreeMap::new(),
            });
        };
        if raw.len() > LIMIT {
            return Err(INVALID.into());
        }
        let r: Self = serde_json::from_str(&raw).map_err(|_| INVALID)?;
        if Uuid::parse_str(&r.revision).is_err()
            || r.bindings.len() > CAP
            || r.preferred
                .iter()
                .chain(r.bindings.values().map(|(_, dir)| dir))
                .any(|dir| !valid(&dir.path))
        {
            return Err(INVALID.into());
        }
        if let Some(plan) = &r.plan
            && (Uuid::parse_str(&plan.id).is_err()
                || !valid(&plan.source.path)
                || !valid(&plan.target.path)
                || !valid(&plan.destination())
                || plan
                    .output
                    .as_ref()
                    .is_some_and(|p| p.path != plan.destination())
                || match plan.stage {
                    Stage::Copy => {
                        plan.output.is_some()
                            || plan.revision != 1
                            || r.preferred.as_ref() != Some(&plan.source)
                    }
                    Stage::Switch => {
                        plan.output.is_none()
                            || plan.revision != 2
                            || r.preferred.as_ref() != Some(&plan.source)
                    }
                    Stage::Keep => {
                        plan.output.is_none() || plan.revision != 3 || r.preferred != plan.output
                    }
                })
        {
            return Err(INVALID.into());
        }
        Ok(r)
    }
    pub fn commit(&mut self, db: &Store) -> Result<()> {
        if Self::load(db)?.revision != self.revision {
            return Err(STALE.into());
        }
        self.revision = Uuid::new_v4().to_string();
        let raw = serde_json::to_string(self).map_err(|_| INVALID)?;
        if raw.len() > LIMIT || self.bindings.len() > CAP {
            return Err("单独绑定目录已达上限，请先解除无用绑定。".into());
        }
        db.set(KEY, &raw)
    }
    pub fn bind(&mut self, db: &Store, thread: &str, row: i64, folder: Folder) -> Result<()> {
        folder.check()?;
        self.bindings
            .retain(|t, (id, _)| db.host_id(t, true).ok() == Some(*id));
        self.bindings.insert(thread.into(), (row, folder));
        self.commit(db)
    }
    pub fn unbind(&mut self, db: &Store, thread: &str) -> Result<()> {
        if self.bindings.remove(thread).is_some() {
            self.commit(db)?;
        }
        Ok(())
    }
    pub fn binding(&self, thread: &str, row: i64) -> Option<&Folder> {
        self.bindings
            .get(thread)
            .filter(|(id, _)| *id == row)
            .map(|(_, p)| p)
    }
    pub fn decorate(&self, db: &Store, thread: &mut Value) {
        let Some(key) = thread["id"].as_str() else {
            return;
        };
        if let Some((id, folder)) = self.bindings.get(key)
            && db.host_id(key, true).ok() == Some(*id)
        {
            thread["workspace_root"] = json!(folder.path);
            thread["workspace_scope"] = json!("documents");
        }
    }
    pub fn view(&self, err: Option<String>) -> Value {
        let builtin = builtin().ok();
        let configured = self
            .preferred
            .as_ref()
            .map(|f| &f.path)
            .filter(|p| Some(*p) != builtin.as_ref());
        let effective = configured.or(builtin.as_ref());
        json!({"type":"project_directory.state","native_documents":true,"ok":err.is_none(),"error":err,
            "builtin":builtin,"configured":configured,"effective":effective,
            "source":if configured.is_some(){"default"}else{"builtin"},
            "available":self.preferred.as_ref().is_some_and(|f|f.check().is_ok()),
            "config_revision":self.revision,"migration":self.plan.as_ref().map(Plan::view)})
    }
}
