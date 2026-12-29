//! Private to the owning conversation. Never copied into chat history, tools,
//! board snapshots or the model's next turn. Replacing an attempt rotates its ID.
use super::{
    briefs::{Answer, Brief, Check, Finding},
    *,
};
use serde::{Deserialize, Serialize};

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

#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct Delivery {
    pub run_id: String,
    pub brief: Brief,
    pub receiver: String,
    pub fingerprint: String,
    pub elapsed_ms: u64,
    pub items: Vec<Item>,
    // One explicit retry can change dispatch without changing the approved brief.
    #[serde(default)]
    pub separated: bool,
}
impl Delivery {
    pub(crate) fn new(brief: Brief, receiver: String, fingerprint: String) -> Self {
        let items = vec![
            Item {
                status: Status::Waiting,
                answer: None,
                check: None,
                evidence: None,
                audit: None,
                error: String::new(),
                elapsed_ms: 0
            };
            brief.docs.len()
        ];
        Self {
            run_id: Uuid::new_v4().to_string(),
            brief,
            receiver,
            fingerprint,
            elapsed_ms: 0,
            items,
            separated: false,
        }
    }
    pub(crate) fn running(&self) -> bool {
        self.items.iter().any(|i| i.status.active())
    }
    pub(crate) fn stop(&mut self, index: Option<usize>) {
        for (id, item) in self.items.iter_mut().enumerate() {
            if item.status.active() && index.is_none_or(|i| i == id) {
                item.status = Status::Stopped;
                item.error = "已停止，可单独补做未完成的步骤。".into();
            }
        }
    }
    pub(crate) fn retry(&mut self) -> Result<()> {
        if self.running() || self.items.iter().all(|i| i.status == Status::Done) {
            return Err(STALE.into());
        }
        self.run_id = Uuid::new_v4().to_string();
        self.separated = false;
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
        if self.brief.mode != "direct"
            || self.items.len() < 2
            || self.running()
            || ids.is_empty()
            || ids.len() > self.items.len()
            || ids.windows(2).any(|w| w[0] >= w[1])
            || !ids.iter().all(|&i| {
                self.items.get(i).is_some_and(|item| {
                    matches!(item.status, Status::Failed | Status::Stopped)
                        && item.answer.is_none()
                        && item.evidence.is_none()
                        && item.check.is_none()
                        && item.audit.is_none()
                })
            })
        {
            return Err(STALE.into());
        }
        self.run_id = Uuid::new_v4().to_string();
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
        json!({"run_id":self.run_id,"brief":self.brief,"receiver":self.receiver,"elapsed_ms":self.elapsed_ms,
               "running":self.running(),"items":self.items,"separated":self.separated})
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
        let run: Delivery = serde_json::from_str(&data).map_err(|_| STALE)?;
        if run.run_id != attempt
            || run.items.len() != run.brief.docs.len()
            || !(1..=4).contains(&run.items.len())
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
            answer: "开启".into(),
            quote: "在这里开启".into(),
        };
        d.items[0].answer = Some(a.clone());
        d.items[0].status = Status::Done;
        d.items[1].answer = Some(Answer {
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
