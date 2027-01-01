//! Checkpoint only user-authored fields, source links and validated rows.
//! Rebuild the full request from the current database on recovery. An old
//! result is never authority to send, schedule, or change a saved method.
use super::*;
use crate::store::{
    delivery::{Link, drafts::Record, evidence::Item},
    taints::TaintSet,
};
use ring::digest::{SHA256, digest};
use serde::{Deserialize, Serialize};
use std::time::Duration;

const UNREADABLE: &str = "无法恢复助手草稿。请核对材料和工作方法。";
const CHANGED: &str = "材料、方法或分工有变化，旧对照不可继续。请核对后重新试跑。";

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Draft {
    name: String,
    goal: String,
    taints: i64,
    links: Vec<Link>,
    trial: Vec<Origin>,
    future: Vec<Origin>,
    rolling: bool,
    before: Option<BeforeLearning>,
    team: Vec<String>,
    adopted: bool,
    comparison_copy: bool,
    partial: Option<Trial>,
    complete: Option<Trial>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    history: Option<history::History>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Trial {
    #[serde(default)]
    verified: bool,
    #[serde(default)]
    operation_review: bool,
    inputs: String,
    receiver: Option<String>,
    stages: Vec<(Vec<Item>, Duration)>,
}

impl Trial {
    fn signature(work: &Work) -> String {
        let links = work.materials.iter().map(|m| &m.link).collect::<Vec<_>>();
        let input = json!([work.goal, links, work.roles, work.source_taints.to_mask()]);
        hex::encode(digest(&SHA256, input.to_string().as_bytes()).as_ref())
    }
    fn capture(work: &Work, report: &Outcome, receiver: Option<String>) -> Self {
        Self {
            verified: !report.archived,
            operation_review: !report.archived,
            inputs: Self::signature(work),
            receiver,
            stages: report
                .rows
                .iter()
                .map(|r| (r.items.clone(), r.duration))
                .collect(),
        }
    }
    fn restore(&self, work: &Work, complete: bool) -> Result<Outcome> {
        let n = self.stages.len();
        if self.inputs != Self::signature(work)
            || !(1..=4).contains(&n)
            || complete != (n == 4)
            || self.receiver.is_some() == complete
        {
            return Err(CHANGED.into());
        }
        let mut report = Outcome::default();
        for (items, elapsed) in &self.stages {
            let raw = json!({"items":items}).to_string();
            work.accept_row(
                &mut report,
                &raw,
                *elapsed,
                !self.verified || !self.operation_review,
            )?;
        }
        Ok(report)
    }
}

impl Editor {
    fn record(&self, cx: &App) -> Result<Record> {
        let name = self.name.read(cx);
        let goal = self.instructions.read(cx);
        if name.is_composing() || goal.is_composing() {
            return Err(crate::ime::FINISH.into());
        }
        let mut sources = self
            .materials
            .iter()
            .map(|m| m.link.origin.clone())
            .collect::<Vec<_>>();
        if let Some(before) = &self.before_learning {
            sources.extend(before.sources.iter().cloned());
        }
        if let Some(history) = &self.history {
            for origin in history.origins() {
                if !sources.contains(origin) {
                    sources.push(origin.clone());
                }
            }
        }
        let draft = Draft {
            name: name.value().to_string(),
            goal: goal.value().to_string(),
            taints: self.instruction_taints.to_mask(),
            links: self.materials.iter().map(|m| m.link.clone()).collect(),
            trial: self.trial_only.clone(),
            future: self.future.clone(),
            rolling: self.rolling,
            before: self.before_learning.clone(),
            team: self.team.clone(),
            adopted: self.team_adopted,
            comparison_copy: self.comparison_copy,
            history: self.history.clone(),
            partial: self
                .partial
                .as_ref()
                .map(|(w, r, target)| Trial::capture(w, r, Some(target.clone()))),
            complete: self
                .outcome
                .as_ref()
                .filter(|(w, _)| w.mode == Mode::Compare)
                .map(|(w, r)| Trial::capture(w, r, None)),
        };
        Ok(Record {
            sources,
            comparison: draft.partial.is_some() || draft.complete.is_some(),
            body: serde_json::to_string(&draft).map_err(|_| UNREADABLE)?,
        })
    }
    pub(super) fn records(&self, cx: &App) -> Result<Vec<Record>> {
        self.drafts
            .iter()
            .chain(std::iter::once(self))
            .map(|d| d.record(cx))
            .collect()
    }
    fn recover(
        db: &Store,
        raw: &str,
        copy: bool,
        w: &mut Window,
        cx: &mut Context<Workspace>,
    ) -> Result<Self> {
        // On permanent deletion the DB first removes *all* generated text,
        // keeping only a non-executable map of the remaining citations.
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Remainder {
            retained: history::History,
        }
        if let Ok(old) = serde_json::from_str::<Remainder>(raw) {
            let mut d = Self::new(w, cx);
            d.history = Some(old.retained);
            d.restored = Some("来源已删除，已清除旧稿。仅保留其他原件的依据索引。".into());
            return Ok(d);
        }
        let draft: Draft = serde_json::from_str(raw).map_err(|_| UNREADABLE)?;
        if draft.links.len() > MAX_SOURCES
            || draft.team.len() > 2
            || draft
                .links
                .iter()
                .enumerate()
                .any(|(i, l)| draft.links[..i].iter().any(|old| old.origin == l.origin))
            || draft
                .trial
                .iter()
                .chain(&draft.future)
                .any(|o| !draft.links.iter().any(|l| &l.origin == o))
            || draft.future.iter().any(|o| draft.trial.contains(o))
        {
            return Err(UNREADABLE.into());
        }
        let mut d = Self::new(w, cx);
        d.set_method(&draft.name, &draft.goal, w, cx);
        d.instruction_taints = TaintSet::from_db(Some(draft.taints));
        d.before_learning = draft.before;
        d.comparison_copy = copy || draft.comparison_copy;
        d.history = draft.history;
        if let Some(h) = &mut d.history
            && let Some(trial) = &draft.complete
            && trial.verified
            && trial.operation_review
            && trial.stages.len() == 4
        {
            h.attach(false, &trial.stages[0].0);
            h.attach(true, &trial.stages[3].0);
        }
        d.team = draft.team;
        d.team_open = !d.team.is_empty();
        d.restored = Some(
            if copy {
                "这是上次对照的副本，继续前需再次确认。另存新助手时，请重新选择以后运行的材料。"
            } else {
                "已恢复本机草稿，未自动发送。"
            }
            .to_owned(),
        );
        for link in draft.links {
            let Some(m) = db.material_for_link(&link).ok().filter(|m| m.link == link) else {
                // A missing holdout must never turn the training set into the
                // trial, or silently upgrade a formerly pinned version.
                if copy && d.history.is_none() {
                    return Err(CHANGED.into());
                }
                // Keep manual edits, the original disclosure requirements and
                // the guard against using a training source as a holdout.
                d.materials.clear();
                d.restored = Some(
                    "材料已变化或不可用。请核对工作方法并重新选择用途，未自动使用新版。".into(),
                );
                return Ok(d);
            };
            d.materials.push(m);
        }
        if !copy {
            d.future = draft.future;
            d.rolling = draft.rolling;
        }
        d.trial_only = draft.trial;
        if draft.partial.is_some() || draft.complete.is_some() {
            let work = d.work(db, Mode::Compare, cx);
            if let Ok(work) = work {
                if let Some(trial) = &draft.partial
                    && let Ok(report) = trial.restore(&work, false)
                    && let Some(receiver) = &trial.receiver
                {
                    d.partial = Some((work.clone(), report, receiver.clone()));
                }
                if let Some(trial) = &draft.complete
                    && let Ok(report) = trial.restore(&work, true)
                {
                    d.team_adopted = draft.adopted && !copy && !report.archived;
                    d.history = history::History::capture(&work, &report);
                    d.outcome = Some((work, report));
                }
            }
            if d.partial.is_none() && d.outcome.is_none() && copy {
                return Err(CHANGED.into());
            }
            if d.partial.is_some() != draft.partial.is_some()
                || d.outcome.is_some() != draft.complete.is_some()
            {
                d.restored = Some(CHANGED.into());
            }
        }
        Ok(d)
    }
}

impl Workspace {
    #[cfg(any(test, not(feature = "snapshot")))]
    pub(crate) fn restore_delivery(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let Some(db) = self.local.as_ref() else {
            return;
        };
        let mut load = || -> Result<Vec<Editor>> {
            db.delivery_stack()?
                .iter()
                .map(|raw| Editor::recover(db, raw, false, w, cx))
                .collect()
        };
        match load() {
            Ok(mut stack) => {
                if let Some(mut current) = stack.pop() {
                    current.drafts = stack;
                    self.delivery_editor = current;
                }
            }
            Err(_) => self.delivery_editor.restored = Some(UNREADABLE.into()),
        }
    }
    pub(super) fn open_comparison(&mut self, id: u64, w: &mut Window, cx: &mut Context<Self>) {
        let Some(db) = &self.local else { return };
        if self.delivery_editor.stop.is_some() {
            return;
        }
        match db
            .saved_comparison(id)
            .and_then(|raw| Editor::recover(db, &raw, true, w, cx))
        {
            Ok(copy) => {
                let keep = self.delivery_editor.has_draft(cx);
                self.page(Page::Library, w, cx);
                self.library_tab = Tab::Assistants;
                self.delivery_editor.switch_draft(copy, keep);
                self.delivery_checkpoint(cx);
            }
            Err(error) => self.notice = error,
        }
        cx.notify();
    }
    pub(crate) fn flush_delivery(&mut self, cx: &App) -> Result<()> {
        let Some(db) = &self.local else { return Ok(()) };
        let d = &self.delivery_editor;
        if !d.unsaved {
            return Ok(());
        }
        let records = if d.drafts.is_empty() && !d.has_draft(cx) {
            vec![]
        } else {
            d.records(cx)?
        };
        let skipped =
            db.with_nonblocking_busy_timeout_ref(|db| db.save_delivery_stack(&records))?;
        self.delivery_editor.unsaved = false;
        self.delivery_editor.write_error = (skipped > 0).then(|| {
            format!("有 {skipped} 份草稿的来源已删除，相关草稿未保存，退出后会丢失。请先复制需要保留的手写内容。")
        });
        Ok(())
    }
    pub(super) fn delivery_checkpoint(&mut self, cx: &mut Context<Self>) {
        self.delivery_editor.checkpoint = None;
        self.delivery_editor.unsaved = true;
        if let Err(error) = self.flush_delivery(cx) {
            self.delivery_editor.write_error = Some(format!("助手草稿未保存到本机。{error}"));
            self.delivery_checkpoint_later(cx);
        }
    }
    pub(super) fn delivery_checkpoint_later(&mut self, cx: &mut Context<Self>) {
        self.delivery_editor.unsaved = true;
        self.delivery_editor.checkpoint = Some(cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(320))
                .await;
            let _ = this.update(cx, |s, cx| {
                if let Err(error) = s.flush_delivery(cx) {
                    s.delivery_editor.write_error = Some(format!("助手草稿未保存到本机。{error}"));
                }
                cx.notify();
            });
        }));
    }
}
