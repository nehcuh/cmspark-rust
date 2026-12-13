//! Contract 1 of companion/src/voice/meeting-pcm-contract.ts. Each credit
//! identifies one immutable range. Credits, cursors and deadlines never come
//! from client configuration.
use super::{
    Api, Value, json, keys,
    worker::{Commit, Segment},
};
use crate::store::{
    Store,
    jobs::extension::{Archive, media::Recording},
};
use base64::{Engine, engine::general_purpose::STANDARD};
use std::{
    collections::VecDeque,
    sync::{Arc, mpsc::SyncSender},
    time::{Duration, Instant},
};

pub(super) const RATE: usize = 16_000;
const BLOCK: usize = 640;
const WINDOW: usize = 8;
pub(super) const SEGMENT: usize = RATE * 8;
pub(super) const CAPACITY: usize = RATE * 60;
const LIMIT: usize = RATE * 10_800;
const HIGH: usize = RATE * 48;
const RECENT: usize = 16;
const BAD: &str = "queue_protocol_error";
const REASONS: [&str; 9] = [
    "user_stop",
    "capacity",
    "hard_limit",
    "input_gap",
    "permission_revoked",
    "suspended",
    "transport_backpressure",
    "startup_timeout",
    "unload",
];

pub(super) fn caps() -> Value {
    json!({"contract":1,"rate":RATE,"sampleBytes":2,"segmentFrames":SEGMENT,
        "capacityFrames":CAPACITY,"blockFrames":BLOCK,"credits":WINDOW,"recentAcks":RECENT,
        "highWaterFrames":HIGH,"captureMs":10800000,"captureFrames":LIMIT,"startupMs":30000,
        "flushMs":2000,"idleMs":10000,"jobMs":330000,"drainMs":3600000,"cleanupMs":5000})
}

#[derive(PartialEq, Eq, Clone, Copy)]
enum Phase {
    Starting,
    Capturing,
    Draining,
    Finished,
    Failed,
}

pub(super) struct Capture {
    language: Option<String>,
    pub record: bool,
    wave: Option<Arc<Recording>>,
    pub id: String,
    pub speaker: Option<String>,
    pub received: usize,
    pub committed: usize,
    pub lines: Vec<Value>,
    pub(super) archive: Option<Arc<Archive>>,
    phase: Phase,
    reason: Option<&'static str>,
    code: Option<&'static str>,
    outcome: Option<&'static str>,
    partial: Vec<f32>,
    recent: VecDeque<(usize, ring::digest::Digest)>,
    phase_at: Instant,
    stop_requested: Option<Instant>,
    last_packet: Instant,
    pending_since: Option<Instant>,
}

impl Capture {
    pub fn new(id: String, speaker: Option<String>) -> Self {
        let now = Instant::now();
        Self {
            language: None,
            wave: None,
            record: false,
            id,
            speaker,
            received: 0,
            committed: 0,
            lines: vec![],
            archive: None,
            phase: Phase::Starting,
            reason: None,
            code: None,
            outcome: None,
            partial: vec![],
            recent: VecDeque::new(),
            phase_at: now,
            stop_requested: None,
            last_packet: now,
            pending_since: None,
        }
    }
    pub fn done(&self) -> bool {
        matches!(self.phase, Phase::Finished | Phase::Failed)
    }
    pub(super) fn complete(&self) -> bool {
        self.outcome == Some("complete")
    }
    pub(super) fn sealed_wave(&self) -> Option<Arc<Recording>> {
        self.wave.clone().filter(|_| self.complete())
    }
    pub fn request_stop(&mut self) {
        if self.phase == Phase::Capturing {
            self.stop_requested.get_or_insert_with(Instant::now);
            self.reason = Some("user_stop");
        } else if self.phase == Phase::Starting {
            self.fail("aborted");
        }
    }
    pub fn expired(&self) -> Option<&'static str> {
        if self.done() {
            return None;
        }
        if self
            .pending_since
            .is_some_and(|s| s.elapsed() >= Duration::from_secs(330))
        {
            return Some("infer_timeout");
        }
        let elapsed = self.phase_at.elapsed().as_secs();
        match self.phase {
            Phase::Capturing
                if self
                    .stop_requested
                    .is_some_and(|s| s.elapsed() >= Duration::from_secs(2)) =>
            {
                Some("capture_flush_timeout")
            }
            Phase::Starting if elapsed >= 30 => Some("startup_timeout"),
            Phase::Capturing if self.last_packet.elapsed().as_secs() >= 10 || elapsed >= 10800 => {
                Some("network_unknown")
            }
            Phase::Draining if elapsed >= 3600 => Some("drain_timeout"),
            _ => None,
        }
    }
    pub fn fail(&mut self, code: &'static str) {
        if self.done() {
            return;
        }
        self.partial.clear();
        self.recent.clear();
        self.code = Some(code);
        self.phase = Phase::Failed;
        self.outcome = Some(if code == "aborted" {
            "cancelled"
        } else {
            "failed"
        });
    }
    fn grant(&self) -> std::ops::Range<usize> {
        if self.phase != Phase::Capturing || !self.received.is_multiple_of(BLOCK) {
            return 0..0;
        }
        let next = self.received / BLOCK;
        let end = (self.committed + CAPACITY).min(LIMIT) / BLOCK;
        next..end.min(next + WINDOW)
    }
    pub fn status(&self, meeting: &str) -> Value {
        let pending = self.received - self.committed;
        let credits: Vec<_> = self
            .grant()
            .map(|n| json!({"credit_id":n+1,"sample_offset":n*BLOCK,"max_frames":BLOCK}))
            .collect();
        let phase = match self.phase {
            Phase::Starting => "starting",
            Phase::Capturing => "capturing",
            Phase::Draining => "draining",
            Phase::Finished => "finished",
            Phase::Failed => "failed",
        };
        let jobs = if self.done() {
            0
        } else {
            (pending - self.partial.len()).div_ceil(SEGMENT)
        };
        let mut out = json!({"type":"meeting.capture.status","v":1,"queue_contract":1,
            "meeting_id":meeting,"capture_id":self.id,"capture_epoch":1,"phase":phase,
            "input_open":self.phase==Phase::Capturing && self.stop_requested.is_none(),"server_received_end":self.received,
            "processed_end":self.committed,"committed_end":self.committed,"saved_text_segments":self.lines.len(),
            "resident_seconds":if self.done(){0.}else{pending as f64/RATE as f64},
            "sealed_segments":jobs.saturating_sub(1),"inflight_segment":(jobs>0).then_some(self.committed/SEGMENT),
            "high_water": !self.done() && pending>=HIGH,"eta_seconds":null,"stop_reason":self.reason,
            "completion":{"outcome":self.outcome,"prefix_complete":self.phase==Phase::Finished && self.committed==self.received},
            "credits":credits});
        if let Some(code) = self.code {
            out["code"] = json!(code);
        }
        out
    }
    pub fn summary(&self, meeting: &str) -> Value {
        let status = self.status(meeting);
        json!({"capture_epoch":1,"last_capture_id":self.id,"phase":status["phase"],"outcome":self.outcome,
         "server_received_end":self.received,"committed_end":self.committed,
         "known_unprocessed_end":(self.received>self.committed).then_some(self.received),
         "reason":self.reason,"sticky_incomplete":self.done() && self.outcome!=Some("complete")})
    }
    pub fn accept(&mut self, store: &Store, commit: Commit) -> Api<()> {
        if self.done()
            || commit.start != self.committed
            || commit.end <= commit.start
            || commit.end > self.received
            || commit.end - commit.start > SEGMENT
        {
            return Err(BAD);
        }
        if self.record != commit.wave.is_some() {
            return Err("save_failed");
        }
        if let Some(file) = commit.wave {
            if file.bytes() != 44 + commit.end as u64 * 2 {
                return Err("save_failed");
            }
            file.journal(store, false).map_err(|_| "save_failed")?;
            self.wave = Some(file);
        }
        if let Some(archive) = commit.archive {
            archive.commit(store, false).map_err(|_| "save_failed")?;
            if self.archive.is_none()
                && let Some(file) = &self.wave
            {
                file.link(store, &archive).map_err(|_| "save_failed")?;
            }
            self.archive = Some(archive);
            let mut line = json!({"segment_id":format!("{}-1-s{}",self.id,self.committed/SEGMENT),
                "t0":self.committed as f64/RATE as f64,"t1":commit.end as f64/RATE as f64,
                "source":"stt","text":commit.text});
            if let Some(speaker) = &self.speaker {
                line["speaker"] = json!(speaker);
            }
            self.lines.push(line);
        } else if !commit.text.is_empty() {
            return Err("save_failed");
        }
        self.committed = commit.end;
        self.pending_since =
            (self.committed + self.partial.len() < self.received).then(Instant::now);
        self.finish(store)
    }
    fn finish(&mut self, store: &Store) -> Api<()> {
        if self.phase == Phase::Draining && self.committed == self.received {
            let outcome = match self.reason {
                Some("user_stop") => {
                    if self.record {
                        self.wave
                            .as_ref()
                            .ok_or("save_failed")?
                            .journal(store, true)
                            .map_err(|_| "save_failed")?;
                    }
                    if let Some(archive) = &self.archive {
                        archive.commit(store, true).map_err(|_| "save_failed")?;
                    }
                    "complete"
                }
                Some("hard_limit" | "capacity") => "limited",
                _ => "interrupted",
            };
            self.outcome = Some(outcome);
            self.phase = Phase::Finished;
        }
        Ok(())
    }
    fn submit(&mut self, tx: &SyncSender<Segment>) -> Api<()> {
        if !self.partial.is_empty() {
            let samples = std::mem::take(&mut self.partial);
            tx.try_send(Segment {
                language: self.language.clone(),
                voice: None,
                record: self.record,
                start: self.received - samples.len(),
                samples,
            })
            .map_err(|_| "resource_conflict")?;
            self.pending_since.get_or_insert_with(Instant::now);
        }
        Ok(())
    }
    fn chunk(&mut self, meeting: &str, m: &Value, tx: &SyncSender<Segment>) -> Api<Value> {
        if self.phase != Phase::Capturing
            || !keys(m, &["credit_id", "sample_offset", "frame_count", "data"])
        {
            return Err(BAD);
        }
        let n = m["credit_id"]
            .as_u64()
            .filter(|&v| (1..=(LIMIT / BLOCK) as u64).contains(&v))
            .ok_or(BAD)? as usize;
        let offset = (n - 1) * BLOCK;
        let count = m["frame_count"]
            .as_u64()
            .filter(|&v| (1..=BLOCK as u64).contains(&v))
            .ok_or(BAD)? as usize;
        let raw = m["data"]
            .as_str()
            .filter(|v| v.len() == (count * 2).div_ceil(3) * 4)
            .ok_or(BAD)?;
        if m["sample_offset"] != offset {
            return Err(BAD);
        }
        let bytes = STANDARD.decode(raw).map_err(|_| BAD)?;
        if bytes.len() != count * 2 {
            return Err(BAD);
        }
        let digest = ring::digest::digest(&ring::digest::SHA256, &bytes);
        if offset == self.received && self.grant().contains(&(n - 1)) {
            self.partial.extend(
                bytes
                    .as_chunks::<2>()
                    .0
                    .iter()
                    .map(|p| i16::from_le_bytes(*p) as f32 / 32768.),
            );
            self.received += count;
            self.last_packet = Instant::now();
            if self.recent.len() == RECENT {
                self.recent.pop_front();
            }
            self.recent.push_back((n, digest));
            if self.partial.len() == SEGMENT {
                self.submit(tx)?;
            }
        } else if !self
            .recent
            .iter()
            .any(|(credit, old)| *credit == n && old.as_ref() == digest.as_ref())
        {
            return Err(BAD);
        }
        let mut ack = self.status(meeting);
        ack["credit_id"] = json!(n);
        ack["accepted_through"] = json!(offset + count);
        Ok(ack)
    }
    pub fn voice(
        &mut self,
        meeting: &str,
        m: &Value,
        model: &str,
        tx: &SyncSender<Segment>,
        store: &Store,
    ) -> Api<Value> {
        if m["sessionId"] != self.id || m["capture_epoch"] != 1 || m["queue_contract"] != 1 {
            return Err("stale_capture");
        }
        if let Some(code) = self.expired() {
            self.fail(code);
        }
        if self.done() {
            return Ok(self.status(meeting));
        }
        match m["type"].as_str() {
            Some("voice.stt.start") if self.phase == Phase::Starting => {
                let external = model == super::external::ID;
                if !external && m["privacy_ack_v2"] != true {
                    return Err("need_privacy_ack");
                }
                if if external {
                    m["engine"] != super::external::ID
                        || m.get("modelId").is_some()
                        || m.get("privacy_ack_v2").is_some()
                        || self.record
                } else if model == super::speech::ID {
                    m["engine"] != "system"
                        || m.get("modelId").is_some_and(|id| id != super::speech::ID)
                        || m.get("lang").is_some_and(|v| v != "system")
                } else {
                    m["modelId"] != model || m.get("engine").is_some()
                } {
                    return Err("invalid_model");
                }
                if !keys(
                    m,
                    &[
                        "privacy_ack_v2",
                        "modelId",
                        "engine",
                        "lang",
                        "channels",
                        "sampleRate",
                        "format",
                    ],
                ) || m["format"] != "pcm_s16le"
                    || m["channels"] != 1
                    || m["sampleRate"] != RATE
                    || m.get("lang")
                        .is_some_and(|v| v.as_str().is_none_or(|s| s.len() > 64))
                {
                    return Err("invalid_format");
                }
                if external {
                    let lang = m["lang"].as_str().ok_or(BAD)?;
                    self.language = match lang {
                        "system" | "auto" => None,
                        "zh-Hans" | "zh-Hant" | "zh-CN" | "zh-TW" => Some("zh".into()),
                        code if (2..=3).contains(&code.len())
                            && code.bytes().all(|b| b.is_ascii_lowercase()) =>
                        {
                            Some(code.to_owned())
                        }
                        _ => return Err(BAD),
                    };
                }
                self.phase = Phase::Capturing;
                self.phase_at = Instant::now();
                self.last_packet = self.phase_at;
                let mut ack = self.status(meeting);
                ack["type"] = json!("voice.stt.partial");
                ack["status"] = json!("receiving");
                ack["sessionId"] = json!(self.id);
                Ok(ack)
            }
            Some("voice.stt.chunk") => self.chunk(meeting, m, tx),
            Some("voice.stt.partial_request") if keys(m, &[]) => Ok(self.status(meeting)),
            Some("voice.stt.abort") if keys(m, &[]) => {
                self.fail("aborted");
                Ok(self.status(meeting))
            }
            Some("voice.stt.end") if self.phase == Phase::Capturing => {
                if !keys(m, &["final_sample_end", "last_credit_id", "stop_reason"])
                    || m["final_sample_end"] != self.received
                    || m["last_credit_id"] != self.received.div_ceil(BLOCK)
                {
                    return Err("total_seq_mismatch");
                }
                self.reason = Some(
                    REASONS
                        .into_iter()
                        .find(|&r| m["stop_reason"] == r)
                        .ok_or(BAD)?,
                );
                self.recent.clear();
                self.submit(tx)?;
                self.phase = Phase::Draining;
                self.phase_at = Instant::now();
                self.finish(store)?;
                Ok(self.status(meeting))
            }
            _ => Err(BAD),
        }
    }
}
