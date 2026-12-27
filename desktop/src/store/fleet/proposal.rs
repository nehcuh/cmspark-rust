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

impl Store {
    pub(crate) fn propose_tasks(
        &self,
        owner: i64,
        ticket: u64,
        reason: &str,
        tasks: &[String],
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
        self.record_fleet_suggestion(&public, source, tasks)?;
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
                reason,
                json!(tasks).to_string(),
                source.to_mask()
            ],
        )
        .map_err(db_error)?;
        let version = tx.last_insert_rowid();
        tx.commit()?;
        Ok(
            json!({"type":"fleet.suggest","thread_id":public,"proposal_id":key,"version":version,
            "status":"pending","reason":reason,"subtasks":tasks,"private_material":true,
            "derived_suggestion":true,"source_taints":source.to_mask()}),
        )
    }

    pub(crate) fn fleet_proposal(&self, owner: i64) -> Result<Value> {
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
            return Ok(Value::Null);
        };
        if card["status"] == "pending" {
            if !current
                || self.check_board_open(owner).is_err()
                || self.load_cooperation_readonly(owner)?.is_some()
            {
                card["status"] = json!("expired");
            } else {
                card["reason"] = json!(reason);
                card["subtasks"] = serde_json::from_str(&tasks).map_err(|_| CHANGED)?;
                card["private_material"] = json!(true);
                card["derived_suggestion"] = json!(true);
                card["source_taints"] = json!(mask);
            }
        }
        Ok(card)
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
        let mut card = self.fleet_proposal(owner)?;
        if card.is_null() || card["proposal_id"] != proposal || card["version"] != version {
            return Err(CHANGED.into());
        }
        if card["status"] == "pending" {
            let plan = if accept {
                if self.ticket_for(owner).is_some() {
                    return Err("请等当前回答结束后再接收分工。".into());
                }
                let tasks = card["subtasks"]
                    .as_array()
                    .ok_or(CHANGED)?
                    .iter()
                    .enumerate()
                    .map(|(i, goal)| {
                        json!({"id":format!("step{}",i+1),"goal":goal,
                        "criteria":[{"id":"evidence","description":"提供可核对的结果和依据"}]})
                    })
                    .collect::<Vec<_>>();
                let plan = self.create_cooperation(owner, &json!({"tasks":tasks}))?;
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
        let card = db
            .propose_tasks(owner, t, "独立两项", &["车次".into(), "餐食".into()], &mask)
            .unwrap();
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
