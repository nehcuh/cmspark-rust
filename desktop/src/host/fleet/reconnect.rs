//! A new socket cannot inherit a lost socket's control grant. Only the
//! foreground workspace can reassign pause/resume for one idle worker.
use super::*;
use gpui_kit::{PromptButton, PromptLevel};
use std::time::{Duration, Instant};

#[derive(PartialEq)]
struct Target {
    id: i64,
    parent: String,
    lease: u64,
    paused: bool,
    run: String,
}

impl Workspace {
    fn reconnect_target(&self, peer: u64, public: &str) -> Option<Target> {
        let browser = &self.host.browser;
        if self.studio.quitting
            || self.studio.migration.busy()
            || !self.host.active(peer)
            || self.host.peers.len() != 1
            || !browser.project_surface(peer)
            || !browser.orphaned(public)
        {
            return None;
        }
        let db = self.local.as_ref()?;
        let id = db.host_id(public, false).ok()?;
        let parent = db.public_id(db.worker_parent(id).ok()??).ok()?;
        browser.gate(peer, &parent).ok()?;
        let row = db.host_row(id).ok()?;
        if !row["worker_released_at"].is_null() || db.ticket_for(id).is_some() {
            return None;
        }
        Some(Target {
            id,
            lease: browser.revision(&parent)?,
            parent,
            paused: row["paused"].as_bool()?,
            run: row["orchestrator_run_id"].as_str()?.to_owned(),
        })
    }

    pub(in crate::host) fn try_reconnect_worker(
        &mut self,
        peer: u64,
        m: &Value,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<bool> {
        let worker = label(m, "worker_id", 64)?;
        let Some(target) = self.reconnect_target(peer, worker) else {
            return Ok(false);
        };
        if m.get("parent_thread_id")
            .is_some_and(|v| *v != target.parent)
            || m.get("orchestrator_run_id")
                .is_some_and(|v| *v != target.run)
        {
            return Err("WORKER_NOT_OWNED".into());
        }
        let nonce = self
            .host
            .browser
            .begin_reconnect(peer)
            .ok_or("APPROVAL_PENDING")?;
        let paused = m["type"] == "worker.pause";
        let action = if paused { "暂停" } else { "解除暂停" };
        let asked = Instant::now();
        let details = format!(
            "原连接已断开。允许当前唯一配对的侧栏{action}子任务，并在本次连接中控制它的暂停状态？\n\n所属对话 {}\n子任务 {worker}\n不会重跑任务，也不会增加工具权限。",
            target.parent
        );
        let answer = w.prompt(
            PromptLevel::Warning,
            "重新接管子任务？",
            Some(&details),
            &[PromptButton::cancel("取消"), PromptButton::new("确认接管")],
            cx,
        );
        let worker = worker.to_owned();
        let mut request = json!({"type":m["type"],"worker_id":worker});
        if let Some(id) = m["id"].as_str().filter(|id| id.len() <= 256) {
            request["id"] = json!(id);
        }
        cx.spawn_in(w,async move|this,cx|{
            let yes=answer.await==Ok(1);
            let _=this.update_in(cx,|s,_,cx|{
                if !s.host.browser.consume_reconnect(peer,nonce){return;}
                let result=if yes && asked.elapsed()<Duration::from_secs(60) &&
                    s.reconnect_target(peer,&worker).as_ref()==Some(&target){
                    s.host.browser.track_worker(&worker,peer);
                    let result=s.fleet_request(peer,&request,cx);
                    if result.is_err(){s.host.browser.forget_worker(&worker);}
                    result
                }else{Err("WORKER_NOT_OWNED".into())};
                let frame=result.unwrap_or_else(|_|json!({"type":"error","request_type":request["type"],"error":"WORKER_NOT_OWNED"}));
                s.host.response(peer,&request,frame);
            });
        }).detach();
        Ok(true)
    }
}
