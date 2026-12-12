//! Offline candidate for ComposerLeaseRegistry. No transport or global state.
#![forbid(unsafe_code)]

mod revision;
use revision::matches_revision;
use std::collections::HashMap;

const MAX_SAFE_REV: u64 = (1 << 53) - 1;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Holder {
    Panel,
    Overlay,
}

#[derive(Debug, PartialEq, Eq)]
pub struct State {
    pub thread_id: String,
    pub holder: Holder,
    pub rev: u64,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Error {
    EmptyThread,
    RevisionMismatch(State),
    RevisionExhausted,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Change {
    pub state: State,
    pub released: Option<State>,
}

#[derive(Default, Debug, PartialEq, Eq)]
pub struct Registry {
    revisions: HashMap<String, u64>,
    // A single pointer encodes exclusivity. Switching never scans thread history.
    overlay: Option<String>,
}

impl Registry {
    pub fn get(&self, id: &str) -> Result<State, Error> {
        if id.is_empty() {
            return Err(Error::EmptyThread);
        }
        let holder = if self.overlay.as_deref() == Some(id) {
            Holder::Overlay
        } else {
            Holder::Panel
        };
        Ok(State {
            thread_id: id.to_owned(),
            holder,
            rev: self.revisions.get(id).copied().unwrap_or(0),
        })
    }

    pub fn claim(&mut self, id: &str, holder: Holder, rev: u64) -> Result<Change, Error> {
        let current = self.get(id)?;
        if !matches_revision(current.rev, rev) {
            return Err(Error::RevisionMismatch(current));
        }

        // Check both increments before publishing either change.
        let next = next_rev(current.rev)?;
        let released = if holder == Holder::Overlay {
            self.release_all_overlay(Some(id))?
        } else {
            None
        };
        if holder == Holder::Overlay {
            self.overlay = Some(id.to_owned());
        } else if current.holder == Holder::Overlay {
            self.overlay = None;
        }
        self.revisions.insert(id.to_owned(), next);
        Ok(Change {
            state: State {
                holder,
                rev: next,
                ..current
            },
            released,
        })
    }

    pub fn release(&mut self, id: &str, rev: u64) -> Result<Change, Error> {
        self.claim(id, Holder::Panel, rev)
    }

    pub fn release_all_overlay(&mut self, except: Option<&str>) -> Result<Option<State>, Error> {
        let Some(id) = self.overlay.as_deref() else {
            return Ok(None);
        };
        if Some(id) == except {
            return Ok(None);
        }
        let mut state = self.get(id)?;
        state.rev = next_rev(state.rev)?;
        state.holder = Holder::Panel;
        self.revisions.insert(state.thread_id.clone(), state.rev);
        self.overlay = None;
        Ok(Some(state))
    }
}

fn next_rev(current: u64) -> Result<u64, Error> {
    if current >= MAX_SAFE_REV {
        return Err(Error::RevisionExhausted);
    }
    Ok(current + 1)
}

#[cfg(test)]
mod tests {
    use super::*;
    use Holder::{Overlay, Panel};

    #[test]
    fn stale_claim_cannot_displace_owner() {
        let mut r = Registry::default();
        r.claim("a", Overlay, 0).unwrap();
        let b = r.get("b").unwrap();
        assert_eq!(r.claim("b", Overlay, 1), Err(Error::RevisionMismatch(b)));
        assert_eq!(r.get("a").unwrap().holder, Overlay);
        assert_eq!(r.revisions.len(), 1);
    }

    #[test]
    fn switch_invalidates_old_revision_and_preserves_new_owner() {
        let mut r = Registry::default();
        r.claim("a", Overlay, 0).unwrap();
        let change = r.claim("b", Overlay, 0).unwrap();
        let old = State {
            thread_id: "a".into(),
            holder: Panel,
            rev: 2,
        };
        assert_eq!(change.released.as_ref(), Some(&old));
        assert_eq!(r.release("a", 1), Err(Error::RevisionMismatch(old)));
        assert_eq!(r.release("a", 2).unwrap().state.rev, 3);
        assert_eq!(r.release_all_overlay(Some("b")), Ok(None));
        assert_eq!(r.release_all_overlay(None).unwrap().unwrap().rev, 2);
        assert_eq!(r.release_all_overlay(None), Ok(None));
    }

    #[test]
    fn exhausted_owner_cannot_wrap_or_be_silently_evicted() {
        let mut r = Registry::default();
        r.revisions.insert("a".into(), MAX_SAFE_REV - 1);
        let owner = r.claim("a", Overlay, MAX_SAFE_REV - 1).unwrap().state;
        assert_eq!(owner.rev, MAX_SAFE_REV);
        assert_eq!(r.release_all_overlay(Some("a")), Ok(None));
        assert_eq!(r.release_all_overlay(None), Err(Error::RevisionExhausted));
        assert_eq!(r.release("a", MAX_SAFE_REV), Err(Error::RevisionExhausted));
        assert_eq!(r.release("b", 0).unwrap().state.rev, 1);
        assert_eq!(r.get("a"), Ok(owner));
    }

    #[test]
    fn reject_empty_and_unsafe_revisions_without_partial_writes() {
        for (a, b) in [(MAX_SAFE_REV, 0), (1, MAX_SAFE_REV)] {
            let initial = || Registry {
                revisions: HashMap::from([("a".into(), a), ("b".into(), b)]),
                overlay: Some("a".into()),
            };
            let mut r = initial();
            assert_eq!(r.claim("", Overlay, 0), Err(Error::EmptyThread));
            assert_eq!(r.claim("b", Overlay, b), Err(Error::RevisionExhausted));
            assert_eq!(r, initial());
        }
        assert_eq!(next_rev(MAX_SAFE_REV - 1), Ok(MAX_SAFE_REV));
        assert_eq!(next_rev(u64::MAX), Err(Error::RevisionExhausted));
    }
}
