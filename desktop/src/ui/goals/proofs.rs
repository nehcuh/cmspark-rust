use super::*;

impl Goals {
    pub(super) fn load(db: &Store, id: Option<u64>) -> Result<(Option<Saved>, ProofDrafts)> {
        let plan = db.plan(id)?;
        let drafts = match &plan {
            Some(p) => db.proof_drafts(p.id)?,
            None => ProofDrafts::new(),
        };
        Ok((plan, drafts))
    }

    pub(super) fn subscribe_proof(
        evidence: &Entity<InputState>,
        cx: &mut Context<Workspace>,
    ) -> Vec<Subscription> {
        vec![
            cx.subscribe(evidence, |s, _, event, cx| {
                let g = &mut s.studio.plans;
                if matches!(event, InputEvent::Change)
                    && g.editing.is_some()
                    && !g.evidence.read(cx).is_composing()
                {
                    // GPUI's live value includes IME preedit. Keep the last
                    // committed edit for the timer and for graceful shutdown.
                    g.committed = Some(g.evidence.read(cx).value().to_string());
                    if g.error == crate::ime::FINISH {
                        g.error.clear();
                    }
                    g.proof_checkpoint = Some(cx.spawn(async move |this, cx| {
                        loop {
                            cx.background_executor()
                                .timer(Duration::from_millis(320))
                                .await;
                            let retry = this.update(cx, |s, cx| {
                                let Some(db) = &s.local else { return false };
                                let g = &mut s.studio.plans;
                                if g.editing.is_none() || g.committed.is_none() {
                                    return false;
                                }
                                let result =
                                    db.with_nonblocking_busy_timeout_ref(|db| g.checkpoint(db, cx));
                                if let Err(e) = result {
                                    if e.contains("database is locked")
                                        || e.contains("database is busy")
                                    {
                                        return true;
                                    }
                                    g.error = e;
                                }
                                cx.notify();
                                false
                            });
                            if !matches!(retry, Ok(true)) {
                                break;
                            }
                        }
                    }));
                    cx.notify();
                }
            }),
            cx.on_app_quit(|s, cx| {
                if let Some(db) = &s.local {
                    let _ = s.studio.plans.checkpoint(db, cx);
                }
                async {}
            }),
            cx.on_release(|s, cx| {
                if let Some(db) = &s.local {
                    let _ = s.studio.plans.checkpoint(db, cx);
                }
            }),
        ]
    }

    fn edits(&self, id: u64, revision: u64, i: usize) -> bool {
        self.deletion.is_none()
            && self.editing == Some(i)
            && self
                .active
                .as_ref()
                .is_some_and(|p| (p.id, p.revision) == (id, revision))
    }

    pub(super) fn dirty_proof(&self, cx: &App) -> bool {
        let (Some(saved), Some(i)) = (&self.active, self.editing) else {
            return false;
        };
        saved
            .plan
            .steps()
            .get(i)
            .and_then(|(_, v)| v.as_deref())
            .unwrap_or_default()
            != self.evidence.read(cx).value().as_ref()
    }

    fn checkpoint(&mut self, db: &Store, cx: &App) -> Result<()> {
        let (Some(saved), Some(i)) = (&self.active, self.editing) else {
            return Ok(());
        };
        let input = self.evidence.read(cx);
        let value = if input.is_composing() {
            let Some(committed) = &self.committed else {
                return Ok(());
            };
            committed.clone()
        } else {
            input.value().to_string()
        };
        let previous = self.proof_drafts.get(&i);
        let steps = saved.plan.steps();
        if steps
            .get(i)
            .and_then(|(_, v)| v.as_deref())
            .unwrap_or_default()
            == value
        {
            if previous.is_some() {
                db.remove_proof_draft(saved.id, i, previous)?;
                self.proof_drafts.remove(&i);
            }
        } else if previous.is_none_or(|prior| prior.body != value) {
            let draft = db.checkpoint_proof(saved, i, previous, &value)?;
            self.proof_drafts.insert(i, draft);
        }
        self.committed = None;
        Ok(())
    }

    pub(super) fn end_edit(&mut self) {
        self.editing = None;
        self.committed = None;
        self.proof_checkpoint = None;
    }

    pub(super) fn flush_proof(&mut self, db: &Store, cx: &App) -> bool {
        if self.editing.is_some() && self.evidence.read(cx).is_composing() {
            self.error = crate::ime::FINISH.into();
            return false;
        }
        if let Err(e) = db.with_nonblocking_busy_timeout_ref(|db| self.checkpoint(db, cx)) {
            self.error = format!("未保留核对草稿，当前输入仍在。{e}");
            return false;
        }
        true
    }

    pub(super) fn park_proof(&mut self, db: &Store, cx: &App) -> bool {
        if !self.flush_proof(db, cx) {
            return false;
        }
        self.end_edit();
        self.error.clear();
        true
    }
}

impl Workspace {
    pub(crate) fn flush_proof_on_exit(&mut self, cx: &App) -> Result<()> {
        if let Some(db) = &self.local {
            let g = &mut self.studio.plans;
            if !g.flush_proof(db, cx) {
                return Err(g.error.clone());
            }
        }
        Ok(())
    }

    pub(super) fn park_current_proof(
        &mut self,
        id: u64,
        revision: u64,
        i: usize,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(db) = &self.local else { return };
        let g = &mut self.studio.plans;
        if g.edits(id, revision, i) && g.park_proof(db, cx) {
            g.evidence.update(cx, |v, cx| v.set_value("", w, cx));
        }
        cx.notify();
    }

    pub(super) fn discard_proof(
        &mut self,
        id: u64,
        revision: u64,
        i: usize,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(db) = &self.local else { return };
        let g = &mut self.studio.plans;
        if !g.edits(id, revision, i) {
            return;
        }
        if g.evidence.read(cx).is_composing() {
            g.error = crate::ime::FINISH.into();
        } else if let Err(e) = db.with_nonblocking_busy_timeout_ref(|db| {
            db.remove_proof_draft(id, i, g.proof_drafts.get(&i))
        }) {
            // Another editor may have replaced this checkpoint. Discard
            // only this editor's text and leave the newer draft untouched.
            if let Ok(latest) = db.with_nonblocking_busy_timeout_ref(|db| db.proof_drafts(id))
                && latest.get(&i) != g.proof_drafts.get(&i)
            {
                g.end_edit();
                g.proof_drafts = latest;
                g.evidence.update(cx, |v, cx| v.set_value("", w, cx));
                g.error.clear();
                self.notice = "已丢弃当前输入，未改动其他窗口的核对草稿。".into();
            } else {
                g.error = e;
            }
        } else {
            g.end_edit();
            g.proof_drafts.remove(&i);
            g.error.clear();
            g.evidence.update(cx, |v, cx| v.set_value("", w, cx));
        }
        cx.notify();
    }
}
