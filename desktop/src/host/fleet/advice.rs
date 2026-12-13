//! A suggestion is displayed only to the requesting panel. It never queues
//! work, changes permissions, starts a task loop or accepts its own proposal.
use super::*;
use std::time::Instant;

#[derive(Default)]
pub(in crate::host) struct Advice {
    until: HashMap<String, (Instant, bool)>,
}
impl Advice {
    pub(in crate::host) fn forget(&mut self, id: &str) {
        self.until.remove(id);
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
        let reason = clean(&call.args["reason"], 300)?;
        let items = call.args["subtasks"]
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
        let result = if let Some(reason) = self.advice.update(public, Instant::now(), false) {
            json!({"surfaced":false,"reason":reason})
        } else {
            self.send(
                peer,
                json!({"type":"fleet.suggest","thread_id":public,"reason":reason,"subtasks":tasks}),
            );
            json!({"surfaced":true,"authorized":false,"note":"等待用户主动选择。每次实际分派仍需单独确认。"})
        };
        let (tx, rx) = async_channel::bounded(1);
        tx.try_send(Ok(json!({"success":true,"data":result})))
            .map_err(|_| INVALID)?;
        Ok(rx)
    }
}
impl Workspace {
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
