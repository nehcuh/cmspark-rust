//! Private to the owning conversation. Never copied into chat history, tools,
//! board snapshots or the model's next turn. Replacing an attempt rotates its ID.
use super::{
    briefs::{Answer, Brief, Check, Finding},
    *,
};
use serde::{Deserialize, Serialize};

mod revision;

pub(super) fn init(db: &Connection) -> Result<()> {
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS native_brief_runs(
        owner INTEGER PRIMARY KEY REFERENCES threads(id) ON DELETE CASCADE,
        attempt TEXT UNIQUE NOT NULL, data TEXT NOT NULL);",
    )
    .map_err(db_error)
}

const STALE: &str = "材料或任务已变化，请刷新后重新核对。";
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Status {
    Waiting,
    Answering,
    Checking,
    Done,
    Failed,
    Stopped,
    Withdrawn,
}
impl Status {
    pub(crate) fn active(self) -> bool {
        matches!(self, Self::Waiting | Self::Answering | Self::Checking)
    }
}

#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct Item {
    pub status: Status,
    pub answer: Option<Answer>,
    pub check: Option<Check>,
    // None means not yet sealed. An empty extraction is a completed pass.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub evidence: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub audit: Option<Vec<Finding>>,
    pub error: String,
    pub elapsed_ms: u64,
}

impl Item {
    fn empty(status: Status) -> Self {
        Self {
            status,
            answer: None,
            check: None,
            evidence: None,
            audit: None,
            error: String::new(),
            elapsed_ms: 0,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Step {
    Answer,
    Check,
    Evidence,
    Audit,
}

#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct Dispatch {
    pub(crate) step: Step,
    pub(crate) ids: Vec<usize>,
    // Explicit overrides survive withdrawal in the receipt only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) model: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Outcome {
    Pending,
    Returned,
    Invalid,
    Unknown,
}

#[derive(Clone, Serialize, Deserialize)]
struct Call {
    #[serde(flatten)]
    dispatch: Dispatch,
    outcome: Outcome,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Action {
    Start,
    Retry,
    Split,
    Replace,
    Relink,
    Withdraw,
}

#[derive(Clone, Serialize, Deserialize)]
struct Attempt {
    action: Action,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    index: Option<usize>,
    // Only record version numbers. Holding old text here would defeat withdrawal.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    versions: Vec<u32>,
    // A later retry may run after upgrading. Never label an older attempt with the current build.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    host_version: Option<String>,
    calls: Vec<Call>,
}

#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct Delivery {
    pub run_id: String,
    pub brief: Brief,
    pub receiver: String,
    pub fingerprint: String,
    pub elapsed_ms: u64,
    pub items: Vec<Item>,
    #[serde(default)]
    pub versions: Vec<u32>,
    // One explicit retry can change dispatch without changing the approved brief.
    #[serde(default)]
    pub separated: bool,
    #[serde(default)]
    history: Vec<Attempt>,
    #[serde(default)]
    earlier: bool,
}
impl Delivery {
    pub(crate) fn new(brief: Brief, receiver: String, fingerprint: String) -> Self {
        let items = vec![Item::empty(Status::Waiting); brief.docs.len()];
        let versions = vec![1; items.len()];
        Self {
            run_id: Uuid::new_v4().to_string(),
            brief,
            receiver,
            fingerprint,
            elapsed_ms: 0,
            items,
            versions: versions.clone(),
            separated: false,
            history: vec![Attempt {
                action: Action::Start,
                index: None,
                versions,
                host_version: Some(env!("CARGO_PKG_VERSION").into()),
                calls: vec![],
            }],
            earlier: false,
        }
    }
    fn begin_attempt(&mut self, action: Action, index: Option<usize>) {
        // Older saved deliveries have no receipt log. Never reconstruct past
        // dispatches from terminal states, particularly after interruption.
        if self.history.is_empty() {
            self.earlier = true;
        }
        if self.history.len() >= 8 {
            self.history.remove(0);
            self.earlier = true;
        }
        self.history.push(Attempt {
            action,
            index,
            versions: self.versions.clone(),
            host_version: Some(env!("CARGO_PKG_VERSION").into()),
            calls: Vec::new(),
        });
    }

    pub(crate) fn record_start(&mut self, step: Step, ids: &[usize]) {
        if let Some(attempt) = self.history.last_mut() {
            attempt.calls.push(Call {
                dispatch: Dispatch {
                    step,
                    ids: ids.to_vec(),
                    model: self.brief.docs[ids[0]].model.clone(),
                },
                outcome: Outcome::Pending,
            });
        }
    }

    pub(crate) fn record_end(&mut self, step: Step, ids: &[usize], outcome: Outcome) {
        if let Some(attempt) = self.history.last_mut()
            && let Some(call) = attempt.calls.iter_mut().find(|c| {
                c.outcome == Outcome::Pending && c.dispatch.step == step && c.dispatch.ids == ids
            })
        {
            call.outcome = outcome;
        }
    }

    fn plan_for(&self, ids: &[usize], separate: bool) -> Vec<Dispatch> {
        let mut plan = Vec::new();
        let together = self.brief.mode == "direct" && !separate;
        let missing: Vec<_> = ids
            .iter()
            .copied()
            .filter(|&i| self.items[i].answer.is_none())
            .collect();
        if together && !missing.is_empty() {
            plan.push(Dispatch {
                step: Step::Answer,
                ids: missing,
                model: None,
            });
        }
        let mut checks = Vec::new();
        for &i in ids {
            let mut step = Some(self.next_step(i));
            while let Some(current) = step {
                match current {
                    Step::Answer if together => {}
                    Step::Check if together => checks.push(i),
                    _ => plan.push(Dispatch {
                        step: current,
                        ids: vec![i],
                        model: self.brief.docs[i].model.clone(),
                    }),
                }
                step = match current {
                    Step::Answer => self.after_answer(i),
                    Step::Evidence => Some(Step::Audit),
                    _ => None,
                };
            }
        }
        if !checks.is_empty() {
            plan.push(Dispatch {
                step: Step::Check,
                ids: checks,
                model: None,
            });
        }
        plan
    }

    pub(crate) fn after_answer(&self, i: usize) -> Option<Step> {
        if !self.brief.auditing() {
            return (!self.brief.docs[i].claim.trim().is_empty()).then_some(Step::Check);
        }
        Some(
            if self.brief.review == "audit" && self.items[i].evidence.is_none() {
                Step::Evidence
            } else {
                Step::Audit
            },
        )
    }

    pub(crate) fn next_step(&self, i: usize) -> Step {
        if self.items[i].answer.is_none() {
            Step::Answer
        } else {
            // Jobs exist only for waiting items. Unchecked drafts are terminal.
            self.after_answer(i).unwrap_or(Step::Check)
        }
    }

    pub(crate) fn initial_plan(&self) -> Vec<Dispatch> {
        self.plan_for(&(0..self.items.len()).collect::<Vec<_>>(), false)
    }

    fn can_split(&self, i: usize) -> bool {
        self.brief.mode == "direct"
            && self.items.len() >= 2
            && self.items.get(i).is_some_and(|item| {
                matches!(item.status, Status::Failed | Status::Stopped)
                    && item.answer.is_none()
                    && item.evidence.is_none()
                    && item.check.is_none()
                    && item.audit.is_none()
            })
    }

    fn recovery_plans(&self) -> (Vec<Dispatch>, Vec<Dispatch>) {
        if self.running() {
            return (vec![], vec![]);
        }
        let pending: Vec<_> = (0..self.items.len())
            .filter(|&i| matches!(self.items[i].status, Status::Failed | Status::Stopped))
            .collect();
        let selectable: Vec<_> = pending
            .iter()
            .copied()
            .filter(|&i| self.can_split(i))
            .collect();
        (
            self.plan_for(&pending, false),
            self.plan_for(&selectable, true),
        )
    }

    pub(crate) fn running(&self) -> bool {
        self.items.iter().any(|i| i.status.active())
    }
    pub(crate) fn stop(&mut self, index: Option<usize>) {
        if let Some(attempt) = self.history.last_mut() {
            for call in &mut attempt.calls {
                if call.outcome == Outcome::Pending
                    && index.is_none_or(|i| call.dispatch.ids.contains(&i))
                {
                    call.outcome = Outcome::Unknown;
                }
            }
        }
        for (id, item) in self.items.iter_mut().enumerate() {
            if item.status.active() && index.is_none_or(|i| i == id) {
                item.status = Status::Stopped;
                item.error = "已停止，可单独补做未完成的步骤。".into();
            }
        }
    }
    pub(crate) fn retry(&mut self) -> Result<()> {
        if self.running()
            || !self
                .items
                .iter()
                .any(|i| matches!(i.status, Status::Failed | Status::Stopped))
        {
            return Err(STALE.into());
        }
        self.run_id = Uuid::new_v4().to_string();
        self.separated = false;
        self.begin_attempt(Action::Retry, None);
        for item in &mut self.items {
            if matches!(item.status, Status::Failed | Status::Stopped) {
                item.error.clear();
                item.status = Status::Waiting;
            }
        }
        Ok(())
    }
    pub(crate) fn retry_separately(&mut self, ids: &[usize]) -> Result<()> {
        // Validate the entire selection before rotating the attempt or touching
        // any item, including on replay of an older, persisted delivery.
        if self.running()
            || ids.is_empty()
            || ids.len() > self.items.len()
            || ids.windows(2).any(|w| w[0] >= w[1])
            || !ids.iter().all(|&i| self.can_split(i))
        {
            return Err(STALE.into());
        }
        self.run_id = Uuid::new_v4().to_string();
        self.begin_attempt(Action::Split, None);
        self.separated = true;
        for &i in ids {
            self.items[i].error.clear();
            self.items[i].status = Status::Waiting;
        }
        Ok(())
    }

    pub(crate) fn width(&self) -> usize {
        if self.separated || self.brief.mode == "parallel" {
            self.items.iter().filter(|i| i.status.active()).count()
        } else {
            usize::from(self.running())
        }
    }

    // A retry can mix missing answers and interrupted checks. Never include
    // a saved draft in a fresh answer request, or re-answer a completed row.
    pub(crate) fn groups(&self) -> Vec<Vec<usize>> {
        let mut ids = self
            .items
            .iter()
            .enumerate()
            .filter_map(|(i, item)| (item.status == Status::Waiting).then_some(i));
        if self.separated {
            return ids.map(|id| vec![id]).collect();
        }
        match self.brief.mode.as_str() {
            "direct" | "serial"
                if self
                    .items
                    .iter()
                    .any(|i| matches!(i.status, Status::Answering | Status::Checking)) =>
            {
                vec![]
            }
            "direct" => {
                let mut group: Vec<_> = ids.collect();
                if group.iter().any(|&i| self.items[i].answer.is_none()) {
                    group.retain(|&i| self.items[i].answer.is_none());
                } else if self.brief.auditing() {
                    // A shared draft call never gives the reviewer access to
                    // adjacent sources or to another document's answer.
                    group.truncate(1);
                }
                if group.is_empty() {
                    vec![]
                } else {
                    vec![group]
                }
            }
            "serial" => ids.next().map_or_else(Vec::new, |id| vec![vec![id]]),
            _ => ids.map(|id| vec![id]).collect(),
        }
    }
    pub(crate) fn frame(&self) -> Value {
        let (retry_plan, split_plan) = self.recovery_plans();
        json!({"retry_plan":retry_plan,"split_plan":split_plan,
               "history":self.history,"earlier":self.earlier || self.history.is_empty(),
               "run_id":self.run_id,"brief":self.brief,"receiver":self.receiver,"elapsed_ms":self.elapsed_ms,
               "running":self.running(),"items":self.items,"separated":self.separated,
               "versions":self.versions})
    }
}

impl Store {
    pub(crate) fn read_brief(&self, owner: i64) -> Result<Option<Delivery>> {
        let row: Option<(String, String)> = self
            .db
            .query_row(
                "SELECT attempt,data FROM native_brief_runs WHERE owner=?",
                [owner],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()
            .map_err(db_error)?;
        let Some((attempt, data)) = row else {
            return Ok(None);
        };
        let mut run: Delivery = serde_json::from_str(&data).map_err(|_| STALE)?;
        // Pre-revision builds never changed the source of a saved delivery.
        // Leave their unknown historical receipt metadata untouched.
        if run.versions.is_empty() && run.history.iter().all(|a| a.versions.is_empty()) {
            run.versions = vec![1; run.items.len()];
        }
        if run.run_id != attempt
            || run.items.len() != run.brief.docs.len()
            || !(1..=4).contains(&run.items.len())
            || run.versions.len() != run.items.len()
            || run.versions.contains(&0)
        {
            return Err(STALE.into());
        }
        Ok(Some(run))
    }
    pub(crate) fn save_brief(
        &self,
        owner: i64,
        run: &Delivery,
        expected: Option<&str>,
    ) -> Result<()> {
        let data = serde_json::to_string(run).map_err(|_| STALE)?;
        let n=match expected{
            None=>self.db.execute("INSERT INTO native_brief_runs(owner,attempt,data) VALUES(?,?,?) ON CONFLICT(owner) DO NOTHING",params![owner,run.run_id,data]),
            Some(id)=>self.db.execute("UPDATE native_brief_runs SET attempt=?, data=? WHERE owner=? AND attempt=?",params![run.run_id,data,owner,id]),
        }.map_err(db_error)?;
        if n != 1 {
            return Err(STALE.into());
        }
        Ok(())
    }
    pub(crate) fn clear_brief(&self, owner: i64, id: &str) -> Result<()> {
        changed_thread(self.db.execute(
            "DELETE FROM native_brief_runs WHERE owner=? AND attempt=?",
            params![owner, id],
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(mode: &str) -> Delivery {
        let b = serde_json::from_value(
            json!({"goal":"提取各入口","mode":mode,"review":"independent","docs":[
                {"title":"甲","text":"在这里开启。","question":"","claim":""},
                {"title":"乙","text":"请打开开关。","question":"","claim":"需要打开开关。"}
            ]}),
        )
        .unwrap();
        Delivery::new(b, "服务".into(), "fp".into())
    }

    #[test]
    fn revision_preserves_other_slots_and_resets_only_the_selected_source() {
        for mode in ["serial", "parallel"] {
            let mut d = sample(mode);
            assert!(d.revised(1, Some("尚未停下")).is_err());
            d.stop(None);
            d.items[1].answer = Some(Answer {
                answer: "旧答".into(),
                quote: "请打开开关。".into(),
                sources: vec![],
            });
            d.items[1].check = Some(Check {
                verdict: "supports".into(),
                quote: "请打开开关。".into(),
                reason: "旧判断".into(),
            });
            d.items[1].status = Status::Done;
            d.items[1].error.clear();
            d.items[1].elapsed_ms = 45;
            let before = d.frame();
            assert!(d.revised(2, None).is_err());
            for invalid in ["请打开开关。", "", "在这里开启。", "含有\u{202e}控制字符"]
            {
                assert!(d.revised(1, Some(invalid)).is_err());
            }
            let (next, action, plan) = d.revised(1, Some("请关闭开关。")).unwrap();
            assert_eq!(d.frame(), before);
            assert_eq!(action, Action::Replace);
            assert_eq!(next.groups(), [vec![1]]);
            assert_eq!(
                json!(plan),
                json!([
                    {"step":"answer","ids":[1]}, {"step":"check","ids":[1]}
                ])
            );
            let f = next.frame();
            assert_ne!(f["run_id"], before["run_id"]);
            assert_eq!(f["items"][0], before["items"][0]);
            assert_eq!(f["items"][1], json!(Item::empty(Status::Waiting)));
            assert_eq!(f["history"][0]["versions"], json!([1, 1]));
            assert_eq!(f["history"][1]["versions"], json!([1, 2]));
            assert_eq!(f["history"][1]["index"], 1);
            assert!(!f.to_string().contains("旧判断"));
            assert!(!f.to_string().contains("请打开开关。"));
        }
        let mut direct = sample("direct");
        direct.stop(None);
        assert!(direct.revised(0, Some("新正文")).is_err());
        assert!(direct.revised(0, None).is_err());
        direct.retry_separately(&[0]).unwrap();
        direct.stop(None);
        assert!(direct.revised(0, Some("新正文")).is_err());
    }

    #[test]
    fn only_complete_cited_results_can_follow_line_ending_changes() {
        let mut d = sample("parallel");
        d.stop(None);
        d.brief.docs[0].text = "在这里开启。\r\n有效期三天。".into();
        d.items[0] = Item::empty(Status::Done);
        d.items[0].answer = Some(Answer {
            answer: "开启后三天有效。".into(),
            quote: "在这里开启。\n有效期三天。".into(),
            sources: vec![],
        });
        let revised = "在这里开启。\n有效期三天。\n";
        let (linked, kind, calls) = d.revised(0, Some(revised)).unwrap();
        assert_eq!(kind, Action::Relink);
        assert!(calls.is_empty() && linked.groups().is_empty());
        assert_ne!(linked.run_id, d.run_id);
        assert_eq!(linked.versions, [2, 1]);
        assert_eq!(linked.frame()["items"], d.frame()["items"]);
        for text in ["在这里开启。\n有效期四天。", "在这里开启。有效期三天。"]
        {
            assert_eq!(d.revised(0, Some(text)).unwrap().1, Action::Replace);
        }
        d.items[0].answer.as_mut().unwrap().sources = vec![vec![0], vec![]];
        assert_eq!(d.revised(0, Some(revised)).unwrap().1, Action::Replace);
        d.items[0].answer.as_mut().unwrap().sources = vec![vec![0], vec![1]];
        assert_eq!(d.revised(0, Some(revised)).unwrap().1, Action::Relink);
        d.items[0].answer.as_mut().unwrap().quote.clear();
        assert_eq!(d.revised(0, Some(revised)).unwrap().1, Action::Replace);
        d.items[0].answer.as_mut().unwrap().quote = "未出现".into();
        assert_eq!(d.revised(0, Some(revised)).unwrap().1, Action::Replace);
    }

    #[test]
    fn old_delivery_gets_current_versions_but_no_fabricated_receipts() {
        let db = Store::memory();
        db.host_create(&json!({"id":"brief-legacy"})).unwrap();
        let owner = db.host_id("brief-legacy", false).unwrap();
        let mut legacy = sample("serial");
        legacy.stop(None);
        legacy.versions.clear();
        legacy.history[0].versions.clear();
        db.save_brief(owner, &legacy, None).unwrap();
        let loaded = db.read_brief(owner).unwrap().unwrap();
        assert_eq!(loaded.versions, [1, 1]);
        let (next, _, _) = loaded.revised(1, Some("新正文")).unwrap();
        let frame = next.frame();
        assert!(frame["history"][0].get("versions").is_none());
        assert_eq!(frame["history"][1]["versions"], json!([1, 2]));
    }

    #[test]
    fn withdrawal_purges_content_and_survives_restart_retry_and_stale_preview() {
        let db = Store::memory();
        db.host_create(&json!({"id":"brief-revision"})).unwrap();
        let owner = db.host_id("brief-revision", false).unwrap();
        let mut d = sample("serial");
        d.stop(None);
        d.brief.review = "audit".into();
        d.brief.docs[1].claim.clear();
        d.brief.docs[0].question = "旧问题".into();
        d.items[0].answer = Some(Answer {
            answer: "旧答".into(),
            quote: "在这里开启".into(),
            sources: vec![],
        });
        d.items[0].evidence = Some(vec!["旧摘录".into()]);
        d.items[0].audit = Some(vec![Finding {
            claim: "旧答".into(),
            quote: "在这里开启".into(),
            verdict: "supports".into(),
            reason: "旧判断".into(),
        }]);
        db.save_brief(owner, &d, None).unwrap();
        let (obsolete, _, _) = d.revised(0, Some("另一窗口的预览")).unwrap();
        let (withdrawn, action, plan) = d.revised(0, None).unwrap();
        assert_eq!(action, Action::Withdraw);
        assert!(plan.is_empty() && !withdrawn.running());
        db.save_brief(owner, &withdrawn, Some(&d.run_id)).unwrap();
        assert!(db.save_brief(owner, &obsolete, Some(&d.run_id)).is_err());
        let mut current = db.read_brief(owner).unwrap().unwrap();
        let saved = serde_json::to_string(&current).unwrap();
        for old in ["甲", "在这里开启", "旧答", "旧摘录", "旧问题", "旧判断"] {
            assert!(!saved.contains(old));
        }
        assert_eq!(
            current.frame()["items"][0],
            json!(Item::empty(Status::Withdrawn))
        );
        assert!(current.revised(0, Some("不可复活")).is_err());
        current.validate_live_docs().unwrap();
        current.retry().unwrap();
        assert_eq!(current.groups(), [vec![1]]);
        assert_eq!(current.frame()["history"][2]["versions"], json!([2, 1]));
        current.stop(None);
        let (mut empty, _, _) = current.revised(1, None).unwrap();
        assert!(empty.retry().is_err());
        assert!(empty.groups().is_empty());
        assert_eq!(empty.frame()["retry_plan"], json!([]));
    }

    #[test]
    fn plans_group_joint_calls_and_omit_unneeded_checks() {
        for mode in ["direct", "serial", "parallel"] {
            for review in ["independent", "self", "audit", "audit_self"] {
                let mut run = sample(mode);
                run.brief.review = review.into();
                if run.brief.auditing() {
                    run.brief.docs[1].claim.clear();
                }
                let initial = run.initial_plan();
                let expected = if mode == "direct" { 1 } else { 2 }
                    + match review {
                        "audit" => 4,
                        "audit_self" => 2,
                        _ => 1,
                    };
                assert_eq!(initial.len(), expected);
                run.stop(None);
                let state = run.frame();
                assert_eq!(state["retry_plan"], json!(initial));
                assert_eq!(
                    state["split_plan"].as_array().unwrap().len(),
                    if mode == "direct" { expected + 1 } else { 0 }
                );
                if mode == "direct" {
                    assert_eq!(state["retry_plan"][0]["ids"], json!([0, 1]));
                }
            }
        }
    }

    #[test]
    fn old_record_has_no_invented_calls_and_log_is_bounded() {
        let mut raw = json!(sample("parallel"));
        raw.as_object_mut().unwrap().remove("history");
        raw.as_object_mut().unwrap().remove("earlier");
        let mut run: Delivery = serde_json::from_value(raw).unwrap();
        run.stop(None);
        assert_eq!(run.frame()["history"], json!([]));
        assert_eq!(run.frame()["earlier"], true);
        for _ in 0..10 {
            run.retry().unwrap();
            run.record_start(Step::Answer, &[0]);
            run.record_start(Step::Answer, &[1]);
            run.stop(Some(0));
            run.record_end(Step::Answer, &[0], Outcome::Returned);
            run.record_end(Step::Answer, &[1], Outcome::Invalid);
            run.stop(None);
        }
        let f = run.frame();
        assert_eq!(f["history"].as_array().unwrap().len(), 8);
        assert_eq!(f["earlier"], true);
        assert_eq!(
            f["history"][7]["calls"],
            json!([
            {"step":"answer","ids":[0],"outcome":"unknown"},
            {"step":"answer","ids":[1],"outcome":"invalid"}])
        );
        let value = serde_json::to_string(&run).unwrap();
        let saved: Delivery = serde_json::from_str(&value).unwrap();
        assert_eq!(saved.frame(), f);
        assert!(!f["history"].to_string().contains("在这里开启"));
    }

    #[test]
    fn scope_before_recovery_is_not_a_receipt() {
        let mut run = sample("direct");
        run.brief.review = "audit".into();
        run.brief.docs[1].claim.clear();
        run.stop(None);
        run.items[1].answer = Some(super::super::briefs::Answer {
            sources: vec![],
            answer: "答".into(),
            quote: "请打开开关。".into(),
        });
        run.items[1].evidence = Some(vec!["请打开开关。".into()]);
        let frame = run.frame();
        assert_eq!(
            frame["retry_plan"],
            json!([
                {"step":"answer","ids":[0]}, {"step":"evidence","ids":[0]},
                {"step":"audit","ids":[0]}, {"step":"audit","ids":[1]}
            ])
        );
        assert_eq!(frame["split_plan"].as_array().unwrap().len(), 3);
        assert_eq!(frame["history"][0]["calls"], json!([]));
        assert_eq!(
            frame["history"][0]["host_version"],
            env!("CARGO_PKG_VERSION")
        );
        run.retry().unwrap();
        assert_eq!(run.frame()["retry_plan"], json!([]));
        assert_eq!(run.frame()["history"][1]["action"], "retry");
    }

    #[test]
    fn batch_order_and_fanout_are_explicit() {
        assert_eq!(sample("direct").groups(), [vec![0, 1]]);
        assert_eq!(sample("serial").groups(), [vec![0]]);
        assert_eq!(sample("parallel").groups(), [vec![0], vec![1]]);
    }

    #[test]
    fn split_recovery_is_atomic_and_only_sends_selected_missing_answers() {
        let mut d = sample("direct");
        assert!(d.retry_separately(&[0, 1]).is_err());
        d.stop(None);
        let initial = d.frame();
        for invalid in [vec![], vec![0, 0], vec![1, 0], vec![0, 2], vec![3]] {
            assert!(d.retry_separately(&invalid).is_err());
            assert_eq!(initial, d.frame());
        }
        let mut older = serde_json::to_value(&d).unwrap();
        older.as_object_mut().unwrap().remove("separated");
        let older: Delivery = serde_json::from_value(older).unwrap();
        assert!(!older.separated);
        d.retry_separately(&[1]).unwrap();
        assert_ne!(d.run_id, older.run_id);
        assert_eq!(d.brief, older.brief);
        assert_eq!(d.frame()["separated"], true);
        assert_eq!(d.groups(), [vec![1]]);
        assert_eq!(d.frame()["items"][0], initial["items"][0]);
        let mut d: Delivery = serde_json::from_str(&serde_json::to_string(&d).unwrap()).unwrap();
        d.stop(None);
        d.retry_separately(&[0, 1]).unwrap();
        assert_eq!(d.groups(), [vec![0], vec![1]]);
        assert_eq!(d.width(), 2);
        d.stop(Some(0));
        assert_eq!(d.groups(), [vec![1]]);
        assert_eq!(d.width(), 1);
        d.stop(None);
        d.retry().unwrap();
        assert!(!d.separated);
        assert_eq!(d.groups(), [vec![0, 1]]);
    }

    #[test]
    fn split_recovery_never_restarts_a_review_or_changes_an_accepted_item() {
        let mut d = sample("direct");
        d.stop(None);
        d.items[1].answer = Some(Answer {
            sources: vec![],
            answer: "保留".into(),
            quote: "打开开关".into(),
        });
        d.items[1].evidence = Some(vec!["原件".into()]);
        d.items[1].elapsed_ms = 341;
        for status in [Status::Failed, Status::Done, Status::Stopped] {
            d.items[1].status = status;
            let original = d.frame();
            assert!(d.retry_separately(&[0, 1]).is_err());
            assert_eq!(d.frame(), original);
            d.retry_separately(&[0]).unwrap();
            assert_eq!(d.groups(), [vec![0]]);
            assert_eq!(d.frame()["items"][1], original["items"][1]);
            d.stop(None);
        }
        for mode in ["parallel", "serial"] {
            let mut d = sample(mode);
            d.stop(None);
            assert!(d.retry_separately(&[0]).is_err());
        }
        d.brief.docs.pop();
        d.items.pop();
        assert!(d.retry_separately(&[0]).is_err());
    }

    #[test]
    fn interruption_keeps_answers_and_discards_late_writes() {
        let db = Store::memory();
        db.host_create(&json!({"id":"brief-local"})).unwrap();
        let owner = db.host_id("brief-local", false).unwrap();
        let mut d = sample("parallel");
        db.save_brief(owner, &d, None).unwrap();
        let old = d.run_id.clone();
        let a = Answer {
            sources: vec![],
            answer: "开启".into(),
            quote: "在这里开启".into(),
        };
        d.items[0].answer = Some(a.clone());
        d.items[0].status = Status::Done;
        d.items[1].answer = Some(Answer {
            sources: vec![],
            answer: "开关".into(),
            quote: "打开开关".into(),
        });
        d.items[1].status = Status::Checking;
        d.stop(None);
        db.save_brief(owner, &d, Some(&old)).unwrap();
        let mut retry = db.read_brief(owner).unwrap().unwrap();
        retry.retry().unwrap();
        assert_eq!(retry.groups(), [vec![1]]);
        assert!(retry.items[1].answer.is_some());
        assert_eq!(retry.items[0].answer.as_ref().unwrap().quote, a.quote);
        db.save_brief(owner, &retry, Some(&old)).unwrap();
        assert!(db.save_brief(owner, &d, Some(&old)).is_err());
        assert!(db.clear_brief(owner, &old).is_err());
        assert!(db.save_brief(owner, &d, None).is_err());
        db.clear_brief(owner, &retry.run_id).unwrap();
        assert!(db.read_brief(owner).unwrap().is_none());
    }
}
