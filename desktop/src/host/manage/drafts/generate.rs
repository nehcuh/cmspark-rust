use super::output::Plan;
use super::*;
const STOPPED: &str = "归纳已停止或本机模型暂不可用。";

struct Work {
    plan: Plan,
    approval: Approval,
    leases: Vec<u64>,
    epoch: Epoch,
    key: Option<String>,
}

impl Work {
    fn valid(&self, w: &Workspace) -> bool {
        let grant = &self.approval;
        grant.authorized(w)
            && running(w, &grant.stop)
            && w.local
                .as_ref()
                .is_some_and(|db| db.draft_epoch() == Ok(self.epoch))
            && self.plan.sources.iter().zip(&self.leases).all(|(s, rev)| {
                w.host.browser.revision(&s.public) == Some(*rev)
                    && w.host.manageable(grant.peer, &s.public)
            })
    }
    fn start(&mut self, w: &Workspace) -> Result<async_channel::Receiver<Result<String>>> {
        if !self.valid(w) {
            return Err(CHANGED.into());
        }
        self.approval.generate(self.plan.bounded_messages()?)
    }
    fn finish(&self, w: &Workspace, reply: &mut Value) -> Result<()> {
        if !self.valid(w) {
            return Err(CHANGED.into());
        }
        let db = w.local.as_ref().ok_or(CHANGED)?;
        if self.plan.drain {
            reply["remaining"] = json!(db.finish_queued(&self.plan.sources[0])?);
        }
        if let Some(key) = &self.key {
            db.remember_draft(key)?;
        }
        Ok(())
    }
}

impl Request {
    pub(super) fn launch(
        &self,
        w: &mut Workspace,
        cx: &mut Context<Workspace>,
        mut sources: Vec<Source>,
    ) -> Result<()> {
        let db = w.local.as_ref().ok_or(CHANGED)?;
        let m = &self.frame;
        let peer = self.peer;
        let epoch = db.draft_epoch()?;
        let all = m["type"] == "pack.distill_all_scan";
        let drain = m["type"] == "pack.distill_drain";
        let craft = m["message_count"].as_u64().map(|n| n as usize);
        if !running(w, &self.stop)
            || !w.host.active(peer)
            || w.studio.migration.busy()
            || self.stop.load(Ordering::Acquire)
            || w.studio.quitting
        {
            return Err(STOPPED.into());
        }
        if m["count_only"] == true {
            let review = Review::create(w, peer, m, epoch, &sources)?;
            let response = review.response(db, 0)?;
            w.host.digests.draft_counts.insert(peer, review);
            self.reply(w, response);
            return Ok(());
        }
        let permission = "请先在桌面设置中允许本机摘要、技能和专家归纳。";
        let (endpoint, model) = w.host.digests.permit.as_ref().ok_or(permission)?;
        let approval = Approval {
            peer,
            model: model.clone(),
            endpoint: endpoint.clone().for_chat(tree::OUTPUT_TOKENS),
            stop: self.stop.clone(),
        };
        if !approval.authorized(w) {
            return Err(permission.into());
        }
        let key = if all || craft.is_some() {
            let review = if craft.is_some()
                && m.get("count_id").is_none()
                && sources.len() == 1
                && m["message_count"] != 0
            {
                // Old panels have one direct action for recent 5/10-turn
                // extracts. Large or repeated requests always require review.
                Review::create(w, peer, m, epoch, &sources)?
            } else {
                w.host.digests.draft_counts.remove(&peer).ok_or(CHANGED)?
            };
            Some(review.confirm(w, peer, m, &mut sources)?)
        } else {
            None
        };
        if sources.is_empty() {
            return Err(CHANGED.into());
        }
        let leases = sources
            .iter()
            .map(|s| w.host.browser.revision(&s.public).ok_or(CHANGED))
            .collect::<std::result::Result<Vec<_>, _>>()?;
        let run = w.host.digests.running.as_mut().ok_or(CHANGED)?;
        run.ids = sources.iter().map(|s| s.public.clone()).collect();
        let mut work = Work {
            plan: Plan::new(sources, all, drain),
            approval,
            leases,
            epoch,
            key,
        };
        work.plan.craft = craft;
        let request = self.clone();
        cx.spawn(async move |this,cx|{
            let begin=Instant::now();
            let result=loop {
                let rx=match this.update(cx,|w,_|work.start(w)) {
                    Ok(Ok(rx))=>rx,
                    Ok(Err(e))=>break Err(e),
                    Err(_)=>break Err(CHANGED.to_owned())
                };
                let start=Instant::now();
                let raw=loop {
                    if start.elapsed()>=Duration::from_secs(45) || begin.elapsed()>=Duration::from_secs(900)
                      || !this.update(cx,|w,_|work.valid(w)).unwrap_or(false) {
                        work.approval.stop.store(true,Ordering::Release);
                        break None;
                    }
                    match rx.try_recv() {
                        Ok(out)=>break out.ok(),
                        Err(async_channel::TryRecvError::Closed)=>break None,
                        Err(async_channel::TryRecvError::Empty)=>cx.background_executor().timer(Duration::from_millis(100)).await
                    }
                };
                let Some(raw)=raw else{break Err(STOPPED.to_owned());};
                match work.plan.consume(&raw) {
                    Ok(Some(draft))=>break Ok(draft),
                    Ok(None)=>{
                        let _=this.update(cx,|w,_|{
                            if work.valid(w){
                                w.host.response(peer,&request.frame,json!({"type":if craft.is_some(){"skill.craft_progress"}else{"pack.distill_all_progress"},
                                  "done_batches":work.plan.done(),"total_batches":work.plan.total()}));
                            }
                        });
                    }
                    Err(_)=>break Err(if craft.is_some(){"没有得到可核对的技能草稿。"}else{output::INVALID}.to_owned()),
                }
            };
            let _=this.update(cx,|w,cx|{
                let response=result.and_then(|mut data|{
                    work.finish(w,&mut data)?;
                    Ok(data)
                }).unwrap_or_else(|e|failure(&request.frame,&e));
                request.reply(w,response);
                cx.notify();
            });
        }).detach();
        Ok(())
    }
}
