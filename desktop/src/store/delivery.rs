//! An assistant is a saved, reviewable text plan. We persist references, never
//! a copied transcript, a browser grant or the provider credentials.
use super::{
    Store, db_error, host_search,
    jobs::{Job, Kind},
    schedules::Batch,
};
use crate::{Result, planner::Plan};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};

pub(crate) mod evidence;
#[cfg(test)]
mod tests;

pub(crate) const MAX_SOURCES: usize = 4;
const LIMIT: usize = 1800;
const STALE: &str = "材料有变化或已归档。请重新选择材料并试跑。";
const INVALID: &str = "无法读取助手，请检查清单或重新保存。";

pub(super) fn init(db: &Connection) -> Result<()> {
    db.execute_batch(
        "
        CREATE TABLE IF NOT EXISTS delivery_methods(
            plan INTEGER PRIMARY KEY REFERENCES native_plans(job) ON DELETE CASCADE,
            method TEXT NOT NULL
        );
        CREATE TABLE IF NOT EXISTS delivery_reviewed(
            job INTEGER PRIMARY KEY REFERENCES native_jobs(id) ON DELETE CASCADE
        );
    ",
    )
    .map_err(db_error)
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub(crate) enum Origin {
    Conversation(String),
    Meeting(u64),
}
impl Origin {
    pub fn label(&self) -> String {
        match self {
            Self::Conversation(id) => format!("对话 #{}", id.chars().take(12).collect::<String>()),
            Self::Meeting(id) => format!("会议文档 #{id}"),
        }
    }
}
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Link {
    pub origin: Origin,
    seal: String,
    row: i64,
}
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct Material {
    pub link: Link,
    pub text: String,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Method {
    #[serde(default)]
    pub reviewers: Vec<String>,
    pub name: String,
    pub instruction: String,
    pub links: Vec<Link>,
    pub rolling: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_taints: Option<i64>,
}
impl Method {
    fn validate(&self) -> Result<()> {
        if self.name.trim().is_empty()
            || self.name.chars().count() > 64
            || self.name.chars().any(char::is_control)
            || self.instruction.trim().is_empty()
            || self.instruction.chars().count() > 1600
            || self.links.len() > MAX_SOURCES
            || !matches!(self.reviewers.len(), 0 | 2)
            || self.reviewers.windows(2).any(|a| a[0] == a[1])
            || self
                .links
                .iter()
                .enumerate()
                .any(|(i, l)| self.links[..i].iter().any(|o| o.origin == l.origin))
            || self.rolling
                && !self
                    .links
                    .iter()
                    .any(|l| matches!(l.origin, Origin::Conversation(_)))
        {
            return Err(
                "请填写助手名（1–64 字）与工作方法（1–1600 字），最多选四份不同材料。".into(),
            );
        }
        Ok(())
    }
    fn scope(&self) -> String {
        let ids = self
            .links
            .iter()
            .map(|l| l.origin.label())
            .collect::<Vec<_>>()
            .join("、");
        let mode = if self.rolling {
            "含所选对话将来的更新，会议文档固定"
        } else {
            "仅限所选版本，改变即暂停"
        };
        format!("{ids} · {mode} · 每份最多 {LIMIT} 字符的摘录，无原音与附件")
    }
}
pub(crate) fn packet(inputs: &[Material]) -> serde_json::Value {
    serde_json::Value::Array(
        inputs
            .iter()
            .enumerate()
            .map(|(i, m)| serde_json::json!({"source":i+1,"text":m.text}))
            .collect(),
    )
}

impl Store {
    pub(crate) fn material(&self, origin: Origin) -> Result<Material> {
        let (text, seal, row) = match &origin {
            Origin::Conversation(id) => {
                let s = self
                    .source_for_draft(id, Some(LIMIT))
                    .map_err(|_| "对话尚未结束、已移除或不支持归纳。请选择普通对话。")?;
                let current = self
                    .db
                    .query_row("SELECT archived=0 FROM threads WHERE id=?", [s.row], |r| {
                        r.get::<_, bool>(0)
                    })
                    .map_err(db_error)?;
                if !current {
                    return Err(STALE.into());
                }
                (s.text, s.seal, s.row)
            }
            Origin::Meeting(id) => {
                let job = self.job(*id)?;
                let (text, seal) = job.delivery_text(self)?;
                (host_search::redact(&text).0, seal, 0)
            }
        };
        let text = host_search::utf16_prefix(text.trim(), LIMIT).to_owned();
        if !evidence::quotable(&text) {
            return Err("摘录中没有可核对的原话，请选择含有完整文字的材料。".into());
        }
        Ok(Material {
            link: Link { origin, seal, row },
            text,
        })
    }

    pub(crate) fn check_materials(&self, items: &[Material]) -> Result<()> {
        if items.len() > MAX_SOURCES {
            return Err(INVALID.into());
        }
        for item in items {
            if self.material(item.link.origin.clone()).as_ref() != Ok(item) {
                return Err(STALE.into());
            }
        }
        Ok(())
    }

    /// Compute the complete conservative provenance union of selected delivery
    /// materials so handing off a Chrome-derived or legacy conversation excerpt
    /// into a new draft preserves every source taint class (R3-P0-03).
    pub(crate) fn materials_taints(&self, items: &[Material]) -> Result<super::taints::TaintSet> {
        let mut taints =
            super::taints::TaintSet::singleton(super::taints::TaintClass::PrivateLocal);
        for item in items {
            match &item.link.origin {
                Origin::Conversation(_) => {
                    if item.link.row <= 0 {
                        taints.insert(super::taints::TaintClass::UnknownLegacy);
                    } else {
                        let source = self.thread_taint_union(item.link.row)?;
                        taints.union_with(&source);
                    }
                }
                Origin::Meeting(id) => {
                    taints.union_with(&self.job_taints(*id)?);
                }
            }
        }
        Ok(taints)
    }

    #[cfg(any(test, feature = "snapshot"))]
    pub(crate) fn save_method(
        &self,
        name: &str,
        instruction: &str,
        items: &[Material],
        rolling: bool,
        reviewers: &[String],
    ) -> Result<u64> {
        self.save_method_with_taints(
            name,
            instruction,
            items,
            rolling,
            reviewers,
            &super::taints::TaintSet::public(),
        )
    }

    pub(crate) fn save_method_with_taints(
        &self,
        name: &str,
        instruction: &str,
        items: &[Material],
        rolling: bool,
        reviewers: &[String],
        extra_taints: &super::taints::TaintSet,
    ) -> Result<u64> {
        for id in reviewers {
            self.reviewed_expert(id)?;
        }
        let mut source_taints = self.materials_taints(items)?;
        source_taints.union_with(extra_taints);
        for id in reviewers {
            let pack = self.pack(id)?;
            source_taints.union_with(&Self::pack_manifest_taints(&pack));
        }
        let method = Method {
            reviewers: reviewers.to_vec(),
            name: name.trim().into(),
            instruction: instruction.trim().into(),
            links: items.iter().map(|m| m.link.clone()).collect(),
            rolling,
            source_taints: Some(source_taints.to_mask()),
        };
        method.validate()?;
        let goal = format!("{}\n{}", method.name, method.instruction);
        let step = if items.is_empty() {
            "依照工作方法起草结果，标注缺失信息和待确认项。"
        } else {
            "逐项核对结果与来源，标明缺失信息。"
        };
        let plan = Plan::new(&goal, &serde_json::json!({"steps":[step]}).to_string())?;
        let data = serde_json::to_string(&method).map_err(|_| INVALID)?;
        let tx = self.db.unchecked_transaction().map_err(db_error)?;
        self.check_materials(items)?;
        let id = self.start_job(Kind::Plan, None, "")?.id;
        self.publish_plan_in(&tx, id, &plan)?;
        tx.execute(
            "INSERT INTO delivery_methods(plan,method) VALUES(?,?)",
            params![id, data],
        )
        .map_err(db_error)?;
        tx.commit().map_err(db_error)?;
        Ok(id)
    }
    pub(crate) fn methods(&self) -> Result<Vec<(u64, String)>> {
        self.db.prepare("SELECT plan,json_extract(method,'$.name') FROM delivery_methods ORDER BY plan DESC").map_err(db_error)?
           .query_map([],|r| Ok((r.get(0)?,r.get(1)?))).map_err(db_error)?.collect::<rusqlite::Result<_>>().map_err(db_error)
    }
    pub(crate) fn delivery_method(&self, id: u64) -> Result<Option<Method>> {
        let data: Option<String> = self
            .db
            .query_row(
                "SELECT method FROM delivery_methods WHERE plan=?",
                [id],
                |r| r.get(0),
            )
            .optional()
            .map_err(db_error)?;
        data.map(|raw| {
            let method: Method = serde_json::from_str(&raw).map_err(|_| INVALID)?;
            method.validate()?;
            Ok(method)
        })
        .transpose()
    }
    pub(crate) fn resolve_method(&self, method: &Method) -> Result<Vec<Material>> {
        method
            .links
            .iter()
            .map(|link| {
                let m = self.material(link.origin.clone()).map_err(|_| STALE)?;
                let updated = method.rolling
                    && matches!(link.origin, Origin::Conversation(_))
                    && m.link.row == link.row;
                if !updated && m.link != *link {
                    return Err(STALE.into());
                }
                Ok(m)
            })
            .collect()
    }
    pub(crate) fn validate_delivery_sources(&self, id: u64) -> Result<()> {
        if let Some(method) = self.delivery_method(id)? {
            self.resolve_method(&method)?;
        }
        Ok(())
    }
    pub(crate) fn delivery_scope(&self, id: u64) -> Result<Option<String>> {
        Ok(self
            .delivery_method(id)?
            .filter(|m| !m.links.is_empty())
            .map(|m| m.scope()))
    }

    /// Compute the conservative provenance union for a delivery plan/method
    /// (combining persisted `source_taints`, live conversation links, and
    /// reviewer expert packs, failing closed on missing provenance — P0-C).
    pub(crate) fn method_taints(&self, id: u64) -> Result<Option<super::taints::TaintSet>> {
        let Some(method) = self.delivery_method(id)? else {
            return Ok(None);
        };
        let mut taints =
            super::taints::TaintSet::singleton(super::taints::TaintClass::PrivateLocal);
        match method.source_taints {
            Some(mask) => taints.union_with(&super::taints::TaintSet::from_db(Some(mask))),
            // Pre-upgrade legacy methods lack recorded instruction provenance;
            // fail closed conservatively with UnknownLegacy (R6-P0-05).
            None => taints.insert(super::taints::TaintClass::UnknownLegacy),
        }
        for link in &method.links {
            match &link.origin {
                Origin::Conversation(_) => {
                    if link.row <= 0 {
                        taints.insert(super::taints::TaintClass::UnknownLegacy);
                    } else {
                        let exists: bool = self
                            .db
                            .query_row(
                                "SELECT EXISTS(SELECT 1 FROM lines WHERE thread=?)",
                                [link.row],
                                |r| r.get(0),
                            )
                            .map_err(db_error)?;
                        if exists {
                            taints.union_with(&self.thread_taint_union(link.row)?);
                        } else if method.source_taints.is_none() {
                            taints.insert(super::taints::TaintClass::UnknownLegacy);
                        }
                    }
                }
                Origin::Meeting(job_id) => {
                    taints.union_with(&self.job_taints(*job_id)?);
                }
            }
        }
        for reviewer in &method.reviewers {
            match self.pack(reviewer) {
                Ok(pack) => taints.union_with(&Self::pack_manifest_taints(&pack)),
                Err(_) => taints.insert(super::taints::TaintClass::UnknownLegacy),
            }
        }
        Ok(Some(taints))
    }
    pub(crate) fn delivery_batch(&self, id: u64, mut batch: Batch) -> Result<Batch> {
        if let Some(method) = self.delivery_method(id)?
            && !method.links.is_empty()
        {
            let inputs = self.resolve_method(&method)?;
            batch.0 =
                serde_json::json!({"instruction":batch.0,"materials":packet(&inputs)}).to_string();
            if batch.0.chars().count() > 16000 {
                return Err("材料内容过长，请减少后重新试跑。".into());
            }
        }
        Ok(batch)
    }

    pub(crate) fn pending_deliveries(&self) -> Result<Vec<Job>> {
        let ids = self
            .db
            .prepare(
                "SELECT j.id FROM native_jobs j LEFT JOIN delivery_reviewed r ON r.job=j.id
             WHERE r.job IS NULL AND j.kind IN ('Draft','Minutes')
             AND j.archive_only=0 AND j.state IN ('done','error','interrupted')
             ORDER BY j.id DESC LIMIT 12",
            )
            .map_err(db_error)?
            .query_map([], |r| r.get(0))
            .map_err(db_error)?
            .collect::<rusqlite::Result<Vec<u64>>>()
            .map_err(db_error)?;
        ids.into_iter().map(|id| self.job(id)).collect()
    }
    pub(crate) fn acknowledge_delivery(&self, job: &Job) -> Result<()> {
        if self.job(job.id)? != *job
            || !matches!(job.kind, Kind::Draft | Kind::Minutes)
            || !matches!(job.state.as_str(), "done" | "error" | "interrupted")
        {
            return Err(STALE.into());
        }
        self.db
            .execute(
                "INSERT OR IGNORE INTO delivery_reviewed(job) VALUES(?)",
                [job.id],
            )
            .map_err(db_error)?;
        Ok(())
    }
}
