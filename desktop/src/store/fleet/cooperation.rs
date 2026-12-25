//! Plans live with the parent. Worker identifiers, results and review sources
//! are derived from the journal. A panel snapshot cannot mint a receipt.
use super::{plan::Plan, *};

impl Store {
    pub(crate) fn fleet_summary(&self, frame: &mut Value) -> Result<()> {
        let mut runs = Vec::new();
        let mut counts = serde_json::Map::new();
        let mut total = 0usize;
        let mut query=self.db.prepare("SELECT json_extract(h.metadata,'$.orchestrator_run_id'),json_extract(c.data,'$.open_count')
            FROM native_board b JOIN threads t ON b.owner=t.id JOIN host_threads h ON h.thread=b.owner
            LEFT JOIN native_cooperation c ON c.owner=b.owner WHERE t.archived=0 AND h.trashed IS NULL AND json_extract(b.board,'$.status')='open'
            AND json_type(h.metadata,'$.orchestrator_run_id')='text' ORDER BY b.owner DESC").map_err(db_error)?;
        for record in query
            .query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, Option<usize>>(1)?.unwrap_or(0),
                ))
            })
            .map_err(db_error)?
        {
            let (run, n) = record.map_err(db_error)?;
            if n > 0 {
                counts.insert(run.clone(), json!(n));
                total += n;
            }
            runs.push(run);
        }
        let active = self
            .runs
            .iter()
            .map(|r| self.public_id(r.thread))
            .collect::<Result<Vec<_>>>()?;
        frame["llm_active_thread_ids"] = json!(active);
        frame["open_intent_count"] = json!(total);
        frame["open_intents_by_run"] = Value::Object(counts);
        frame["orchestrator_runs"] = json!(runs);
        Ok(())
    }
    fn save_cooperation(&self, owner: i64, plan: &Plan) -> Result<()> {
        let data = serde_json::to_string(plan).map_err(|_| "PLAN_UNAVAILABLE")?;
        if data.len() > 512000 {
            return Err("PLAN_LIMIT".into());
        }
        // Always wrap plan persistence and provenance metadata in a single nestable
        // savepoint so lazy reconciliation (`load_cooperation` / `board.get`) cannot
        // commit an updated plan if metadata persistence fails (`R24-P2-05`).
        let tx = self.savepoint("save_cooperation")?;
        let preexisted: bool = tx
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM native_cooperation WHERE owner=?1)",
                [owner],
                |r| r.get(0),
            )
            .map_err(db_error)?;
        tx.execute("INSERT INTO native_cooperation(owner,data) VALUES(?,json_set(?, '$.open_count', ?)) ON CONFLICT(owner) DO UPDATE SET data=excluded.data",
            params![owner,data,plan.open_count()]).map_err(db_error)?;
        self.record_fleet_artifact_taints(owner, "plan", &taints::TaintSet::public(), preexisted)?;
        tx.commit()?;
        Ok(())
    }

    /// Pure read-only load with in-memory lazy reconciliation (ZERO SQLite writes) for preflight (`R21-P2-06`).
    fn load_cooperation_readonly(&self, owner: i64) -> Result<Option<(Plan, bool)>> {
        let Some(data) = self
            .db
            .query_row(
                "SELECT data FROM native_cooperation WHERE owner=?",
                [owner],
                |r| r.get::<_, String>(0),
            )
            .optional()
            .map_err(db_error)?
        else {
            return Ok(None);
        };
        let mut plan: Plan = serde_json::from_str(&data).map_err(|_| "PLAN_UNAVAILABLE")?;
        let mut changed = false;
        for worker in plan.running() {
            let (message,state,empty,collected):(String,String,bool,bool)=self.db.query_row(
                "SELECT m.public_id,l.state,l.blank,w.collected IS l.id
                 FROM native_workers w JOIN host_threads h ON h.thread=w.child JOIN native_reports l ON l.thread=w.child
                 JOIN host_messages m ON m.line=l.id WHERE w.parent=? AND h.public_id=? ORDER BY l.id DESC LIMIT 1",
                params![owner,worker],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?))).optional().map_err(db_error)?.ok_or("PLAN_WORKER_MISSING")?;
            if state == "live" || (state.is_empty() && !empty && !collected) {
                continue;
            }
            if state == "上次生成意外中断" {
                plan.interrupt(&worker);
            } else {
                // Text is reloaded from this exact line when reviewing, never
                // persisted in a second copy or exposed through status.
                plan.finish(
                    &worker,
                    &message,
                    (state.is_empty() && !empty && collected).then_some(&message),
                )?;
            }
            changed = true;
        }
        Ok(Some((plan, changed)))
    }

    // Fold completed journal entries lazily. A crash after committing the
    // line but before returning its receipt must not replay a paid request.
    pub(super) fn load_cooperation(&self, owner: i64) -> Result<Option<Plan>> {
        let Some((plan, changed)) = self.load_cooperation_readonly(owner)? else {
            return Ok(None);
        };
        if changed {
            self.save_cooperation(owner, &plan)?;
        }
        Ok(Some(plan))
    }

    fn current_plan(&self, owner: i64) -> Result<Plan> {
        self.load_cooperation(owner)?
            .ok_or_else(|| "PLAN_NOT_FOUND".into())
    }

    pub(crate) fn cooperation_status(&self, owner: i64) -> Result<Value> {
        let Some(plan) = self.load_cooperation(owner)? else {
            return Ok(Value::Null);
        };
        let mut status = plan.status();
        if self.db.query_row("SELECT EXISTS(SELECT 1 FROM native_board WHERE owner=? AND json_extract(board,'$.status')='abandoned')",
            [owner],|r|r.get::<_,bool>(0)).map_err(db_error)?{
            status["abandoned"]=json!(true);
            for task in status["tasks"].as_array_mut().ok_or("PLAN_UNAVAILABLE")?.iter_mut().filter(|t|t["accepted"]!=true){
                task["ready"]=json!(false);
                task["runtime_status"]=json!("abandoned");
                task["next_action"]=json!("none");
            }
            return Ok(status);
        }
        if let Some(tasks) = status["tasks"].as_array_mut() {
            for t in tasks
                .iter_mut()
                .filter(|t| t["runtime_status"] == "running")
            {
                if let Some(key) = t["attempts"]
                    .as_array()
                    .and_then(|a| a.last())
                    .and_then(|a| a["worker_id"].as_str())
                {
                    let child = self.host_id(key, false)?;
                    if !self.is_thread_running(child) {
                        t["runtime_status"] = json!("awaiting_collection");
                        t["next_action"] = json!("collect_handback");
                        t["renewal_required"] = json!(false);
                    } else if t["renewal_required"] == true {
                        t["next_action"] = json!("renew_after_confirmation");
                    }
                }
            }
        }
        Ok(status)
    }

    // A native claim consumes an immutable plan attempt and creates its
    // worker in the same transaction. Never reserve a task for a future run.
    pub(crate) fn claim_selection(&self, owner: i64, intent: &str) -> Result<Value> {
        self.check_board_open(owner)?;
        let plan = self.cooperation_status(owner)?;
        let task = plan["tasks"]
            .as_array()
            .and_then(|rows| {
                rows.iter()
                    .find(|r| r["id"] == intent && r["ready"] == true)
            })
            .ok_or("INTENT_NOT_READY")?;
        Ok(
            json!({"plan_id":plan["id"],"plan_task_id":intent,"plan_task_attempt":task["next_attempt"]}),
        )
    }

    pub(crate) fn heartbeat_target(&self, owner: i64, intent: &str) -> Result<Value> {
        self.check_board_open(owner)?;
        let plan = self.cooperation_status(owner)?;
        let task = plan["tasks"]
            .as_array()
            .and_then(|rows| {
                rows.iter().find(|r| {
                    r["id"] == intent
                        && r["runtime_status"] == "running"
                        && r["blocked_by"] == json!([])
                })
            })
            .ok_or("INTENT_NOT_RUNNING")?;
        let attempt = task["attempts"]
            .as_array()
            .and_then(|items| items.last())
            .ok_or("INTENT_CHANGED")?;
        let worker = attempt["worker_id"].as_str().ok_or("INTENT_CHANGED")?;
        if !self
            .workers(Some(owner))?
            .iter()
            .any(|r| r["id"] == worker && r["llm_active"] == true && r["paused"] == false)
        {
            return Err("INTENT_NOT_RUNNING".into());
        }
        Ok(
            json!({"plan_id":plan["id"],"intent_id":intent,"worker_id":worker,"attempt":attempt["number"],
           "heartbeat_at":task["heartbeat_at"],"renewal_required":task["renewal_required"]}),
        )
    }

    pub(crate) fn renew_intent(&self, owner: i64, expected: &Value) -> Result<Value> {
        let intent = expected["intent_id"].as_str().ok_or("INTENT_CHANGED")?;
        let worker = expected["worker_id"].as_str().ok_or("INTENT_CHANGED")?;
        let tx = self.savepoint("renew_intent")?;
        if self.heartbeat_target(owner, intent)? != *expected {
            return Err("INTENT_CHANGED".into());
        }
        let mut plan = self.current_plan(owner)?;
        let at = plan.renew(intent, worker)?;
        self.save_cooperation(owner, &plan)?;
        tx.commit()?;
        Ok(
            json!({"intent_id":intent,"worker_id":worker,"heartbeat_at":at,"status":"claimed","completed":false}),
        )
    }

    pub(crate) fn plan_index(&self, owner: i64, args: &Value) -> Result<Option<&'static str>> {
        self.current_plan(owner)?.index_for(args)
    }
    pub(crate) fn plan_brief(&self, owner: i64, args: &Value) -> Result<String> {
        self.check_board_open(owner)?;
        let mut plan = self.current_plan(owner)?;
        let preview = plan.preview(args)?;
        plan.start(args, "validation-only")?;
        Ok(preview)
    }

    pub(super) fn start_planned(&self, owner: i64, args: &Value, worker: &str) -> Result<()> {
        let mut plan = self.current_plan(owner)?;
        if args["approved_brief"] != plan.preview(args)? {
            return Err("PLAN_CHANGED".into());
        }
        plan.start(args, worker)?;
        self.save_cooperation(owner, &plan)
    }

    pub(crate) fn create_cooperation(&self, owner: i64, args: &Value) -> Result<Value> {
        self.check_board_open(owner)?;
        let plan = Plan::new(args)?;
        let tx = self.savepoint("create_cooperation")?;
        if self.worker_parent(owner)?.is_some() || self.load_cooperation(owner)?.is_some() {
            return Err("PLAN_EXISTS_OR_INVALID_PARENT".into());
        }
        let root = self.host_row(owner)?;
        let run = root["orchestrator_run_id"]
            .as_str()
            .map(str::to_owned)
            .unwrap_or_else(|| Uuid::new_v4().to_string());
        tx.execute("UPDATE host_threads SET metadata=json_set(metadata,'$.orchestrator_run_id',?,'$.agent_role','orchestrator','$.board_mode',json('true')) WHERE thread=?",params![run,owner]).map_err(db_error)?;
        self.save_cooperation(owner, &plan)?;
        let mut board = self.board(owner)?;
        if board.is_null() {
            board = new_board();
        }
        let goals = args["tasks"]
            .as_array()
            .ok_or("INVALID_TASKS")?
            .iter()
            .filter_map(|t| t["goal"].as_str())
            .collect::<Vec<_>>()
            .join(" · ");
        board["goal"] = json!(host_search::utf16_prefix(&goals, 4000));
        board["updated_at"] = json!(Utc::now().to_rfc3339());
        self.project_intents(owner, &mut board)?;
        self.store_board(owner, &board)?;
        tx.commit()?;
        Ok(plan.status())
    }

    pub(crate) fn review_cooperation(&self, owner: i64, args: &Value) -> Result<Value> {
        let tx = self.savepoint("review_cooperation")?;
        self.check_board_open(owner)?;
        let mut plan = self.current_plan(owner)?;
        let (key, message, report) = plan.ready_for_review(args)?;
        let (worker_row, body): (i64, String) = tx
            .query_row(
                "SELECT w.child, l.body FROM native_workers w JOIN host_threads h ON h.thread=w.child
            JOIN lines l ON l.thread=w.child AND l.id=w.collected JOIN host_messages m ON m.line=l.id
            WHERE w.parent=? AND h.public_id=? AND m.public_id=? AND l.user=0 AND l.state=''",
                params![owner, key, message],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()
            .map_err(db_error)?
            .ok_or("NO_COLLECTED_REPORT")?;
        let worker_taints = self.thread_taint_union(worker_row)?;
        *report = Some(visible_report(&body));
        let result = plan.review(args)?;
        self.save_cooperation(owner, &plan)?;
        self.record_fleet_artifact_taints(owner, "plan", &worker_taints, false)?;
        tx.commit()?;
        Ok(result)
    }
    pub(super) fn project_intents(&self, owner: i64, board: &mut Value) -> Result<()> {
        let plan = self.cooperation_status(owner)?;
        let Some(tasks) = plan["tasks"].as_array() else {
            return Ok(());
        };
        let row = self.host_row(owner)?;
        let at = board["updated_at"].clone();
        let provenance = json!({"actor_type":"orchestrator","thread_id":row["id"],"worker_id":null,
            "orchestrator_run_id":row["orchestrator_run_id"],"message_id":null,"tool_name":"cooperation_plan","at":at});
        let intents=tasks.iter().map(|task|{
            let live = task["runtime_status"]=="running";
            let status=if task["accepted"]==true {"done"} else if board["status"]=="abandoned" {"abandoned"} else if live && task["renewal_required"]!=true {"claimed"} else {"open"};
            let worker=task["attempts"].as_array().and_then(|a|a.last()).filter(|_|status=="claimed").map(|a|&a["worker_id"]);
            json!({"id":task["id"],"description":task["goal"],"status":status,"priority":"normal",
                "claimed_by_worker_id":worker,"runtime_status":task["runtime_status"],"next_action":task["next_action"],
                "heartbeat_at":live.then_some(&task["heartbeat_at"]),"claim_expires_at":live.then_some(&task["claim_expires_at"]),
                "renewal_required":live && task["renewal_required"]==true,"parent_fact_ids":[],"result_fact_ids":[],
                "depends_on_intent_ids":task["depends_on"],"created_at":at,"updated_at":at,"provenance":provenance})
        }).collect::<Vec<_>>();
        board["intents"] = json!(intents);
        Ok(())
    }
}
