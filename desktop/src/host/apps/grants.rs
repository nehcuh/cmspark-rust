use serde_json::{Value, json};
use std::collections::HashMap;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use uuid::Uuid;

const CONFIRMATION_PHRASE: &str = "我了解风险";
const REVIEW_TTL: Duration = Duration::from_secs(5 * 60);
const PENDING_TTL: Duration = Duration::from_secs(60);
const GRANT_TTL: Duration = Duration::from_secs(8 * 60 * 60);
const GRANT_TTL_MS: u64 = 8 * 60 * 60 * 1000;
const DEFAULT_CAP: u64 = 30;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Unattended,
    Maximum,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Scope {
    pub model: String,
    pub apps: Vec<(String, String)>,
}

struct Offer {
    id: Uuid,
    scope: Scope,
    deadline: Instant,
}

struct Pending {
    peer: u64,
    kind: Kind,
    id: Uuid,
    scope: Scope,
    deadline: Instant,
    max_budget_cap: u64,
    max_actions_cap: u64,
}

struct Active {
    id: Uuid,
    spent: u64,
    peer: u64,
    kind: Kind,
    scope: Scope,
    armed_at: u64,
    expires_at: u64,
    deadline: Instant,
    max_budget_cap: u64,
    max_actions_cap: u64,
}

#[derive(Default)]
pub struct Grants {
    offers: HashMap<u64, Offer>,
    pending: Option<Pending>,
    active: Option<Active>,
}

impl Kind {
    fn protocol(self) -> &'static str {
        match self {
            Self::Unattended => "security.unattended",
            Self::Maximum => "computer.maximum",
        }
    }
}

impl Grants {
    pub fn request(&mut self, peer: u64, m: &Value, scope: &Scope) -> Value {
        self.prune();
        match m.get("type").and_then(Value::as_str) {
            Some("security.unattended.status") => self.status(Kind::Unattended, peer),
            Some("security.unattended.arm") => self.arm_unattended(peer, m, scope),
            Some("security.unattended.disarm") => {
                let had_grant = self.cancel(peer, Kind::Unattended);
                let mut status = self.status(Kind::Unattended, peer);
                status
                    .as_object_mut()
                    .expect("status is an object")
                    .insert("had_grant".into(), json!(had_grant));
                status
            }
            Some("computer.maximum.get") => self.status(Kind::Maximum, peer),
            Some("computer.maximum.arm") => self.arm_maximum(peer, m, scope),
            Some("computer.maximum.revoke") => {
                self.cancel(peer, Kind::Maximum);
                self.status(Kind::Maximum, peer)
            }
            _ => json!({"type": "native.grant.error", "error": "unsupported request"}),
        }
    }

    pub fn pending(&self) -> Option<(u64, Kind, Uuid, Scope)> {
        self.pending.as_ref().and_then(|pending| {
            (pending.deadline > Instant::now()).then(|| {
                (
                    pending.peer,
                    pending.kind,
                    pending.id,
                    pending.scope.clone(),
                )
            })
        })
    }

    pub fn confirm(&mut self, id: Uuid, scope: &Scope, accept: bool) -> Option<(u64, Value)> {
        if self.pending.as_ref()?.id != id {
            return None;
        }
        let pending = self.pending.take()?;
        let now = Instant::now();
        let valid = accept
            && pending.deadline > now
            && self.active.is_none()
            && pending.scope == *scope
            && !scope.model.is_empty()
            && has_launch_app(scope);
        if !valid {
            return Some((pending.peer, rejection(pending.kind)));
        }

        let armed_at = now_ms();
        let active = Active {
            id: Uuid::new_v4(),
            spent: 0,
            peer: pending.peer,
            kind: pending.kind,
            scope: pending.scope,
            armed_at,
            expires_at: armed_at.saturating_add(GRANT_TTL_MS),
            deadline: now + GRANT_TTL,
            max_budget_cap: pending.max_budget_cap,
            max_actions_cap: pending.max_actions_cap,
        };
        self.active = Some(active);
        Some((pending.peer, self.status(pending.kind, pending.peer)))
    }

    pub(super) fn owner(&self) -> Option<(u64, Uuid)> {
        let active = self.active.as_ref()?;
        if expired(active, Instant::now(), now_ms()) {
            return None;
        }
        Some((active.peer, active.id))
    }
    pub(super) fn remaining_actions(&self, id: Uuid, peer: u64, scope: &Scope, token: &str) -> u64 {
        if !self.permits(peer, scope, token) {
            return 0;
        }
        let Some(a) = self.active.as_ref() else {
            return 0;
        };
        if a.id != id {
            return 0;
        }
        a.max_actions_cap
            .min(a.max_budget_cap)
            .saturating_sub(a.spent)
    }
    pub(super) fn take_action(&mut self, id: Uuid, peer: u64, scope: &Scope, token: &str) -> bool {
        if !self.permits(peer, scope, token) {
            return false;
        }
        let Some(a) = self.active.as_mut() else {
            return false;
        };
        if a.id != id || a.spent >= a.max_actions_cap.min(a.max_budget_cap) {
            return false;
        }
        a.spent += 1;
        true
    }
    pub(super) fn refund_action(&mut self, id: Uuid) {
        if let Some(a) = self.active.as_mut()
            && a.id == id
            && a.spent > 0
        {
            a.spent -= 1;
        }
    }
    pub fn disconnect(&mut self, peer: u64) {
        self.offers.remove(&peer);
        if self
            .pending
            .as_ref()
            .is_some_and(|pending| pending.peer == peer)
        {
            self.pending = None;
        }
        if self
            .active
            .as_ref()
            .is_some_and(|active| active.peer == peer)
        {
            self.active = None;
        }
    }

    pub fn idle(&self) -> bool {
        !self.occupied() && self.offers.is_empty()
    }
    pub(super) fn occupied(&self) -> bool {
        self.pending.is_some() || self.active.is_some()
    }
    pub fn available(&self) -> bool {
        self.active
            .as_ref()
            .is_some_and(|a| a.spent < a.max_actions_cap.min(a.max_budget_cap))
    }
    pub fn tick(&mut self, scope: &Scope) -> Vec<(u64, Value)> {
        let now = Instant::now();
        self.offers.retain(|_, offer| offer.deadline > now);
        if let Some(p) = self
            .pending
            .take_if(|p| p.deadline <= now || p.scope != *scope)
        {
            return vec![(p.peer, rejection(p.kind))];
        }
        let revoke = self
            .active
            .as_ref()
            .is_some_and(|active| active.scope != *scope || expired(active, now, now_ms()));
        if !revoke {
            return Vec::new();
        }
        let active = self.active.take().expect("active grant exists");
        vec![(active.peer, status_for(active.kind, active.peer, None))]
    }

    pub fn permits(&self, peer: u64, scope: &Scope, token: &str) -> bool {
        let Some(active) = self.active.as_ref() else {
            return false;
        };
        active.peer == peer
            && active.scope == *scope
            && !expired(active, Instant::now(), now_ms())
            && launch_token(token)
            && scope
                .apps
                .iter()
                .any(|(candidate, _)| candidate == token && launch_token(candidate))
    }

    fn prune(&mut self) {
        let now = Instant::now();
        self.offers.retain(|_, offer| offer.deadline > now);
        if self
            .pending
            .as_ref()
            .is_some_and(|pending| pending.deadline <= now)
        {
            self.pending = None;
        }
        if self
            .active
            .as_ref()
            .is_some_and(|active| expired(active, now, now_ms()))
        {
            self.active = None;
        }
    }

    fn cancel(&mut self, peer: u64, kind: Kind) -> bool {
        self.offers.remove(&peer);
        if self
            .pending
            .as_ref()
            .is_some_and(|pending| pending.peer == peer && pending.kind == kind)
        {
            self.pending = None;
        }
        if self
            .active
            .as_ref()
            .is_some_and(|active| active.peer == peer && active.kind == kind)
        {
            self.active = None;
            true
        } else {
            false
        }
    }

    fn status(&self, kind: Kind, peer: u64) -> Value {
        status_for(kind, peer, self.active.as_ref())
    }

    pub(super) fn discard_review(&mut self, peer: u64) {
        self.offers.remove(&peer);
    }

    // A blocked review is informational. It must invalidate the preceding
    // ticket and never become usable when the blocker later disappears.
    pub(super) fn review(
        &mut self,
        peer: u64,
        scope: &Scope,
        blockers: &[super::LaunchBlocker],
    ) -> Value {
        let id = Uuid::new_v4();
        self.discard_review(peer);
        let ready = blockers.is_empty()
            && !self.occupied()
            && !scope.model.is_empty()
            && has_launch_app(scope);
        if ready {
            self.offers.insert(
                peer,
                Offer {
                    id,
                    scope: scope.clone(),
                    deadline: Instant::now() + REVIEW_TTL,
                },
            );
        }
        let apps: Vec<Value> = scope
            .apps
            .iter()
            // Older clients gate submission solely on a nonempty app list.
            .filter(|(token, _)| ready && launch_token(token))
            .map(|(token, name)| json!({"token": token, "name": name}))
            .collect();
        json!({
            "type": "computer.maximum.reviewed",
            "review_id": id.to_string(),
            "apps": apps,
            "launch_blockers": blockers,
            "receiver": null,
            "retention_disclosure": "只支持无参数启动。不会截取或上传屏幕。",
            "scope": "launch_only"
        })
    }

    fn arm_unattended(&mut self, peer: u64, m: &Value, scope: &Scope) -> Value {
        if self.pending.is_some()
            || self.active.is_some()
            || !has_launch_app(scope)
            || scope.model.is_empty()
            || m["ack_desktop"] != true
            || m["ack_session"] != true
            || !valid_phrase(m)
            || forbidden_capability(m)
            || m.get("images").is_some_and(|v| v != false)
        {
            return rejection(Kind::Unattended);
        }
        let id = Uuid::new_v4();
        self.pending = Some(Pending {
            peer,
            kind: Kind::Unattended,
            id,
            scope: scope.clone(),
            deadline: Instant::now() + PENDING_TTL,
            max_budget_cap: cap(m.get("max_budget_cap")),
            max_actions_cap: cap(m.get("max_actions_cap")),
        });
        json!({"type": "native.approval.pending"})
    }

    fn arm_maximum(&mut self, peer: u64, m: &Value, scope: &Scope) -> Value {
        let offer = self.offers.remove(&peer);
        let Some(offer) = offer else {
            return json!({"type":"computer.maximum.error","error":"启动范围已失效，请重新检查并核对应用。"});
        };
        let review_id = m.get("review_id").and_then(Value::as_str);
        if self.pending.is_some()
            || self.active.is_some()
            || offer.deadline <= Instant::now()
            || review_id != Some(offer.id.to_string().as_str())
            || !valid_phrase(m)
            || forbidden_capability(m)
            || m.get("images").and_then(Value::as_bool) != Some(false)
            || scope.model.is_empty()
            || !has_launch_app(&offer.scope)
            || offer.scope != *scope
        {
            return rejection(Kind::Maximum);
        }
        self.pending = Some(Pending {
            peer,
            kind: Kind::Maximum,
            id: offer.id,
            scope: offer.scope,
            deadline: Instant::now() + PENDING_TTL,
            max_budget_cap: DEFAULT_CAP,
            max_actions_cap: DEFAULT_CAP,
        });
        json!({"type": "native.approval.pending"})
    }
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis()
        .try_into()
        .unwrap_or(u64::MAX)
}

fn expired(active: &Active, monotonic: Instant, wall_ms: u64) -> bool {
    active.deadline <= monotonic || active.expires_at <= wall_ms || active.armed_at > wall_ms
}

fn valid_phrase(m: &Value) -> bool {
    m.get("confirmation_phrase")
        .and_then(Value::as_str)
        .is_some_and(|phrase| phrase.trim() == CONFIRMATION_PHRASE)
}

fn forbidden_capability(m: &Value) -> bool {
    m.get("include_protocol").is_some_and(|v| v != false)
}

fn launch_token(token: &str) -> bool {
    token
        .strip_prefix("mac.app.")
        .is_some_and(|suffix| !suffix.is_empty())
}

fn has_launch_app(scope: &Scope) -> bool {
    scope.apps.iter().any(|(token, _)| launch_token(token))
}

fn cap(value: Option<&Value>) -> u64 {
    let number = match value {
        None => return DEFAULT_CAP,
        Some(Value::Number(number)) => number.as_f64(),
        Some(Value::String(string)) if string.trim().is_empty() => Some(0.0),
        Some(Value::String(string)) => string.trim().parse::<f64>().ok(),
        Some(Value::Bool(value)) => Some(if *value { 1.0 } else { 0.0 }),
        Some(Value::Null) => Some(0.0),
        _ => None,
    };
    match number {
        Some(number) if number.is_finite() => number.floor().clamp(1.0, 30.0) as u64,
        _ => DEFAULT_CAP,
    }
}

fn rejection(kind: Kind) -> Value {
    json!({
        "type": format!("{}.error", kind.protocol()),
        "error": "授权未生效，请重新查看并确认范围。"
    })
}

fn status_for(kind: Kind, peer: u64, active: Option<&Active>) -> Value {
    let active = active.filter(|active| active.peer == peer && active.kind == kind);
    match kind {
        Kind::Unattended => json!({
            "type": "security.unattended.status",
            "armed": active.is_some(),
            "armedAt": active.map(|active| active.armed_at),
            "expiresAt": active.map(|active| active.expires_at),
            "includeProtocol": false,
            "remainingMs": active.map_or(0,|a|a.expires_at.saturating_sub(now_ms())),
            "maxBudgetCap": active.map_or(DEFAULT_CAP, |active| active.max_budget_cap),
            "maxActionsCap": active.map_or(DEFAULT_CAP, |active| active.max_actions_cap),
            "scope": "launch_only"
        }),
        Kind::Maximum => json!({
            "type": "computer.maximum.status",
            "expiresAt": active.map(|active| active.expires_at),
            "scope": "launch_only"
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scope() -> Scope {
        Scope {
            model: "local-model".into(),
            apps: vec![
                ("mac.app.one".into(), "One".into()),
                ("mac.app.two".into(), "Two".into()),
            ],
        }
    }

    fn unattended_arm() -> Value {
        json!({
            "type": "security.unattended.arm",
            "confirmation_phrase": " 我了解风险 ",
            "ack_desktop":true,"ack_session":true,
            "max_budget_cap": 99,
            "max_actions_cap": 0
        })
    }

    fn arm_unattended(grants: &mut Grants, peer: u64, scope: &Scope) -> Uuid {
        assert_eq!(
            grants.request(peer, &unattended_arm(), scope),
            json!({"type": "native.approval.pending"})
        );
        let pending = grants.pending().expect("pending approval");
        assert_eq!(pending.0, peer);
        assert_eq!(pending.1, Kind::Unattended);
        assert_eq!(pending.3, *scope);
        pending.2
    }

    fn maximum_review(grants: &mut Grants, peer: u64, scope: &Scope) -> Value {
        grants.review(peer, scope, &[])
    }

    fn maximum_arm(review: &Value) -> Value {
        json!({
            "type": "computer.maximum.arm",
            "review_id": review["review_id"],
            "confirmation_phrase": "我了解风险",
            "images": false
        })
    }

    #[test]
    fn unattended_needs_local_approval_and_checks_every_permit() {
        let mut grants = Grants::default();
        let scope = scope();
        let bad = json!({
            "type": "security.unattended.arm",
            "confirmation_phrase": "wrong",
            "include_protocol": true
        });
        let error = grants.request(7, &bad, &scope);
        assert_eq!(error["type"], "security.unattended.error");
        assert!(!error.to_string().contains("wrong"));
        assert!(grants.pending().is_none());

        let id = arm_unattended(&mut grants, 7, &scope);
        assert!(!grants.permits(7, &scope, "mac.app.one"));
        assert!(grants.confirm(Uuid::new_v4(), &scope, true).is_none());
        let (_, status) = grants.confirm(id, &scope, true).expect("confirmed");
        assert_eq!(status["armed"], true);
        assert_eq!(status["scope"], "launch_only");
        assert_eq!(status["includeProtocol"], false);
        assert_eq!(status["maxBudgetCap"], 30);
        assert_eq!(status["maxActionsCap"], 1);
        assert_eq!(
            status["expiresAt"].as_u64().unwrap() - status["armedAt"].as_u64().unwrap(),
            GRANT_TTL_MS
        );
        assert!(grants.permits(7, &scope, "mac.app.one"));
        assert!(!grants.permits(8, &scope, "mac.app.one"));
        assert!(!grants.permits(7, &scope, "mac.app.other"));
        assert!(!grants.permits(7, &scope, "shell.exec"));
        let changed = Scope {
            model: "other".into(),
            ..scope.clone()
        };
        assert!(!grants.permits(7, &changed, "mac.app.one"));
        let (_, key) = grants.owner().unwrap();
        assert!(!grants.take_action(Uuid::new_v4(), 7, &scope, "mac.app.one"));
        assert!(grants.take_action(key, 7, &scope, "mac.app.one"));
        assert!(!grants.take_action(key, 7, &scope, "mac.app.one"));
        assert!(!grants.available());
        // The final budgeted action may still deliver its receipt.
        assert!(grants.permits(7, &scope, "mac.app.one"));
    }

    #[test]
    fn maximum_review_is_scoped_and_arm_is_one_time() {
        let mut grants = Grants::default();
        let mut scope = scope();
        scope
            .apps
            .push(("shell.exec".into(), "/private/path".into()));
        let review = maximum_review(&mut grants, 4, &scope);
        assert_eq!(review["scope"], "launch_only");
        assert_eq!(review["receiver"], Value::Null);
        assert_eq!(review["apps"].as_array().unwrap().len(), 2);
        assert!(review.get("model").is_none());
        assert!(!review.to_string().contains("local-model"));
        assert!(!review.to_string().contains("/private/path"));

        let mut arm = maximum_arm(&review);
        arm["images"] = json!(true);
        assert_eq!(
            grants.request(4, &arm, &scope)["type"],
            "computer.maximum.error"
        );
        assert!(grants.pending().is_none());
        assert_eq!(
            grants.request(4, &maximum_arm(&review), &scope)["type"],
            "computer.maximum.error"
        );

        let review = maximum_review(&mut grants, 4, &scope);
        assert_eq!(
            grants.request(5, &maximum_arm(&review), &scope)["type"],
            "computer.maximum.error"
        );
        assert_eq!(
            grants.request(4, &maximum_arm(&review), &scope),
            json!({"type": "native.approval.pending"})
        );
        let id = grants.pending().unwrap().2;
        grants.confirm(id, &scope, true).unwrap();
        assert!(grants.permits(4, &scope, "mac.app.two"));
        assert!(!grants.permits(4, &scope, "shell.exec"));
        assert!(!grants.permits(5, &scope, "mac.app.two"));
        assert_eq!(
            grants.request(4, &maximum_arm(&review), &scope)["type"],
            "computer.maximum.error"
        );
    }

    #[test]
    fn blocked_review_retires_peer_offer_and_cannot_be_armed_after_approval_ends() {
        let mut grants = Grants::default();
        let scope = scope();
        let earlier = maximum_review(&mut grants, 7, &scope);
        let request = arm_unattended(&mut grants, 8, &scope);
        grants.confirm(request, &scope, true).unwrap();
        let blocked = grants.review(7, &scope, &[super::super::LaunchBlocker::Busy]);
        assert_eq!(blocked["launch_blockers"], json!(["busy"]));
        assert_eq!(blocked["apps"], json!([]));
        assert!(grants.permits(8, &scope, "mac.app.one"));
        grants.disconnect(8);
        assert!(grants.idle());
        for stale in [earlier, blocked] {
            assert_eq!(
                grants.request(7, &maximum_arm(&stale), &scope)["type"],
                "computer.maximum.error"
            );
            assert!(grants.idle());
        }
        let fresh = maximum_review(&mut grants, 7, &scope);
        assert_eq!(fresh["launch_blockers"], json!([]));
        assert_eq!(
            grants.request(7, &maximum_arm(&fresh), &scope)["type"],
            "native.approval.pending"
        );
        assert!(grants.owner().is_none());
    }

    #[test]
    fn pending_and_review_expire_and_rejection_consumes_pending() {
        let mut grants = Grants::default();
        let scope = scope();
        let review = maximum_review(&mut grants, 1, &scope);
        grants.offers.get_mut(&1).unwrap().deadline = Instant::now();
        assert_eq!(
            grants.request(1, &maximum_arm(&review), &scope)["type"],
            "computer.maximum.error"
        );

        let id = arm_unattended(&mut grants, 1, &scope);
        grants.pending.as_mut().unwrap().deadline = Instant::now();
        assert!(grants.pending().is_none());
        let (_, error) = grants.confirm(id, &scope, true).unwrap();
        assert_eq!(error["type"], "security.unattended.error");
        assert!(!grants.permits(1, &scope, "mac.app.one"));

        let id = arm_unattended(&mut grants, 1, &scope);
        let (_, error) = grants.confirm(id, &scope, false).unwrap();
        assert_eq!(error["type"], "security.unattended.error");
        assert!(grants.confirm(id, &scope, true).is_none());
    }

    #[test]
    fn timeout_or_changed_pending_scope_notifies_once_and_burns_the_grant() {
        for expire in [false, true] {
            let mut grants = Grants::default();
            assert!(grants.idle());
            let mut scope = scope();
            let id = arm_unattended(&mut grants, 3, &scope);
            if expire {
                grants.pending.as_mut().unwrap().deadline = Instant::now();
            } else {
                scope.model.clear();
            }
            assert_eq!(grants.tick(&scope), vec![(3, rejection(Kind::Unattended))]);
            assert!(grants.tick(&scope).is_empty());
            assert!(grants.confirm(id, &scope, true).is_none());
            assert!(grants.idle());
        }
    }

    #[test]
    fn tick_enforces_both_clocks() {
        let mut grants = Grants::default();
        let scope = scope();
        let id = arm_unattended(&mut grants, 2, &scope);
        grants.confirm(id, &scope, true).unwrap();
        grants.active.as_mut().unwrap().deadline = Instant::now();
        let events = grants.tick(&scope);
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].0, 2);
        assert_eq!(events[0].1["armed"], false);
        assert_eq!(events[0].1["scope"], "launch_only");
        assert!(!grants.permits(2, &scope, "mac.app.one"));

        let id = arm_unattended(&mut grants, 2, &scope);
        grants.confirm(id, &scope, true).unwrap();
        grants.active.as_mut().unwrap().expires_at = 0;
        assert!(!grants.permits(2, &scope, "mac.app.one"));
        assert_eq!(grants.tick(&scope).len(), 1);
    }

    #[test]
    fn scope_change_revokes_and_peers_cannot_take_over() {
        let mut grants = Grants::default();
        let scope = scope();
        let id = arm_unattended(&mut grants, 10, &scope);
        assert_eq!(
            grants.request(11, &unattended_arm(), &scope)["type"],
            "security.unattended.error"
        );
        grants.request(11, &json!({"type": "security.unattended.disarm"}), &scope);
        assert_eq!(grants.pending().unwrap().0, 10);
        grants.confirm(id, &scope, true).unwrap();

        let changed = Scope {
            model: "changed".into(),
            ..scope.clone()
        };
        let events = grants.tick(&changed);
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].0, 10);
        assert!(!grants.permits(10, &scope, "mac.app.one"));

        let id = arm_unattended(&mut grants, 10, &scope);
        grants.disconnect(11);
        assert!(grants.pending().is_some());
        grants.disconnect(10);
        assert!(grants.pending().is_none());
        assert!(grants.confirm(id, &scope, true).is_none());
    }

    #[test]
    fn snapshot_mismatch_and_disconnect_revoke_maximum() {
        let mut grants = Grants::default();
        let scope = scope();
        let review = maximum_review(&mut grants, 3, &scope);
        let changed = Scope {
            model: "changed".into(),
            ..scope.clone()
        };
        assert_eq!(
            grants.request(3, &maximum_arm(&review), &changed)["type"],
            "computer.maximum.error"
        );
        assert!(grants.pending().is_none());

        let review = maximum_review(&mut grants, 3, &scope);
        assert_eq!(
            grants.request(3, &maximum_arm(&review), &scope),
            json!({"type": "native.approval.pending"})
        );
        let id = grants.pending().unwrap().2;
        let (_, error) = grants.confirm(id, &changed, true).unwrap();
        assert_eq!(error["type"], "computer.maximum.error");
        assert!(!grants.permits(3, &scope, "mac.app.one"));

        let review = maximum_review(&mut grants, 3, &scope);
        grants.request(3, &maximum_arm(&review), &scope);
        let id = grants.pending().unwrap().2;
        grants.confirm(id, &scope, true).unwrap();
        grants.disconnect(3);
        assert!(!grants.permits(3, &scope, "mac.app.one"));
        assert_eq!(grants.tick(&scope), Vec::new());
    }

    #[test]
    fn r30_p1_03_remaining_actions_tracks_single_launch_quota_for_batch_preflight() {
        let mut grants = Grants::default();
        let scope = scope();
        let id = arm_unattended(&mut grants, 7, &scope);
        let (_, status) = grants.confirm(id, &scope, true).expect("confirmed");
        assert_eq!(status["maxActionsCap"], 1);
        let (_, key) = grants.owner().unwrap();
        // Single-action grant allows 1st launch in a batch (prior_launches == 0)
        // and deterministically denies a 2nd launch in the same batch (prior_launches == 1).
        assert_eq!(grants.remaining_actions(key, 7, &scope, "mac.app.one"), 1);
        assert!(grants.remaining_actions(key, 7, &scope, "mac.app.one") > 0);
        assert!(grants.remaining_actions(key, 7, &scope, "mac.app.one") <= 1);
        assert_eq!(
            grants.remaining_actions(Uuid::new_v4(), 7, &scope, "mac.app.one"),
            0
        );
        assert!(grants.take_action(key, 7, &scope, "mac.app.one"));
        assert_eq!(grants.remaining_actions(key, 7, &scope, "mac.app.one"), 0);
        // R31-P1-03: pre-launch rejection refunds the action quota consistently.
        grants.refund_action(key);
        assert_eq!(grants.remaining_actions(key, 7, &scope, "mac.app.one"), 1);
    }
}
