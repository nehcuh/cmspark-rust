//! Explicit, one-document hand-off from the existing extension. Separate from
//! authenticated Companion sessions and temporary Chrome. No tab enumeration,
//! model, persistence, URL commands, script commands or reconnect.
#[cfg(test)]
mod tests;
mod transport;

use async_channel::{Receiver, Sender};
use serde::Deserialize;
use std::{
    net::{Ipv4Addr, TcpListener},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};
use uuid::Uuid;
use zeroize::Zeroizing;

const PAIR_TIME: Duration = Duration::from_secs(90);
const READ_TIME: Duration = Duration::from_secs(90);
const ACT_TIME: Duration = Duration::from_secs(30);
const CLOSED: &str = "连接已结束，页面内容已清除。";
const INVALID: &str = "无法确认已绑定的扩展，请检查浏览器扩展连接。";
const FAILED: &str = "无法建立一次性连接，请重新配对。";
const EXPIRED: &str = "本次授权已过期，页面内容已清除。";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Page {
    origin: String,
    title: String,
    text: String,
    truncated: bool,
    links: Vec<String>,
}

impl Page {
    pub(crate) fn origin(&self) -> &str {
        &self.origin
    }
    pub(crate) fn title(&self) -> &str {
        &self.title
    }
    pub(crate) fn text(&self) -> &str {
        &self.text
    }
    pub(crate) fn truncated(&self) -> bool {
        self.truncated
    }
    pub(crate) fn links(&self) -> &[String] {
        &self.links
    }
    fn valid(&self) -> bool {
        let Ok(url) = url::Url::parse(&self.origin) else {
            return false;
        };
        let safe = |s: &str, max: usize| {
            s.len()<=max && !s.chars().any(|c| (c.is_control() && c!='\n') ||
                matches!(c,'\u{061c}'|'\u{200e}'|'\u{200f}'|'\u{202a}'..='\u{202e}'|'\u{2066}'..='\u{2069}'))
        };
        matches!(url.scheme(), "https" | "http")
            && url.origin().ascii_serialization() == self.origin
            && self.origin.len() <= 512
            && safe(&self.title, 1024)
            && !self.title.contains('\n')
            && safe(&self.text, 16384)
            && self.links.len() <= 12
            && self
                .links
                .iter()
                .all(|s| safe(s, 256) && !s.trim().is_empty() && !s.contains('\n'))
    }
}

pub enum Update {
    Bound,
    Read(Page),
    End(&'static str),
}

struct Session {
    owner: Uuid,
    cancel: Arc<AtomicBool>,
    updates: Receiver<Update>,
    request: Sender<usize>,
    code: Option<Zeroizing<String>>,
}
impl Drop for Session {
    fn drop(&mut self) {
        // Detach the window's observer on the UI thread before the listener
        // winds down. A late End must not wake an already disposed window.
        self.updates.close();
        self.cancel.store(true, Ordering::Release);
    }
}

#[derive(Default)]
pub struct State {
    session: Option<Session>,
    page: Option<Page>,
    pub requested: bool,
    pub notice: &'static str,
}

impl State {
    pub(crate) fn page(&self) -> Option<&Page> {
        self.page.as_ref()
    }
    pub fn clear(&mut self) {
        *self = Self::default()
    }
    pub fn code(&self) -> Option<&str> {
        self.session.as_ref()?.code.as_ref().map(|s| s.as_str())
    }
    pub fn start(
        &mut self,
        pinned: Option<&str>,
    ) -> Result<(Uuid, Receiver<Update>), &'static str> {
        if self.session.is_some() {
            return Err(FAILED);
        }
        if pinned.is_some_and(|id| !crate::host::wire::valid_extension(id)) {
            return Err(INVALID);
        }
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).map_err(|_| FAILED)?;
        #[cfg(target_os = "macos")]
        crate::host::listener::isolate(&listener).map_err(|_| FAILED)?;
        let port = listener.local_addr().map_err(|_| FAILED)?.port();
        let key = Zeroizing::new(Uuid::new_v4().simple().to_string());
        let code = Zeroizing::new(format!("CM1-{port}-{}", key.as_str()));
        let (tx, rx) = async_channel::bounded(3);
        let (request, commands) = async_channel::bounded(1);
        let stop = Arc::new(AtomicBool::new(false));
        let cancel = stop.clone();
        let id = pinned.map(str::to_owned);
        let owner = Uuid::new_v4();
        let deadline = Instant::now() + PAIR_TIME;
        std::thread::Builder::new()
            .name("selected-tab".into())
            .spawn(move || {
                let result = transport::serve(
                    listener,
                    id.as_deref(),
                    &key,
                    deadline,
                    &cancel,
                    &tx,
                    &commands,
                );
                let _ = tx.try_send(Update::End(result.unwrap_or_else(|e| e)));
            })
            .map_err(|_| FAILED)?;
        self.session = Some(Session {
            owner,
            cancel: stop,
            updates: rx.clone(),
            request,
            code: Some(code),
        });
        self.notice = "请在 90 秒内将单页连接码粘贴到 Chrome 侧栏。请勿转发。";
        Ok((owner, rx))
    }
    pub fn owner(&self) -> Option<Uuid> {
        self.session.as_ref().map(|s| s.owner)
    }
    pub fn request(&mut self, owner: Uuid, index: usize) {
        if self.owner() != Some(owner) {
            return;
        }
        if !self.requested
            && self.page.as_ref().is_some_and(|p| index < p.links.len())
            && self
                .session
                .as_ref()
                .is_some_and(|s| s.request.try_send(index).is_ok())
        {
            self.requested = true;
            self.notice = "等待 Chrome 侧栏确认。请再次核对目标地址。";
        }
    }
    pub fn apply(&mut self, owner: Uuid, update: Update) {
        let Some(session) = self.session.as_mut().filter(|s| s.owner == owner) else {
            return;
        };
        match update {
            Update::Bound => {
                session.code = None;
                self.notice = "配对成功。请在 Chrome 侧栏核对当前标签页并选择授权范围。";
            }
            Update::Read(page) => {
                self.notice = if page.links.is_empty() {
                    "只读快照，仅在本机显示。90 秒内自动清除。"
                } else {
                    "30 秒内可请求打开一个同站链接，仍需在 Chrome 侧栏确认。"
                };
                self.page = Some(page);
            }
            Update::End(note) => {
                self.clear();
                self.notice = note;
            }
        }
    }
}
