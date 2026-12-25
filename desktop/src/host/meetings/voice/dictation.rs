//! Short-lived local dictation. No audio or text reaches the journal.
//! One desktop grant, one authenticated peer and one parent session.
use super::super::*;
use base64::{Engine, engine::general_purpose::STANDARD};
use capture::RATE;
use std::sync::mpsc::SyncSender;
use worker::Segment;
use zeroize::Zeroizing;

const CHUNK: usize = 256 * 1024;
const WINDOW: usize = RATE * 45;
const MAX: usize = RATE * 30 * 60;
const IDLE: Duration = Duration::from_secs(10);
const PARTIAL: Duration = Duration::from_millis(1200);
const DENY: &str = "privacy_ack_required";
type Span = (String, usize);

#[derive(Clone, Copy)]
pub(in crate::host::meetings) struct Sample {
    turn: usize,
    generation: u64,
    pub(in crate::host::meetings) language: &'static str,
    pub(in crate::host::meetings) partial: bool,
    pub(in crate::host::meetings) sent: Instant,
}
struct Part {
    id: String,
    language: &'static str,
    wav: bool,
    data: Zeroizing<Vec<u8>>,
    chunks: usize,
    since: Instant,
    last: Option<(Instant, usize)>,
    pending: bool,
    finalizing: bool,
}
pub(in crate::host::meetings) struct Dictation {
    prefs: crate::transcription::catalog::Prefs,
    pub(in crate::host::meetings) nonce: Uuid,
    pub(in crate::host::meetings) session: String,
    turn: usize,
    generation: u64,
    frames: usize,
    current: Option<Part>,
    live: bool,
    pressed: bool,
    released: bool,
    finished: bool,
    started: Instant,
    raw: Zeroizing<String>,
    refined: bool,
}

fn only(m: &Value, allowed: &[&str]) -> bool {
    m.as_object().is_some_and(|obj| {
        obj.keys().all(|k| {
            matches!(
                k.as_str(),
                "type" | "v" | "sessionId" | "desktop_voice_nonce"
            ) || allowed.contains(&k.as_str())
        })
    })
}

fn parse(id: &str) -> Api<Span> {
    if !id.starts_with("v-")
        || id.len() > 128
        || !id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
    {
        return Err(BAD);
    }
    let mut fields = id.split('-');
    if fields.next() != Some("v")
        || fields.next().is_none_or(str::is_empty)
        || fields.next().is_none_or(str::is_empty)
    {
        return Err(BAD);
    }
    if let Some(segment) = fields.next() {
        let index = segment
            .strip_prefix('s')
            .and_then(|s| s.parse::<usize>().ok())
            .filter(|&v| v > 0 && v <= 3600)
            .ok_or(BAD)?;
        if fields.next().is_some() || segment != format!("s{index}") {
            return Err(BAD);
        }
        Ok((id[..id.len() - segment.len() - 1].into(), index))
    } else {
        Ok((id.into(), 0))
    }
}

impl Dictation {
    #[cfg(test)]
    fn new() -> Self {
        Self::with_prefs(Default::default())
    }
    pub(in crate::host::meetings) fn with_prefs(
        prefs: crate::transcription::catalog::Prefs,
    ) -> Self {
        Self {
            prefs,
            nonce: Uuid::new_v4(),
            session: format!("v-{}-{}", Uuid::new_v4().simple(), Uuid::new_v4().simple()),
            turn: 0,
            generation: 0,
            frames: 0,
            current: None,
            live: false,
            pressed: false,
            released: false,
            finished: false,
            started: Instant::now(),
            raw: Zeroizing::new(String::new()),
            refined: false,
        }
    }
    pub(in crate::host::meetings) fn done(&self) -> bool {
        self.finished
    }
    pub(in crate::host::meetings) fn active(&self) -> bool {
        self.current.is_some() || self.live
    }
    pub(in crate::host::meetings) fn label(&self, ready: bool) -> String {
        if !ready {
            return "正在本机验证听写模型…".into();
        }
        if self.finished {
            return "听写完成。音频与文字未写入会议档案。".into();
        }
        if self.current.as_ref().is_some_and(|p| p.finalizing) {
            return "正在本机识别，文字将返回当前侧栏。".into();
        }
        if self.active() {
            return format!(
                "Chrome 听写中 · 已收到 {} 秒，结束授权可中断。",
                (self.frames + self.current.as_ref().map_or(0, |p| p.data.len() / 2)) / RATE
            );
        }
        "已允许当前 Chrome 连接发起一次听写。请在 60 秒内点击话筒或按住听写快捷键。".into()
    }
    pub(in crate::host::meetings) fn cancel(&mut self, code: &str) -> Option<Value> {
        self.current.take().map(|p| error_for(&p.id, code))
    }
    pub(super) fn owns(&self, id: &str) -> bool {
        self.current.as_ref().is_some_and(|p| p.id == id)
    }

    pub(super) fn hold(&mut self, m: &Value) -> Api<Value> {
        // Continuous mode has no natural last segment on the wire. The
        // adapter signals its end after settling all outstanding windows.
        // A release by itself may precede a classic WAV upload.
        if m["finished"] == true {
            if !only(m, &["active", "finished"])
                || m["active"] != false
                || m["sessionId"] != self.session
                || self.finished
            {
                return Err(STALE);
            }
            // Settle cleanly even if a trailing segment was still finalizing or 0-chunk:
            // drop `current` and bump `generation` so any late worker reply is ignored (`R39-P1-04`).
            if self.current.take().is_some() {
                self.generation = self.generation.saturating_add(1);
            }
            self.live = false;
            self.finished = true;
            return Ok(
                json!({"type":"voice.dictation.hold_state_ack","v":1,"ok":true,"active":false,"finished":true}),
            );
        }
        if !only(m, &["active", "chord"])
            || m["sessionId"] != self.session
            || m.get("chord").is_some_and(|v| {
                v.as_str()
                    .is_none_or(|s| s.len() > 128 || s.contains(char::is_control))
            })
        {
            return Err(BAD);
        }
        let active = m["active"].as_bool().ok_or(BAD)?;
        if active {
            if self.pressed || self.released || self.finished {
                return Err(STALE);
            }
            self.pressed = true;
            self.live = true;
        } else {
            if !self.pressed || self.released || self.finished {
                return Err(STALE);
            }
            self.released = true;
            self.live = false;
        }
        Ok(json!({"type":"voice.dictation.hold_state_ack","v":1,"ok":true,"active":active}))
    }

    fn begin(&mut self, m: &Value, model: &str, id: &str) -> Api<()> {
        if self.current.is_some() || self.finished || self.refined || self.frames >= MAX {
            return Err(STALE);
        }
        let (owner, index) = parse(id)?;
        if self.session != owner
            || index != 0 && index != self.turn + 1
            || index == 0 && self.turn != 0
        {
            return Err(STALE);
        }
        if m["privacy_ack_v2"] != true || m["modelId"] != model {
            return Err(DENY);
        }
        if !only(
            m,
            &[
                "format",
                "modelId",
                "maxMs",
                "privacy_ack_v2",
                "sampleRate",
                "channels",
                "lang",
            ],
        ) || m["sampleRate"] != RATE
            || m["channels"] != 1
            || !matches!(m["format"].as_str(), Some("wav" | "pcm_s16le"))
            || !m["maxMs"]
                .as_u64()
                .is_some_and(|n| (1..=45_000).contains(&n))
        {
            return Err(BAD);
        }
        let language = match m["lang"].as_str() {
            Some("zh" | "zh-CN") => "zh",
            Some("en" | "en-US") => "en",
            _ => return Err(BAD),
        };
        if self.turn == 0 {
            self.started = Instant::now();
        }
        self.turn += 1;
        self.generation = self.generation.saturating_add(1);
        self.current = Some(Part {
            id: id.into(),
            language,
            wav: m["format"] == "wav",
            data: Zeroizing::new(Vec::new()),
            chunks: 0,
            since: Instant::now(),
            last: None,
            pending: false,
            finalizing: false,
        });
        Ok(())
    }
    pub(super) fn receive(
        &mut self,
        m: &Value,
        model: &str,
        id: &str,
        tx: &SyncSender<Segment>,
    ) -> Api<Duration> {
        if self.started.elapsed() >= Duration::from_secs(1860) {
            return Err("timeout");
        }
        if m["type"] == "voice.stt.start" {
            self.begin(m, model, id)?;
            return Ok(IDLE);
        }
        let part = self.current.as_mut().filter(|p| p.id == id).ok_or(STALE)?;
        if m["type"] == "voice.stt.abort" && only(m, &[]) {
            if id != self.session {
                // Continuous segment abort (e.g. 0-chunk window or graceful stop timeout):
                // clear `current` and bump `generation` so late results are dropped while
                // preserving parent grant sequencing (`-s1` -> `-s2`, `R39-P1-04`).
                self.current = None;
                self.generation = self.generation.saturating_add(1);
                return Ok(Duration::from_secs(60));
            }
            self.generation = self.generation.saturating_add(1);
            return Err("aborted");
        }
        if part.finalizing {
            return Err(STALE);
        }
        if part.since.elapsed() > Duration::from_secs(55) {
            return Err("timeout");
        }
        let header = if part.wav { 44 } else { 0 };
        match m["type"].as_str() {
            Some("voice.stt.chunk") => {
                if !only(m, &["seq", "data"]) || m["seq"] != part.chunks || part.chunks >= 8192 {
                    return Err("bad_seq");
                }
                let data = m["data"]
                    .as_str()
                    .filter(|s| !s.is_empty() && s.len() <= CHUNK.div_ceil(3) * 4)
                    .ok_or(BAD)?;
                let bytes = Zeroizing::new(STANDARD.decode(data).map_err(|_| BAD)?);
                if bytes.is_empty()
                    || bytes.len() > CHUNK
                    || !bytes.len().is_multiple_of(2)
                    || part.data.len() + bytes.len() > header + 2 * WINDOW.min(MAX - self.frames)
                {
                    return Err("payload_too_large");
                }
                part.data.extend_from_slice(&bytes);
                part.chunks += 1;
                Ok(IDLE)
            }
            Some("voice.stt.end" | "voice.stt.partial_request") => {
                let partial = m["type"] == "voice.stt.partial_request";
                if partial {
                    if !only(m, &[]) || part.wav {
                        return Err(BAD);
                    }
                    if part.pending
                        || part.data.len() < 25_600
                        || part
                            .last
                            .is_some_and(|(t, n)| t.elapsed() < PARTIAL || n == part.data.len())
                    {
                        return Ok(IDLE);
                    }
                } else if !only(m, &["totalSeq"])
                    || m["totalSeq"] != part.chunks
                    || part.data.len() <= header
                {
                    return Err("bad_seq");
                }
                if part.wav
                    && part.data[..44]
                        != crate::transcription::pcm_header_at(
                            (part.data.len() - 44) as u32,
                            RATE as u32,
                        )
                {
                    return Err("invalid_wav");
                }
                let samples = part.data[header..]
                    .as_chunks::<2>()
                    .0
                    .iter()
                    .map(|x| f32::from(i16::from_le_bytes(*x)) / 32768.)
                    .collect();
                tx.try_send(Segment {
                    language: None,
                    start: 0,
                    samples,
                    record: false,
                    voice: Some(Sample {
                        turn: self.turn,
                        generation: self.generation,
                        language: part.language,
                        partial,
                        sent: Instant::now(),
                    }),
                })
                .map_err(|_| "busy")?;
                if partial {
                    part.last = Some((Instant::now(), part.data.len()));
                    part.pending = true;
                    Ok(IDLE)
                } else {
                    self.frames += (part.data.len() - header) / 2;
                    part.data = Zeroizing::new(Vec::new());
                    part.finalizing = true;
                    // Align inference grant lifetime with extension timeouts (305s for
                    // `large-v3-turbo`, 95s default) with 5s margin (`R38-P1-04`).
                    Ok(Duration::from_secs(if model == "large-v3-turbo" {
                        310
                    } else {
                        100
                    }))
                }
            }
            _ => Err(BAD),
        }
    }
    pub(in crate::host::meetings) fn accept(
        &mut self,
        token: Sample,
        text: String,
        model: &str,
    ) -> Option<Value> {
        let part = self
            .current
            .as_mut()
            .filter(|_| token.turn == self.turn && token.generation == self.generation)?;
        if token.partial {
            part.pending = false;
            if part.finalizing || token.sent.elapsed() > Duration::from_secs(25) {
                return None;
            }
            return Some(
                json!({"type":"voice.stt.partial","v":1,"sessionId":part.id,"status":"hypothesis","text":text,"ms":token.sent.elapsed().as_millis()}),
            );
        }
        if !part.finalizing {
            return None;
        }
        let done = self.current.take()?;
        let (text, postprocessed) = self.prefs.apply(text);
        if !self.refined && self.raw.len() + text.len() <= 64 * 1024 {
            self.raw.push_str(&text);
        } else {
            self.raw.clear();
            self.refined = true;
        }
        self.finished = self.released || self.session == done.id || self.frames == MAX;
        Some(
            json!({"type":"voice.stt.result","v":1,"sessionId":done.id,"text":text,"postprocessed":postprocessed,"ms":token.sent.elapsed().as_millis(),"modelId":model}),
        )
    }
    pub(in crate::host::meetings) fn fail_segment(
        &mut self,
        token: Sample,
        code: &'static str,
    ) -> Option<Value> {
        let part = self
            .current
            .as_mut()
            .filter(|_| token.turn == self.turn && token.generation == self.generation)?;
        if token.partial {
            part.pending = false;
            return None;
        }
        if !part.finalizing {
            return None;
        }
        let id = self.current.take()?.id;
        self.generation = self.generation.saturating_add(1);
        if self.session == id {
            // Classic unsegmented single-shot WAV failed: settle parent finished so the
            // host retires the grant cleanly instead of leaving `turn == 1` stuck (`R41-P1-05`).
            self.live = false;
            self.finished = true;
        }
        Some(error_for(&id, code))
    }
    pub(in crate::host::meetings) fn allow_refine(&mut self, id: &str, body: &str) -> bool {
        let compact = |s: &str| s.chars().filter(|c| !c.is_whitespace()).collect::<String>();
        if self.current.is_some()
            || self.session != id
            || self.refined
            || self.raw.is_empty()
            || compact(body) != compact(&self.raw)
        {
            return false;
        }
        self.finished = true;
        self.refined = true;
        true
    }
}
pub(super) fn error_for(id: &str, code: &str) -> Value {
    json!({"type":"voice.stt.error","v":1,"sessionId":id,"code":code,"message":"听写已中止，请核对本机授权、模型与连接。"})
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc::sync_channel;

    fn start() -> Value {
        json!({"type":"voice.stt.start","v":1,"privacy_ack_v2":true,"modelId":"medium","format":"pcm_s16le","lang":"zh-CN","maxMs":45_000,"sampleRate":RATE,"channels":1})
    }
    fn chunk(seq: usize, bytes: &[u8]) -> Value {
        json!({"type":"voice.stt.chunk","seq":seq,"data":STANDARD.encode(bytes)})
    }
    fn end(total: usize) -> Value {
        json!({"type":"voice.stt.end","totalSeq":total})
    }

    #[test]
    fn voice_windows_own_their_parent_sequence_and_terminal_reply() {
        let mut grant = Dictation::new();
        let parent = grant.session.clone();
        let id = format!("{parent}-s1");
        let later = format!("{parent}-s2");
        let (tx, rx) = sync_channel(3);
        let feed = |g: &mut Dictation, m: &Value, s: &str| g.receive(m, "medium", s, &tx);
        let begin = start();
        assert!(feed(&mut grant, &begin, &later).is_err());
        assert!(feed(&mut grant, &begin, "v-wrong-parent").is_err());
        assert!(feed(&mut grant, &begin, &format!("{parent}-s01")).is_err());
        assert!(feed(&mut grant, &begin, &id).is_ok());
        assert!(feed(&mut grant, &chunk(1, &[0, 0]), &id).is_err());
        assert!(feed(&mut grant, &chunk(0, &[0]), &id).is_err());
        feed(&mut grant, &chunk(0, &[1; 25_600]), &id).unwrap();
        let partial = json!({"type":"voice.stt.partial_request"});
        feed(&mut grant, &partial, &id).unwrap();
        feed(&mut grant, &partial, &id).unwrap();
        let first = rx.try_recv().unwrap();
        assert!(first.voice.unwrap().partial);
        assert_eq!(first.voice.unwrap().language, "zh");
        assert!(!first.record);
        assert!(rx.try_recv().is_err());
        assert!(feed(&mut grant, &end(2), &id).is_err());
        feed(&mut grant, &end(1), &id).unwrap();
        assert!(feed(&mut grant, &end(1), &id).is_err());
        let final_token = rx.try_recv().unwrap().voice.unwrap();
        assert!(
            grant
                .accept(first.voice.unwrap(), "late".into(), "medium")
                .is_none()
        );
        let reply = grant.accept(final_token, "hello".into(), "medium").unwrap();
        assert_eq!(reply["sessionId"], id);
        assert!(feed(&mut grant, &begin, &id).is_err());
        feed(&mut grant, &begin, &later).unwrap();
        assert!(
            grant
                .accept(final_token, "replayed".into(), "medium")
                .is_none()
        );
        feed(&mut grant, &chunk(0, &[1, 2]), &later).unwrap();
        feed(&mut grant, &end(1), &later).unwrap();
        grant
            .accept(
                rx.try_recv().unwrap().voice.unwrap(),
                "world".into(),
                "medium",
            )
            .unwrap();
        grant
            .hold(&json!({"sessionId":parent,"active":false,"finished":true}))
            .unwrap();
        assert!(grant.done());
        assert!(feed(&mut grant, &begin, &format!("{parent}-s3")).is_err());
        assert!(!grant.allow_refine(&parent, "other text"));
        assert!(!grant.allow_refine(&later, "hello world"));
        assert!(grant.allow_refine(&parent, "hello world"));
        assert!(!grant.allow_refine(&parent, "hello world"));
    }

    #[test]
    fn invalid_format_overflow_abort_and_timeout_do_not_enqueue_audio() {
        let mut g = Dictation::new();
        let id = g.session.clone();
        let (tx, rx) = sync_channel(1);
        let feed = |g: &mut Dictation, m: &Value| g.receive(m, "medium", &id, &tx);
        for (field, value) in [
            ("privacy_ack_v2", json!(false)),
            ("modelId", json!("small")),
            ("lang", json!("unverified")),
            ("maxMs", json!(45_001)),
            ("sampleRate", json!(48_000)),
            ("extra", json!("secret")),
        ] {
            let mut m = start();
            m[field] = value;
            assert!(feed(&mut g, &m).is_err());
        }
        let mut wav = start();
        wav["format"] = json!("wav");
        wav["lang"] = json!("en-US");
        feed(&mut g, &wav).unwrap();
        feed(&mut g, &chunk(0, &[1; 46])).unwrap();
        assert_eq!(feed(&mut g, &end(1)), Err("invalid_wav"));
        assert_eq!(g.cancel("aborted").unwrap()["sessionId"], id);
        assert!(feed(&mut g, &end(1)).is_err());
        let mut g = Dictation::new();
        g.session = id;
        let id = g.session.clone();
        g.frames = MAX - 1;
        g.receive(&start(), "medium", &id, &tx).unwrap();
        assert_eq!(
            g.receive(&chunk(0, &[1; 4]), "medium", &id, &tx),
            Err("payload_too_large")
        );
        g.current.as_mut().unwrap().since -= Duration::from_secs(56);
        assert_eq!(
            g.receive(&chunk(0, &[1; 2]), "medium", &id, &tx),
            Err("timeout")
        );
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn inference_grant_lifetime_covers_batch_and_large_v3_turbo() {
        for (model, expected_min_secs) in [("medium", 95u64), ("large-v3-turbo", 305u64)] {
            let mut g = Dictation::new();
            let id = format!("{}-s1", g.session);
            let (tx, rx) = sync_channel(2);
            let mut m = start();
            m["modelId"] = json!(model);
            g.receive(&m, model, &id, &tx).unwrap();
            g.receive(&chunk(0, &[1; 3200]), model, &id, &tx).unwrap();
            let infer_budget = g.receive(&end(1), model, &id, &tx).unwrap();
            assert!(
                infer_budget.as_secs() > expected_min_secs,
                "R38-P1-04: model {model} inference grant ({}s) MUST exceed extension timeout ({expected_min_secs}s)",
                infer_budget.as_secs()
            );
            let token = rx.try_recv().unwrap().voice.unwrap();
            assert!(g.accept(token, "segment one".into(), model).is_some());
            assert!(
                !g.done(),
                "R38-P1-04: continuous dictation remains active after segment 1"
            );
        }
    }

    #[test]
    fn soft_segment_error_and_graceful_finish_with_outstanding_segment() {
        // R39-P1-02: soft per-segment `infer_failed` clears `current`, preserves `raw`
        // and grant liveness, invalidates stale tokens, and lets `-s2` continue cleanly!
        let mut g = Dictation::new();
        let parent = g.session.clone();
        let s1 = format!("{parent}-s1");
        let s2 = format!("{parent}-s2");
        let s3 = format!("{parent}-s3");
        let (tx, rx) = sync_channel(4);

        g.receive(&start(), "medium", &s1, &tx).unwrap();
        g.receive(&chunk(0, &[1; 3200]), "medium", &s1, &tx)
            .unwrap();
        g.receive(&end(1), "medium", &s1, &tx).unwrap();
        let tok1 = rx.try_recv().unwrap().voice.unwrap();
        assert!(g.accept(tok1, "one".into(), "medium").is_some());
        assert!(!g.done());

        // Segment 2 fails with recoverable `infer_failed`:
        g.receive(&start(), "medium", &s2, &tx).unwrap();
        g.receive(&chunk(0, &[1; 3200]), "medium", &s2, &tx)
            .unwrap();
        g.receive(&end(1), "medium", &s2, &tx).unwrap();
        let tok2 = rx.try_recv().unwrap().voice.unwrap();
        let soft_err = g.fail_segment(tok2, "infer_failed").unwrap();
        assert_eq!(soft_err["type"], "voice.stt.error");
        assert_eq!(soft_err["sessionId"], s2);
        assert_eq!(soft_err["code"], "infer_failed");
        assert!(
            !g.done(),
            "R39-P1-02: soft segment error MUST keep grant alive"
        );
        assert!(g.accept(tok2, "late".into(), "medium").is_none());

        // Segment 3 starts cleanly after soft error, then user stops gracefully while `-s3` is finalizing!
        g.receive(&start(), "medium", &s3, &tx).unwrap();
        g.receive(&chunk(0, &[1; 3200]), "medium", &s3, &tx)
            .unwrap();
        g.receive(&end(1), "medium", &s3, &tx).unwrap();
        let tok3 = rx.try_recv().unwrap().voice.unwrap();

        // R39-P1-04: `finished: true` MUST settle cleanly even with outstanding finalizing `-s3`,
        // dropping late `tok3` and preventing reuse of the finished session!
        let fin = g
            .hold(&json!({"sessionId": parent, "active": false, "finished": true}))
            .unwrap();
        assert_eq!(fin["finished"], true);
        assert!(g.done());
        assert!(g.accept(tok3, "late after stop".into(), "medium").is_none());
        assert!(
            g.receive(&start(), "medium", &format!("{parent}-s4"), &tx)
                .is_err()
        );

        // R39-P1-04: continuous 0-chunk abort on `-s1` clears `current` without revoking parent,
        // allowing `-s2` to proceed cleanly!
        let mut g2 = Dictation::new();
        let p2 = g2.session.clone();
        let p2_s1 = format!("{p2}-s1");
        let p2_s2 = format!("{p2}-s2");
        g2.receive(&start(), "medium", &p2_s1, &tx).unwrap();
        assert_eq!(
            g2.receive(&json!({"type": "voice.stt.abort"}), "medium", &p2_s1, &tx),
            Ok(Duration::from_secs(60))
        );
        g2.receive(&start(), "medium", &p2_s2, &tx).unwrap();

        // R41-P1-05A: Classic unsegmented single-shot WAV `infer_failed` MUST mark
        // the parent grant finished (`done() == true`) so the host retires it cleanly!
        let mut g3 = Dictation::new();
        let p3 = g3.session.clone();
        g3.receive(&start(), "medium", &p3, &tx).unwrap();
        g3.receive(&chunk(0, &[1; 3200]), "medium", &p3, &tx)
            .unwrap();
        g3.receive(&end(1), "medium", &p3, &tx).unwrap();
        let tok_classic = rx.try_recv().unwrap().voice.unwrap();
        let err_classic = g3.fail_segment(tok_classic, "infer_failed").unwrap();
        assert_eq!(err_classic["type"], "voice.stt.error");
        assert_eq!(err_classic["sessionId"], p3);
        assert!(
            g3.done(),
            "R41-P1-05A: classic unsegmented infer_failed MUST mark parent finished"
        );
    }
}
