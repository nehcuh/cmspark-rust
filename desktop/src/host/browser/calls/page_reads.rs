//! The handle belongs to one live turn. Nothing is stored in a thread,
//! transported to the model, or carried into a retry.
use super::*;

#[derive(Clone, Default)]
pub(in crate::host) struct PageReads(Arc<Mutex<Option<Grant>>>);

#[derive(PartialEq)]
struct Document {
    peer: u64,
    thread: String,
    receiver: crate::store::taints::Receiver,
    tab: u64,
    navigation_key: String,
    scope: PageScope,
}

struct Grant {
    document: Document,
    expires: Instant,
    remaining: u8,
}

pub(super) struct Offer {
    session: PageReads,
    document: Document,
}

impl Offer {
    pub(super) fn accept(self, now: Instant) {
        if let Ok(mut slot) = self.session.0.lock() {
            *slot = Some(Grant {
                document: self.document,
                expires: now + Duration::from_secs(600),
                remaining: 12,
            });
        }
    }
}

impl PageReads {
    fn consume(&self, document: &Document, now: Instant) -> bool {
        let Ok(mut slot) = self.0.lock() else {
            return false;
        };
        let Some(grant) = slot.as_mut() else {
            return false;
        };
        if grant.document != *document || grant.remaining == 0 || now >= grant.expires {
            *slot = None;
            return false;
        }
        grant.remaining -= 1;
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{inference::Provider, store::taints::Receiver};

    fn document() -> Document {
        Document {
            peer: 1,
            thread: "thread".into(),
            receiver: Receiver::new(Provider::Local, "http://127.0.0.1:1234/v1", "test"),
            tab: 4,
            navigation_key: "a".repeat(64),
            scope: PageScope::Task,
        }
    }

    #[test]
    fn never_revive_an_expired_exhausted_or_retargeted_grant() {
        let now = Instant::now();
        let reads = PageReads::default();
        let allow = || {
            Offer {
                session: reads.clone(),
                document: document(),
            }
            .accept(now)
        };
        allow();
        for _ in 0..12 {
            assert!(reads.consume(&document(), now));
        }
        assert!(!reads.consume(&document(), now));
        allow();
        assert!(!reads.consume(&document(), now + Duration::from_secs(600)));
        for other in [
            Document {
                peer: 2,
                ..document()
            },
            Document {
                tab: 5,
                ..document()
            },
            Document {
                navigation_key: "b".repeat(64),
                ..document()
            },
            Document {
                scope: PageScope::Standard,
                ..document()
            },
            Document {
                thread: "another".into(),
                ..document()
            },
        ] {
            allow();
            assert!(!reads.consume(&other, now));
            assert!(!reads.consume(&document(), now));
        }
    }
}

impl Calls {
    // Called after the normal route, source, tool, grant, model and eligibility
    // checks. Only replace a newly prepared confirmation, before it is sent.
    pub(in crate::host) fn prepare_page_reads(&mut self, frames: &mut Events, reads: &PageReads) {
        let now = Instant::now();
        for (peer, frame) in frames {
            if frame["browser_inline_review"] != true
                || frame["type"] != "security.confirmation.request"
            {
                continue;
            }
            let Some(id) = frame["confirmation_id"].as_str() else {
                continue;
            };
            let Some(p) = self.pending.get_mut(id) else {
                continue;
            };
            let (Some((req, tx)), Some(receiver), Phase::Confirm(nonce)) =
                (p.work.as_ref(), p.receiver.as_ref(), &p.phase)
            else {
                continue;
            };
            let (Some(tab), Some(key)) = (req.tab, req.navigation_key.as_ref()) else {
                continue;
            };
            if !matches!(
                req.name,
                "get_page_text"
                    | "get_visible_page_structure"
                    | "get_interactive_snapshot"
                    | "get_element_info"
                    | "wait_for"
            ) || req.params.get("review_comparison").is_some()
                || req.outbound.is_some()
                || req.v2_stage.is_some()
                || req.local.is_some()
                || req.capture.is_some()
                || p.peer != *peer
                || p.thread != frame["thread_id"]
                || frame["nonce_challenge"] != nonce.as_str()
                || frame["full_preview"] != req.preview
                || tab == 0
                || key.len() != 64
                || !key.bytes().all(|c| c.is_ascii_hexdigit())
                || p.expired(now)
                || tx.is_closed()
                || p.cancel.load(Ordering::Acquire)
            {
                continue;
            }
            let document = Document {
                peer: *peer,
                thread: p.thread.clone(),
                receiver: receiver.clone(),
                tab,
                navigation_key: key.clone(),
                scope: req.page_scope,
            };
            if !reads.consume(&document, now) {
                p.page_offer = Some(Offer {
                    session: reads.clone(),
                    document,
                });
                frame["browser_page_read_offer"] = json!(true);
                frame["browser_page_tab_id"] = json!(tab);
                continue;
            }
            // Preserve the ordinary dispatch journal and cancellation gate.
            let mut p = self.pending.remove(id).expect("same pending read");
            let (req, tx) = p.work.take().expect("validated work");
            p.active_clock.end_approval();
            *frame = self.issue(p, req, tx, now).1;
        }
    }
}
