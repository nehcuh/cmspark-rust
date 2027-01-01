//! A permission choice is only a proposal until the matching run is confirmed.
//! Desktop project trust never replaces launch, forwarding or patch approval.
use super::*;
use crate::execution::{
    AgentAccess as Policy,
    profile::{self, Profile},
};
use uuid::Uuid;
#[cfg(test)]
mod tests;
mod view;

const STALE: &str = "项目、连接或工具权限已变化。草稿保留，请重新核对。";

impl Policy {
    fn key(self) -> Option<&'static str> {
        match self {
            Self::Ask => None,
            Self::Read => Some("read"),
            Self::Auto => Some("auto"),
            Self::Never => Some("never"),
        }
    }
    fn label(self) -> &'static str {
        match self {
            Self::Ask => "跟随助手",
            Self::Read => "自动读取",
            Self::Auto => "自动 · YOLO",
            Self::Never => "免询问",
        }
    }
    fn description(self) -> &'static str {
        match self {
            Self::Ask => "保留助手设置。交给桌面的单文件读取逐次确认，其他操作申请拒绝。",
            Self::Read => {
                "自动批准工作目录内可核实的单文件读取，拒绝其他工具申请。助手自身权限不变。"
            }
            Self::Auto => {
                "桌面仅自动允许工作目录内核实过的单文件读取。仅 Kimi 切换至 YOLO，可自行改文件、运行命令。OpenCode 保留原模式。"
            }
            Self::Never => {
                "桌面自动允许支持的工具申请，包括目录外读写、执行命令和联网。OpenCode 保留原模式，仅 Kimi 切换至 Auto。"
            }
        }
    }
    fn general_only(self) -> bool {
        matches!(self, Self::Auto | Self::Never)
    }
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
struct Choice {
    policy: Policy,
    project: bool,
}

#[derive(Clone, PartialEq, Eq)]
pub(super) struct Grant {
    choice: Choice,
    project: Option<String>,
    connection: String,
    fingerprint: String,
}

impl Grant {
    pub(super) fn elevated(&self) -> bool {
        self.choice.policy.general_only()
    }

    fn verify(&self, t: &Tools, db: &Store, p: &Prepared) -> Result<()> {
        if t.agent_owner
            .as_ref()
            .is_none_or(|owner| owner.project != self.project)
            || t.profiles
                .selected
                .as_ref()
                .is_none_or(|v| v.connection_id() != self.connection || !v.current_in(db))
            || (self.elevated() && !t.agent.general())
            || profile::identity(p)? != self.fingerprint
        {
            return Err(STALE.into());
        }
        if self.choice.project && self.saved(db)? != Some(self.choice.policy) {
            return Err(STALE.into());
        }
        Ok(())
    }

    fn saved(&self, db: &Store) -> Result<Option<Policy>> {
        saved(
            db,
            self.project.as_deref(),
            &self.connection,
            &self.fingerprint,
        )
    }
}

fn saved(db: &Store, project: Option<&str>, id: &str, fingerprint: &str) -> Result<Option<Policy>> {
    let Some(project) = project else {
        return Ok(None);
    };
    match db.acp_trust(project, id, fingerprint)?.as_deref() {
        Some("read") => Ok(Some(Policy::Read)),
        Some("auto") => Ok(Some(Policy::Auto)),
        Some("never") => Ok(Some(Policy::Never)),
        None => Ok(None),
        _ => Err(STALE.into()),
    }
}

struct Review {
    ticket: Uuid,
    grant: Grant,
    previous: Option<Policy>,
    remember: bool,
}

#[derive(Default)]
pub(super) struct Controls {
    open: bool,
    fingerprint: Option<String>,
    staged: Option<Policy>,
    review: Option<Review>,
}
impl Controls {
    pub(super) fn reset(&mut self) {
        self.open = false;
        self.staged = None;
        self.review = None;
    }
    pub(super) fn bind(&mut self, profile: Option<&Profile>) {
        self.reset();
        self.fingerprint = profile
            .filter(|v| v.mode() == Mode::Agent)
            .and_then(|v| v.prepare(Mode::Agent, "核对连接", "").ok())
            .and_then(|p| profile::identity(&p).ok());
    }
}

impl Tools {
    pub(super) fn discard_agent_review(&mut self) {
        self.pending = None;
        self.agent.cancel_review();
        self.access.review = None;
        self.direct_request = None;
        self.expanded_request = None;
    }

    fn saved_policy(&self, db: &Store) -> Result<Option<Policy>> {
        let Some(fp) = self.access.fingerprint.as_deref() else {
            return Ok(None);
        };
        let Some(id) = self.profiles.selected.as_ref().map(Profile::connection_id) else {
            return Ok(None);
        };
        saved(
            db,
            self.agent_owner.as_ref().and_then(|a| a.project.as_deref()),
            id,
            fp,
        )
    }

    fn effective_choice(&self, saved: Option<Policy>) -> Choice {
        if let Some(v) = self.conversation.as_ref().and_then(|s| s.access.as_ref()) {
            return v.choice;
        }
        let policy = self.access.staged.or(saved).unwrap_or_default();
        if policy.general_only() && !self.agent.general() {
            return Choice::default();
        }
        Choice {
            policy,
            project: self.access.staged.is_none() && saved.is_some(),
        }
    }

    pub(super) fn access_intent_changed(&mut self) {
        self.access.reset();
        if self.elevated_session() {
            self.conversation = None;
            self.reconnect = None;
        }
    }
    pub(super) fn elevated_session(&self) -> bool {
        self.conversation
            .as_ref()
            .and_then(|s| s.access.as_ref())
            .is_some_and(Grant::elevated)
    }
}

impl Workspace {
    pub(super) fn prepare_access(&mut self, p: &Prepared) -> Result<()> {
        if !self.dedicated_agent() || p.mode != Mode::Agent {
            return Ok(());
        }
        let db = self.local.as_ref().ok_or(STALE)?;
        let t = &mut self.studio.tools;
        let Some(profile) = t.profiles.selected.as_ref() else {
            return Ok(());
        };
        let fingerprint = profile::identity(p)?;
        if t.access.fingerprint.as_ref() != Some(&fingerprint) {
            t.access.bind(Some(profile));
            return Err(STALE.into());
        }
        let previous = t.saved_policy(db)?;
        let choice = t.effective_choice(previous);
        let grant = Grant {
            choice,
            project: t.agent_owner.as_ref().ok_or(STALE)?.project.clone(),
            connection: profile.connection_id().into(),
            fingerprint,
        };
        grant.verify(t, db, p)?;
        t.access.open = false;
        t.access.review = Some(Review {
            ticket: p.ticket,
            grant,
            previous,
            remember: false,
        });
        Ok(())
    }

    pub(super) fn confirm_access(&mut self, p: &mut Prepared) -> Result<()> {
        if !self.dedicated_agent() || p.mode != Mode::Agent {
            return Ok(());
        }
        let db = self.local.as_ref().ok_or(STALE)?;
        let t = &mut self.studio.tools;
        let Some(review) = t.access.review.take().filter(|r| r.ticket == p.ticket) else {
            // No persisted authority may be inferred by an older launch path.
            if t.elevated_session() {
                return Err(STALE.into());
            }
            return Ok(());
        };
        let mut grant = review.grant;
        grant.verify(t, db, p)?;
        if grant.saved(db)? != review.previous {
            return Err(STALE.into());
        }
        p.desktop_access(grant.choice.policy)?;
        if review.remember {
            let project = grant.project.as_deref().ok_or(STALE)?;
            let policy = grant.choice.policy.key().ok_or(STALE)?;
            db.set_acp_trust(project, &grant.connection, &grant.fingerprint, Some(policy))?;
            grant.choice.project = true;
        }
        if let Some(session) = &mut t.conversation {
            session.access = Some(grant);
        }
        t.access.reset();
        Ok(())
    }

    pub(super) fn bind_followup_access(&self, p: &mut Prepared) -> Result<()> {
        let t = &self.studio.tools;
        let Some(grant) = t.conversation.as_ref().and_then(|s| s.access.as_ref()) else {
            return Ok(());
        };
        if !self.dedicated_agent() && grant.choice.policy != Policy::Ask {
            return Err(STALE.into());
        }
        grant.verify(t, self.local.as_ref().ok_or(STALE)?, p)?;
        p.desktop_access(grant.choice.policy)
    }
}
