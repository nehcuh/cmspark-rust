//! Task-scoped `EvidenceStore` separating `Observed`, `Verified`, and `OutcomeUnknown`
//! records with strictly sanitized `display_url`s and `BTreeSet<TaintClass>` union
//! propagation (`docs/ROADMAP.md` §§3.1, 3.3, 3.5, §4 Phase 2B).

use super::policy::{TrustDomain, sanitize_display_url_str};
use crate::store::taints::TaintSet;
use std::collections::HashMap;

const MAX_EVIDENCE_PER_TASK: usize = 64;
const MAX_EXCERPT_CHARS: usize = 400;
const MAX_TITLE_CHARS: usize = 180;

/// Honest three-state evidence verification status (`DESIGN.md` & `docs/ROADMAP.md` §3.5).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum VerificationState {
    /// Content or search candidate observed, not yet verified as a completed action outcome.
    Observed,
    /// Action or source read completed with verified post-condition / receipt.
    Verified,
    /// Side-effecting action crossed the dispatch boundary without a trustworthy terminal
    /// receipt. Automatic replay is strictly prohibited until human inspection.
    OutcomeUnknown,
}

impl VerificationState {
    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) const fn label(self) -> &'static str {
        match self {
            Self::Observed => "已观察",
            Self::Verified => "已核验",
            Self::OutcomeUnknown => "结果待核对",
        }
    }
}

/// One sanitized evidence entry attached strictly to a single `task_id`.
/// Never stores raw unredacted URLs with query tokens, credentials, or userinfo.
#[derive(Clone, Debug, PartialEq, Eq)]
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) struct EvidenceEntry {
    pub(crate) id: u64,
    pub(crate) task_id: String,
    pub(crate) domain: TrustDomain,
    pub(crate) tool_name: String,
    pub(crate) display_url: String,
    pub(crate) title: String,
    pub(crate) excerpt: String,
    pub(crate) verification: VerificationState,
    pub(crate) captured_at_ms: i64,
    pub(crate) published_hint: Option<String>,
    pub(crate) taints: TaintSet,
}

#[derive(Clone, Debug)]
struct TaskBucket {
    #[cfg_attr(not(test), allow(dead_code))]
    thread_id: String,
    next_id: u64,
    entries: Vec<EvidenceEntry>,
    accumulated_taints: TaintSet,
    has_outcome_unknown: bool,
    updated_seq: u64,
}

/// Task-isolated evidence store.
/// Invariant: Every read/write is strictly partitioned by `task_id`; Task A can NEVER
/// read, mutate, or inherit evidence or taints from Task B.
#[derive(Default)]
pub(crate) struct EvidenceStore {
    buckets: HashMap<String, TaskBucket>,
    seq: u64,
}

impl EvidenceStore {
    pub(crate) fn init_task(&mut self, task_id: &str, thread_id: &str, initial_taints: &TaintSet) {
        self.seq = self.seq.saturating_add(1);
        let seq = self.seq;
        self.buckets.insert(
            task_id.to_owned(),
            TaskBucket {
                thread_id: thread_id.to_owned(),
                next_id: 1,
                entries: Vec::new(),
                accumulated_taints: initial_taints.clone(),
                has_outcome_unknown: false,
                updated_seq: seq,
            },
        );
    }

    /// Remove a terminal task's evidence bucket atomically alongside `TaskCoordinator`
    /// pruning so live/active tasks are NEVER independently evicted (`P1-14`).
    pub(crate) fn remove_task(&mut self, task_id: &str) {
        self.buckets.remove(task_id);
    }

    /// Union additional taint provenance (e.g. from Chrome/Sidepanel tool calls) into
    /// an existing task's evidence partition (`P1-04`).
    pub(crate) fn record_taints(&mut self, task_id: &str, taints: &TaintSet) {
        if let Some(bucket) = self.buckets.get_mut(task_id) {
            self.seq = self.seq.saturating_add(1);
            bucket.updated_seq = self.seq;
            bucket.accumulated_taints.union_with(taints);
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn record(
        &mut self,
        task_id: &str,
        domain: TrustDomain,
        tool_name: &str,
        raw_or_display_url: &str,
        title: &str,
        excerpt: &str,
        verification: VerificationState,
        published_hint: Option<String>,
        entry_taints: TaintSet,
    ) -> Option<EvidenceEntry> {
        let bucket = self.buckets.get_mut(task_id)?;
        self.seq = self.seq.saturating_add(1);
        bucket.updated_seq = self.seq;
        let id = bucket.next_id;
        bucket.next_id = bucket.next_id.saturating_add(1);
        bucket.accumulated_taints.union_with(&entry_taints);
        if verification == VerificationState::OutcomeUnknown {
            bucket.has_outcome_unknown = true;
        }
        let clean_url = sanitize_display_url_str(raw_or_display_url);
        let clean_title = truncate_clean(title, MAX_TITLE_CHARS);
        let clean_excerpt = truncate_clean(excerpt, MAX_EXCERPT_CHARS);
        let entry = EvidenceEntry {
            id,
            task_id: task_id.to_owned(),
            domain,
            tool_name: tool_name.to_owned(),
            display_url: clean_url,
            title: clean_title,
            excerpt: clean_excerpt,
            verification,
            captured_at_ms: chrono::Utc::now().timestamp_millis(),
            published_hint: published_hint.map(|h| truncate_clean(&h, 64)),
            taints: entry_taints,
        };
        if bucket.entries.len() >= MAX_EVIDENCE_PER_TASK {
            bucket.entries.remove(0);
        }
        bucket.entries.push(entry.clone());
        Some(entry)
    }

    pub(crate) fn entries_for_task(&self, task_id: &str) -> Vec<EvidenceEntry> {
        self.buckets
            .get(task_id)
            .map(|b| b.entries.clone())
            .unwrap_or_default()
    }

    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) fn taints_for_task(&self, task_id: &str) -> TaintSet {
        self.buckets
            .get(task_id)
            .map(|b| b.accumulated_taints.clone())
            .unwrap_or_else(TaintSet::unknown_legacy)
    }

    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) fn has_outcome_unknown(&self, task_id: &str) -> bool {
        self.buckets
            .get(task_id)
            .is_some_and(|b| b.has_outcome_unknown)
    }

    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) fn thread_id_for_task(&self, task_id: &str) -> Option<&str> {
        self.buckets.get(task_id).map(|b| b.thread_id.as_str())
    }
}

fn truncate_clean(raw: &str, max_chars: usize) -> String {
    let redacted = crate::store::host_search::redact(raw).0;
    let collapsed: String = redacted.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut out = String::new();
    for (idx, ch) in collapsed.chars().enumerate() {
        if idx >= max_chars {
            out.push('…');
            break;
        }
        if !ch.is_control() {
            out.push(ch);
        }
    }
    out
}
