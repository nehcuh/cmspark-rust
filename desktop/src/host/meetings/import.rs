//! The panel's one-shot WAV protocol, scoped to one explicitly approved
//! file. The panel owns decoding, the speech worker owns recognition and the
//! ordinary meeting journal owns each acknowledged prefix. No audio file
//! or retry queue is created on the host.
use super::*;
use base64::{Engine, engine::general_purpose::STANDARD};
use capture::RATE;
use std::sync::mpsc::SyncSender;
use worker::{Commit, Segment};

const WINDOW: usize = 45 * RATE;
const MAX: usize = 10_800 * RATE;
const CHUNK: usize = 256 * 1024;
const SAVE: &str = "save_failed";
const PREFIX: &str = "mtg-imp-native-";

pub(super) fn handles(m: &Value) -> bool {
    m["type"]
        .as_str()
        .is_some_and(|t| t.starts_with("voice.stt."))
        && m["sessionId"]
            .as_str()
            .is_some_and(|s| s.starts_with(PREFIX))
}
fn only(m: &Value, fields: &[&str]) -> bool {
    m.as_object().is_some_and(|o| {
        o.keys().all(|k| {
            matches!(k.as_str(), "type" | "v" | "sessionId") || fields.contains(&k.as_str())
        })
    })
}
fn failure(id: &str, code: &str) -> Value {
    json!({"type":"voice.stt.error","v":1,"sessionId":id,"code":code})
}

// Mirrors fileToWavSegments. A very short last portion is shared with the
// previous window, keeping every sample and avoiding an isolated tiny tail.
fn next(remaining: usize) -> usize {
    if (WINDOW + 1..WINDOW + RATE / 5).contains(&remaining) {
        remaining.div_ceil(2)
    } else {
        remaining.min(WINDOW)
    }
}

struct Part {
    id: String,
    frames: usize,
    data: Vec<u8>,
    decoding: bool,
}

pub(super) struct Upload {
    pub(super) nonce: Uuid,
    total: usize,
    cursor: usize,
    index: usize,
    part: Option<Part>,
}
impl Upload {
    fn new() -> Self {
        Self {
            nonce: Uuid::new_v4(),
            total: 0,
            cursor: 0,
            index: 0,
            part: None,
        }
    }
    pub(super) fn unstarted(&self) -> bool {
        self.total == 0
    }
    pub(super) fn done(&self) -> bool {
        self.total > 0 && self.cursor == self.total
    }
    pub(super) fn label(&self, ready: bool) -> String {
        if !ready {
            return "正在校验本机 Whisper 模型…".into();
        }
        if self.done() {
            return "文件已转写完成。未保留音频，当前连接还可查看 5 分钟。".into();
        }
        if self.total == 0 {
            return "已允许当前连接在 5 分钟内上传一份音频转写。不保存音频，不允许录音或录屏。"
                .into();
        }
        format!(
            "扩展文件转写 · 已完成 {} / {} 秒，确认过的文字保留在本机",
            self.cursor / RATE,
            self.total.div_ceil(RATE)
        )
    }
    pub(super) fn cancel(&mut self, code: &str) -> Option<Value> {
        self.part.take().map(|p| failure(&p.id, code))
    }
    fn expected(&self, meeting: &str) -> String {
        format!("{PREFIX}{meeting}-{}-{}", self.index, self.nonce)
    }
    fn receive(
        &mut self,
        meeting: &str,
        model: &str,
        m: &Value,
        tx: &SyncSender<Segment>,
    ) -> Api<Duration> {
        if self.done() || m["sessionId"] != self.expected(meeting) {
            return Err(STALE);
        }
        if m["v"] != 1 {
            return Err(BAD);
        }
        match m["type"].as_str() {
            Some("voice.stt.start") => {
                if self.part.is_some() {
                    return Err(STALE);
                }
                if !only(
                    m,
                    &[
                        "purpose",
                        "format",
                        "sampleRate",
                        "modelId",
                        "channels",
                        "maxMs",
                        "lang",
                        "privacy_ack_v2",
                        "desktop_file_frames",
                        "privacy_ack_v1",
                    ],
                ) || m["purpose"] != "meeting-import"
                    || m["modelId"] != model
                    || m["format"] != "wav"
                    || m["sampleRate"] != RATE
                    || m["channels"] != 1
                    || m["maxMs"] != 45_000
                    || m["privacy_ack_v2"] != true
                    || m["privacy_ack_v1"] != true
                    || !m["lang"].as_str().is_some_and(|s| {
                        !s.is_empty()
                            && s.len() <= 32
                            && s.bytes()
                                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
                    })
                {
                    return Err(DENIED);
                }
                let total = m["desktop_file_frames"]
                    .as_u64()
                    .and_then(|n| usize::try_from(n).ok())
                    .filter(|&n| n > 0 && n <= MAX && (self.total == 0 || n == self.total))
                    .ok_or(BAD)?;
                let frames = next(total - self.cursor);
                self.total = total;
                self.part = Some(Part {
                    id: self.expected(meeting),
                    frames,
                    data: Vec::with_capacity(44 + frames * 2),
                    decoding: false,
                });
            }
            Some("voice.stt.chunk") => {
                let part = self.part.as_mut().ok_or(STALE)?;
                if part.decoding
                    || !only(m, &["seq", "data"])
                    || m["seq"] != part.data.len() / CHUNK
                {
                    return Err(BAD);
                }
                let size = (44 + part.frames * 2 - part.data.len()).min(CHUNK);
                let data = m["data"]
                    .as_str()
                    .filter(|s| size > 0 && s.len() == size.div_ceil(3) * 4)
                    .ok_or(BAD)?;
                let bytes = STANDARD.decode(data).map_err(|_| BAD)?;
                if bytes.len() != size {
                    return Err(BAD);
                }
                part.data.extend_from_slice(&bytes);
            }
            Some("voice.stt.end") => {
                let part = self.part.as_mut().ok_or(STALE)?;
                if part.decoding
                    || !only(m, &["totalSeq"])
                    || part.data.len() != 44 + part.frames * 2
                    || m["totalSeq"] != part.data.len().div_ceil(CHUNK)
                    || part.data[..44]
                        != crate::transcription::pcm_header_at(
                            (part.frames * 2) as u32,
                            RATE as u32,
                        )
                {
                    return Err(BAD);
                }
                let data = std::mem::take(&mut part.data);
                let samples = data[44..]
                    .as_chunks::<2>()
                    .0
                    .iter()
                    .map(|frame| f32::from(i16::from_le_bytes(*frame)) / 32768.)
                    .collect();
                tx.try_send(Segment {
                    language: None,
                    voice: None,
                    start: self.cursor,
                    record: false,
                    samples,
                })
                .map_err(|_| "capacity")?;
                part.decoding = true;
                return Ok(Duration::from_secs(330));
            }
            Some("voice.stt.abort") if self.part.is_some() && only(m, &[]) => {
                return Err("aborted");
            }
            _ => return Err(BAD),
        }
        Ok(Duration::from_secs(15))
    }
    pub(super) fn accept(
        &mut self,
        db: &Store,
        session: &mut Meeting,
        commit: Commit,
    ) -> Api<Value> {
        let part = self.part.as_ref().filter(|p| p.decoding).ok_or(STALE)?;
        if commit.start != self.cursor
            || commit.end != self.cursor + part.frames
            || commit.end > self.total
            || commit.wave.is_some()
            || commit.text.is_empty() != commit.archive.is_none()
        {
            return Err(BAD);
        }
        let done = commit.end == self.total;
        if let Some(file) = commit.archive {
            file.commit(db, false).map_err(|_| SAVE)?;
            session.notes.imported(file,json!({"text":commit.text,"source":"stt","segment_id":format!("{}-file-{}",session.id,self.index),
                "t0":self.cursor as f64/RATE as f64,"t1":commit.end as f64/RATE as f64}));
        }
        if done {
            if let Some(file) = session.source() {
                file.commit(db, true).map_err(|_| SAVE)?;
            }
            session.ended = Some(chrono::Utc::now().to_rfc3339());
        }
        self.cursor = commit.end;
        self.index += 1;
        let part = self.part.take().ok_or(STALE)?;
        Ok(
            json!({"type":"voice.stt.result","v":1,"sessionId":part.id,"text":commit.text,
            "desktop_committed_frames":self.cursor,"desktop_complete":done}),
        )
    }
}

impl Workspace {
    pub(crate) fn approve_meeting_file(&mut self, cx: &mut Context<Self>) {
        if self.can_share_meeting() {
            self.arm_meeting(false, cx);
            if let Some(p) = self.host.meetings.grant.as_mut() {
                p.upload = Some(Upload::new());
            }
        } else {
            self.notice = "请只保留一个已配对连接，并先结束其他会议操作。".into();
        }
        cx.notify();
    }

    pub(super) fn upload_frame(
        &mut self,
        peer: u64,
        m: &Value,
        cx: &mut Context<Self>,
    ) -> Option<Value> {
        let id = m["sessionId"]
            .as_str()
            .filter(|s| s.len() <= 128 && !s.contains(char::is_control))?;
        let action = (|| {
            let p = self
                .host
                .meetings
                .grant
                .as_mut()
                .filter(|p| p.peer == peer && p.ready && !p.expired())
                .ok_or(DENIED)?;
            let file = p.upload.as_mut().ok_or(DENIED)?;
            let meeting = p.meeting.as_ref().ok_or(STALE)?;
            let model = p.model.as_deref().ok_or(STALE)?;
            let worker = p.worker.as_ref().ok_or(STALE)?;
            let timeout = file.receive(&meeting.id, model, m, &worker.tx)?;
            p.deadline = Instant::now() + timeout;
            Ok(())
        })();
        if let Err(code) = action {
            // A foreign or replayed session must not cancel the owner's
            // in-flight work. Invalid bytes in the active transfer do.
            if code != STALE
                && let Some(p) = self.host.meetings.grant.as_mut().filter(|p| p.peer == peer)
                && let Some(upload) = p.upload.as_mut()
                && upload.part.as_ref().is_some_and(|part| part.id == id)
            {
                upload.cancel(code);
                self.revoke_meeting(cx);
            }
            return Some(failure(id, code));
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::{jobs::extension::Writer, private_test_dir};
    use std::sync::mpsc::sync_channel;

    fn start(id: &str, frames: usize) -> Value {
        json!({"type":"voice.stt.start","purpose":"meeting-import","modelId":"medium","lang":"system",
            "v":1,"sessionId":id,"format":"wav","sampleRate":16000,"channels":1,"maxMs":45000,
            "privacy_ack_v1":true,"privacy_ack_v2":true,"desktop_file_frames":frames})
    }
    fn chunk(id: &str, seq: usize, bytes: &[u8]) -> Value {
        json!({"type":"voice.stt.chunk","v":1,"sessionId":id,"seq":seq,"data":STANDARD.encode(bytes)})
    }
    fn end(id: &str, n: usize) -> Value {
        json!({"type":"voice.stt.end","v":1,"sessionId":id,"totalSeq":n})
    }
    #[test]
    fn file_capability_checks_each_field_and_only_dispatches_a_complete_wave() {
        let mut file = Upload::new();
        let (tx, rx) = sync_channel(1);
        let id = file.expected("current");
        for (key, value) in [
            ("privacy_ack_v1", json!(false)),
            ("privacy_ack_v2", json!(false)),
            ("purpose", json!("dictation")),
            ("modelId", json!("small")),
            ("desktop_file_frames", json!(MAX + 1)),
            ("desktop_file_frames", json!(0)),
            ("sessionId", json!(file.expected("other"))),
            ("sampleRate", json!(44100)),
            ("channels", json!(2)),
            ("format", json!("raw")),
            ("queue_contract", json!(1)),
            ("v", json!(2)),
        ] {
            let mut bad = start(&id, 2);
            bad[key] = value;
            assert!(
                file.receive("current", "medium", &bad, &tx).is_err(),
                "{key}"
            );
            assert!(file.part.is_none());
        }
        let send = |file: &mut Upload, m| file.receive("current", "medium", &m, &tx);
        send(&mut file, start(&id, 2)).unwrap();
        assert_eq!(send(&mut file, start(&id, 2)), Err(STALE));
        let mut data = crate::transcription::pcm_header(4).to_vec();
        data.extend_from_slice(&[0, 64, 0, 128]);
        assert_eq!(send(&mut file, chunk(&id, 0, &data[..46])), Err(BAD));
        assert_eq!(send(&mut file, chunk(&id, 1, &data)), Err(BAD));
        assert_eq!(send(&mut file, end(&id, 0)), Err(BAD));
        send(&mut file, chunk(&id, 0, &data)).unwrap();
        assert_eq!(send(&mut file, chunk(&id, 0, &data)), Err(BAD));
        assert_eq!(send(&mut file, end(&id, 2)), Err(BAD));
        assert!(rx.try_recv().is_err());
        send(&mut file, end(&id, 1)).unwrap();
        let segment = rx.try_recv().unwrap();
        assert_eq!(segment.samples, [0.5, -1.0]);
        assert!(!segment.record);
        assert_eq!(send(&mut file, end(&id, 1)), Err(BAD));
        assert_eq!(
            send(
                &mut file,
                json!({"type":"voice.stt.abort","v":1,"sessionId":id})
            ),
            Err("aborted")
        );
        assert_eq!(file.cancel("aborted").unwrap()["sessionId"], id);
        assert!(file.part.is_none());
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn noncanonical_header_or_redeclaring_length_cannot_reach_recognition() {
        let (tx, rx) = sync_channel(1);
        let mut file = Upload::new();
        let id = file.expected("owner");
        let mut send = |msg| file.receive("owner", "medium", &msg, &tx);
        send(start(&id, 160)).unwrap();
        let mut bad = crate::transcription::pcm_header_at(320, 48_000).to_vec();
        bad.resize(364, 0);
        send(chunk(&id, 0, &bad)).unwrap();
        assert_eq!(send(end(&id, 1)), Err(BAD));
        assert!(rx.try_recv().is_err());
        file.cancel("malformed");
        assert_eq!(
            file.receive("owner", "medium", &start(&id, 161), &tx),
            Err(BAD)
        );
        assert_eq!(
            next(WINDOW + 1) + next(WINDOW + 1 - next(WINDOW + 1)),
            WINDOW + 1
        );
        assert_eq!(next(WINDOW + RATE / 5), WINDOW);
    }

    #[test]
    fn interruption_keeps_partial_text_and_a_silent_tail_seals_only_the_exact_file() {
        let root = private_test_dir();
        let db = Store::open(root.path()).unwrap();
        let dir = db.meeting_dir().unwrap();
        let mut s = Meeting {
            retained: false,
            notes: Default::default(),
            id: "owner".into(),
            title: String::new(),
            started: String::new(),
            ended: None,
            capture: None,
        };
        let mut file = Upload::new();
        file.total = WINDOW + RATE;
        let part = |frames| {
            Some(Part {
                id: "owned".into(),
                frames,
                data: vec![],
                decoding: true,
            })
        };
        file.part = part(WINDOW);
        let archive = Writer::new(&dir)
            .unwrap()
            .append("[00:00:00.000–00:00:01.000] example\n")
            .unwrap();
        let first = file
            .accept(
                &db,
                &mut s,
                Commit {
                    wave: None,
                    start: 0,
                    end: WINDOW,
                    archive: Some(archive),
                    text: "example".into(),
                },
            )
            .unwrap();
        assert_eq!(first["desktop_complete"], false);
        assert_eq!(db.jobs(true, 10).unwrap().len(), 1);
        assert!(db.jobs(true, 1).unwrap()[0].archive_only());
        assert!(s.ended.is_none());
        let tail = |end| Commit {
            wave: None,
            start: WINDOW,
            end,
            archive: None,
            text: String::new(),
        };
        file.part = part(RATE);
        assert!(file.accept(&db, &mut s, tail(WINDOW + RATE - 1)).is_err());
        file.cancel("aborted");
        assert!(file.accept(&db, &mut s, tail(WINDOW + RATE)).is_err());
        assert!(db.jobs(true, 1).unwrap()[0].archive_only());
        file.part = part(RATE);
        let result = file.accept(&db, &mut s, tail(WINDOW + RATE)).unwrap();
        assert!(file.done());
        assert_eq!(result["desktop_complete"], true);
        assert!(s.ended.is_some());
        assert_eq!(db.jobs(true, 10).unwrap().len(), 1);
        assert!(db.jobs(true, 1).unwrap()[0].shareable_text());
        assert_eq!(std::fs::read_dir(dir).unwrap().count(), 1);
    }
}
