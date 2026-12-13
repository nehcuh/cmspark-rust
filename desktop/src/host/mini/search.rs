//! Private, read-only Mini search. No model, tools, paths, active board changes
//! or broadcasts. The owner checks the paired connection at every yield.
use crate::{
    Workspace,
    store::{
        Store,
        host_resources::passages::{self, CHANGED, Cursor, Passage, Version},
    },
};
use gpui_kit::{AsyncApp, WeakEntity};
use ring::digest::{Context, SHA256};
use serde_json::{Value, json};
use std::time::{Duration, Instant};

mod render;
use render::Matcher;
#[cfg(test)]
mod tests;

type Result<T> = std::result::Result<T, String>;
const INVALID: &str = "请重新搜索后打开结果。";
const DISCONNECTED: &str = "连接已切换，请重新搜索。";
pub(crate) const PAGE: usize = 25;

enum Request {
    Read {
        matcher: Option<Matcher>,
        thread: Option<String>,
        id: String,
    },
    List(Box<Search>),
}
struct Search {
    matcher: Matcher,
    offset: usize,
    anchor: Option<String>,
    docs: Vec<(f64, Value)>,
    hash: Context,
    page: Vec<Value>,
    seen: usize,
    more: bool,
    stale: bool,
}
fn field(m: &Value, key: &str) -> Result<String> {
    m[key]
        .as_str()
        .filter(|v| !v.is_empty() && v.len() <= 256 && !v.contains(char::is_control))
        .map(str::to_owned)
        .ok_or_else(|| INVALID.into())
}
fn allowed(m: &Value, keys: &[&str]) -> Result<()> {
    if m.as_object().is_none_or(|o| {
        o.keys().any(|key| {
            !matches!(key.as_str(), "type" | "op" | "id" | "scope") && !keys.contains(&key.as_str())
        })
    }) {
        return Err(INVALID.into());
    }
    Ok(())
}
impl Request {
    fn parse(m: &Value) -> Result<Self> {
        let full = match m.get("scope") {
            None => false,
            Some(s) if s == "passages" => true,
            _ => return Err(INVALID.into()),
        };
        let matcher = || {
            Matcher::new(
                m["query"]
                    .as_str()
                    .filter(|q| q.len() <= 4096)
                    .ok_or(INVALID)?,
                full,
            )
        };
        match m["op"].as_str() {
            Some("search") => {
                allowed(
                    m,
                    if full {
                        &["query", "offset", "anchor"]
                    } else {
                        &["query"]
                    },
                )?;
                let offset = match m.get("offset") {
                    None => 0,
                    Some(v) => v
                        .as_u64()
                        .filter(|n| *n <= 100_000)
                        .ok_or("无效的搜索页码。")? as usize,
                };
                let anchor = m.get("anchor").map(|_| field(m, "anchor")).transpose()?;
                Ok(Self::List(Box::new(Search {
                    matcher: matcher()?,
                    offset,
                    anchor,
                    docs: vec![],
                    hash: Context::new(&SHA256),
                    page: vec![],
                    seen: 0,
                    more: false,
                    stale: false,
                })))
            }
            Some("read") => {
                let (thread, id) = if !full {
                    allowed(m, &["doc_id"])?;
                    (None, field(m, "doc_id")?)
                } else if m["kind"] == "knowledge" {
                    allowed(m, &["kind", "doc_id", "query"])?;
                    (None, field(m, "doc_id")?)
                } else if m["kind"] == "message" {
                    allowed(m, &["kind", "thread_id", "message_id", "query"])?;
                    (Some(field(m, "thread_id")?), field(m, "message_id")?)
                } else {
                    return Err(INVALID.into());
                };
                Ok(Self::Read {
                    matcher: full.then(matcher).transpose()?,
                    thread,
                    id,
                })
            }
            _ => Err(INVALID.into()),
        }
    }
}

impl Search {
    // Documents are bounded and arrive before any message. Drain them in
    // score order, interleaving one per message. Keep just the visible page
    // plus its digest, even when the user pages deep into history.
    fn feed(&mut self, batch: Vec<Passage>) -> bool {
        for p in batch {
            if let Some((score, hit)) = self.matcher.find(p, false) {
                if hit["kind"] == "message" {
                    self.order_docs();
                    if let Some((_, doc)) = self.docs.pop() {
                        self.accept(doc);
                    }
                    self.accept(hit);
                    if self.more || self.stale {
                        return true;
                    }
                } else {
                    self.docs.push((score, hit));
                }
            }
        }
        false
    }
    fn order_docs(&mut self) {
        if self.seen == 0 {
            self.docs.sort_unstable_by(|(ascore, a), (bscore, b)| {
                ascore
                    .total_cmp(bscore)
                    .then_with(|| b["id"].as_str().cmp(&a["id"].as_str()))
            });
        }
    }
    fn accept(&mut self, hit: Value) {
        if self.page.len() == PAGE {
            self.more = true;
            return;
        }
        let key = json!([hit["kind"], hit["id"], hit["message_id"]]);
        self.hash.update(key.to_string().as_bytes());
        self.hash.update(b"\n");
        self.seen += 1;
        if self.seen == self.offset
            && self.anchor.as_deref() != Some(&hex::encode(self.hash.clone().finish()))
        {
            self.stale = true;
        }
        if self.seen > self.offset {
            self.page.push(hit);
        }
    }
    fn page(mut self) -> Value {
        self.order_docs();
        while let Some((_, doc)) = self.docs.pop() {
            self.accept(doc);
            if self.stale || self.more {
                break;
            }
        }
        if !self.matcher.full {
            return json!({"hits":self.page});
        }
        if self.seen < self.offset || self.stale {
            return json!({"hits":[],"has_more":false,"stale":true});
        }
        if self.more {
            return json!({"hits":self.page,"has_more":true,"anchor":hex::encode(self.hash.finish())});
        }
        json!({"hits":self.page,"has_more":false})
    }
}

#[derive(Clone, Copy)]
enum Owner<'a> {
    Panel(u64),
    Desktop(&'a std::sync::atomic::AtomicBool),
}

fn connected<T>(
    this: &WeakEntity<Workspace>,
    cx: &mut AsyncApp,
    owner: Owner<'_>,
    f: impl FnOnce(&Store) -> Result<T>,
) -> Result<T> {
    this.update(cx, |w, _| {
        if w.studio.quitting
            || w.studio.migration.busy()
            || match owner {
                Owner::Panel(peer) => {
                    !w.host.active(peer)
                        || !w.host.peers.contains(&peer)
                        || !w.host.browser.panel_surface(peer)
                }
                Owner::Desktop(cancel) => cancel.load(std::sync::atomic::Ordering::Acquire),
            }
        {
            return Err(DISCONNECTED.into());
        }
        f(w.local.as_ref().ok_or(DISCONNECTED)?)
    })
    .map_err(|_| DISCONNECTED.to_owned())?
}

pub(super) async fn request(
    this: WeakEntity<Workspace>,
    cx: &mut AsyncApp,
    peer: u64,
    m: Value,
) -> Result<Value> {
    run(this, cx, Owner::Panel(peer), m).await
}

pub(crate) async fn desktop(
    this: WeakEntity<Workspace>,
    cx: &mut AsyncApp,
    cancel: &std::sync::atomic::AtomicBool,
    m: Value,
) -> Result<Value> {
    run(this, cx, Owner::Desktop(cancel), m).await
}
async fn run(
    this: WeakEntity<Workspace>,
    cx: &mut AsyncApp,
    owner: Owner<'_>,
    m: Value,
) -> Result<Value> {
    let start = Instant::now();
    let version = connected(&this, cx, owner, Version::at)?;
    let response = match Request::parse(&m)? {
        Request::Read {
            matcher,
            thread,
            id,
        } => {
            let item = connected(&this, cx, owner, |db| {
                passages::read(db, thread.as_deref(), &id)
            })?;
            cx.background_executor()
                .spawn(async move { render::read(matcher, item) })
                .await?
        }
        Request::List(mut scan) => {
            let mut cursor = connected(&this, cx, owner, |db| Cursor::new(db, scan.matcher.full))?;
            loop {
                if start.elapsed() >= Duration::from_secs(30) {
                    return Err(passages::LIMIT_REACHED.into());
                }
                let batch = connected(&this, cx, owner, |db| {
                    version.check(db)?;
                    cursor.next(db)
                })?;
                let Some(batch) = batch else {
                    break;
                };
                let (scan_out, done) = cx
                    .background_executor()
                    .spawn(async move {
                        let done = scan.feed(batch);
                        (scan, done)
                    })
                    .await;
                scan = scan_out;
                if done {
                    break;
                }
            }
            cx.background_executor()
                .spawn(async move { scan.page() })
                .await
        }
    };
    connected(&this, cx, owner, |db| version.check(db))?;
    Ok(response)
}
