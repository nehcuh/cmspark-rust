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

pub(crate) mod answers;
pub(crate) mod drafts;
pub(crate) mod evidence;
pub(crate) mod identity;
pub(crate) mod operations;
pub(crate) mod requirements;

/// The same user brief governs an ordinary cited draft and either comparison arm.
/// Discovery of prerequisites is local and cannot select more materials or tools.
pub(crate) fn answer_checks(goal: &str) -> String {
    let guide = answers::GUIDE.trim();
    let outline = requirements::outline(goal);
    if outline.is_empty() {
        guide.to_owned()
    } else {
        format!("{guide}\n{outline}")
    }
}
#[cfg(test)]
mod tests;

pub(crate) const MAX_SOURCES: usize = 4;
const LIMIT: usize = 1800;
const STALE: &str = "材料有变化或已归档。请重新选择材料并试跑。";
const INVALID: &str = "无法读取助手，请检查清单或重新保存。";
// A normal quit stops workers. Only surface stopped drafts with a checkpoint
// belonging to that exact run, never an earlier draft on the same checklist.
const REVIEWABLE: &str = "j.kind IN ('Draft','Minutes') AND (
    j.state IN ('done','error','interrupted') OR
    (j.kind='Draft' AND j.state='stopped' AND EXISTS(
        SELECT 1 FROM native_schedule_outputs o WHERE o.job=j.id)))";

const PENDING: &str =
    "j.archive_only=0 AND NOT EXISTS(SELECT 1 FROM delivery_reviewed a WHERE a.job=j.id)";
const PAGE_SIZE: usize = 4;

pub(crate) struct PendingDelivery {
    pub job: Job,
    pub title: String,
    pub source: String,
}

#[derive(Default)]
pub(crate) struct Inbox {
    pub entries: Vec<PendingDelivery>,
    pub page: usize,
    pub total: usize,
}

impl Inbox {
    pub fn pages(&self) -> usize {
        self.total.div_ceil(PAGE_SIZE)
    }
    pub fn is_empty(&self) -> bool {
        self.total == 0
    }
    #[cfg(test)]
    pub fn iter(&self) -> impl Iterator<Item = &Job> {
        self.entries.iter().map(|e| &e.job)
    }
    #[cfg(test)]
    pub fn contains(&self, job: &Job) -> bool {
        self.iter().any(|j| j == job)
    }
}

pub(super) fn init(db: &Connection) -> Result<()> {
    drafts::init(db)?;
    db.execute_batch(
        "
        CREATE TABLE IF NOT EXISTS delivery_methods(
            plan INTEGER PRIMARY KEY REFERENCES native_plans(job) ON DELETE CASCADE,
            method TEXT NOT NULL
        );
        CREATE TABLE IF NOT EXISTS delivery_input_choices(
            plan INTEGER PRIMARY KEY REFERENCES delivery_methods(plan) ON DELETE CASCADE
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
    // Old rolling grants cover only the original compacted excerpts. Omitting
    // the default also preserves the serialized input of earlier trials.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    rolling_preview: bool,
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
    pub(crate) fn scope(&self) -> String {
        self.scope_with(Origin::label)
    }
    // Display titles can change. Keep the stored approval bound to the
    // stable origin labels, never to editable, possibly duplicate titles.
    pub(crate) fn scope_with(&self, label: impl Fn(&Origin) -> String) -> String {
        let ids = self
            .links
            .iter()
            .map(|l| label(&l.origin))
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
        self.material_version(origin, false)
    }

    // A newer excerpt can be inspected locally, never substituted into
    // an approved request. Do not bind a reused public id to another row.
    pub(crate) fn review_link(&self, link: &Link) -> Option<Material> {
        self.material_for_link(link)
            .or_else(|_| self.material(link.origin.clone()))
            .ok()
            .filter(|m| m.link.row == link.row)
    }

    pub(crate) fn material_for_link(&self, link: &Link) -> Result<Material> {
        let current = self.material(link.origin.clone());
        if matches!(link.origin, Origin::Conversation(_))
            && !current.as_ref().is_ok_and(|item| item.link == *link)
        {
            let legacy = self.material_version(link.origin.clone(), true)?;
            return if legacy.link == *link {
                Ok(legacy)
            } else {
                Err(STALE.into())
            };
        }
        current
    }

    fn material_version(&self, origin: Origin, legacy: bool) -> Result<Material> {
        let (text, seal, row) = match &origin {
            Origin::Conversation(id) => {
                let s = self
                    .source_for_draft(id, Some(LIMIT), legacy)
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
            if self.material_for_link(&item.link).as_ref() != Ok(item) {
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

    #[cfg(any(test, feature = "snapshot"))]
    pub(crate) fn save_method_with_taints(
        &self,
        name: &str,
        instruction: &str,
        items: &[Material],
        rolling: bool,
        reviewers: &[String],
        extra_taints: &super::taints::TaintSet,
    ) -> Result<u64> {
        self.save_edited_method(
            name,
            instruction,
            items,
            rolling,
            reviewers,
            extra_taints,
            None,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn save_edited_method(
        &self,
        name: &str,
        instruction: &str,
        items: &[Material],
        rolling: bool,
        reviewers: &[String],
        extra_taints: &super::taints::TaintSet,
        editors: Option<&[drafts::Record]>,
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
            rolling_preview: rolling,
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
        // A restored legacy draft may show the old clipped text. Do not
        // enroll it for expanded updates without a fresh selection.
        if rolling {
            for item in items {
                if self.material(item.link.origin.clone()).as_ref() != Ok(item) {
                    return Err(STALE.into());
                }
            }
        } else {
            self.check_materials(items)?;
        }
        let id = self.start_job(Kind::Plan, None, "")?.id;
        self.publish_plan_in(&tx, id, &plan)?;
        tx.execute(
            "INSERT INTO delivery_methods(plan,method) VALUES(?,?)",
            params![id, data],
        )
        .map_err(db_error)?;
        tx.execute("INSERT INTO delivery_input_choices(plan) VALUES(?)", [id])
            .map_err(db_error)?;
        if let Some((saved, stack)) = editors.and_then(|e| e.split_last()) {
            // Learned instructions can still contain quotes even when the
            // original material was removed from the visible selection.
            if !drafts::sources_present(&tx, saved)? {
                return Err("草稿来源已删除，未保存助手。请清空这份草稿后重新创建。".into());
            }
            drafts::write_stack(&tx, stack)?;
            if saved.comparison {
                drafts::write(&tx, id as i64, saved)?;
            }
        }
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
                let m = if method.rolling {
                    self.material_version(link.origin.clone(), !method.rolling_preview)
                } else {
                    self.material_for_link(link)
                }
                .map_err(|_| STALE)?;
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
            self.require_input_choice(id, &method)?;
            self.resolve_method(&method)?;
        }
        Ok(())
    }
    // The old editor saved *only* the holdout, and it allowed at most one.
    // Empty and multi-link methods cannot be ambiguous. Never rewrite existing
    // links or infer that a training document was intended for recurring use.
    pub(crate) fn input_review_needed(&self, id: u64, method: &Method) -> Result<bool> {
        if method.links.len() != 1 {
            return Ok(false);
        }
        self.db
            .query_row(
                "SELECT NOT EXISTS(SELECT 1 FROM delivery_input_choices WHERE plan=?)",
                [id],
                |r| r.get(0),
            )
            .map_err(db_error)
    }
    fn require_input_choice(&self, id: u64, method: &Method) -> Result<()> {
        if self.input_review_needed(id, method)? {
            return Err(
                "旧版可能保存了仅供试跑的材料。请先点「核对发送内容」确认用途，或更换材料。".into(),
            );
        }
        Ok(())
    }
    pub(crate) fn confirm_delivery_inputs(&self, id: u64, preview: &[Material]) -> Result<()> {
        let tx = self.db.unchecked_transaction().map_err(db_error)?;
        let method = self.delivery_method(id)?.ok_or(INVALID)?;
        if !self.input_review_needed(id, &method)? || self.resolve_method(&method)? != preview {
            return Err(STALE.into());
        }
        tx.execute("INSERT INTO delivery_input_choices(plan) VALUES(?)", [id])
            .map_err(db_error)?;
        tx.commit().map_err(db_error)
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
            self.require_input_choice(id, &method)?;
            let inputs = self.resolve_method(&method)?;
            batch.0 =
                serde_json::json!({"instruction":batch.0,"materials":packet(&inputs)}).to_string();
            if batch.0.chars().count() > 16000 {
                return Err("材料内容过长，请减少后重新试跑。".into());
            }
        }
        Ok(batch)
    }

    // Keep the count, order and visible rows on one SQLite snapshot. A
    // background completion or an acknowledgement can shrink the last page.
    pub(crate) fn delivery_page(&self, requested: usize) -> Result<Inbox> {
        let tx = self.db.unchecked_transaction().map_err(db_error)?;
        let total = tx
            .query_row(
                &format!("SELECT COUNT(*) FROM native_jobs j WHERE {PENDING} AND {REVIEWABLE}"),
                [],
                |r| r.get::<_, usize>(0),
            )
            .map_err(db_error)?;
        let page = requested.min(total.saturating_sub(1) / PAGE_SIZE);
        let entries = tx.prepare(&format!(
            "SELECT j.id,j.kind,j.parent,j.started,j.state,j.file,j.detail,j.archive_only,
                COALESCE(CASE WHEN json_valid(m.method) THEN json_extract(m.method,'$.name') END,
                         CASE WHEN json_valid(p.body) THEN substr(json_extract(p.body,'$.goal'),1,64) END,''),
                m.plan IS NOT NULL, r.job IS NOT NULL, r.due IS NOT NULL
             FROM native_jobs j
             LEFT JOIN native_plans p ON p.job=j.parent
             LEFT JOIN delivery_methods m ON m.plan=p.job
             LEFT JOIN native_schedule_runs r ON r.job=j.id AND r.plan=p.job
             WHERE {PENDING} AND {REVIEWABLE} ORDER BY j.started DESC,j.id DESC LIMIT ? OFFSET ?"
        )).map_err(db_error)?
        .query_map(params![PAGE_SIZE, page * PAGE_SIZE], |r| {
            let job = super::jobs::decode(r)?;
            let parent = job.parent.map(|id| format!(" #{id}")).unwrap_or_default();
            let (title, source) = if job.kind == Kind::Minutes {
                ("会议纪要".to_owned(), format!("会议转写{parent}"))
            } else {
                let title = r.get::<_,String>(8)?.split_whitespace().collect::<Vec<_>>().join(" ");
                let kind = if r.get::<_,bool>(9)? { "助手" } else { "清单" };
                let mode = if r.get::<_,bool>(11)? { "定时交付" }
                    else if r.get::<_,bool>(10)? { "试跑" } else { "步骤草稿" };
                (if title.is_empty() { "文字任务".to_owned() } else { title }, format!("{kind}{parent} · {mode}"))
            };
            Ok(PendingDelivery { job, title, source })
        }).map_err(db_error)?.collect::<rusqlite::Result<Vec<_>>>().map_err(db_error)?;
        tx.commit().map_err(db_error)?;
        Ok(Inbox {
            entries,
            page,
            total,
        })
    }

    pub(crate) fn delivery_pending(&self, id: u64) -> Result<bool> {
        self.db.query_row(&format!("SELECT EXISTS(SELECT 1 FROM native_jobs j WHERE j.id=? AND {PENDING} AND {REVIEWABLE})"),
            [id], |row| row.get(0)).map_err(db_error)
    }

    #[cfg(test)]
    pub(crate) fn pending_deliveries(&self) -> Result<Vec<Job>> {
        Ok(self
            .delivery_page(0)?
            .entries
            .into_iter()
            .map(|e| e.job)
            .collect())
    }
    pub(crate) fn acknowledge_delivery(&self, job: &Job) -> Result<()> {
        if self.job(job.id)? != *job || job.archive_only() {
            return Err(STALE.into());
        }
        let reviewable = self
            .db
            .query_row(
                &format!(
                    "SELECT EXISTS(SELECT 1 FROM native_jobs j WHERE j.id=? AND {REVIEWABLE})"
                ),
                [job.id],
                |row| row.get::<_, bool>(0),
            )
            .map_err(db_error)?;
        if !reviewable {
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
