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
mod skills;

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

pub(crate) fn installed(db: &Store) -> Result<Vec<Arc<Entry>>> {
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
    for (name, description) in skills::installed(db)? {
        list.push(Arc::new(Entry {
            source: "工作区",
            name,
            description,
            kind: Kind::SavedSkill,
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
}

pub(crate) fn fetch(tab: Tab, stop: &AtomicBool) -> Result<Vec<Arc<Entry>>> {
    let items = match tab {
        Tab::Local => {
            let home = std::env::home_dir().ok_or("无法确定用户目录。")?;
            let mut list = local::discover(&home);
            if stop.load(Ordering::Acquire) {
                return Err("已取消。".into());
            }
            list.extend(skills::discover(&home));
            list
        }
        Tab::Discover => catalog::online(stop)?,
        Tab::Installed => return Err("本机已安装列表无需联网。".into()),
    };
    Ok(items.into_iter().map(Arc::new).collect())
}

pub(crate) struct Hub {
    pub(crate) tab: Tab,
    pub(crate) query: crate::Entity<crate::InputState>,
    pub(crate) _change: crate::Subscription,
    pub(crate) filter: Option<bool>,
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
    ) -> Self {
        Self {
            tab: Tab::Discover,
            query,
            _change: change,
            filter: None,
            featured: catalog::bundled().into_iter().map(Arc::new).collect(),
            found: None,
            review: None,
            program_review: None,
            pending: None,
            message: String::new(),
            revision: uuid::Uuid::new_v4(),
        }
    }
    pub(crate) fn stop(&mut self) {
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
