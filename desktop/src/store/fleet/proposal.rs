//! A suggestion is not a user message or a permission. Commit exactly one
//! decision and its unstarted plan together, before acknowledging the panel.
use super::*;

pub(super) fn init(db: &Connection) -> Result<()> {
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS native_proposals(
            version INTEGER PRIMARY KEY AUTOINCREMENT,
            owner INTEGER NOT NULL REFERENCES threads(id) ON DELETE CASCADE,
            reply INTEGER NOT NULL REFERENCES lines(id) ON DELETE CASCADE,
            proposal TEXT NOT NULL UNIQUE, reason TEXT NOT NULL, tasks TEXT NOT NULL,
            mask INTEGER NOT NULL, status TEXT NOT NULL DEFAULT 'pending',
            request TEXT UNIQUE, plan TEXT
         );
         CREATE INDEX IF NOT EXISTS proposal_by_owner ON native_proposals(owner,version);",
    )
    .map_err(db_error)
}

const CHANGED: &str = "建议已失效，请查看当前对话和任务板。";
const INVALID: &str = "INVALID_WORKER_ARGUMENTS";

// The model may describe the work. Identifiers, evidence handoffs, grants and
// execution belong to the host. Step numbers match the panel's ordered list.
#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Step {
    goal: String,
    scope: String,
    output: String,
    check: String,
    #[serde(default)]
    tool: Read,
    #[serde(default)]
    depends_on: Vec<usize>,
    #[serde(default)]
    handoff_from: Vec<usize>,
}

#[derive(serde::Deserialize, Default)]
#[serde(rename_all = "snake_case")]
enum Read {
    #[default]
    None,
    SearchThreads,
    SearchKnowledge,
    GetPageText,
}

pub(crate) struct Suggestion {
    reason: String,
    original: Value,
    preview: Vec<String>,
    plan: Value,
    pub(crate) fragments: Vec<String>,
}

fn clean(s: &str, limit: usize) -> Result<&str> {
    let v = s.trim();
    if v.is_empty() || v.encode_utf16().count() > limit || v.chars().any(|c| {
        c.is_control()
            || matches!(c,'\u{200b}'..='\u{200f}'|'\u{2028}'..='\u{202e}'|'\u{2066}'..='\u{2069}')
    }) || host_search::redact(v).1 > 0
    {
        return Err(INVALID.into());
    }
    Ok(v)
}

impl Suggestion {
    fn parse(reason: &str, items: &Value) -> Result<Self> {
        let reason = clean(reason, 300)?.to_owned();
        let steps = items
            .as_array()
            .filter(|v| (2..=5).contains(&v.len()))
            .ok_or(INVALID)?;
        let legacy = steps[0].is_string();
        let mut preview = vec![];
        let mut tasks = vec![];
        let mut fragments = vec![reason.clone()];
        let mut goals = std::collections::HashSet::new();
        for (i, raw) in steps.iter().enumerate() {
            let id = format!("step{}", i + 1);
            if legacy {
                let goal = clean(raw.as_str().ok_or(INVALID)?, 160)?;
                if !goals.insert(goal.to_owned()) {
                    return Err(INVALID.into());
                }
                preview.push(goal.to_owned());
                fragments.push(goal.to_owned());
                tasks.push(json!({"id":id, "goal":goal, "criteria":[{"id":"evidence",
                    "description":format!("逐项说明「{goal}」的结果、可核对依据和未知项")}]}));
                continue;
            }
            let step: Step = serde_json::from_value(raw.clone()).map_err(|_| INVALID)?;
            let goal = clean(&step.goal, 24)?;
            let scope = clean(&step.scope, 20)?;
            let output = clean(&step.output, 20)?;
            let check = clean(&step.check, 26)?;
            if !goals.insert(goal.to_owned()) {
                return Err(INVALID.into());
            }
            // Keep each separately copyable fragment bound to its provenance.
            fragments.extend([goal, scope, output, check].map(str::to_owned));
            let (tools, capability) = match step.tool {
                Read::None => (vec![], "仅文字"),
                Read::SearchKnowledge => (vec!["search_knowledge"], "申请查知识库"),
                Read::SearchThreads => (vec!["search_threads"], "申请查对话"),
                Read::GetPageText => (vec!["get_page_text"], "申请列标签并读正文"),
            };
            let criteria = format!("交付「{output}」 核对「{check}」");
            let mut display = format!("{goal} · {capability} · 范围「{scope}」 · {criteria}");
            for (prefix, numbers) in [
                ("等待", &step.depends_on),
                ("引用已验收摘录", &step.handoff_from),
            ] {
                if numbers.iter().any(|n| *n == 0 || *n > i) {
                    return Err(INVALID.into());
                }
                if !numbers.is_empty() {
                    let labels = numbers
                        .iter()
                        .map(usize::to_string)
                        .collect::<Vec<_>>()
                        .join("、");
                    display.push_str(&format!(" · {prefix}第{labels}项"));
                }
            }
            // Never truncate a review card to fit the existing panel.
            clean(&display, 160)?;
            preview.push(display);
            let depends = step
                .depends_on
                .iter()
                .map(|n| format!("step{n}"))
                .collect::<Vec<_>>();
            let inputs = step
                .handoff_from
                .iter()
                .map(|n| {
                    json!({
                        "task_id":format!("step{n}"),"criterion_id":"evidence"
                    })
                })
                .collect::<Vec<_>>();
            tasks.push(
                json!({"id":id,"goal":goal,"input_refs":[scope],"required_tools":tools,
                "criteria":[{"id":"evidence","description":criteria}],
                "depends_on":depends, "handoff_from":inputs}),
            );
        }
        let plan = json!({"tasks":tasks});
        validate_cooperation_plan(&plan).map_err(|_| INVALID)?;
        let original = if legacy {
            json!(preview)
        } else {
            items.clone()
        };
        Ok(Self {
            reason,
            original,
            preview,
            plan,
            fragments,
        })
    }
}

impl Store {
    pub(crate) fn parse_suggestion(args: &Value) -> Result<Suggestion> {
        if args.as_object().is_none_or(|o| o.len() != 2) {
            return Err(INVALID.into());
        }
        Suggestion::parse(args["reason"].as_str().ok_or(INVALID)?, &args["subtasks"])
    }

    pub(crate) fn propose_tasks(
        &self,
        owner: i64,
        ticket: u64,
        suggestion: &Suggestion,
        source: &taints::TaintSet,
    ) -> Result<Value> {
        let tx = self.savepoint("propose_tasks")?;
        let public = self.public_id(owner)?;
        let reply = self.line_for_ticket(ticket).ok_or(CHANGED)?;
        if self.ticket_for(owner) != Some(ticket)
            || self.worker_parent(owner)?.is_some()
            || self.load_cooperation(owner)?.is_some()
        {
            return Err(CHANGED.into());
        }
        self.check_board_open(owner)?;
        self.record_fleet_suggestion(&public, source, &suggestion.fragments)?;
        tx.execute(
            "UPDATE native_proposals SET status='expired',reason='',tasks='[]'
                    WHERE owner=? AND status='pending'",
            [owner],
        )
        .map_err(db_error)?;
        let key = Uuid::new_v4().to_string();
        tx.execute(
            "INSERT INTO native_proposals(owner,reply,proposal,reason,tasks,mask)
                    VALUES(?,?,?,?,?,?)",
            params![
                owner,
                reply,
                key,
                suggestion.reason,
                suggestion.original.to_string(),
                source.to_mask()
            ],
        )
        .map_err(db_error)?;
        let version = tx.last_insert_rowid();
        tx.commit()?;
        Ok(
            json!({"type":"fleet.suggest","thread_id":public,"proposal_id":key,"version":version,
            "status":"pending","reason":suggestion.reason,"subtasks":suggestion.preview,"private_material":true,
            "derived_suggestion":true,"source_taints":source.to_mask()}),
        )
    }

    pub(crate) fn fleet_proposal(&self, owner: i64) -> Result<Value> {
        self.suggestion_snapshot(owner).map(|(card, _)| card)
    }

    // Only the host reads the original contract. Render the same preview on
    // reconnect and derive the accepted plan from the very same SQLite row.
    fn suggestion_snapshot(&self, owner: i64) -> Result<(Value, Option<Value>)> {
        let public = self.public_id(owner)?;
        let floor = self.fleet_line_floor(owner)?;
        let row=self.db.query_row(
            "SELECT version, proposal, status, request, plan, reason, tasks, mask,
                    reply=(SELECT MAX(id) FROM lines WHERE thread=?1)
             FROM native_proposals WHERE owner=?1 AND reply>?2 ORDER BY version DESC LIMIT 1",
            params![owner,floor],|r|Ok((
                json!({"type":"fleet.suggest","thread_id":public,"proposal_id":r.get::<_,String>(1)?,
                    "version":r.get::<_,i64>(0)?,"status":r.get::<_,String>(2)?,
                    "request_id":r.get::<_,Option<String>>(3)?,"plan_id":r.get::<_,Option<String>>(4)?}),
                r.get::<_,String>(5)?, r.get::<_,String>(6)?,r.get::<_,i64>(7)?,r.get::<_,bool>(8)?
            ))).optional().map_err(db_error)?;
        let Some((mut card, reason, tasks, mask, current)) = row else {
            return Ok((Value::Null, None));
        };
        if card["status"] == "pending" {
            if !current
                || self.check_board_open(owner).is_err()
                || self.load_cooperation_readonly(owner)?.is_some()
            {
                card["status"] = json!("expired");
            } else {
                let tasks = serde_json::from_str(&tasks).map_err(|_| CHANGED)?;
                let spec = Suggestion::parse(&reason, &tasks).map_err(|_| CHANGED)?;
                card["reason"] = json!(spec.reason);
                card["subtasks"] = json!(spec.preview);
                card["private_material"] = json!(true);
                card["derived_suggestion"] = json!(true);
                card["source_taints"] = json!(mask);
                return Ok((card, Some(spec.plan)));
            }
        }
        Ok((card, None))
    }

    pub(crate) fn decide_proposal(
        &self,
        owner: i64,
        proposal: &str,
        version: i64,
        request: &str,
        accept: bool,
    ) -> Result<Value> {
        let tx = self.savepoint("decide_proposal")?;
        let (mut card, plan) = self.suggestion_snapshot(owner)?;
        if card.is_null() || card["proposal_id"] != proposal || card["version"] != version {
            return Err(CHANGED.into());
        }
        if card["status"] == "pending" {
            let plan = if accept {
                if self.ticket_for(owner).is_some() {
                    return Err("请等当前回答结束后再接收分工。".into());
                }
                let plan = self.create_cooperation(owner, &plan.ok_or(CHANGED)?)?;
                let source = taints::TaintSet::from_db(card["source_taints"].as_i64());
                for kind in ["plan", "board"] {
                    self.record_fleet_artifact_taints(owner, kind, &source, true)?;
                }
                Some(plan["id"].as_str().ok_or(CHANGED)?.to_owned())
            } else {
                None
            };
            let status = if accept { "accepted" } else { "dismissed" };
            changed_thread(tx.execute(
                "UPDATE native_proposals SET status=?,request=?,plan=?,reason='',tasks='[]'
                 WHERE owner=? AND version=? AND proposal=? AND status='pending'",
                params![status, request, plan, owner, version, proposal],
            ))?;
            card = self.fleet_proposal(owner)?;
        }
        // A competing decision observes the winner, including its original
        // request ID. The transport correlation ID belongs to this request.
        card["type"] = json!("fleet.suggest.receipt");
        tx.commit()?;
        Ok(card)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn propose(db: &mut Store, public: &str) -> (i64, Value) {
        db.host_create(&json!({"id":public})).unwrap();
        let owner = db.host_id(public, false).unwrap();
        let t = db
            .host_begin(owner, "春季整体目标", None, None)
            .unwrap()
            .ticket;
        let mut mask = taints::TaintSet::public();
        mask.insert(taints::TaintClass::LoggedInChrome);
        let suggestion = Suggestion::parse("独立两项", &json!(["车次", "餐食"])).unwrap();
        let card = db.propose_tasks(owner, t, &suggestion, &mask).unwrap();
        db.delta(t, "请查看建议");
        db.finish(t, Ok(())).unwrap();
        (owner, card)
    }

    fn decide(db: &Store, id: i64, card: &Value, request: &str, accept: bool) -> Result<Value> {
        db.decide_proposal(
            id,
            card["proposal_id"].as_str().unwrap(),
            card["version"].as_i64().unwrap(),
            request,
            accept,
        )
    }

    #[test]
    fn accepted_suggestion_keeps_exact_work_products_scope_and_reviewed_dependencies() {
        let mut db = Store::memory();
        db.host_create(&json!({"id":"split-plan"})).unwrap();
        let owner = db.host_id("split-plan", false).unwrap();
        let ticket = db
            .host_begin(owner, "整理跨来源待办", None, None)
            .unwrap()
            .ticket;
        let spec = Store::parse_suggestion(&json!({
            "reason":"分开核对来源再合并", "subtasks":[
                {"goal":"核对纪要","scope":"例会纪要","output":"决定清单","check":"逐项附负责人原话","tool":"search_knowledge"},
                {"goal":"核对公告","scope":"已选公告","output":"日期清单","check":"引用生效日期","tool":"get_page_text"},
                {"goal":"整理待办","scope":"已复核的前两项","output":"分歧表","check":"保留冲突日期","depends_on":[1,2],"handoff_from":[1]}
            ]
        })).unwrap();
        let mask = taints::TaintSet::singleton(taints::TaintClass::LoggedInChrome);
        let card = db.propose_tasks(owner, ticket, &spec, &mask).unwrap();
        db.delta(ticket, "请查看待接收的分工");
        db.finish(ticket, Ok(())).unwrap();
        let refreshed = db.fleet_proposal(owner).unwrap();
        assert_eq!(refreshed["subtasks"], card["subtasks"]);
        assert!(
            refreshed["subtasks"][1]
                .as_str()
                .unwrap()
                .contains("申请列标签并读正文")
        );
        let summary = refreshed["subtasks"][2].as_str().unwrap();
        for detail in [
            "整理待办",
            "仅文字",
            "已复核的前两项",
            "分歧表",
            "保留冲突日期",
            "等待第1、2项",
            "引用已验收摘录第1项",
        ] {
            assert!(summary.contains(detail));
        }
        let provenance = db
            .fleet_suggestion_provenance("split-plan", "请保留冲突日期")
            .unwrap()
            .unwrap();
        assert_eq!(provenance.to_mask() & mask.to_mask(), mask.to_mask());
        assert!(db.cooperation_status(owner).unwrap().is_null());
        let accepted = decide(&db, owner, &card, "once", true).unwrap();
        let plan = db.cooperation_status(owner).unwrap();
        assert_eq!(plan["id"], accepted["plan_id"]);
        assert_eq!(plan["automatic_dispatch"], false);
        assert!(db.workers(Some(owner)).unwrap().is_empty());
        let tasks = &plan["tasks"];
        assert_eq!(tasks[0]["required_tools"], json!(["search_knowledge"]));
        assert_eq!(tasks[1]["required_tools"], json!(["get_page_text"]));
        assert_eq!(tasks[2]["required_tools"], json!([]));
        assert_eq!(tasks[2]["blocked_by"], json!(["step1", "step2"]));
        assert_eq!(
            tasks[2]["handoff_from"],
            json!([{"task_id":"step1","criterion_id":"evidence"}])
        );
        let select = |n| json!({"plan_id":plan["id"],"plan_task_id":format!("step{n}"),"plan_task_attempt":1});
        let first = db.reviewed_launch(owner, &select(1)).unwrap();
        assert!(
            first.brief.contains("例会纪要")
                && first.brief.contains("决定清单")
                && first.brief.contains("逐项附负责人原话")
        );
        assert!(!first.brief.contains("公告"));
        assert!(db.reviewed_launch(owner, &select(3)).is_err());
    }

    #[test]
    fn missing_receipt_replay_and_two_panels_share_one_plan_without_sending() {
        let mut db = Store::memory();
        let (id, card) = propose(&mut db, "lost");
        let request = Uuid::new_v4().to_string();
        let accepted = decide(&db, id, &card, &request, true).unwrap();
        assert_eq!(accepted["status"], "accepted");
        for (key, accept) in [
            (&request, true),
            (&Uuid::new_v4().to_string(), true),
            (&Uuid::new_v4().to_string(), false),
        ] {
            assert_eq!(decide(&db, id, &card, key, accept).unwrap(), accepted);
        }
        let plan = db.cooperation_status(id).unwrap();
        assert_eq!(plan["id"], accepted["plan_id"]);
        assert_eq!(plan["tasks"].as_array().unwrap().len(), 2);
        for (i, goal) in ["车次", "餐食"].iter().enumerate() {
            let task = &plan["tasks"][i];
            assert!(
                task["criteria"][0]["description"]
                    .as_str()
                    .unwrap()
                    .contains(*goal)
            );
            assert_eq!(task["required_tools"], json!([]));
        }
        assert!(db.workers(Some(id)).unwrap().is_empty());
        assert_eq!(
            db.db
                .query_row("SELECT count(*) FROM lines WHERE thread=?", [id], |r| r
                    .get::<_, i64>(0))
                .unwrap(),
            2
        );
        assert_eq!(db.board(id).unwrap()["goal"], "春季整体目标");
        let mask = card["source_taints"].as_i64().unwrap();
        assert_ne!(mask, 0);
        assert_eq!(db.fleet_artifact_taints(id).unwrap().to_mask() & mask, mask);
    }

    #[test]
    fn failed_receipt_rolls_back_plan_and_cannot_be_replayed_across_tasks() {
        let mut db = Store::memory();
        let (a, card) = propose(&mut db, "source");
        let (b, other) = propose(&mut db, "other");
        let key = Uuid::new_v4().to_string();
        assert!(decide(&db, a, &other, &key, true).is_err());
        assert_eq!(
            decide(&db, a, &card, &key, false).unwrap()["status"],
            "dismissed"
        );
        assert_eq!(
            decide(&db, a, &card, "later", true).unwrap()["status"],
            "dismissed"
        );
        assert!(decide(&db, b, &other, &key, true).is_err());
        assert_eq!(db.fleet_proposal(b).unwrap()["status"], "pending");
        assert!(db.board(b).unwrap().is_null());
        assert!(db.cooperation_status(b).unwrap().is_null());
        assert!(db.board(a).unwrap().is_null());
        let new = db.host_begin(b, "继续单助手", None, None).unwrap();
        db.finish(new.ticket, Ok(())).unwrap();
        assert_eq!(
            decide(&db, b, &other, "later", true).unwrap()["status"],
            "expired"
        );
    }
}
