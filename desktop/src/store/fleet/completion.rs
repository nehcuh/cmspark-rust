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
        data["intents"] = json!([]); // Projected from the one plan on read.
        self.db.execute("INSERT INTO native_board(owner,board) VALUES(?,?) ON CONFLICT(owner) DO UPDATE SET board=excluded.board",
            params![owner,data.to_string()]).map_err(db_error)?;
        Ok(())
    }

    pub(super) fn check_board_open(&self, owner: i64) -> Result<()> {
        let closed:bool=self.db.query_row("SELECT EXISTS(SELECT 1 FROM native_board WHERE owner=? AND json_extract(board,'$.status')<>'open')",
            [owner],|r|r.get(0)).map_err(db_error)?;
        if closed {
            return Err("BOARD_CLOSED".into());
        }
        Ok(())
    }

    fn provenance(&self, owner: i64, tool: &str, at: &str) -> Result<Value> {
        let row = self.host_row(owner)?;
        if row["agent_role"] != "orchestrator" || row["orchestrator_run_id"].as_str().is_none() {
            return Err("BOARD_NOT_OWNED".into());
        }
        Ok(
            json!({"actor_type":"user","thread_id":row["id"],"worker_id":null,
            "orchestrator_run_id":row["orchestrator_run_id"],"message_id":null,"tool_name":tool,"at":at}),
        )
    }

    // The reviewed claims and goal must survive the approval round trip.
    // A hint, competing confirmation or task mutation expires the proposal.
    pub(crate) fn board_proposal(&self, owner: i64, params: &Value, close: bool) -> Result<Value> {
        let board = self.board(owner)?;
        if board["status"] != "open" || self.worker_parent(owner)?.is_some() {
            return Err("BOARD_NOT_OPEN".into());
        }
        // A hint alone is not an active orchestration run. Never present
        // a write confirmation that cannot have valid provenance.
        let row = self.host_row(owner)?;
        if row["agent_role"] != "orchestrator" || row["orchestrator_run_id"].as_str().is_none() {
            return Err("BOARD_NOT_OWNED".into());
        }
        let version = hex::encode(digest(&SHA256, board.to_string().as_bytes()).as_ref());
        let mut review = json!({"goal":board["goal"],"version":version});
        if close {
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
                if ids.is_empty() || params.get("empty_complete_reason").is_some() {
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
        let tx = self.db.unchecked_transaction().map_err(db_error)?;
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
        tx.commit().map_err(db_error)?;
        Ok(id)
    }
    pub(crate) fn complete_board(&self, owner: i64, args: &Value) -> Result<Value> {
        let tx = self.db.unchecked_transaction().map_err(db_error)?;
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
        self.store_board(owner, &board)?;
        tx.commit().map_err(db_error)?;
        Ok(json!({"status":"completed","completed_at":now,"completion":board["completion"]}))
    }
}
