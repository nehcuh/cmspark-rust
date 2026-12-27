//! A meeting file may leave the device only for a named HTTPS recipient,
//! one paired connection and one desktop confirmation. The side panel
//! independently confirms the file and supplies an ordered SHA-256 manifest.
//! Neither the bearer nor this approval survives reconnect, use or expiry.
use super::*;
use base64::{Engine, engine::general_purpose::STANDARD};
use request::{Gate, Target};
use ring::digest::{SHA256, digest};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use zeroize::Zeroizing;

mod live;
mod request;
pub(super) use live::Live;
pub(super) const ID: &str = "meeting-external";
#[cfg(test)]
mod tests;
const TIMEOUT: u64 = 90;
const SECONDS: usize = 8;
const LIMIT: usize = SECONDS * 32_000 + 44;
const MAX_AUDIO: usize = 3 * 3600 * 32_000;
const REQUIRED: &str = "external_authorization_required";
const CHANGED: &str = "external_configuration_changed";
const INVALID: &str = "external_invalid_request";
const MISMATCH: &str = "external_segment_mismatch";
const BUSY: &str = "external_import_busy";
const UNAVAILABLE: &str = "external_unavailable";

fn fresh() -> String {
    hex::encode(digest(&SHA256, Uuid::new_v4().as_bytes()))
}
fn fields(m: &Value, allowed: &[&str]) -> bool {
    m.as_object().is_some_and(|o| {
        o.keys()
            .all(|s| matches!(s.as_str(), "type" | "v" | "id") || allowed.contains(&s.as_str()))
    })
}
fn fault(code: &str, delivery: &str) -> Value {
    json!({"type":"meeting.asr.error","v":1,"code":code,"delivery":delivery})
}
struct Offer {
    live: Option<Arc<Live>>,
    peer: u64,
    target: Arc<Target>,
    approved: bool,
    until: Instant,
    job: Option<Job>,
}
struct Segment {
    bytes: usize,
    hash: String,
}
struct Job {
    token: Uuid,
    meeting: String,
    language: Option<String>,
    segments: Vec<Segment>,
    next: usize,
}
impl Job {
    fn new(m: &Value, meeting: &str) -> Api<Self> {
        if !fields(
            m,
            &[
                "segments",
                "privacy_ack_v1",
                "privacy_ack_meeting_asr_v1",
                "config_identity",
                "lang",
            ],
        ) || m["privacy_ack_v1"] != true
            || m["privacy_ack_meeting_asr_v1"] != true
        {
            return Err(REQUIRED);
        }
        let language = match m.get("lang") {
            Some(v) => {
                let lang = v.as_str().ok_or(INVALID)?;
                let (base, variant) = lang.split_once('-').unwrap_or((lang, ""));
                if !(2..=8).contains(&base.len())
                    || !base.bytes().all(|b| b.is_ascii_lowercase())
                    || (base != lang
                        && (!(2..=4).contains(&variant.len())
                            || !variant.bytes().all(|b| b.is_ascii_alphabetic())))
                {
                    return Err(INVALID);
                }
                (!matches!(base, "auto" | "system")).then(|| base.to_owned())
            }
            None => None,
        };
        let parts = m["segments"]
            .as_array()
            .filter(|a| !a.is_empty() && a.len() <= MAX_AUDIO / (LIMIT - 44))
            .ok_or(INVALID)?;
        let mut bytes = 0;
        let mut segments = Vec::with_capacity(parts.len());
        for v in parts {
            if v.as_object().is_none_or(|o| o.len() != 2) {
                return Err(INVALID);
            }
            let size = v["bytes"]
                .as_u64()
                .filter(|n| (46..=LIMIT as u64).contains(n) && n.is_multiple_of(2))
                .ok_or(INVALID)? as usize;
            bytes += size - 44;
            if bytes > MAX_AUDIO {
                return Err(INVALID);
            }
            let hash = v["sha256"]
                .as_str()
                .filter(|s| {
                    s.len() == 64
                        && s.bytes()
                            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
                })
                .ok_or(INVALID)?;
            segments.push(Segment {
                bytes: size,
                hash: hash.into(),
            });
        }
        Ok(Self {
            token: Uuid::new_v4(),
            language,
            meeting: meeting.into(),
            segments,
            next: 0,
        })
    }
    fn audio(&self, m: &Value) -> Api<Zeroizing<Vec<u8>>> {
        if !fields(m, &["token", "index", "data"]) || m["index"] != self.next {
            return Err("external_segment_order");
        }
        let part = self.segments.get(self.next).ok_or(MISMATCH)?;
        let encoded = m["data"]
            .as_str()
            .filter(|s| s.len() == part.bytes.div_ceil(3) * 4)
            .ok_or(MISMATCH)?;
        let wav = Zeroizing::new(STANDARD.decode(encoded).map_err(|_| MISMATCH)?);
        if wav.len() != part.bytes
            || wav[..44] != crate::transcription::pcm_header_at((part.bytes - 44) as u32, 16_000)
            || hex::encode(digest(&SHA256, &wav)) != part.hash
        {
            return Err(MISMATCH);
        }
        Ok(wav)
    }
}
struct Work {
    peer: u64,
    token: Uuid,
    request: String,
    gate: Arc<Gate>,
    handle: JoinHandle<Api<String>>,
}
impl Drop for External {
    fn drop(&mut self) {
        self.cancel_live();
        if let Some(w) = &self.work {
            w.gate.cancel()
        }
    }
}
pub(super) struct External {
    identity: String,
    offer: Option<Offer>,
    work: Option<Work>,
}
impl Default for External {
    fn default() -> Self {
        Self {
            identity: fresh(),
            offer: None,
            work: None,
        }
    }
}
impl External {
    pub(super) fn clear(&mut self) {
        self.cancel_live();
        if let Some(work) = &self.work {
            work.gate.cancel()
        }
        self.identity = fresh();
        self.offer = None;
    }
    pub(super) fn busy(&self) -> bool {
        self.work.is_some()
    }
    pub(super) fn disconnect(&mut self, peer: u64) {
        if self.offer.as_ref().is_none_or(|o| o.peer == peer) {
            self.clear()
        }
    }
    fn select(&mut self, peer: u64, m: &Value) -> Api<()> {
        if self.busy() || self.approved() {
            return Err(BUSY);
        }
        if m["expected_identity"] != self.identity {
            return Err(CHANGED);
        }
        if m["source"] != "settings"
            || !fields(m, &["source", "mode", "expected_identity", "external"])
        {
            return Err(INVALID);
        }
        self.offer = match m["mode"].as_str() {
            Some("external") => Some(Offer {
                live: None,
                peer,
                target: Arc::new(Target::parse(&m["external"])?),
                approved: false,
                until: Instant::now() + Duration::from_secs(300),
                job: None,
            }),
            Some("local") if m.get("external").is_none_or(|v| v == &json!({"apiKey":""})) => None,
            _ => return Err(INVALID),
        };
        self.identity = fresh();
        Ok(())
    }
    fn approved(&self) -> bool {
        self.offer.as_ref().is_some_and(|o| o.approved)
    }
    fn valid(&self, peer: Option<u64>) -> bool {
        self.offer
            .as_ref()
            .is_none_or(|o| Some(o.peer) == peer && o.until > Instant::now())
    }
    fn state(&self, peer: u64, local: Value) -> Value {
        let mut reply = if let Some(o) = self
            .offer
            .as_ref()
            .filter(|o| o.peer == peer && o.until > Instant::now())
        {
            let t = &o.target;
            json!({"type":"meeting.asr.state","v":1,"state":{"mode":"external","style":t.style,"baseUrl":t.base,"normalizedUrl":t.url,
                "model":t.model,"desktop_live":o.live.is_some(),"ready":o.approved&&o.job.is_none(),"keyConfigured":true,"segmentMs":SECONDS*1000,"requestTimeoutMs":TIMEOUT*1000}})
        } else {
            local
        };
        reply["state"]["desktop_remote"] = json!(true);
        reply["state"]["configIdentity"] = json!(self.identity);
        reply
    }
    fn process(&mut self, peer: u64, m: &Value, meeting: &str) -> Api<Option<Value>> {
        let o = self
            .offer
            .as_mut()
            .filter(|o| {
                o.approved && o.live.is_none() && o.peer == peer && o.until > Instant::now()
            })
            .ok_or(REQUIRED)?;
        if m["type"] == "meeting.asr.authorize" {
            if o.job.is_some() || self.work.is_some() {
                return Err(BUSY);
            }
            if m["config_identity"] != self.identity {
                return Err(CHANGED);
            }
            let job = Job::new(m, meeting)?;
            let result =
                json!({"type":"meeting.asr.authorized","v":1,"token":job.token.to_string()});
            o.job = Some(job);
            o.until = Instant::now() + Duration::from_secs(120);
            return Ok(Some(result));
        }
        let job = o
            .job
            .as_ref()
            .filter(|j| j.meeting == meeting && m["token"] == j.token.to_string())
            .ok_or(REQUIRED)?;
        if m["type"] == "meeting.asr.cancel" && fields(m, &["token"]) {
            self.clear();
            let delivery = self.work.as_ref().map_or("not_sent", |w| w.gate.delivery());
            return Ok(Some(
                json!({"type":"meeting.asr.cancelled","v":1,"delivery":delivery}),
            ));
        }
        if m["type"] != "meeting.asr.segment" {
            return Err(INVALID);
        }
        if self.work.is_some() {
            return Err(BUSY);
        }
        let wav = job.audio(m)?;
        let gate = Arc::<Gate>::default();
        let control = gate.clone();
        let target = o.target.clone();
        let language = job.language.clone();
        let request = m["id"].as_str().ok_or(INVALID)?.to_owned();
        let handle = std::thread::Builder::new()
            .name("meeting-one-segment".into())
            .spawn(move || target.send(&wav, language.as_deref(), &control))
            .map_err(|_| UNAVAILABLE)?;
        self.work = Some(Work {
            peer,
            token: job.token,
            request,
            gate,
            handle,
        });
        o.until = Instant::now() + Duration::from_secs(120);
        Ok(None)
    }
}

impl External {
    fn finish(&mut self, meeting: Option<&str>) -> Option<(u64, String, Value)> {
        if !self.work.as_ref()?.handle.is_finished() {
            return None;
        }
        let work = self.work.take()?;
        let value = work.handle.join().unwrap_or(Err(UNAVAILABLE));
        let delivery = work.gate.delivery();
        let Some(offer) = self
            .offer
            .as_mut()
            .filter(|o| o.peer == work.peer && o.approved && o.until > Instant::now())
        else {
            return Some((work.peer, work.request, fault("aborted", delivery)));
        };
        let job = offer
            .job
            .as_mut()
            .filter(|j| j.token == work.token && Some(j.meeting.as_str()) == meeting)?;
        let result = match value {
            Ok(text) => {
                let index = job.next;
                job.next += 1;
                if job.next == job.segments.len() {
                    self.clear()
                } else {
                    offer.until = Instant::now() + Duration::from_secs(120)
                }
                json!({"type":"meeting.asr.result","v":1,"text":text,"index":index,"delivery":delivery})
            }
            Err(code) => {
                self.clear();
                fault(code, delivery)
            }
        };
        Some((work.peer, work.request, result))
    }
}
impl Meetings {
    pub(crate) fn external_proposal(&self) -> Option<(String, String, bool)> {
        let o = self.external.offer.as_ref()?;
        let t = &o.target;
        Some((
            self.external.identity.clone(),
            format!("{} · {}", t.model, t.url),
            o.approved,
        ))
    }
    pub(super) fn external_active(&self) -> bool {
        self.external.approved()
    }
}
impl Workspace {
    pub(crate) fn approve_external(&mut self, identity: &str, cx: &mut Context<Self>) {
        if !self.can_share_meeting()
            || self.host.meetings.external.identity != identity
            || !self.host.meetings.external.valid(self.meeting_peer())
            || !self
                .host
                .meetings
                .external
                .offer
                .as_ref()
                .is_some_and(|o| !o.approved)
        {
            self.notice = "外部接收方或配对连接已变化，请重新核对本次音频授权。".into();
            cx.notify();
            return;
        }
        self.approve_meeting_text(cx);
        let service = &mut self.host.meetings;
        if let Some(o) = service.external.offer.as_mut()
            && service
                .grant
                .as_ref()
                .is_some_and(|p| p.peer == o.peer && p.local_edits && p.model.is_none())
        {
            o.approved = true;
            o.until = Instant::now() + Duration::from_secs(300);
            let peer = o.peer;
            self.send_asr_state(peer);
        }
        cx.notify();
    }
    fn asr_state(&mut self, peer: u64) -> Option<Value> {
        let db = self.local.as_ref()?;
        let host = &mut self.host.meetings;
        let local = host
            .request(peer, &json!({"type":"meeting.asr.get","v":1}), db)
            .ok()?;
        let mut state = host.external.state(peer, local);
        if host.external_live()
            && !host
                .grant
                .as_ref()
                .is_some_and(|p| p.peer == peer && p.ready && !p.done() && !p.expired())
        {
            state["state"]["ready"] = json!(false);
        }
        if state["state"]["mode"] == "local" {
            state["state"]["desktop_setup"] = self.meeting_preparation(peer);
        }
        Some(state)
    }
    pub(super) fn send_asr_state(&mut self, peer: u64) {
        if let Some(status) = self.asr_state(peer) {
            self.host.send(peer, status)
        }
    }
    fn external_current(&self) -> bool {
        let h = &self.host.meetings;
        h.external.valid(self.meeting_peer())
            && (h.external.offer.is_none()
                || (!h.sharing() && h.external.approved() == h.grant.is_some()))
    }
    pub(super) fn poll_external(&mut self, cx: &mut Context<Self>) {
        if self.host.meetings.external_live() {
            if !self.external_current() {
                self.revoke_meeting(cx);
            } else if let Some(p) = self.host.meetings.grant.as_ref().filter(|p| p.done()) {
                let peer = p.peer;
                self.host.meetings.external.clear();
                self.send_asr_state(peer);
                cx.notify()
            }
            return;
        }
        if !self.host.meetings.external.busy() && self.host.meetings.external.offer.is_none() {
            return;
        }
        if !self.external_current() {
            let peer = self.host.meetings.external.offer.as_ref().map(|o| o.peer);
            self.host.meetings.external.clear();
            if let Some(peer) = peer.filter(|p| self.host.active(*p)) {
                self.send_asr_state(peer)
            }
            cx.notify()
        }
        let host = &mut self.host.meetings;
        let meeting = host
            .grant
            .as_mut()
            .and_then(|p| p.meeting.as_ref())
            .map(|s| s.id.as_str());
        if let Some((peer, id, result)) = host.external.finish(meeting) {
            if let Some(p) = &mut host.grant
                && p.peer == peer
                && result["type"] == "meeting.asr.result"
            {
                p.deadline = Instant::now() + Duration::from_secs(300);
            }
            let consumed = host.external.offer.is_none();
            if self.host.active(peer) {
                self.host.response(peer, &json!({"id":id}), result);
                if consumed {
                    self.send_asr_state(peer)
                }
            }
            cx.notify()
        }
    }
    pub(super) fn external_request(
        &mut self,
        peer: u64,
        m: &Value,
        cx: &mut Context<Self>,
    ) -> Option<Value> {
        let result = (|| {
            if !self.host.active(peer)
                || m["v"] != 1
                || !m["id"].as_str().is_some_and(|s| {
                    !s.is_empty()
                        && s.len() <= 200
                        && s.bytes()
                            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
                })
            {
                return Err(INVALID);
            }
            let kind = m["type"].as_str().ok_or(INVALID)?;
            if kind == "meeting.asr.get" {
                return self.asr_state(peer).map(Some).ok_or(UNAVAILABLE);
            }
            if self.meeting_peer() != Some(peer)
                || !self.external_current()
                || self.host.meetings.exiting
            {
                return Err(REQUIRED);
            }
            if kind == "meeting.asr.set" {
                if self.host.meetings.granted() || self.host.meetings.busy() {
                    return Err(BUSY);
                }
                self.host.meetings.external.select(peer, m)?;
                return self.asr_state(peer).map(Some).ok_or(UNAVAILABLE);
            }
            let service = &mut self.host.meetings;
            let permit = service
                .grant
                .as_mut()
                .filter(|p| {
                    p.peer == peer && p.ready && !p.expired() && p.local_edits && p.model.is_none()
                })
                .ok_or(REQUIRED)?;
            let meeting = permit
                .meeting
                .as_ref()
                .filter(|s| s.ended.is_none() && s.capture.is_none())
                .ok_or(REQUIRED)?;
            let result = service.external.process(peer, m, &meeting.id)?;
            permit.deadline = Instant::now() + Duration::from_secs(300);
            if service.external.offer.is_none() {
                self.send_asr_state(peer)
            }
            Ok(result)
        })();
        cx.notify();
        result.unwrap_or_else(|code| Some(fault(code, "not_sent")))
    }
}
