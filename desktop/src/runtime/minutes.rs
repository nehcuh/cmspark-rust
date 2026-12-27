//! Exact-scope resume for minutes generated from an explicitly saved transcript.
use super::{MinutesSource, MinutesTemplate, Model, Result, Store, model};
use crate::store::taints::Receiver;
use ring::digest::{SHA256, digest};

pub(super) struct Draft {
    binding: String,
    stale: bool,
    pub(super) prefix: Vec<String>,
}

impl MinutesSource {
    fn binding(&self, db: &Store, id: u64, model: &Model) -> Result<String> {
        let receiver = Receiver::from_endpoint(&model.endpoint, &model.name);
        let bytes = serde_json::to_vec(&(
            "minutes-v1",
            id,
            self.count,
            hex::encode(digest(&SHA256, self.text.as_bytes()).as_ref()),
            &self.context,
            self.context.source_taints(db)?.to_mask(),
            db.job_taints(id)?.to_mask(),
            receiver.fingerprint(),
        ))
        .map_err(|_| "无法核对纪要资料。")?;
        Ok(hex::encode(digest(&SHA256, &bytes).as_ref()))
    }

    /// Re-verify citations before telling the user which calls can be skipped.
    /// A corrupt checkpoint can only cause a new confirmation for all sections.
    pub(crate) fn review_draft(&mut self, db: &Store, id: u64, model: &Model) -> Result<()> {
        let saved = db.minutes_draft(id)?;
        if self.count == 1 && saved.is_none() {
            self.draft = None;
            return Ok(());
        }
        let mut draft = Draft {
            binding: self.binding(db, id, model)?,
            stale: saved.is_some(),
            prefix: vec![],
        };
        if let Some((binding, total, n, body)) = saved
            && self.count > 1
            && total == self.count
            && binding == draft.binding
            && n <= total
            && let Ok(segments) = serde_json::from_str::<Vec<serde_json::Value>>(&body)
            && segments.len() == n
        {
            let rows = model::sections(&self.text)?;
            let template = MinutesTemplate::new(&self.context.template);
            let prefix = segments
                .into_iter()
                .map(|v| v.to_string())
                .collect::<Vec<_>>();
            if prefix
                .iter()
                .zip(rows)
                .all(|(part, rows)| template.verified_notes(part, &rows).is_ok())
            {
                draft.prefix = prefix;
                draft.stale = false;
            }
        }
        self.draft = Some(draft);
        Ok(())
    }

    pub(crate) fn checked(&self) -> usize {
        self.draft.as_ref().map_or(0, |d| d.prefix.len())
    }
    pub(crate) fn stale_draft(&self) -> bool {
        self.draft.as_ref().is_some_and(|d| d.stale)
    }
    pub(crate) fn restart(&mut self) {
        if let Some(d) = &mut self.draft {
            d.prefix.clear();
        }
    }
    pub(super) fn start_draft(&self, db: &Store, id: u64, model: &Model, run: u64) -> Result<()> {
        if let Some(draft) = &self.draft {
            if self.binding(db, id, model)? != draft.binding
                || db.minutes_context(id)? != self.context
            {
                return Err("纪要资料或接收方已变化，请重新确认。".into());
            }
            db.start_minutes_draft(id, run, &draft.binding, self.count, self.checked())?;
        }
        Ok(())
    }
}
