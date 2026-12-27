//! A follow-up is a user-selected view of local worker receipts. Waiting
//! never starts a new model turn. A summary cannot grade or collect evidence.
use super::*;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

const STALE: &str = "子任务已变化，请核对当前进度后再选择。";
#[derive(Default, Serialize, Deserialize, Clone)]
struct Choice {
    version: String,
    mode: String,
    members: Vec<i64>,
    selected: BTreeSet<i64>,
    seen: BTreeSet<i64>,
}
struct Item {
    row: i64,
    id: String,
    name: String,
    message: Option<String>,
    line: i64,
    state: String,
}
struct Review {
    owner: i64,
    rows: Vec<Item>,
    decision: Choice,
}
impl Review {
    fn read(db: &Store, owner: i64) -> Result<Self> {
        let mut query=db.db.prepare("SELECT w.child,h.public_id,w.label,m.public_id,r.id,
            CASE WHEN r.state='live' THEN 'pending' WHEN r.state='' AND NOT r.blank THEN 'complete' ELSE 'interrupted' END
            FROM native_workers w JOIN host_threads h ON h.thread=w.child
            JOIN host_threads p ON p.thread=w.parent AND json_extract(p.metadata,'$.orchestrator_run_id')=w.run
            JOIN native_reports r ON r.id=(SELECT max(id) FROM lines WHERE thread=w.child AND user=0)
            LEFT JOIN host_messages m ON m.line=r.id AND m.thread=w.child
            WHERE w.parent=? AND w.released IS NULL ORDER BY w.child LIMIT 129").map_err(db_error)?;
        let rows = query
            .query_map([owner], |r| {
                Ok(Item {
                    row: r.get(0)?,
                    id: r.get(1)?,
                    name: r.get(2)?,
                    message: r.get(3)?,
                    line: r.get(4)?,
                    state: r.get(5)?,
                })
            })
            .map_err(db_error)?
            .collect::<rusqlite::Result<Vec<_>>>()
            .map_err(db_error)?;
        if rows.len() > 128 {
            return Err(STALE.into());
        }
        let raw: Option<String> = db
            .db
            .query_row(
                "SELECT choice FROM native_followup WHERE owner=?",
                [owner],
                |r| r.get(0),
            )
            .optional()
            .map_err(db_error)?;
        let mut decision = raw
            .map(|s| serde_json::from_str::<Choice>(&s).map_err(|_| STALE))
            .transpose()?
            .unwrap_or_default();
        let members = rows.iter().map(|r| r.row).collect::<Vec<_>>();
        if members != decision.members {
            // Removing an existing member must not opt the user back in.
            // A new worker, however, is a different review.
            if decision.mode == "stop" && members.iter().all(|id| decision.members.contains(id)) {
                decision.members = members;
                decision
                    .selected
                    .retain(|line| rows.iter().any(|r| r.line == *line));
                decision
                    .seen
                    .retain(|line| rows.iter().any(|r| r.line == *line));
            } else {
                decision = Choice {
                    members,
                    ..Default::default()
                };
            }
        }
        Ok(Self {
            owner,
            rows,
            decision,
        })
    }
    fn settled(&self) -> BTreeSet<i64> {
        self.rows
            .iter()
            .filter(|r| r.state != "pending")
            .map(|r| r.line)
            .collect()
    }
    fn phase(&self, ready: &BTreeSet<i64>) -> &'static str {
        match self.decision.mode.as_str() {
            "stop" => "stopped",
            "partial" if ready != &self.decision.seen => "merge",
            "partial" if ready.len() == self.rows.len() && &self.decision.selected == ready => {
                "ready"
            }
            "partial" => "tracking",
            "wait" if ready.len() == self.rows.len() => "ready",
            "wait" => "wait",
            _ => "choose",
        }
    }
    fn save(&mut self, db: &Store, action: &str, ready: &BTreeSet<i64>) -> Result<()> {
        let phase = self.phase(ready);
        let d = &mut self.decision;
        match action {
            "stop" if !matches!(phase, "ready" | "stopped") => d.mode = "stop".into(),
            "wait" if phase == "choose" => d.mode = "wait".into(),
            "summarize" if matches!(phase, "choose" | "wait") && ready.len() < self.rows.len() => {
                d.mode = "partial".into();
                d.selected = ready.clone();
            }
            "merge" if phase == "merge" || (phase == "tracking" && &d.selected != ready) => {
                d.selected = ready.clone()
            }
            "claim" => {}
            "dismiss" if phase == "merge" => {}
            _ => return Err(STALE.into()),
        }
        if action != "claim" {
            d.seen = ready.clone();
        }
        d.version = Uuid::new_v4().to_string();
        let choice = serde_json::to_string(d).map_err(|_| STALE)?;
        db.db.execute("INSERT INTO native_followup(owner,choice) VALUES(?,?) ON CONFLICT(owner) DO UPDATE SET choice=excluded.choice",params![self.owner,choice]).map_err(db_error)?;
        Ok(())
    }
    fn report(&self, db: &Store, ready: &BTreeSet<i64>) -> Result<Vec<Value>> {
        let selected = if self.decision.mode == "wait" && ready.len() == self.rows.len() {
            ready
        } else {
            &self.decision.selected
        };
        let mut query=db.db.prepare("SELECT body FROM native_reports WHERE thread=? AND id=? AND state='' AND NOT blank").map_err(db_error)?;
        let mut budget = 12000;
        let mut rows = Vec::new();
        for row in self
            .rows
            .iter()
            .filter(|r| selected.contains(&r.line) && ready.contains(&r.line))
        {
            let mut item = json!({"worker_id":row.id,"message_id":row.message,"label":visible_report(&row.name),"state":row.state,"trust":"llm_asserted"});
            if row.state == "complete" && row.message.is_some() {
                if budget > 0 {
                    let body: String = query
                        .query_row(params![row.row, row.line], |r| r.get(0))
                        .map_err(db_error)?;
                    let text = visible_report(&body);
                    let excerpt = host_search::utf16_prefix(&text, 450.min(budget));
                    budget -= excerpt.encode_utf16().count();
                    item["excerpt"] = json!(excerpt);
                    item["truncated"] = json!(excerpt.len() < text.len());
                } else {
                    item["truncated"] = json!(true);
                }
            }
            rows.push(item);
        }
        Ok(rows)
    }
}

impl Store {
    // The caller signs offers for one authenticated connection and composer
    // revision. Rebuild and check the exact same membership and terminal state
    // inside the transaction which records the user's decision.
    pub(crate) fn followup(
        &self,
        public: &str,
        sign: impl Fn(&Value) -> String,
        choice: Option<(&str, &str)>,
    ) -> Result<Value> {
        let owner = self.host_id(public, false)?;
        let tx = self.db.unchecked_transaction().map_err(db_error)?;
        let mut review = Review::read(self, owner)?;
        let board = self.board(owner)?;
        if review.rows.is_empty() || board["status"] != "open" {
            return if choice.is_some() {
                Err(STALE.into())
            } else {
                Ok(Value::Null)
            };
        }
        let run = board["run_id"].as_str().ok_or(STALE)?;
        let ready = review.settled();
        let pending = review.rows.len() - ready.len();
        // Count releases within the specific run. A new delivery can have the
        // same labels and the same number of workers, never the same offers.
        let epoch: (i64, i64) = self
            .db
            .query_row(
                "SELECT count(*),count(released) FROM native_workers WHERE parent=? AND run=?",
                params![owner, run],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .map_err(db_error)?;
        let token = |r: &Review, scope: &str| {
            sign(&json!([
                public, owner, run, scope, r.decision, ready, epoch
            ]))
        };
        if let Some((action, key)) = choice {
            if key
                != token(
                    &review,
                    match action {
                        "stop" => "control",
                        "claim" => "claim",
                        _ => "choice",
                    },
                )
            {
                return Err(STALE.into());
            }
            review.save(self, action, &ready)?;
        }
        let phase = review.phase(&ready);
        let mut view = json!({"phase":phase,"pending":pending,"total":review.rows.len()});
        view["claim_id"] = json!(token(&review, "claim"));
        let held = if phase == "tracking" {
            ready.difference(&review.decision.selected).count()
        } else {
            0
        };
        if held > 0 {
            view["deferred"] = json!(held);
        }
        if !matches!(phase, "stopped" | "ready") {
            view["control_id"] = json!(token(&review, "control"));
            if phase != "tracking" || held > 0 {
                view["offer_id"] = json!(token(&review, "choice"));
            }
        }
        if phase != "choose" && phase != "wait" {
            view["receipts"] = json!(review.report(self, &ready)?);
        }
        tx.commit().map_err(db_error)?;
        Ok(view)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn choose(db: &Store, action: &str, key: &str) -> Result<Value> {
        db.followup("root", |v| v.to_string(), Some((action, key)))
    }
    fn view(db: &Store) -> Value {
        db.followup("root", |v| v.to_string(), None).unwrap()
    }
    fn start(db: &mut Store) -> (i64, Dispatch, Dispatch) {
        db.host_create(&json!({"id":"root"})).unwrap();
        let parent = db.host_id("root", false).unwrap();
        db.host_begin(parent, "整理", None, None).unwrap();
        let first = db.start_worker(parent, "编写", "检查", "核对 A").unwrap();
        let second = db.start_worker(parent, "校读", "主审", "核对 B").unwrap();
        db.stop_thread(parent).unwrap();
        db.delta(first.request.ticket, "草稿 password=confidential");
        db.finish(first.request.ticket, Ok(())).unwrap();
        (parent, first, second)
    }
    #[test]
    fn releasing_an_interrupted_worker_preserves_the_stopped_report() {
        let mut db = Store::memory();
        let (owner, _, b) = start(&mut db);
        let offer = view(&db);
        let partial = choose(&db, "summarize", offer["offer_id"].as_str().unwrap()).unwrap();
        choose(&db, "stop", partial["control_id"].as_str().unwrap()).unwrap();
        let row = db.host_id(&b.id, false).unwrap();
        db.stop_thread(row).unwrap();
        db.release_worker(owner, &b.id).unwrap();
        let stopped = view(&db);
        assert_eq!(stopped["phase"], "stopped");
        assert_eq!(stopped["receipts"], partial["receipts"]);
        assert_eq!(stopped["receipts"].as_array().unwrap().len(), 1);
    }
    #[test]
    fn stopping_survives_release_of_a_completed_worker() {
        let mut db = Store::memory();
        let (owner, a, _) = start(&mut db);
        let offer = view(&db);
        let waiting = choose(&db, "wait", offer["offer_id"].as_str().unwrap()).unwrap();
        choose(&db, "stop", waiting["control_id"].as_str().unwrap()).unwrap();
        db.worker_report(owner, &a.id, 0, 200).unwrap();
        db.release_worker(owner, &a.id).unwrap();
        assert_eq!(view(&db)["phase"], "stopped");
    }
    #[test]
    fn partial_summary_needs_new_consent_for_late_work_and_never_marks_reports_collected() {
        let mut db = Store::memory();
        let (owner, a, b) = start(&mut db);
        let first = view(&db);
        assert_eq!(first["pending"], 1);
        assert!(first.get("receipts").is_none());
        let token = first["offer_id"].as_str().unwrap();
        assert!(choose(&db, "stop", token).is_err());
        let partial = choose(&db, "summarize", token).unwrap();
        assert_eq!(partial["phase"], "tracking");
        assert_eq!(partial["receipts"][0]["worker_id"], a.id);
        assert!(!partial.to_string().contains("confidential"));
        assert!(db.release_worker(owner, &a.id).is_err());
        assert!(choose(&db, "summarize", token).is_err());
        db.delta(b.request.ticket, "新的结论");
        db.finish(b.request.ticket, Ok(())).unwrap();
        let offered = view(&db);
        assert_eq!(offered["phase"], "merge");
        assert!(!offered.to_string().contains("新的结论"));
        let final_view = choose(&db, "merge", offered["offer_id"].as_str().unwrap()).unwrap();
        assert_eq!(final_view["phase"], "ready");
        assert_eq!(final_view["receipts"][1]["excerpt"], "新的结论");
        assert!(db.release_worker(owner, &b.id).is_err());
    }
    #[test]
    fn wait_does_not_restart_after_interruption_and_stale_control_cannot_change_the_view() {
        let dir = private_test_dir();
        let mut db = Store::open(dir.path()).unwrap();
        let (_, _, b) = start(&mut db);
        let before = view(&db);
        let waiting = choose(&db, "wait", before["offer_id"].as_str().unwrap()).unwrap();
        assert_eq!(waiting["phase"], "wait");
        assert!(choose(&db, "stop", before["control_id"].as_str().unwrap()).is_err());
        let row = db.host_id(&b.id, false).unwrap();
        db.stop_thread(row).unwrap();
        drop(db);
        let db = Store::open(dir.path()).unwrap();
        let result = view(&db);
        assert_eq!(result["phase"], "ready");
        assert_eq!(result["receipts"][1]["state"], "interrupted");
        assert!(result["receipts"][1].get("excerpt").is_none());
        assert!(db.ticket_for(row).is_none());
        assert!(choose(&db, "stop", waiting["control_id"].as_str().unwrap()).is_err());
    }
}
