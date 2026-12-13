//! Selection indices are server-issued. A panel can narrow its reviewed set,
//! never add a thread, substitute excerpts or reuse another peer's approval.
use super::*;
use std::collections::BTreeSet;
use uuid::Uuid;

const EXPIRED: &str = "选择已过期，请重新统计后再确认。";
const PAGE: usize = 15;
struct Row {
    row: i64,
    indexed: bool,
    seal: String,
    lease: u64,
}
pub(in crate::host::manage) struct Review {
    id: String,
    created: Instant,
    epoch: Epoch,
    rows: Vec<Row>,
    omit: BTreeSet<usize>,
    filter: String,
    thread: Value,
    model: Option<String>,
    craft: bool,
    excerpts: usize,
}
fn model_key(w: &Workspace, peer: u64) -> Option<String> {
    let grant = &w.host.digests;
    if !grant.peers.contains(&peer) {
        return None;
    }
    grant
        .permit
        .as_ref()
        .map(|(endpoint, model)| fingerprint(&json!([endpoint.base(), model])))
}
fn filter(m: &Value) -> Value {
    json!([m["type"], m["thread_id"], m["message_count"], m["exclude"]])
}

impl Review {
    pub(super) fn create(
        w: &Workspace,
        peer: u64,
        m: &Value,
        epoch: Epoch,
        sources: &[Source],
    ) -> Result<Self> {
        let craft = m["type"] == "skill.craft";
        let mut rows = Vec::new();
        let mut excerpts = 0;
        for s in sources {
            if craft {
                excerpts += serde_json::from_str::<Vec<Value>>(&s.text)
                    .map_err(|_| CHANGED)?
                    .len();
            }
            rows.push(Row {
                row: s.row,
                indexed: s.indexed,
                seal: s.seal.clone(),
                lease: w.host.browser.revision(&s.public).ok_or(CHANGED)?,
            });
        }
        Ok(Self {
            id: Uuid::new_v4().to_string(),
            created: Instant::now(),
            epoch,
            rows,
            omit: Default::default(),
            filter: fingerprint(&filter(m)),
            thread: m["thread_id"].clone(),
            model: model_key(w, peer),
            craft,
            excerpts,
        })
    }
    fn key(&self) -> String {
        let mut seals = self
            .rows
            .iter()
            .enumerate()
            .filter_map(|(i, r)| (!self.omit.contains(&i)).then_some(&r.seal))
            .collect::<Vec<_>>();
        if !self.craft {
            seals.sort_unstable();
        }
        fingerprint(&json!(["draft-v2", self.craft, self.model, seals]))
    }
    fn check(&self, db: &Store, m: &Value) -> Result<()> {
        if self.created.elapsed() > Duration::from_secs(300)
            || db.draft_epoch()? != self.epoch
            || m.get("count_id").is_some_and(|v| v != &self.id)
        {
            return Err(EXPIRED.into());
        }
        Ok(())
    }
    pub(super) fn update(&mut self, db: &Store, m: &Value) -> Result<Value> {
        self.check(db, m)?;
        if self.craft || m["count_id"] != self.id {
            return Err(CHANGED.into());
        }
        let page = m["page"]
            .as_u64()
            .and_then(|n| usize::try_from(n).ok())
            .filter(|n| *n < self.rows.len().div_ceil(PAGE))
            .ok_or(CHANGED)?;
        let mut omit = BTreeSet::new();
        for v in m["omit"]
            .as_array()
            .filter(|o| o.len() <= self.rows.len())
            .ok_or(CHANGED)?
        {
            let i = v
                .as_u64()
                .and_then(|n| usize::try_from(n).ok())
                .filter(|i| *i < self.rows.len())
                .ok_or(CHANGED)?;
            if !omit.insert(i) {
                return Err(CHANGED.into());
            }
        }
        self.omit = omit;
        self.id = Uuid::new_v4().to_string();
        self.response(db, page)
    }
    pub(super) fn response(&self, db: &Store, page: usize) -> Result<Value> {
        let seen = db.draft_seen(&self.key())?;
        let selected = self.rows.len() - self.omit.len();
        let batches = if self.craft {
            selected
        } else {
            selected.div_ceil(25)
        };
        let calls = tree::count(batches, !self.craft);
        let mut data = json!({"type":if self.craft {"skill.craft_count"}else{"pack.distill_all_count"},
            "count_id":self.id,"estimated_calls":calls,"output_tokens":calls*tree::OUTPUT_TOKENS as usize,"duplicate":seen});
        if self.craft {
            data["thread_id"] = self.thread.clone();
            data["excerpts"] = json!(self.excerpts);
        } else {
            let rows = self
                .rows
                .iter()
                .enumerate()
                .skip(page * PAGE)
                .take(PAGE)
                .map(|(i, r)| {
                    Ok(json!({"index":i,"title":db.draft_title(r.row)?,"indexed":r.indexed}))
                })
                .collect::<Result<Vec<_>>>()?;
            data["capped"] = json!(false);
            data["page"] = json!(page);
            data["pages"] = json!(self.rows.len().div_ceil(PAGE));
            data["items"] = json!(rows);
            data["omit"] = json!(self.omit);
            data["eligible"] = json!(self.rows.len());
            data["selected"] = json!(selected);
            data["with_digest"] = json!(
                self.rows
                    .iter()
                    .enumerate()
                    .filter(|(i, r)| r.indexed && !self.omit.contains(i))
                    .count()
            );
        }
        Ok(data)
    }

    pub(super) fn confirm(
        &self,
        w: &Workspace,
        peer: u64,
        m: &Value,
        sources: &mut Vec<Source>,
    ) -> Result<String> {
        let db = w.local.as_ref().ok_or(CHANGED)?;
        self.check(db, m)?;
        if self.model.is_none()
            || self.model != model_key(w, peer)
            || fingerprint(&filter(m)) != self.filter
            || self.rows.len() != sources.len()
            || self.omit.len() == sources.len()
            || (m.get("count_id").is_none()
                && (!self.omit.is_empty()
                    || self.rows.len() > 200
                    || self.craft && self.rows.len() > 1))
            || !self.rows.iter().zip(sources.iter()).all(|(r, s)| {
                s.seal == r.seal && w.host.browser.revision(&s.public) == Some(r.lease)
            })
        {
            return Err(EXPIRED.into());
        }
        if !self.craft && sources.len() - self.omit.len() < 2 {
            return Err("至少选择两条对话，或改从当前对话归纳。".into());
        }
        let key = self.key();
        if db.draft_seen(&key)? && (m["repeat"] != true || m["count_id"] != self.id) {
            return Err("已归纳过相同内容，请重新核对并确认再次生成。".into());
        }
        let mut index = 0;
        sources.retain(|_| {
            let keep = !self.omit.contains(&index);
            index += 1;
            keep
        });
        Ok(key)
    }
}
