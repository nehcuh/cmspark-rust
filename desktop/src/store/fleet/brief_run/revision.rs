//! Revisions never compact the saved document array. Only validation may
//! ignore withdrawn slots. All dispatches still use the original source IDs.
use super::*;

fn normalized(text: &str) -> String {
    let mut value = text.replace("\r\n", "\n");
    if value.ends_with('\n') {
        value.pop();
    }
    value
}

impl Delivery {
    pub(crate) fn validate_live_docs(&self) -> Result<()> {
        self.brief
            .validate_skipping(|i| self.items[i].status == Status::Withdrawn)
    }

    fn can_relink(&self, index: usize, text: &str) -> bool {
        let item = &self.items[index];
        let doc = &self.brief.docs[index];
        let cited = |quote: &str| {
            quote
                .split('\n')
                .all(|q| !q.trim().is_empty() && doc.text.contains(q) && text.contains(q))
        };
        item.status == Status::Done
            && normalized(&doc.text) == normalized(text)
            && item.answer.as_ref().is_some_and(|a| {
                cited(&a.quote)
                    && (self.brief.slots(index) == 1 || self.brief.slots(index) == a.sources.len())
                    && a.sources.iter().all(|row| !row.is_empty())
            })
            && item.check.is_none() == doc.claim.trim().is_empty()
            && item.check.as_ref().is_none_or(|c| {
                matches!(c.verdict.as_str(), "supports" | "contradicts") && cited(&c.quote)
            })
            && item.evidence.is_some() == (self.brief.review == "audit")
            && item
                .evidence
                .as_ref()
                .is_none_or(|quotes| !quotes.is_empty() && quotes.iter().all(|q| cited(q)))
            && item.audit.is_some() == self.brief.auditing()
            && item.audit.as_ref().is_none_or(|rows| {
                !rows.is_empty()
                    && rows
                        .iter()
                        .all(|r| r.verdict == "supports" && cited(&r.quote))
            })
    }

    // Build a disposable candidate both at preview and approval. Never take a
    // caller-supplied replacement brief, dispatch list, or "unchanged" verdict.
    pub(crate) fn revised(
        &self,
        index: usize,
        text: Option<&str>,
    ) -> Result<(Self, Action, Vec<Dispatch>)> {
        if !matches!(self.brief.mode.as_str(), "serial" | "parallel") || self.separated {
            return Err("一起阅读时可能用到其他材料，无法单独换版或撤回。".into());
        }
        if self.running()
            || self
                .items
                .get(index)
                .is_none_or(|i| i.status == Status::Withdrawn)
        {
            return Err(STALE.into());
        }
        let mut next = self.clone();
        let doc = &mut next.brief.docs[index];
        let action = if let Some(text) = text {
            if doc.text == text {
                return Err("正文未变化，无需换版。".into());
            }
            doc.text = text.to_owned();
            next.validate_live_docs()?;
            if self.can_relink(index, text) {
                Action::Relink
            } else {
                next.items[index] = Item::empty(Status::Waiting);
                Action::Replace
            }
        } else {
            doc.title.clear();
            doc.text.clear();
            doc.question.clear();
            doc.claim.clear();
            doc.model = None;
            next.items[index] = Item::empty(Status::Withdrawn);
            Action::Withdraw
        };
        next.run_id = Uuid::new_v4().to_string();
        next.versions[index] = self.versions[index].checked_add(1).ok_or(STALE)?;
        next.begin_attempt(action, Some(index));
        let dispatch = if action == Action::Replace {
            next.plan_for(&[index], false)
        } else {
            vec![]
        };
        Ok((next, action, dispatch))
    }
}
