//! One optional, explicit desktop approval before the first sample.
//! The speech worker computes acoustic features for accepted turns only.
//! The panel receives neither audio nor features. Assignment is a separate
//! panel action on a completed, matching version. Neural analysis is opt-in.
use super::super::Permit;
use super::super::worker::Analysis;
use super::*;
use crate::transcription::{acoustic, embedding};
mod upload;

pub(in crate::host::meetings) const ACTION: &str = "meeting.auto_diarize";
pub(super) const MISSING: &str = "acoustic_insufficient";
pub(super) const UNAVAILABLE: &str = "acoustic_not_approved";

struct Point {
    digest: String,
    vector: Option<Box<Analysis>>,
}
pub(in crate::host::meetings) struct Grouping {
    token: String,
    points: Vec<Point>,
    neural: bool,
    upload: Option<upload::Transfer>,
}
impl Grouping {
    fn new() -> Self {
        Self {
            token: uid(),
            points: Vec::new(),
            neural: false,
            upload: None,
        }
    }
    fn observe(&mut self, row: &Value, vector: Option<Box<Analysis>>) {
        self.points.push(Point {
            digest: hash(&row.to_string()),
            vector,
        });
    }
    fn method(&self) -> &'static str {
        if self.neural {
            "embedding"
        } else {
            "audio_cluster"
        }
    }
    fn valid(&self, s: &Meeting) -> bool {
        !s.recording()
            && !self.points.is_empty()
            && s.source().is_some()
            && self.points.len() == s.lines().len()
            && self
                .points
                .iter()
                .zip(s.lines())
                .all(|(p, row)| p.digest == hash(&row.to_string()))
    }
    fn usable(&self, s: &Meeting) -> usize {
        self.points
            .iter()
            .zip(s.lines())
            .filter(|(p, row)| {
                p.vector.as_ref().is_some_and(|a| {
                    if self.neural {
                        a.neural.is_some()
                    } else {
                        a.acoustic.is_some()
                    }
                }) && row["speaker"].is_null()
            })
            .count()
    }
    fn group(&self, lines: &mut [Value], k: usize, stop: &AtomicBool) -> Api<usize> {
        let mut indices = Vec::new();
        let mut vectors = zeroize::Zeroizing::new(Vec::new());
        let mut neural = zeroize::Zeroizing::new(Vec::new());
        for (i, (point, line)) in self.points.iter().zip(lines.iter()).enumerate() {
            if line["speaker"].is_null()
                && let Some(v) = point.vector.as_ref()
            {
                if self.neural {
                    neural.push(**v.neural.as_ref().ok_or(MISSING)?);
                } else if let Some(a) = v.acoustic {
                    vectors.push(a);
                } else {
                    continue;
                }
                indices.push(i);
            }
        }
        let labels = if self.neural {
            embedding::cluster(&neural, k, stop)
        } else {
            acoustic::cluster(&mut vectors, k, stop)
        }
        .map_err(|_| MISSING)?;
        let chosen = labels.iter().copied().max().ok_or(MISSING)?;
        let ids = acoustic::available_ids(lines.iter().filter_map(|row| row["speaker"].as_str()));
        for (index, label) in indices.into_iter().zip(labels) {
            lines[index]["speaker"] = json!(format!("发言人{}", ids[label - 1]));
        }
        Ok(chosen)
    }
}

impl Permit {
    pub(in crate::host::meetings) fn observe_turn(&mut self, vector: Option<Box<Analysis>>) {
        if let Some(g) = &mut self.grouping
            && let Some(row) = self.meeting.as_ref().and_then(|m| m.lines().last())
        {
            g.observe(row, vector);
        }
    }
    fn offered(&self) -> Option<(&Grouping, &Meeting)> {
        let g = self.grouping.as_ref()?;
        let s = self.meeting.as_ref()?;
        (self.done() && !self.expired() && self.active().is_none_or(|c| c.complete()) && g.valid(s))
            .then_some((g, s))
    }
    pub(in crate::host::meetings) fn grouping_offer(&self) -> Option<Value> {
        let (g, s) = self.offered()?;
        Some(
            json!({"token":g.token,"usable":g.usable(s),"method":g.method(),"failed":g.neural && g.points.iter().any(|p|p.vector.as_ref().is_none_or(|a|a.neural.is_none()))}),
        )
    }
}

impl Meetings {
    pub(crate) fn grouping_enabled(&self) -> bool {
        self.grant.as_ref().is_some_and(|p| p.grouping.is_some())
    }
    pub(crate) fn can_approve_grouping(&self) -> bool {
        !self.external_active()
            && !self.exiting
            && self.grant.as_ref().is_some_and(|p| {
                p.dictation.is_none()
                    && p.grouping.is_none()
                    && p.ready
                    && p.worker.is_some()
                    && !p.expired()
                    && !p.done()
                    && p.active().is_none()
                    && p.upload.as_ref().is_none_or(|f| f.unstarted())
            })
    }
}
impl Workspace {
    pub(crate) fn approve_meeting_grouping(&mut self, cx: &mut Context<Self>) {
        self.allow_grouping(false, cx)
    }
    pub(crate) fn approve_embedding(&mut self, cx: &mut Context<Self>) {
        self.allow_grouping(true, cx)
    }
    fn allow_grouping(&mut self, neural: bool, cx: &mut Context<Self>) {
        let path = if neural {
            let Some(path) = self.studio.voice.speaker_path() else {
                self.notice = "请先登记本机 3D-Speaker 模型。".into();
                cx.notify();
                return;
            };
            Some(path)
        } else {
            None
        };
        let peer = self.meeting_peer();
        if self.page == crate::Page::Meetings
            && self.host.meetings.can_approve_grouping()
            && let Some(p) = self
                .host
                .meetings
                .grant
                .as_mut()
                .filter(|p| peer == Some(p.peer))
            && let Some(w) = &p.worker
            && w.analyze.set(path).is_ok()
        {
            p.grouping = Some(Grouping {
                neural,
                ..Grouping::new()
            });
            let peer = p.peer;
            self.send_asr_state(peer);
            self.notice.clear();
        } else {
            self.notice = "请在当前转写开始前允许临时声学分组。".into();
        }
        cx.notify();
    }
}

impl Assistant {
    pub(super) fn auto_group(
        &mut self,
        p: &mut Permit,
        m: &Value,
        db: &Store,
    ) -> Api<Option<Value>> {
        only(
            m,
            &[
                "mode",
                "desktop_acoustic_token",
                "k",
                "preserve_manual",
                "privacy_ack_v1",
            ],
        )?;
        if self.busy() {
            return Err(BUSY);
        }
        if m["v"] != 1
            || !matches!(m["mode"].as_str(), Some("audio_cluster" | "embedding"))
            || m["privacy_ack_v1"] != true
            || m["preserve_manual"] != true
        {
            return Err(BAD);
        }
        let k = m["k"]
            .as_u64()
            .filter(|k| matches!(*k, 0 | 2..=6))
            .ok_or(BAD)? as usize;
        let (g, s) = p.offered().ok_or(UNAVAILABLE)?;
        if m["desktop_acoustic_token"] != g.token
            || m["meeting_id"] != s.id
            || m["mode"] != g.method()
        {
            return Err(STALE);
        }
        let id = text(&m["id"], 200)?;
        if id == s.id || s.notes.edits.contains(id) || id.contains(char::is_control) {
            return Err(STALE);
        }
        if g.usable(s) < k.max(2) * if g.neural { 1 } else { 2 } {
            return Err(MISSING);
        }
        let owner = s.id.clone();
        let mut lines = s.lines().to_owned();
        let grouping = p.grouping.take().ok_or(UNAVAILABLE)?;
        self.launch_local(transcript::LANE, &owner, m, db, move |dir, stop| {
            let chosen = grouping.group(&mut lines, k, &stop)?;
            if stop.load(Ordering::Acquire) {
                return Err("aborted");
            }
            transcript::Edit::grouped(dir, lines, chosen, k == 0, grouping.method())
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::private_test_dir;

    #[test]
    fn permission_is_bound_to_real_turns_and_an_edit_or_cancel_invalidates_the_suggestions() {
        let root = private_test_dir();
        let db = Store::open(root.path()).unwrap();
        let file =
            Writer::stage(&db.meeting_dir().unwrap(), Kind::Transcribe, "[1] example").unwrap();
        file.commit(&db, false).unwrap();
        file.commit(&db, true).unwrap();
        let mut meeting = Meeting {
            id: uid(),
            title: "fixture".into(),
            started: String::new(),
            ended: Some("now".into()),
            retained: false,
            notes: Notes::default(),
            capture: None,
        };
        let mut grouping = Grouping::new();
        for (i, hz) in [145., 145., 260., 260., 145.].into_iter().enumerate() {
            let samples: Vec<_> = (0..16000)
                .map(|n| (std::f32::consts::TAU * hz * n as f32 / 16000.).sin() * 0.25)
                .collect();
            let vector = Some(Box::new(Analysis::measure(
                &samples,
                None,
                true,
                &AtomicBool::new(false),
            )));
            assert!(vector.as_ref().unwrap().acoustic.is_some());
            let mut row = json!({"text":"synthetic","source":"stt","segment_id":i.to_string()});
            if i == 4 {
                row["speaker"] = json!("人工署名");
            }
            grouping.observe(&row, vector);
            meeting.notes.imported(file.clone(), row);
        }
        assert!(grouping.valid(&meeting));
        assert_eq!(grouping.usable(&meeting), 4);
        let mut copy = meeting.lines().to_owned();
        assert!(
            grouping
                .group(&mut copy, 2, &AtomicBool::new(true))
                .is_err()
        );
        assert_eq!(copy, meeting.lines());
        grouping
            .group(&mut copy, 2, &AtomicBool::new(false))
            .unwrap();
        assert_eq!(copy[0]["speaker"], copy[1]["speaker"]);
        assert_ne!(copy[1]["speaker"], copy[2]["speaker"]);
        assert_eq!(copy[2]["speaker"], copy[3]["speaker"]);
        assert_eq!(copy[4]["speaker"], "人工署名");
        let mut reserved = meeting.lines().to_owned();
        reserved[4]["speaker"] = json!("发言人 1");
        grouping
            .group(&mut reserved, 2, &AtomicBool::new(false))
            .unwrap();
        assert_eq!(reserved[4]["speaker"], "发言人 1");
        assert_eq!(reserved[0]["speaker"], "发言人2");
        assert_eq!(reserved[3]["speaker"], "发言人3");
        let current = meeting.lines().to_vec();
        assert!(current[0]["speaker"].is_null());
        let mut changed = current;
        changed[0]["text"] = json!("newer revision");
        meeting.notes.edited = Some(changed);
        assert!(!grouping.valid(&meeting));
    }
}
