//! A proposal cannot assert its own trust. Only the manual, nonce-bound
//! approval path calls confirm_fact and complete_board.
use super::*;
use ring::digest::{SHA256, digest};

impl Store {
    pub(super) fn store_board(&self, owner: i64, board: &Value) -> Result<()> {
        if board.to_string().len() > 512000 {
            return Err("BOARD_LIMIT".into());
        }
        let mut data = board.clone();
        if data["status"] == "open" {
            data["intents"] = json!([]);
            if let Some(object) = data.as_object_mut() {
                object.remove("material_check");
                object.remove("run_id");
            }
        }
        let tx = self.savepoint("store_board")?;
        let preexisted: bool = tx
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM native_board WHERE owner=?1)",
                [owner],
                |r| r.get(0),
            )
            .map_err(db_error)?;
        tx.execute("INSERT INTO native_board(owner,board) VALUES(?,?) ON CONFLICT(owner) DO UPDATE SET board=excluded.board",
            params![owner,data.to_string()]).map_err(db_error)?;
        self.record_fleet_artifact_taints(owner, "board", &taints::TaintSet::public(), preexisted)?;
        tx.commit()?;
        Ok(())
    }

    pub(crate) fn check_board_open(&self, owner: i64) -> Result<()> {
        let closed:bool=self.db.query_row("SELECT EXISTS(SELECT 1 FROM native_board WHERE owner=? AND json_extract(board,'$.status')<>'open')",
            [owner],|r|r.get(0)).map_err(db_error)?;
        if closed {
            return Err("BOARD_CLOSED".into());
        }
        Ok(())
    }

    // A personal board may start with just a hint. Its server-assigned
    // hint UUID binds confirmations without creating a synthetic worker.
    pub(super) fn board_run(&self, owner: i64, board: &Value) -> Result<Value> {
        let row = self.host_row(owner)?;
        if row["agent_role"] == "orchestrator" && row["orchestrator_run_id"].is_string() {
            return Ok(row["orchestrator_run_id"].clone());
        }
        let hint = &board["hints"][0];
        if row["agent_role"].is_null()
            && self.worker_parent(owner)?.is_none()
            && hint["provenance"]["actor_type"] == "user"
            && hint["provenance"]["thread_id"] == row["id"]
            && hint["id"]
                .as_str()
                .is_some_and(|id| Uuid::parse_str(id).is_ok())
        {
            return Ok(hint["id"].clone());
        }
        Err("BOARD_NOT_OWNED".into())
    }

    pub(crate) fn board_revision(&self, owner: i64, board: &Value) -> String {
        hex::encode(digest(&SHA256, json!([owner, board]).to_string().as_bytes()).as_ref())
    }

    pub(crate) fn abandon_board(&self, owner: i64, expected: &str) -> Result<Value> {
        let tx = self.savepoint("abandon_board")?;
        self.ensure_parent_removable(owner)?;
        if self.ticket_for(owner).is_some() {
            return Err("BOARD_PENDING".into());
        }
        let mut board = self.board(owner)?;
        if board["status"] != "open" {
            return Err("BOARD_NOT_OPEN".into());
        }
        if self.board_revision(owner, &board) != expected {
            return Err("BOARD_CHANGED".into());
        }
        let now = Utc::now().to_rfc3339();
        board["status"] = json!("abandoned");
        board["abandoned_by"] = self.provenance(owner, "board.stop", &now)?;
        board["abandoned_at"] = json!(now);
        board["updated_at"] = json!(now);
        for intent in board["intents"].as_array_mut().ok_or("INVALID_BOARD")? {
            if intent["status"] != "done" {
                intent["status"] = json!("abandoned");
                intent["runtime_status"] = json!("abandoned");
                intent["next_action"] = json!("none");
                intent["claimed_by_worker_id"] = Value::Null;
                intent["heartbeat_at"] = Value::Null;
                intent["claim_expires_at"] = Value::Null;
                intent["renewal_required"] = json!(false);
            }
        }
        self.store_board(owner, &board)?;
        let after = self.board(owner)?;
        tx.commit()?;
        Ok(after)
    }

    fn provenance(&self, owner: i64, tool: &str, at: &str) -> Result<Value> {
        let row = self.host_row(owner)?;
        let run = self.board_run(owner, &self.board(owner)?)?;
        Ok(
            json!({"actor_type":"user","thread_id":row["id"],"worker_id":null,
            "orchestrator_run_id":run,"message_id":null,"tool_name":tool,"at":at}),
        )
    }

    // The reviewed claims and goal must survive the approval round trip.
    // A hint, competing confirmation or task mutation expires the proposal.
    pub(crate) fn board_proposal(&self, owner: i64, params: &Value, close: bool) -> Result<Value> {
        let board = self.board(owner)?;
        if board["status"] != "open" || self.worker_parent(owner)?.is_some() {
            return Err("BOARD_NOT_OPEN".into());
        }
        self.board_run(owner, &board)?;
        let version = self.board_revision(owner, &board);
        let mut review = json!({"goal":board["goal"],"version":version});
        if close {
            if let Some(check) = board.get("material_check") {
                match check["status"].as_str() {
                    Some("materials_complete") if params["empty_complete"] != true => (),
                    Some("stale_input") => {
                        return Err("原件或选择已变化，请重新确认核对范围。".into());
                    }
                    Some("conflict") => {
                        return Err("同一验收项同时有通过和失败记录，请先核对冲突。".into());
                    }
                    Some("version_mismatch") => {
                        return Err("测试版本与目标版本不符，不能结项。".into());
                    }
                    _ => return Err("请先补齐目标版本的测试依据，不能空白结项。".into()),
                }
                if params.get("goal_summary").is_some()
                    || params
                        .get("residual_risks")
                        .is_some_and(|v| v.as_array().is_none_or(|list| !list.is_empty()))
                {
                    return Err("材料核对结项只采用原件逐项比对结果。请移除自拟总结和风险结论，使用空参数申请结项。".into());
                }
                review["material_check"] = check.clone();
                self.label_coverage_sources(&mut review["material_check"])?;
            }
            review["delegated_goals"] = board["delegated_goals"].clone();
            if board["goal"].as_str().is_none_or(|s| s.trim().is_empty()) {
                let supplied = params["goal_summary"]
                    .as_str()
                    .filter(|g| !g.trim().is_empty())
                    .ok_or("BOARD_GOAL_REQUIRED")?;
                review["goal"] = json!(supplied);
            }
            if board["intents"]
                .as_array()
                .is_none_or(|list| list.iter().any(|t| t["status"] != "done"))
                || self
                    .workers(Some(owner))?
                    .iter()
                    .any(|w| w["llm_active"] == true)
            {
                return Err("BOARD_PENDING".into());
            }
            // Called once for the preview and again inside complete_board's
            // transaction. Even an explicit empty completion cannot reuse a
            // changed source or a superseded summary.
            self.check_completion_reports(owner)?;
            if params
                .get("empty_complete")
                .is_some_and(|v| !v.is_boolean())
            {
                return Err("INVALID_BOARD".into());
            }
            let ids = match params.get("supporting_fact_ids") {
                Some(v) => v
                    .as_array()
                    .filter(|l| l.len() <= 16)
                    .ok_or("INVALID_BOARD")?
                    .as_slice(),
                None => &[],
            };
            if params["empty_complete"] == true {
                if !ids.is_empty()
                    || params["empty_complete_reason"]
                        .as_str()
                        .is_none_or(|s| s.trim().is_empty())
                {
                    return Err("BOARD_EMPTY_COMPLETE_REASON".into());
                }
            } else {
                if (ids.is_empty() && review.get("material_check").is_none())
                    || params.get("empty_complete_reason").is_some()
                {
                    return Err("BOARD_SUPPORTING_FACTS_REQUIRED".into());
                }
                let mut claims = serde_json::Map::new();
                let host = self.public_id(owner)?;
                for id in ids {
                    let key = id.as_str().ok_or("INVALID_FACT")?;
                    let fact = board["facts"]
                        .as_array()
                        .and_then(|facts| {
                            facts.iter().find(|f| {
                                f["id"] == key
                                    && f["trust"] == "user_confirmed"
                                    && f["provenance"]["thread_id"] == host
                            })
                        })
                        .ok_or("BOARD_UNVERIFIED_FACT")?;
                    if claims
                        .insert(key.to_owned(), fact["claim"].clone())
                        .is_some()
                    {
                        return Err("DUPLICATE_FACT".into());
                    }
                }
                review["user_confirmed"] = Value::Object(claims);
            }
        }
        Ok(review)
    }

    pub(crate) fn confirm_fact(&self, owner: i64, args: &Value) -> Result<String> {
        if args["record_fact"] != true {
            return Err("INVALID_FACT".into());
        }
        let claim = args["question"]
            .as_str()
            .filter(|q| !q.trim().is_empty() && q.encode_utf16().count() <= 2000)
            .ok_or("INVALID_FACT")?;
        let tx = self.savepoint("confirm_fact")?;
        if args["reviewed_board"] != self.board_proposal(owner, args, false)? {
            return Err("BOARD_CHANGED".into());
        }
        let mut board = self.board(owner)?;
        let facts = board["facts"]
            .as_array_mut()
            .filter(|a| a.len() < 200)
            .ok_or("BOARD_LIMIT")?;
        let now = Utc::now().to_rfc3339();
        let id = Uuid::new_v4().to_string();
        facts.push(
            json!({"id":id,"claim":claim,"trust":"user_confirmed","tags":[],"related_intent_ids":[],
            "evidence":[],"created_at":now,"provenance":self.provenance(owner,"ask_user",&now)?}),
        );
        board["updated_at"] = json!(now);
        self.store_board(owner, &board)?;
        tx.commit()?;
        Ok(id)
    }
    pub(crate) fn complete_board(&self, owner: i64, args: &Value) -> Result<Value> {
        let tx = self.savepoint("complete_board")?;
        if args["reviewed_board"] != self.board_proposal(owner, args, true)? {
            return Err("BOARD_CHANGED".into());
        }
        let mut board = self.board(owner)?;
        let now = Utc::now().to_rfc3339();
        board["status"] = json!("completed");
        board["completed_by"] = self.provenance(owner, "board_complete", &now)?;
        board["completed_at"] = json!(now);
        board["updated_at"] = json!(now);
        board["completion"] = json!({"supporting_fact_ids":args["supporting_fact_ids"],"residual_risks":args["residual_risks"],
            "goal_summary":args["goal_summary"],"empty_complete":args["empty_complete"]==true,"empty_complete_reason":args["empty_complete_reason"]});
        if let Some(check) = board.get("material_check") {
            let target = check["target"].as_str().ok_or("BOARD_CHANGED")?;
            let count = check["covered"].as_array().ok_or("BOARD_CHANGED")?.len();
            board["completion"]["goal_summary"] = json!(format!(
                "目标 {target} 的 {count} 项验收均有通过记录。发布仍需人工决定。"
            ));
        }
        self.store_board(owner, &board)?;
        tx.commit()?;
        Ok(json!({"status":"completed","completed_at":now,"completion":board["completion"]}))
    }
}
