//! A submission can outlive the Chrome connection and the approval UI.
//! Reserve it durably before starting a process. An interrupted reservation
//! means unknown, never "not sent". No prompts, outputs or agent IDs here.
use super::*;
use uuid::Uuid;

pub(super) fn init(db: &Connection) -> Result<()> {
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS acp_submissions(
            seq INTEGER PRIMARY KEY,
            submission TEXT NOT NULL UNIQUE,
            thread INTEGER NOT NULL REFERENCES threads(id) ON DELETE CASCADE,
            outcome TEXT NOT NULL DEFAULT 'unknown'
                CHECK(outcome IN ('unknown','completed','failed','stopped'))
        );
        CREATE INDEX IF NOT EXISTS acp_thread_seq ON acp_submissions(thread,seq);",
    )
    .map_err(db_error)
}

impl Store {
    pub(crate) fn acp_dispatched(&self, id: Uuid) -> Result<bool> {
        self.with_nonblocking_busy_timeout_ref(|s| {
            s.db.query_row(
                "SELECT EXISTS(SELECT 1 FROM acp_submissions WHERE submission=?1)",
                [id.to_string()],
                |row| row.get(0),
            )
            .map_err(db_error)
        })
    }

    pub(crate) fn reserve_acp(&self, thread: i64, id: Uuid) -> Result<bool> {
        self.with_nonblocking_busy_timeout_ref(|s| {
            s.db.execute(
                "INSERT INTO acp_submissions(thread,submission) VALUES(?1,?2)
                 ON CONFLICT(submission) DO NOTHING",
                params![thread, id.to_string()],
            )
            .map(|n| n == 1)
            .map_err(db_error)
        })
    }

    pub(crate) fn settle_acp(&self, thread: i64, id: Uuid, outcome: &str) -> Result<()> {
        self.with_nonblocking_busy_timeout_ref(|s| {
            s.db.execute("UPDATE acp_submissions SET outcome=?3 WHERE thread=?1 AND submission=?2 AND outcome='unknown'",
                params![thread,id.to_string(),outcome]).map(|_| ()).map_err(db_error)
        })
    }

    pub(crate) fn acp_receipts(&self, thread: i64) -> Result<Vec<Value>> {
        self.with_nonblocking_busy_timeout_ref(|s| {
            let mut q = s.db.prepare("SELECT submission,outcome FROM acp_submissions WHERE thread=? ORDER BY seq DESC LIMIT 64").map_err(db_error)?;
            q.query_map([thread],|r| Ok(json!({"submission_id":r.get::<_, String>(0)?, "turn_outcome":r.get::<_, String>(1)?})))
                .map_err(db_error)?.collect::<rusqlite::Result<Vec<_>>>().map_err(db_error)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reconnect_and_restart_cannot_replay_or_move_an_approved_turn() {
        let dir = private_test_dir();
        let id = Uuid::new_v4();
        let second = Uuid::new_v4();
        let a = {
            let db = Store::open(dir.path()).unwrap();
            assert!(!db.acp_dispatched(id).unwrap());
            db.host_create(&json!({"id":"acp-test-a","alias":"A"}))
                .unwrap();
            let row = db.host_id("acp-test-a", false).unwrap();
            assert!(db.reserve_acp(row, id).unwrap());
            assert!(!db.reserve_acp(row, id).unwrap());
            row
        };
        let db = Store::open(dir.path()).unwrap();
        assert!(db.acp_dispatched(id).unwrap());
        assert_eq!(db.acp_receipts(a).unwrap()[0]["turn_outcome"], "unknown");
        db.host_create(&json!({"id":"acp-test-b","alias":"B"}))
            .unwrap();
        let b = db.host_id("acp-test-b", false).unwrap();
        assert_ne!(a, b);
        assert!(!db.reserve_acp(b, id).unwrap());
        db.settle_acp(b, id, "completed").unwrap();
        assert!(db.acp_receipts(b).unwrap().is_empty());
        assert_eq!(db.acp_receipts(a).unwrap()[0]["turn_outcome"], "unknown");
        assert!(db.reserve_acp(a, second).unwrap());
        db.settle_acp(a, second, "completed").unwrap();
        db.settle_acp(a, second, "failed").unwrap();
        let receipts = db.acp_receipts(a).unwrap();
        assert_eq!(
            receipts[0],
            json!({"submission_id":second.to_string(),"turn_outcome":"completed"})
        );
        assert_eq!(receipts[1]["submission_id"], id.to_string());
        assert!(db.reserve_acp(b, Uuid::new_v4()).unwrap());
        db.db
            .execute("DELETE FROM threads WHERE id=?", [b])
            .unwrap();
        assert!(db.acp_receipts(b).unwrap().is_empty());
        assert!(db.acp_dispatched(id).unwrap());
    }
}
