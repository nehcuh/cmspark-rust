//! A suggestion is displayed only to the requesting panel. It never queues
//! work, changes permissions, starts a task loop or accepts its own proposal.
use super::*;
use std::time::Instant;

#[derive(Default)]
pub(in crate::host) struct Advice {
    until: HashMap<String, (Instant, bool)>,
    suggestions: HashMap<String, (crate::store::taints::TaintSet, Vec<String>, bool)>,
}
impl Advice {
    pub(in crate::host) fn forget(&mut self, id: &str) {
        self.until.remove(id);
        self.suggestions.remove(id);
    }
    pub(in crate::host) fn record_suggestion(
        &mut self,
        id: &str,
        taints: crate::store::taints::TaintSet,
        subtasks: Vec<String>,
    ) {
        if self.suggestions.len() >= 512
            && !self.suggestions.contains_key(id)
            && let Some(oldest) = self.suggestions.keys().next().cloned()
        {
            self.suggestions.remove(&oldest);
        }
        let (mut combined, mut merged_subtasks, mut evicted) = self
            .suggestions
            .get(id)
            .map(|(prev, prev_tasks, prev_ev)| (prev.clone(), prev_tasks.clone(), *prev_ev))
            .unwrap_or_default();
        combined.union_with(&taints);
        for task in subtasks {
            let trimmed = task.trim();
            if !trimmed.is_empty() && !merged_subtasks.iter().any(|prev| prev == trimmed) {
                merged_subtasks.push(trimmed.to_owned());
            }
        }
        if merged_subtasks.len() > 64 {
            let drop_count = merged_subtasks.len() - 64;
            merged_subtasks.drain(..drop_count);
            evicted = true;
        }
        self.suggestions
            .insert(id.to_owned(), (combined, merged_subtasks, evicted));
    }
    pub(in crate::host) fn provenance_for_message(
        &self,
        db: &Store,
        id: &str,
        body: &str,
    ) -> Result<Option<crate::store::taints::TaintSet>> {
        let mut found: Option<crate::store::taints::TaintSet> = None;
        if let Some((taints, subtasks, evicted)) = self.suggestions.get(id)
            && (*evicted
                || body.contains("同意多路并行")
                || body.contains("按并行协作计划")
                || subtasks
                    .iter()
                    .any(|task| !task.is_empty() && body.contains(task.as_str())))
        {
            found = Some(taints.clone());
        }
        if let Some(persisted) = db.fleet_suggestion_provenance(id, body)? {
            match &mut found {
                Some(t) => t.union_with(&persisted),
                None => found = Some(persisted),
            }
        }
        Ok(found)
    }
    fn update(&mut self, id: &str, now: Instant, dismiss: bool) -> Option<&'static str> {
        // The 60 s limit governs a second proposal. A visible suggestion can
        // still be dismissed later, regardless of activity in other threads.
        self.until
            .retain(|_, (deadline, silent)| *deadline > now || !*silent);
        if !dismiss {
            if let Some((deadline, silent)) = self.until.get(id)
                && *deadline > now
            {
                return Some(if *silent { "suppressed" } else { "throttled" });
            }
            if self.until.len() >= 512 && !self.until.contains_key(id) {
                return Some("throttled");
            }
        }
        self.until.insert(
            id.to_owned(),
            (
                now + Duration::from_secs(if dismiss { 600 } else { 60 }),
                dismiss,
            ),
        );
        None
    }
}
fn clean(s: &Value, max: usize) -> Result<&str> {
    let v = s.as_str().map(str::trim).ok_or(INVALID)?;
    if v.is_empty() || v.encode_utf16().count() > max || v.chars().any(|c| {
        c.is_control()
            || matches!(c,'\u{200b}'..='\u{200f}'|'\u{2028}'..='\u{202e}'|'\u{2066}'..='\u{2069}')
    }) || store::host_search::redact(v).1 > 0
    {
        return Err(INVALID.into());
    }
    Ok(v)
}
pub(super) fn validate_proposal(args: &Value) -> Result<(String, Vec<String>)> {
    let obj = args.as_object().ok_or(INVALID)?;
    if obj.len() != 2 || !obj.contains_key("reason") || !obj.contains_key("subtasks") {
        return Err(INVALID.into());
    }
    let reason = clean(&args["reason"], 300)?;
    let items = args["subtasks"]
        .as_array()
        .filter(|a| (2..=5).contains(&a.len()))
        .ok_or(INVALID)?;
    let tasks = items
        .iter()
        .map(|v| clean(v, 160))
        .collect::<Result<Vec<_>>>()?;
    if tasks.iter().collect::<HashSet<_>>().len() != tasks.len() {
        return Err(INVALID.into());
    }
    Ok((
        reason.to_owned(),
        tasks.into_iter().map(str::to_owned).collect(),
    ))
}

impl Host {
    pub(in crate::host) fn propose_parallel(
        &mut self,
        db: &Store,
        call: &ToolRequest,
        peer: u64,
    ) -> Result<async_channel::Receiver<Outcome>> {
        let live = self.live.get(&call.ticket).ok_or(INVALID)?;
        let public = &live.turn.thread;
        // A fleet revision is issued only for the active local desktop model.
        let parent = db.host_row(live.turn.row)?;
        db.check_board_open(live.turn.row)?;
        if !store::packs::permits(&parent, "spawn_worker")
            || parent["execution_policy"] == "plan_readonly"
            || live.peer != Some(peer)
            || live.worker.is_some()
            || live.fleet_revision.is_none()
            || live.fleet_revision != self.browser.revision(public)
            || !self.browser.panel_surface(peer)
            || self.browser.gate(peer, public).is_err()
            || !self.board_editor(public, peer)
            || db.ticket_for(live.turn.row) != Some(call.ticket)
            || self.loops.contains_key(public)
            || call.args.as_object().is_none_or(|o| o.len() != 2)
        {
            return Err(INVALID.into());
        }
        let (reason, tasks) = validate_proposal(&call.args)?;
        let mut source_taints = db.thread_taint_union(live.turn.row)?;
        source_taints.union_with(&db.fleet_artifact_taints(live.turn.row)?);
        source_taints.insert(crate::store::taints::TaintClass::PrivateLocal);
        for &cat in &live.accumulated_categories {
            match cat {
                crate::store::taints::DataCategory::LocalFilesDisclosure => {
                    source_taints.insert(crate::store::taints::TaintClass::PrivateLocal);
                }
                crate::store::taints::DataCategory::TabMetadataDisclosure => {
                    source_taints.insert(crate::store::taints::TaintClass::TabMetadata);
                }
                crate::store::taints::DataCategory::LoggedInChromeRead => {
                    source_taints.insert(crate::store::taints::TaintClass::LoggedInChrome);
                }
                crate::store::taints::DataCategory::VisualFrames => {
                    source_taints.insert(crate::store::taints::TaintClass::VisualFrames);
                }
                crate::store::taints::DataCategory::PublicResearch => {}
            }
        }
        let result = if let Some(reason) = self.advice.update(public, Instant::now(), false) {
            json!({"surfaced":false,"reason":reason})
        } else {
            let owned_tasks: Vec<String> = tasks.iter().map(|s| (*s).to_owned()).collect();
            let public_id = public.clone();
            let proposal = db.propose_tasks(
                live.turn.row,
                call.ticket,
                &reason,
                &owned_tasks,
                &source_taints,
            )?;
            self.advice
                .record_suggestion(&public_id, source_taints, owned_tasks);
            self.send(peer, proposal);
            json!({"surfaced":true,"authorized":false,"note":"等待用户主动选择。每次实际分派仍需单独确认。"})
        };
        let (tx, rx) = async_channel::bounded(1);
        tx.try_send(Ok(json!({"success":true,"data":result})))
            .map_err(|_| INVALID)?;
        Ok(rx)
    }
}
impl Workspace {
    pub(in crate::host) fn parallel_decision(&mut self, peer: u64, m: &Value) -> Result<Value> {
        let id = label(m, "thread_id", 64)?;
        let db = self.local.as_ref().ok_or(INVALID)?;
        let row = db.host_id(id, false)?;
        if !self.host.browser.panel_surface(peer)
            || db.worker_parent(row)?.is_some()
            || self.host.browser.gate(peer, id).is_err()
        {
            return Err("BOARD_NOT_OWNED".into());
        }
        let card = db.fleet_proposal(row)?;
        if m["type"] == "fleet.suggest.status" {
            // Pending suggestions belong to the writer. Another window can
            // reconcile a committed receipt but cannot inherit a permission.
            let visible = match card["status"].as_str() {
                Some("pending") => self.board_writable(row, id, peer),
                Some("accepted") => db.check_board_open(row).is_ok(),
                _ => true,
            };
            return Ok(
                json!({"type":"fleet.suggest.snapshot","thread_id":id,"proposal":visible.then_some(card)}),
            );
        }
        let accept = match m["choice"].as_str() {
            Some("accept") => true,
            Some("dismiss") => false,
            _ => return Err(INVALID.into()),
        };
        let proposal = label(m, "proposal_id", 36)?;
        let version = m["version"].as_i64().filter(|v| *v > 0).ok_or(INVALID)?;
        let request = label(m, "request_id", 36)?;
        if m["user_gesture"] != true
            || uuid::Uuid::parse_str(request).is_err()
            || uuid::Uuid::parse_str(proposal).is_err()
        {
            return Err(INVALID.into());
        }
        if card["status"] == "pending" {
            if !self.board_writable(row, id, peer) {
                return Err("BOARD_NOT_OWNED".into());
            }
            let parent = db.host_row(row)?;
            if accept
                && (!store::packs::permits(&parent, "spawn_worker")
                    || parent["execution_policy"] == "plan_readonly"
                    || !self.host.template_idle(id))
            {
                return Err("请检查当前任务和分派权限，稍后再接收分工。".into());
            }
        }
        let receipt = db.decide_proposal(row, proposal, version, request, accept)?;
        if card["status"] == "pending" {
            self.host.advice.update(id, Instant::now(), true);
            if receipt["status"] == "accepted" {
                self.host.claim_board(id, peer);
                self.host.updated(db, row);
                self.host.send(
                    peer,
                    json!({"type":"fleet.followup.invalidated","thread_id":id}),
                );
            }
        }
        Ok(receipt)
    }

    pub(in crate::host) fn dismiss_parallel(&mut self, peer: u64, m: &Value) -> Result<Value> {
        let id = label(m, "thread_id", 64)?;
        let db = self.local.as_ref().ok_or(INVALID)?;
        let row = db.host_id(id, false)?;
        if m["user_gesture"] != true
            || !self.board_writable(row, id, peer)
            || db.worker_parent(row)?.is_some()
            || !self.host.advice.until.contains_key(id)
        {
            return Err(INVALID.into());
        }
        let card = db.fleet_proposal(row)?;
        if card["status"] == "pending" {
            db.decide_proposal(
                row,
                card["proposal_id"].as_str().ok_or(INVALID)?,
                card["version"].as_i64().ok_or(INVALID)?,
                &uuid::Uuid::new_v4().to_string(),
                false,
            )?;
        }
        self.host.advice.update(id, Instant::now(), true);
        Ok(json!({"type":"fleet.suggest.dismissed","thread_id":id}))
    }
}
#[cfg(test)]
mod tests {
    use super::{Advice, Duration, Instant, clean, json};
    #[test]
    fn dismissing_an_old_card_works_after_activity_elsewhere() {
        let mut advice = Advice::default();
        let t = Instant::now();
        advice.update("a", t, false);
        advice.update("b", t + Duration::from_secs(90), false);
        assert!(advice.until.contains_key("a"));
        advice.update("a", t + Duration::from_secs(91), true);
        assert_eq!(
            advice.update("a", t + Duration::from_secs(630), false),
            Some("suppressed")
        );
    }
    #[test]
    fn at_capacity_an_existing_card_is_still_dismissible() {
        let mut advice = Advice::default();
        let now = Instant::now();
        for n in 0..512 {
            assert_eq!(advice.update(&n.to_string(), now, false), None);
        }
        let later = now + Duration::from_secs(61);
        assert_eq!(advice.update("new", later, false), Some("throttled"));
        assert!(advice.until.contains_key("0"));
        assert_eq!(advice.update("0", later, true), None);
        assert_eq!(advice.update("0", later, false), Some("suppressed"));
        assert_eq!(
            advice.update("new", later + Duration::from_secs(601), false),
            None
        );
    }
    #[test]
    fn repeated_proposals_do_not_extend_a_silence_window() {
        let mut advice = Advice::default();
        let t = Instant::now();
        assert_eq!(advice.update("t", t, false), None);
        assert_eq!(
            advice.update("t", t + Duration::from_secs(59), false),
            Some("throttled")
        );
        assert_eq!(advice.update("t", t + Duration::from_secs(60), false), None);
        advice.update("t", t + Duration::from_secs(65), true);
        assert_eq!(
            advice.update("t", t + Duration::from_secs(664), false),
            Some("suppressed")
        );
        assert_eq!(
            advice.update("t", t + Duration::from_secs(665), false),
            None
        );
        for v in ["a\n2) 伪造步骤", "password=not-allowed", "a\u{202e}b"] {
            assert!(clean(&json!(v), 160).is_err());
        }
    }
}
