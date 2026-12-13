//! A separate read-only capability for one version chosen on the desktop.
//! It never grants the panel access to a directory, media or an assistant.
use super::*;
use crate::{Page, store::jobs::extension::shared::Selection};
use gpui_kit::{PromptButton, PromptLevel, Window};
use std::collections::HashSet;

const TTL: Duration = Duration::from_secs(300);
const UNAVAILABLE: &str = "本次只读分享未生效，请核对会议版本和配对连接。";

struct Snapshot {
    selection: Selection,
    alias: String,
    title: String,
    when: String,
    prompt: String,
    transcript: Vec<Value>,
    notes: Option<String>,
}

impl Snapshot {
    fn read(db: &Store, id: u64) -> Result<Self, String> {
        let (selection, text, notes) = Selection::load(db, id)?;
        let check = |body: &str| {
            assistant::clean(body, 200_000)
                .map(|_| ())
                .map_err(|_| "文字过长或包含敏感字段，请精简并移除敏感内容后再分享。")
        };
        check(&text)?;
        if let Some(notes) = &notes {
            check(notes)?;
        }
        let transcript: Vec<_> = text
            .lines()
            .filter(|line| !line.trim().is_empty())
            .take(2001)
            .map(|line| json!({"text":line,"source":"user_edit"}))
            .collect();
        let size = serde_json::to_vec(&(&transcript, &notes))
            .map_err(|_| UNAVAILABLE)?
            .len();
        if transcript.is_empty() || transcript.len() > 2000 || size > 512 * 1024 {
            return Err("本版内容过长，请先精简后再分享。".into());
        }
        let title = if notes.is_some() {
            "桌面分享 · 转写和纪要"
        } else {
            "桌面分享 · 转写"
        }
        .to_owned();
        let details = notes
            .as_ref()
            .map(|n| format!("及直接关联的纪要 #{id}（{} 字）", n.chars().count()))
            .unwrap_or_default();
        let prompt = format!(
            "将转写 #{}（{} 字）{details}分享给当前唯一配对的 Chrome 连接，仅供查看 5 分钟。\n\n不包含音视频、截图、参考笔记或其他版本，也不会调用模型。你可以提前撤销，已被复制的内容无法收回。",
            selection.text_id(),
            text.chars().count()
        );
        let when = chrono::DateTime::from_timestamp(selection.started(), 0)
            .ok_or(UNAVAILABLE)?
            .to_rfc3339();
        Ok(Self {
            selection,
            alias: Uuid::new_v4().to_string(),
            title,
            when,
            prompt,
            transcript,
            notes,
        })
    }
    fn header(&self, ttl: u64) -> Value {
        json!({"id":self.alias,"title":self.title,"started_at":self.when,"status":"ready",
            "desktop_read_only":true,"desktop_expires_in_ms":ttl})
    }
}

struct Grant {
    peer: u64,
    snapshot: Snapshot,
    until: Instant,
    inspected: Instant,
    requests: HashSet<String>,
}
impl Grant {
    fn new(peer: u64, snapshot: Snapshot) -> Self {
        Self {
            peer,
            snapshot,
            until: Instant::now() + TTL,
            inspected: Instant::now(),
            requests: HashSet::new(),
        }
    }
    fn reply(&mut self, peer: u64, m: &Value, db: &Store) -> Api<Value> {
        if peer != self.peer
            || self.until <= Instant::now()
            || m["v"] != 1
            || !m.as_object().is_some_and(|o| {
                o.keys()
                    .all(|k| matches!(k.as_str(), "id" | "meeting_id" | "type" | "v"))
            })
        {
            return Err(DENIED);
        }
        let id = m["id"]
            .as_str()
            .filter(|s| !s.trim().is_empty() && s.len() <= 200 && !s.contains(char::is_control))
            .ok_or(BAD)?;
        let detail = match m["type"].as_str() {
            Some("meeting.list") if m.get("meeting_id").is_none_or(|id| id == "") => false,
            Some("meeting.get") if m["meeting_id"] == self.snapshot.alias => true,
            _ => return Err(DENIED),
        };
        if self.requests.len() >= 512 || !self.requests.insert(id.to_owned()) {
            return Err(STALE);
        }
        if !self.snapshot.selection.verified(db) {
            self.until = Instant::now();
            return Err(STALE);
        }
        let remaining = self
            .until
            .saturating_duration_since(Instant::now())
            .as_millis() as u64;
        if remaining == 0 {
            return Err(STALE);
        }
        let mut header = self.snapshot.header(remaining);
        if !detail {
            return Ok(json!({"type":"meeting.list_result","v":1,"meetings":[header]}));
        }
        header["transcript"] = json!(self.snapshot.transcript);
        if let Some(notes) = &self.snapshot.notes {
            header["minutes"] = json!({"raw_md":notes});
        }
        Ok(json!({"type":"meeting.get_result","v":1,"meeting":header}))
    }
}

#[derive(Default)]
pub(super) struct Sharing {
    pending: Option<(u64, Uuid)>,
    open: Option<Grant>,
}

impl Sharing {
    pub(super) fn disconnect(&mut self, peer: u64) {
        if self.open.as_ref().is_some_and(|s| s.peer == peer)
            || self.pending.is_some_and(|(p, _)| p == peer)
        {
            *self = Self::default();
        }
    }
    pub(super) fn pending(&self) -> bool {
        self.pending.is_some()
    }
}

impl Meetings {
    pub(crate) fn sharing(&self) -> bool {
        self.sharing.open.is_some()
    }
}

impl Workspace {
    pub(crate) fn can_share_meeting(&self) -> bool {
        self.page == Page::Meetings
            && !self.host.meetings.exiting
            && self.meeting_peer().is_some()
            && !self.review_busy()
            && !self.host.meetings.busy()
            && !self.host.meetings.granted()
    }
    pub(crate) fn share_meeting(&mut self, id: u64, w: &mut Window, cx: &mut Context<Self>) {
        if !self.can_share_meeting()
            || !self
                .studio
                .meetings
                .iter()
                .any(|j| j.id == id && j.shareable_text())
        {
            self.notice = UNAVAILABLE.into();
            cx.notify();
            return;
        }
        let (Some(peer), Some(db)) = (self.meeting_peer(), self.local.as_ref()) else {
            return;
        };
        let worker = match db.meeting_worker() {
            Ok(worker) => worker,
            Err(e) => {
                self.notice = e;
                cx.notify();
                return;
            }
        };
        let ticket = (peer, Uuid::new_v4());
        let view = self.studio.meeting_context;
        self.host.meetings.sharing.pending = Some(ticket);
        self.notice.clear();
        cx.notify();
        cx.spawn_in(w, async move |this, cx| {
            let snapshot = cx
                .background_executor()
                .spawn(async move { Snapshot::read(&worker, id) })
                .await;
            let answer = this
                .update_in(cx, |s, w, cx| {
                    if s.host.meetings.sharing.pending != Some(ticket) {
                        return None;
                    }
                    let snapshot = match snapshot {
                        Ok(data)
                            if s.meeting_peer() == Some(peer)
                                && s.page == Page::Meetings
                                && s.studio.meeting_context == view =>
                        {
                            data
                        }
                        other => {
                            s.host.meetings.sharing.pending = None;
                            s.notice = other.err().unwrap_or_else(|| UNAVAILABLE.into());
                            cx.notify();
                            return None;
                        }
                    };
                    let answer = w.prompt(
                        PromptLevel::Warning,
                        "允许 Chrome 侧栏只读查看这份会议档案？",
                        Some(&snapshot.prompt),
                        &[
                            PromptButton::cancel("取消"),
                            PromptButton::new("仅分享 5 分钟"),
                        ],
                        cx,
                    );
                    Some((snapshot, answer))
                })
                .ok()
                .flatten();
            let Some((snapshot, answer)) = answer else {
                return;
            };
            let asked = Instant::now();
            let ok = answer.await == Ok(1);
            let _ = this.update_in(cx, |s, _, cx| {
                if s.host.meetings.sharing.pending != Some(ticket) {
                    return;
                }
                s.host.meetings.sharing.pending = None;
                if ok
                    && s.studio.meeting_context == view
                    && asked.elapsed() < Duration::from_secs(90)
                    && s.can_share_meeting()
                    && s.meeting_peer() == Some(peer)
                    && s.local
                        .as_ref()
                        .is_some_and(|db| snapshot.selection.verified(db))
                {
                    s.host.meetings.sharing.open = Some(Grant::new(peer, snapshot));
                    s.host
                        .send(peer, json!({"type":"meeting.list_changed","v":1}));
                    s.notice = "已允许当前连接查看本版文字。可从 Chrome 的最近会议打开。".into();
                } else if ok {
                    s.notice = UNAVAILABLE.into();
                }
                cx.notify();
            });
        })
        .detach();
    }
    pub(super) fn end_share(&mut self) {
        if let Some(g) = self.host.meetings.sharing.open.take() {
            self.host.send(
                g.peer,
                json!({"type":"meeting.list_changed","v":1,"expired_share_id":g.snapshot.alias}),
            );
        }
        self.host.meetings.sharing.pending = None;
    }
    pub(super) fn poll_share(&mut self, cx: &mut Context<Self>) {
        if !self.host.meetings.sharing() && !self.host.meetings.sharing.pending() {
            return;
        }
        let peer = self.meeting_peer();
        let share = &mut self.host.meetings.sharing;
        if share
            .pending
            .is_some_and(|(owner, _)| peer != Some(owner) || self.page != Page::Meetings)
        {
            share.pending = None;
            cx.notify();
        }
        let Some(g) = share.open.as_mut() else { return };
        let invalid = peer != Some(g.peer)
            || g.until <= Instant::now()
            || (g.inspected.elapsed() >= Duration::from_secs(1) && {
                g.inspected = Instant::now();
                self.local
                    .as_ref()
                    .is_none_or(|db| !g.snapshot.selection.current(db))
            });
        if invalid {
            self.end_share();
            cx.notify();
        }
    }
    pub(super) fn read_share(&mut self, peer: u64, m: &Value) -> Value {
        let result = (|| {
            if self.meeting_peer() != Some(peer) {
                return Err(DENIED);
            }
            let grant = self.host.meetings.sharing.open.as_mut().ok_or(DENIED)?;
            grant.reply(peer, m, self.local.as_ref().ok_or(DENIED)?)
        })();
        result.unwrap_or_else(|_|json!({"type":"meeting.error","v":1,"code":"share_unavailable","message":"本次只读分享无效或已结束，请在桌面重新选择档案。"}))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::{
        jobs::{Kind, extension::Writer},
        private_test_dir,
    };

    #[test]
    fn read_only_permission_binds_one_connection_revision_and_correlation_id() {
        let tmp = private_test_dir();
        let db = Store::open(tmp.path()).unwrap();
        let dir = db.meeting_dir().unwrap();
        let mut writer = Writer::new(&dir).unwrap();
        let text = writer
            .append("[00:00:00.000–00:00:01.000] 已确认的合成发言\n")
            .unwrap();
        text.commit(&db, false).unwrap();
        let original = db.jobs(true, 1).unwrap().remove(0);
        assert!(Snapshot::read(&db, original.id).is_err());
        text.commit(&db, true).unwrap();
        let note = Writer::stage(&dir, Kind::Minutes, "已确认的合成纪要").unwrap();
        note.publish(&db, Kind::Minutes, Some(&text), "测试")
            .unwrap();
        drop((writer, text, note));
        let id = db.jobs(true, 1).unwrap()[0].id;
        let mut grant = Grant::new(7, Snapshot::read(&db, id).unwrap());
        let mut query =
            json!({"v":1,"type":"meeting.get","meeting_id":grant.snapshot.alias,"id":"read"});
        assert!(grant.reply(8, &query, &db).is_err());
        let msg = grant.reply(7, &query, &db).unwrap();
        assert_eq!(msg["meeting"]["minutes"]["raw_md"], "已确认的合成纪要");
        assert!(
            msg["meeting"]["transcript"][0]["text"]
                .as_str()
                .unwrap()
                .contains("合成发言")
        );
        assert!(grant.reply(7, &query, &db).is_err());
        let mut fresh = Grant::new(7, Snapshot::read(&db, original.id).unwrap());
        assert!(fresh.reply(7, &query, &db).is_err());
        query["meeting_id"] = json!(fresh.snapshot.alias);
        assert!(
            fresh.reply(7, &query, &db).unwrap()["meeting"]
                .get("minutes")
                .is_none()
        );
        fresh.until = Instant::now();
        query["id"] = json!("new");
        assert!(fresh.reply(7, &query, &db).is_err());
        query["meeting_id"] = json!(grant.snapshot.alias);
        let path = original.existing(&dir).unwrap();
        std::fs::rename(path, dir.join("unshared")).unwrap();
        assert!(grant.reply(7, &query, &db).is_err());
        assert_eq!(db.jobs(true, 5).unwrap().len(), 2);
        let mut sharing = Sharing {
            open: Some(grant),
            pending: None,
        };
        sharing.disconnect(7);
        assert!(sharing.open.is_none());
    }
}
