//! Expert extraction uses the existing, revocable local digest permission.
//! A count never calls a model. Viewed results stay only in the owning editor.
use super::*;
use crate::store::packs::distill::{CHANGED, Epoch, RESTART, Scan, Source, fingerprint};
mod generate;
mod output;
mod review;
mod tree;
pub(super) use review::Review;

#[derive(Clone)]
struct Request {
    peer: u64,
    frame: Value,
    stop: Arc<AtomicBool>,
}

fn running(w: &Workspace, stop: &Arc<AtomicBool>) -> bool {
    w.host
        .digests
        .running
        .as_ref()
        .is_some_and(|b| Arc::ptr_eq(stop, &b.stop))
}

impl Request {
    fn reply(&self, w: &mut Workspace, data: Value) {
        if w.host
            .digests
            .running
            .take_if(|b| Arc::ptr_eq(&self.stop, &b.stop))
            .is_some()
            && !w.studio.quitting
            && w.host.active(self.peer)
            && w.host.peers.contains(&self.peer)
        {
            w.host.response(self.peer, &self.frame, data);
        }
    }
    fn scan(self, mut scan: Scan, cx: &mut Context<Workspace>) {
        cx.spawn(async move |this, cx| {
            let start = Instant::now();
            let result = loop {
                let step = this.update(cx, |w, _| {
                    if self.stop.load(Ordering::Acquire)
                        || !running(w, &self.stop)
                        || !w.host.active(self.peer)
                        || w.studio.quitting
                        || w.studio.migration.busy()
                    {
                        return Err("已停止归纳。".to_owned());
                    }
                    if start.elapsed() >= Duration::from_secs(60) {
                        return Err("统计超时，请缩小时间范围。".to_owned());
                    }
                    scan.advance(w.local.as_ref().ok_or(CHANGED)?)
                });
                match step {
                    Err(_) => return,
                    Ok(Err(e)) => break Err(e),
                    Ok(Ok(true)) => break Ok(scan.finish()),
                    Ok(Ok(false)) => {
                        cx.background_executor()
                            .timer(Duration::from_millis(1))
                            .await
                    }
                }
            };
            let _ = this.update(cx, |w, cx| {
                if let Err(e) = result.and_then(|parts| self.launch(w, cx, parts)) {
                    self.reply(w, failure(&self.frame, &e));
                }
                cx.notify();
            });
        })
        .detach();
    }
}
fn failure(m: &Value, reason: &str) -> Value {
    if m["type"] == "skill.craft" {
        return json!({"type":"skill.crafted","thread_id":m["thread_id"],"error":if reason.starts_with("无法读写"){"无法读取本机对话。"}else{reason}});
    }
    json!({"type":"error","family":"pack","request_type":m["type"],"error":
        if reason.starts_with("无法读写"){"无法读取本机对话。"}else{reason}})
}

impl Workspace {
    pub(in crate::host) fn handle_draft(&mut self, peer: u64, m: &Value, cx: &mut Context<Self>) {
        match self.draft_action(peer, m, cx) {
            Ok(Some(data)) => self.host.response(peer, m, data),
            Ok(None) => {}
            Err(e) => self.host.response(peer, m, failure(m, &e)),
        }
    }
    fn draft_action(
        &mut self,
        peer: u64,
        m: &Value,
        cx: &mut Context<Self>,
    ) -> Result<Option<Value>> {
        let db = self.local.as_ref().ok_or("offline")?;
        let kind = m["type"].as_str().ok_or(CHANGED)?;
        if !self.host.browser.panel_surface(peer)
            || !self.host.active(peer)
            || self.studio.quitting
            || self.studio.migration.busy()
        {
            return Err("请在配对侧栏打开专家归纳。".into());
        }
        if kind == "pack.distill_status" {
            return Ok(Some(db.draft_queue()?));
        }
        if m["user_gesture"] != true {
            return Err("请在侧栏手动选择要归纳的对话。".into());
        }
        let keys: &[&str] = match kind {
            "skill.craft" => &[
                "thread_id",
                "message_count",
                "count_only",
                "count_id",
                "repeat",
            ],
            "pack.distill_page" => &["page", "omit", "count_id"],
            "pack.distill_cancel" => &["target_id"],
            "pack.distill_all_scan" => &["count_only", "exclude", "count_id", "repeat"],
            "pack.distill_arm" | "pack.distill_expert" => &["thread_id"],
            "pack.distill_drain" | "pack.distill_disarm" => &[],
            _ => return Err(CHANGED.into()),
        };
        if m.as_object().is_none_or(|o| {
            o.keys().any(|k| {
                !matches!(k.as_str(), "type" | "id" | "user_gesture") && !keys.contains(&k.as_str())
            })
        }) || m.get("count_only").is_some_and(|c| !c.is_boolean())
            || m.get("repeat").is_some_and(|r| !r.is_boolean())
            || (m["count_only"] == true
                && (m.get("repeat").is_some() || m.get("count_id").is_some()))
        {
            return Err(CHANGED.into());
        }
        let thread = || m["thread_id"].as_str().ok_or(CHANGED);
        if kind == "pack.distill_arm" || kind == "pack.distill_disarm" {
            if kind == "pack.distill_disarm" {
                db.clear_queue()?;
            } else {
                let id = thread()?;
                if !self.host.manageable(peer, id) || self.host.digests.busy_for(id) {
                    return Err(CHANGED.into());
                }
                db.queue_source(id)?;
            }
            let mut status = db.draft_queue()?;
            status["type"] = json!("pack.distill_armed");
            return Ok(Some(status));
        }
        if kind == "pack.distill_cancel" {
            let target = m["target_id"].as_str().ok_or(CHANGED)?;
            let run = self
                .host
                .digests
                .running
                .as_ref()
                .filter(|b| b.peer == peer && b.draft_id.as_deref() == Some(target))
                .ok_or(CHANGED)?;
            run.stop.store(true, Ordering::Release);
            return Ok(Some(
                json!({"type":"pack.distill_cancelled","target_id":target}),
            ));
        }
        if self.host.digests.running.is_some() {
            return Err("本机正在处理另一项摘要或归纳任务。".into());
        }
        if kind == "pack.distill_page" {
            let review = self
                .host
                .digests
                .draft_counts
                .get_mut(&peer)
                .ok_or(CHANGED)?;
            return review.update(db, m).map(Some);
        }
        let id = m["id"]
            .as_str()
            .filter(|v| !v.is_empty() && v.len() <= 128)
            .ok_or(CHANGED)?;
        let (scan, sources) = match kind {
            "skill.craft" => {
                let count = m["message_count"]
                    .as_u64()
                    .and_then(|n| usize::try_from(n).ok())
                    .ok_or(CHANGED)?;
                let key = thread()?;
                if !self.host.manageable(peer, key) {
                    return Err(CHANGED.into());
                }
                (Some(Scan::skill(db, key, count)?), vec![])
            }
            "pack.distill_all_scan" => (Some(Scan::history(db, &m["exclude"])?), vec![]),
            "pack.distill_drain" => (None, vec![db.queued_source()?]),
            _ => (None, vec![db.draft_source(thread()?)?]),
        };
        if m["count_only"] == true {
            self.host.digests.draft_counts.remove(&peer);
        }
        let request = Request {
            peer,
            frame: m.clone(),
            stop: Arc::default(),
        };
        self.host.digests.running = Some(Batch {
            peer,
            draft_id: Some(id.to_owned()),
            ids: vec![],
            stop: request.stop.clone(),
        });
        if let Some(scan) = scan {
            request.scan(scan, cx);
        } else if let Err(e) = request.launch(self, cx, sources) {
            request.reply(self, failure(m, &e));
        }
        Ok(None)
    }
}
#[cfg(test)]
mod tests;
