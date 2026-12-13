//! Compatibility with the original #260 upload stream. The speech worker
//! already processed these exact segments. Verify the entire stream against
//! that grant, discard each chunk immediately, then spend the grant once.
use super::*;
use base64::{Engine as _, engine::general_purpose::STANDARD};
use ring::digest::Context as Hasher;
use zeroize::Zeroizing;

const INVALID: &str = "pcm_mismatch";
const CHUNK: usize = 2 * 1024 * 1024;
const TOTAL: usize = 400 * 1024 * 1024;

pub(super) struct Transfer {
    id: String,
    deadline: Instant,
    digest: Hasher,
    complete: bool,
    sizes: Vec<usize>,
    offset: usize,
    seq: usize,
    received: usize,
}

impl Transfer {
    fn new() -> Self {
        Self {
            id: uid(),
            deadline: Instant::now() + Duration::from_secs(600),
            digest: Hasher::new(&SHA256),
            complete: false,
            sizes: vec![],
            offset: 0,
            seq: 0,
            received: 0,
        }
    }
    fn chunk(&mut self, m: &Value, points: &[Point]) -> Api<()> {
        let index = self.sizes.len();
        let point = points
            .get(index)
            .and_then(|p| p.vector.as_deref())
            .ok_or(INVALID)?;
        if self.complete || m["index"] != index || m["seq"] != self.seq || self.seq >= 8192 {
            return Err(INVALID);
        }
        let encoded = m["data"]
            .as_str()
            .filter(|s| !s.is_empty() && s.len() <= CHUNK.div_ceil(3) * 4)
            .ok_or(BAD)?;
        let bytes = Zeroizing::new(STANDARD.decode(encoded).map_err(|_| BAD)?);
        if bytes.is_empty()
            || bytes.len() > CHUNK
            || self.received + bytes.len() > TOTAL
            || self.offset + bytes.len() > point.bytes
        {
            return Err(INVALID);
        }
        self.received += bytes.len();
        self.seq += 1;
        self.digest.update(&bytes);
        self.offset += bytes.len();
        if self.offset == point.bytes {
            let hasher = std::mem::replace(&mut self.digest, Hasher::new(&SHA256));
            if hasher.finish().as_ref() != point.digest {
                return Err(INVALID);
            }
            self.sizes.push(self.seq);
            self.offset = 0;
            self.seq = 0;
        }
        Ok(())
    }
}
impl Grouping {
    fn upload_frame(&mut self, m: &Value) -> Api<Value> {
        let kind = m["type"].as_str().ok_or(BAD)?;
        if kind == "meeting.diarize.upload_start" {
            only(m, &["segments", "sample_rate", "format", "privacy_ack_v1"])?;
            if m["privacy_ack_v1"] != true
                || m["format"] != "pcm_s16le"
                || m["sample_rate"] != 16000
                || m["segments"] != self.points.len()
                || !(2..=2000).contains(&self.points.len())
            {
                return Err(INVALID);
            }
            if self
                .upload
                .as_ref()
                .is_some_and(|u| u.deadline > Instant::now())
            {
                return Err(BUSY);
            }
            let t = Transfer::new();
            let response = json!({"type":"meeting.diarize.upload_started","v":1,"session_id":t.id});
            self.upload = Some(t);
            return Ok(response);
        }
        let mut t = self
            .upload
            .take_if(|v| m["session_id"] == v.id)
            .filter(|v| !v.complete && v.deadline > Instant::now())
            .ok_or(STALE)?;
        let result = match kind {
            "meeting.diarize.upload_chunk" => {
                only(m, &["session_id", "index", "seq", "data"])?;
                t.chunk(m, &self.points)?;
                json!({"type":"meeting.diarize.chunk_ok","v":1,"session_id":t.id,"index":m["index"],"seq":m["seq"]})
            }
            "meeting.diarize.upload_end" => {
                only(m, &["session_id", "total_seqs"])?;
                if t.sizes.len() != self.points.len() || m["total_seqs"] != json!(t.sizes) {
                    return Err(INVALID);
                }
                t.complete = true;
                json!({"type":"meeting.diarize.upload_ended","v":1,"session_id":t.id,"segments":self.points.len()})
            }
            _ => return Err(BAD),
        };
        self.upload = Some(t);
        Ok(result)
    }
}

impl Assistant {
    pub(in crate::host::meetings::assistant) fn pcm_frame(
        &mut self,
        p: &mut Permit,
        m: &Value,
        db: &Store,
    ) -> Api<Option<Value>> {
        if self.busy() {
            return Err(BUSY);
        }
        if m["v"] != 1 || p.upload.is_none() {
            return Err(UNAVAILABLE);
        }
        let (g, s) = p.offered().ok_or(UNAVAILABLE)?;
        if m.get("meeting_id").is_some_and(|id| id != &s.id) {
            return Err(STALE);
        }
        if m["type"] == ACTION {
            only(
                m,
                &[
                    "pcm_session",
                    "mode",
                    "k",
                    "preserve_manual",
                    "privacy_ack_v1",
                ],
            )?;
            if m["id"] != s.id
                || m.get("meeting_id").is_some()
                || m["mode"] != g.method()
                || !g.upload.as_ref().is_some_and(|t| {
                    t.complete && m["pcm_session"] == t.id && Instant::now() < t.deadline
                })
            {
                return Err(STALE);
            }
            let mut call = m.clone();
            call.as_object_mut().ok_or(BAD)?.remove("pcm_session");
            call["id"] = json!(uid());
            call["meeting_id"] = json!(s.id);
            call["desktop_acoustic_token"] = json!(g.token);
            return self.auto_group(p, &call, db);
        }
        p.grouping
            .as_mut()
            .ok_or(UNAVAILABLE)?
            .upload_frame(m)
            .map(Some)
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    fn group() -> Grouping {
        let mut g = Grouping::new();
        for _ in 0..2 {
            let a = Analysis::measure(&[0.5, -0.5], None, false, &AtomicBool::new(false));
            g.observe(&json!({}), Some(Box::new(a)));
        }
        g
    }
    #[test]
    fn upload_binds_the_exact_approved_audio_without_storing_a_second_copy() {
        let mut g = group();
        let mut start = json!({"type":"meeting.diarize.upload_start","privacy_ack_v1":true,"sample_rate":16000,"segments":2,"format":"pcm_s16le"});
        start["privacy_ack_v1"] = json!(false);
        assert!(g.upload_frame(&start).is_err());
        start["privacy_ack_v1"] = json!(true);
        let chunk = |id: &Value, i: usize, seq: usize, b: &[u8]| json!({"type":"meeting.diarize.upload_chunk","session_id":id,"index":i,"seq":seq,"data":STANDARD.encode(b)});
        for (index, seq, bytes) in [
            (1, 0, [0, 64, 0, 192]),
            (0, 1, [0, 64, 0, 192]),
            (0, 0, [0, 64, 0, 191]),
        ] {
            let ready = g.upload_frame(&start).unwrap();
            assert!(
                g.upload_frame(&chunk(&ready["session_id"], index, seq, &bytes))
                    .is_err()
            );
            assert!(g.upload.is_none());
        }
        let ready = g.upload_frame(&start).unwrap();
        let id = &ready["session_id"];
        assert!(
            g.upload_frame(&chunk(&json!("wrong"), 0, 0, &[0, 64]))
                .is_err()
        );
        g.upload_frame(&chunk(id, 0, 0, &[0, 64])).unwrap();
        g.upload_frame(&chunk(id, 0, 1, &[0, 192])).unwrap();
        g.upload_frame(&chunk(id, 1, 0, &[0, 64, 0, 192])).unwrap();
        let end = json!({"type":"meeting.diarize.upload_end","session_id":id,"total_seqs":[2,1]});
        assert_eq!(g.upload_frame(&end).unwrap()["segments"], 2);
        assert!(g.upload.as_ref().unwrap().complete);
        assert!(g.upload_frame(&end).is_err());
    }
}
