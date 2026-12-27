//! Desktop-only catalog. Entries have no activation rights: a connection is
//! saved as a private profile; a skill is inert reference text.
use crate::{
    Result, Store,
    execution::profile::{Profile, Target},
};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
mod catalog;
mod local;
pub(crate) mod market;
mod skills;
pub(crate) use skills::selected as selected_skill;

#[derive(Clone, PartialEq, Eq)]
pub(crate) enum Kind {
    Mcp(Target, bool),
    Skill(String),
    Restricted(&'static str),
    SavedMcp(Profile),
    SavedSkill,
}
#[derive(Clone, PartialEq, Eq)]
pub(crate) struct Entry {
    pub(crate) source: &'static str,
    pub(crate) name: String,
    pub(crate) description: String,
    pub(crate) kind: Kind,
}
impl Entry {
    fn mcp(source: &'static str, name: String, target: Target, needs_key: bool) -> Self {
        Self {
            source,
            name,
            description: String::new(),
            kind: Kind::Mcp(target, needs_key),
        }
    }
    fn described(mut self, description: String) -> Self {
        self.description = description;
        self
    }
    fn unsupported(source: &'static str, name: String, reason: &'static str) -> Self {
        Self {
            source,
            name,
            description: reason.to_owned(),
            kind: Kind::Restricted(reason),
        }
    }
    fn skill(source: &'static str, name: String, description: String, body: String) -> Self {
        Self {
            source,
            name,
            description,
            kind: Kind::Skill(body),
        }
    }
    pub(crate) fn is_skill(&self) -> bool {
        matches!(self.kind, Kind::Skill(_) | Kind::SavedSkill)
    }
    pub(crate) fn conflicts(&self, installed: &[Arc<Self>]) -> bool {
        installed.iter().any(|known|{
            (self.is_skill()==known.is_skill() && self.name.eq_ignore_ascii_case(&known.name))
            || matches!((&self.kind,&known.kind),(Kind::Mcp(target,_),Kind::SavedMcp(p)) if p.targets(target))
        })
    }
}

pub(crate) fn installed(db: &Store, skill: bool) -> Result<Vec<Arc<Entry>>> {
    if skill {
        return Ok(skills::installed(db)?
            .into_iter()
            .map(|(name, description)| {
                Arc::new(Entry {
                    source: "工作区",
                    name,
                    description,
                    kind: Kind::SavedSkill,
                })
            })
            .collect());
    }
    let mut list = Vec::new();
    for p in crate::execution::profile::list(db)?
        .into_iter()
        .filter(|p| p.mode().mcp())
    {
        list.push(Arc::new(Entry {
            source: "工作区",
            name: p.name.clone(),
            description: if p.disabled {
                "已停用"
            } else if p.shared {
                "可在配对面板中查看"
            } else {
                "仅限本机工作台"
            }
            .into(),
            kind: Kind::SavedMcp(p),
        }));
    }
    Ok(list)
}

pub(crate) fn save_skill(db: &Store, body: &str) -> Result<()> {
    skills::install(db, body)
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Tab {
    Discover,
    Local,
    Installed,
    Market,
}

fn for_kind(items: Vec<Entry>, skill: bool) -> Vec<Arc<Entry>> {
    items
        .into_iter()
        .filter(|entry| entry.is_skill() == skill)
        .map(Arc::new)
        .collect()
}

pub(crate) fn fetch(tab: Tab, skill: bool, stop: &AtomicBool) -> Result<Vec<Arc<Entry>>> {
    if stop.load(Ordering::Acquire) {
        return Err("已取消。".into());
    }
    let items = match tab {
        Tab::Local => {
            let home = std::env::home_dir().ok_or("无法确定用户目录。")?;
            // Opening one section never scans the other section's files.
            if skill {
                skills::discover(&home)
            } else {
                local::discover(&home)
            }
        }
        Tab::Discover => catalog::online(stop)?,
        Tab::Installed | Tab::Market => return Err("请从对应的目录读取。".into()),
    };
    Ok(for_kind(items, skill))
}

pub(crate) struct Hub {
    pub(crate) knowledge: bool,
    pub(crate) saved: Option<Arc<crate::store::host_resources::SavedDocument>>,
    pub(crate) tab: Tab,
    pub(crate) query: crate::Entity<crate::InputState>,
    pub(crate) _change: crate::Subscription,
    pub(crate) skill: bool,
    pub(crate) market: market::Market,
    pub(crate) featured: Vec<Arc<Entry>>,
    pub(crate) found: Option<Vec<Arc<Entry>>>,
    pub(crate) review: Option<Arc<Entry>>,
    pub(crate) program_review: Option<(String, String)>,
    pub(crate) pending: Option<Arc<AtomicBool>>,
    pub(crate) message: String,
    pub(crate) revision: uuid::Uuid,
}
impl Hub {
    pub(crate) fn new(
        query: crate::Entity<crate::InputState>,
        change: crate::Subscription,
        skill: bool,
        market: market::Market,
    ) -> Self {
        Self {
            tab: Tab::Discover,
            knowledge: false,
            saved: None,
            market,
            query,
            _change: change,
            skill,
            featured: for_kind(catalog::bundled(), skill),
            found: None,
            review: None,
            program_review: None,
            pending: None,
            message: String::new(),
            revision: uuid::Uuid::new_v4(),
        }
    }
    pub(crate) fn begin_read(&mut self) -> Arc<AtomicBool> {
        self.stop();
        let flag = Arc::new(AtomicBool::new(false));
        self.pending = Some(flag.clone());
        self.message.clear();
        flag
    }
    pub(crate) fn finish_read(&mut self, flag: &Arc<AtomicBool>) -> bool {
        if flag.load(Ordering::Acquire)
            || !self.pending.as_ref().is_some_and(|p| Arc::ptr_eq(p, flag))
        {
            return false;
        }
        self.pending = None;
        self.revision = uuid::Uuid::new_v4();
        true
    }
    pub(crate) fn stop(&mut self) {
        self.saved = None;
        self.review = None;
        self.market.origin = None;
        self.program_review = None;
        if let Some(flag) = self.pending.take() {
            flag.store(true, Ordering::Release);
        }
        self.revision = uuid::Uuid::new_v4();
    }
}
impl Drop for Hub {
    fn drop(&mut self) {
        self.stop()
    }
}
