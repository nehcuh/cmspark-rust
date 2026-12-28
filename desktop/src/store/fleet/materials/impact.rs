//! Local comparison for changes to a checklist or test records. Never use it to
//! authorize work, build a model context or replace an approved record.
use super::*;

#[derive(Clone, Default, Deserialize, Serialize)]
pub(super) struct Links {
    pub(super) passed: Vec<usize>,
    pub(super) failed: Vec<usize>,
}

impl Links {
    pub(super) fn verdict(&self) -> &'static str {
        match (self.passed.is_empty(), self.failed.is_empty()) {
            (false, false) => "conflict",
            (false, true) => "passed",
            (true, false) => "failed",
            (true, true) => "missing",
        }
    }

    fn evidence(&self) -> BTreeSet<usize> {
        self.passed.iter().chain(&self.failed).copied().collect()
    }
}

// One definition of a claim for the original review and the local diff.
// Evidence is tied to the source's exact position in the immutable binding.
pub(super) fn evaluate<'a>(
    target: &str,
    item: &str,
    records: impl Iterator<Item = (usize, &'a Record)>,
) -> (Links, Vec<usize>) {
    let mut links = Links::default();
    let mut excluded = vec![];
    for (index, record) in records {
        let Record::Test {
            tested,
            passed,
            failed,
            ..
        } = record
        else {
            continue;
        };
        let pass = passed.iter().any(|s| s == item);
        let fail = failed.iter().any(|s| s == item);
        if tested != target {
            if pass || fail {
                excluded.push(index);
            }
            continue;
        }
        if pass {
            links.passed.push(index);
        }
        if fail {
            links.failed.push(index);
        }
    }
    (links, excluded)
}

// Both components are validated tokens. Match across checklist reordering,
// but never across builds or different approval scopes.
fn claim_key(target: &str, item: &str) -> String {
    hex::encode(digest(&SHA256, format!("{target}\0{item}").as_bytes()).as_ref())
}

impl Snapshot {
    pub(super) fn bind_links(&mut self) -> Result<()> {
        let (target, required) = self.target_items()?;
        self.binding.links = required
            .iter()
            .map(|item| {
                (
                    claim_key(target, item),
                    evaluate(target, item, self.records.iter().enumerate()).0,
                )
            })
            .collect();
        Ok(())
    }
}

impl Binding {
    pub(super) fn selected_subset<'a>(&self, row: &'a Value) -> Option<BTreeSet<&'a str>> {
        let pinned = manual_ids(row)?;
        (self.item_review
            && pinned
                .iter()
                .all(|id| self.sources.iter().any(|s| s.id == *id)))
        .then_some(pinned)
    }

    pub(super) fn add_local_impact(&self, db: &Store, owner: i64, check: &mut Value) {
        if check["status"] == "stale_input"
            && check["stale_tasks"]
                .as_array()
                .is_some_and(|tasks| !tasks.iter().any(|id| id == "C"))
            && !self.links.is_empty()
            && let Some((diff, required)) = self.local_impact(db, owner)
            && !diff.is_empty()
        {
            if required != diff.len() || self.links.len() != diff.len() {
                check["item_changes"] =
                    json!({"added":required-diff.len(),"removed":self.links.len()-diff.len()});
            }
            check["impact"] = json!(diff);
        }
    }

    fn local_impact(&self, db: &Store, owner: i64) -> Option<(Vec<Value>, usize)> {
        let row = db.host_row(owner).ok()?;
        let selected = self.selected_subset(&row)?;
        let mut tests = BTreeMap::new();
        let mut unavailable = BTreeSet::new();
        let mut change = None;
        for (i, source) in self.sources.iter().enumerate() {
            if !selected.contains(source.id.as_str()) {
                if source.kind != "test" {
                    return None;
                }
                continue;
            }
            let taints = db.document_taints(false, &source.id).ok()?;
            if taints.to_mask() != source.stamp.mask {
                return None;
            }
            let body = db.knowledge_body(&source.id).ok()?;
            let stamp = Stamp::new(&body, &taints);
            let record = serde_json::from_str::<Record>(&body)
                .ok()
                .and_then(|record| {
                    let parsed = Source::from_record(&source.id, stamp, &record).ok()?;
                    Some((parsed, record))
                });
            match record {
                Some((parsed, _)) if parsed.kind != source.kind => return None,
                Some((
                    _,
                    Record::Change {
                        revision, requires, ..
                    },
                )) if revision == source.revision => change = Some((revision, requires)),
                Some((parsed, Record::Policy { .. })) if parsed == *source => (),
                Some((parsed, test @ Record::Test { .. })) => {
                    tests.insert(i, (parsed, test));
                }
                None if source.kind == "test" => {
                    unavailable.insert(i);
                }
                _ => return None,
            }
        }
        let (target, required) = change?;
        let mut rows = vec![];
        for item in &required {
            let Some(old) = self.links.get(&claim_key(&target, item)) else {
                continue;
            };
            let (next, _) = evaluate(&target, item, tests.iter().map(|(i, (_, r))| (*i, r)));
            let mut evidence = vec![];
            let refs = old.evidence();
            for &index in &refs {
                let source = self.sources.get(index)?;
                if source.tested.as_ref() != Some(&target) {
                    return None;
                }
                if selected.contains(source.id.as_str()) {
                    evidence.push(json!({"id":source.id,"revision":source.revision}));
                }
            }
            let previous = old.verdict();
            // For an unchanged polarity, only the references to that particular
            // item matter. A sibling test can change in the very same document.
            let same_refs = old.passed == next.passed
                && old.failed == next.failed
                && refs.iter().all(|i| {
                    tests
                        .get(i)
                        .is_some_and(|(s, _)| self.sources[*i].revision == s.revision)
                });
            let state = match next.verdict() {
                current if current == previous && same_refs => "unchanged",
                "conflict" => "conflict",
                _ if !refs.is_disjoint(&unavailable) => "uncertain",
                current if current == previous => "reference",
                "missing" => "lost",
                _ => "changed",
            };
            let mut row =
                json!({"item":item,"previous":previous,"state":state,"evidence":evidence});
            // Only selected, same-target, strictly parsed test metadata reaches
            // the local view. No text, openable digest or authority is issued.
            if state != "uncertain" {
                let refs_for = |indexes: &[usize]| {
                    indexes
                        .iter()
                        .map(|i| {
                            let source = &tests[i].0;
                            json!({"id":source.id,"revision":source.revision})
                        })
                        .collect::<Vec<_>>()
                };
                row["current"] =
                    json!({"passed":refs_for(&next.passed),"failed":refs_for(&next.failed)});
            }
            rows.push(row);
        }
        Some((rows, required.len()))
    }
}

impl Store {
    /// Apply only to the owning panel's display copy after computing its
    /// revision. Model tool results and archived boards keep the old contract.
    pub(crate) fn add_board_impact(&self, owner: i64, board: &mut Value) {
        if board["status"] == "open"
            && board["material_check"]["status"] == "stale_input"
            && let Ok(Some((plan, _))) = self.load_cooperation_readonly(owner)
            && let Some(binding) = plan.materials
        {
            binding.add_local_impact(self, owner, &mut board["material_check"]);
        }
    }
}
