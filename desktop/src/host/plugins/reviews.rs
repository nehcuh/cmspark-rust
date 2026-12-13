//! The review port has no PTY, command, working directory or agent handle.
//! An open channel may only preview and submit the one bound report.
use super::*;
use crate::store::host_threads::reviews::Scope;
const DENIED: &str = "外部评审未绑定或已失效，请从原对话重新打开。";
const LIFETIME: Duration = Duration::from_secs(900);

fn shape(m: &Value, keys: &[&str]) -> bool {
    m.as_object().is_some_and(|o| {
        o.keys()
            .all(|k| matches!(k.as_str(), "type" | "channel" | "id") || keys.contains(&k.as_str()))
    })
}
fn uuid(raw: &str) -> bool {
    Uuid::parse_str(raw).is_ok_and(|id| !id.is_nil() && id.to_string() == raw)
}
fn error(m: &Value, reason: &str) -> Value {
    let id = m["id"]
        .as_str()
        .filter(|s| s.strip_prefix("term.").is_some_and(uuid));
    let channel = m["channel"].as_str().filter(|s| uuid(s));
    json!({"type":"terminal.error","channel":channel,"id":id,
        "code":"CODE_REPORT_REJECTED","error":reason})
}
#[derive(Clone)]
pub(super) struct Link {
    pub(super) thread: String,
    revision: u64,
    id: String,
    channel: String,
    review: String,
    peer: u64,
    issued: Instant,
    session: Uuid,
}
impl Link {
    fn parse(peer: u64, m: &Value, revision: u64) -> Result<Self> {
        let key = |k: &str| {
            m[k].as_str()
                .filter(|v| !v.is_empty() && v.len() <= 128)
                .map(str::to_owned)
                .ok_or(DENIED)
        };
        let id = key("id")?;
        let channel = key("channel")?;
        let review = key("review_id")?;
        if !shape(m, &["read_only", "thread_id", "review_id", "user_gesture"])
            || m["read_only"] != true
            || m["user_gesture"] != true
            || !id.strip_prefix("term.").is_some_and(uuid)
            || !uuid(&review)
            || !uuid(&channel)
        {
            return Err(DENIED.into());
        }
        Ok(Self {
            thread: key("thread_id")?,
            id,
            channel,
            review,
            revision,
            issued: Instant::now(),
            session: Uuid::new_v4(),
            peer,
        })
    }
    fn matches(&self, peer: u64, m: &Value) -> bool {
        self.peer == peer && self.id == m["id"] && self.channel == m["channel"]
    }
    fn live(&self, w: &Workspace) -> bool {
        self.issued.elapsed() < LIFETIME
            && !w.studio.quitting
            && !w.studio.migration.busy()
            && w.host.active(self.peer)
            && w.host.browser.panel_surface(self.peer)
            && w.host.browser.gate(self.peer, &self.thread).is_ok()
            && w.host.browser.revision(&self.thread) == Some(self.revision)
    }
    fn scope(&self, w: &Workspace) -> Result<Scope> {
        if !self.live(w) {
            return Err(DENIED.into());
        }
        let db = w.local.as_ref().ok_or(DENIED)?;
        db.review_scope(&self.thread, &self.review)
    }
    fn frame(&self, mut data: Value) -> Value {
        data["channel"] = json!(self.channel);
        data["id"] = json!(self.id);
        data
    }
}
pub(super) struct Report {
    link: Link,
    raw: Value,
    pub(super) preview: String,
}
impl Report {
    pub(super) fn thread(&self) -> &str {
        &self.link.thread
    }
    pub(super) fn deny(&self, host: &Host, reason: &str) {
        host.send(
            self.link.peer,
            error(
                &self.link.frame(json!({})),
                if reason == "user_denied" {
                    "已拒绝导入评审报告。"
                } else {
                    reason
                },
            ),
        );
    }
    pub(super) fn confirm(&self, w: &Workspace) -> Result<()> {
        let link = &self.link;
        if !w
            .host
            .plugins
            .reviews
            .get(&link.peer)
            .is_some_and(|r| r.session == link.session)
            || !link.live(w)
        {
            return Err(DENIED.into());
        }
        let db = w.local.as_ref().ok_or(DENIED)?;
        let (receipt, message) = db.receive_review(&link.thread, &link.review, &self.raw)?;
        w.host.send(link.peer,link.frame(json!({"type":"terminal.review.received","receipt_id":receipt,"review_id":link.review})));
        if let Some(message) = message {
            w.host.send(link.peer, message);
            if let Ok(row) = db.host_id(&link.thread, false) {
                w.host.updated(db, row);
            }
        }
        Ok(())
    }
}
impl Workspace {
    pub(crate) fn report_review(
        &self,
    ) -> Option<(&'static str, &'static str, &'static str, &'static str)> {
        matches!(self.host.plugins.pending.as_ref()?.action,Action::Report(_)).then_some((
            "只读外部评审 · 未核验仓库与提交","仅导入此报告","拒绝",
            "内容来自外部，请逐项核对。仅保存到原对话，通知不含正文。未验证代码或测试，不执行命令。模型读取报告需另行批准。"))
    }
    pub(in crate::host) fn review_thread_changed(
        &mut self,
        peer: u64,
        m: &Value,
        reply: &Value,
        cx: &mut Context<Self>,
    ) {
        let current = match m["type"].as_str() {
            Some("thread.select") => &m["thread_id"],
            Some("thread.fork" | "thread.create") => &reply["thread"]["id"],
            _ => return,
        };
        if self
            .host
            .plugins
            .reviews
            .get(&peer)
            .is_some_and(|link| *current != link.thread)
            && let Some(link) = self.host.plugins.reviews.remove(&peer)
        {
            self.host
                .plugins
                .pending
                .take_if(|p| p.peer == peer && matches!(&p.action, Action::Report(_)));
            self.host
                .send(peer, link.frame(json!({"type":"terminal.closed"})));
            cx.notify();
        }
    }
    pub(super) fn expire_reviews(&mut self) {
        self.host
            .plugins
            .reviews
            .retain(|_, link| link.issued.elapsed() < LIFETIME);
        if let Some(p) = self.host.plugins.pending.as_mut()
            && let Action::Report(r) = &p.action
            && self
                .host
                .plugins
                .reviews
                .get(&p.peer)
                .is_none_or(|v| v.session != r.link.session)
        {
            p.revoked = true;
        }
    }
    pub(super) fn handle_review(
        &mut self,
        peer: u64,
        m: &Value,
        cx: &mut Context<Self>,
    ) -> Option<Value> {
        // A projection is never a report channel. Retain the original
        // native-only denial for every unbound submit, including a live PTY.
        if m["type"] != "terminal.review.open"
            && self
                .host
                .plugins
                .reviews
                .get(&peer)
                .is_none_or(|link| !link.matches(peer, m))
        {
            let mut reply = error(m, DENIED);
            reply["code"] = json!("native_only");
            return Some(reply);
        }
        match self.review_action(peer, m, cx) {
            Ok(data) => data,
            Err(e) => Some(error(
                m,
                if e.starts_with("无法读写") {
                    DENIED
                } else {
                    &e
                },
            )),
        }
    }
    fn review_action(
        &mut self,
        peer: u64,
        m: &Value,
        cx: &mut Context<Self>,
    ) -> Result<Option<Value>> {
        let kind = m["type"].as_str().ok_or(DENIED)?;
        if kind == "terminal.review.open" {
            if !self.studio.tools.plugin_idle() {
                return Err(BUSY.into());
            }
            let revision = self
                .host
                .browser
                .revision(m["thread_id"].as_str().ok_or(DENIED)?)
                .ok_or(DENIED)?;
            let link = Link::parse(peer, m, revision)?;
            let scope = link.scope(self)?;
            if self.host.plugins.reviews.contains_key(&peer) {
                return Err("当前连接已有评审窗口，请先关闭。".into());
            }
            let reply=link.frame(json!({"type":"terminal.opened","platform":"review_only","review_id":link.review,"review_prompt":scope.template()}));
            self.host.plugins.reviews.insert(peer, link);
            return Ok(Some(reply));
        }
        let link = self
            .host
            .plugins
            .reviews
            .get(&peer)
            .filter(|v| v.matches(peer, m))
            .ok_or(DENIED)?
            .clone();
        if kind == "terminal.review.close" && shape(m, &[]) {
            self.host.plugins.reviews.remove(&peer);
            self.expire_reviews();
            cx.notify();
            return Ok(Some(link.frame(json!({"type":"terminal.closed"}))));
        }
        if kind != "terminal.review.submit"
            || !shape(m, &["user_gesture", "report"])
            || m["user_gesture"] != true
        {
            return Err(DENIED.into());
        }
        if self.host.plugins.pending.is_some()
            || self.host.plugins.running.is_some()
            || self.host.plugins.retained().is_some()
            || self.studio.runtime.busy(Service::Tools)
            || !self.studio.tools.plugin_idle()
        {
            return Err(BUSY.into());
        }
        let scope = link.scope(self)?;
        let report = &m["report"];
        scope.validate(report)?;
        let preview = format!(
            "原对话 {} · 只读导入\n以下是未经独立验证的完整外部报告\n{}",
            link.thread,
            serde_json::to_string_pretty(report).map_err(|_| DENIED)?
        );
        self.host.plugins.pending = Some(Pending {
            ticket: Uuid::new_v4(),
            peer,
            received: Instant::now(),
            ready: false,
            revoked: false,
            request: json!({"type":kind}),
            action: Action::Report(Box::new(Report {
                link,
                raw: report.clone(),
                preview,
            })),
        });
        self.notice = "Chrome 请求审批，请在「工作资源 → 程序与工具」中核对。".into();
        cx.notify();
        Ok(None)
    }
}
#[cfg(test)]
mod tests;
