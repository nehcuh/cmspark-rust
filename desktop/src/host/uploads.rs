//! Bounded, peer-owned uploads per conversation. GPUI only transfers ownership
//! of frame strings. Decoding, concatenation and parsing run on a worker.
use crate::Result;
use crate::store::host_config::{MAX_DOC, UploadLimits};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use ring::digest::{Context, SHA256};
use serde::Deserialize;
use serde_json::Value;
use std::{
    collections::{HashMap, VecDeque},
    sync::{
        Arc, Weak,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

mod document;
mod picture;
mod template;
mod worker;
pub(crate) use worker::worker_entry;
#[cfg(test)]
mod tests;

const MIB: usize = 1024 * 1024;
const MAX_WIRE: usize = (100 * MIB).div_ceil(3) * 4 + MIB;
const MAX_TEXT: usize = 128 * 1024;
const TTL: Duration = Duration::from_secs(120);
const INVALID: &str = "附件内容或文件名无效，请重新选择。";
const PARTS: &str = "附件传输未完成、已过期或超过总大小限制，请重新上传。";
const BUSY: &str = "已有其他附件正在传输或解析，请稍后再试。";
const TOO_LONG: &str = "附件文本合计超过 128 KiB，请拆分后再发送。";
const CANCELLED: &str = "已取消附件解析。";

const MAX_STAGES: usize = 8;
const MAX_PEER_STAGES: usize = 4;
pub(super) const MAX_PARSERS: usize = 2;
const MAX_RETIRED: usize = MAX_STAGES * 2;
pub(super) const TIMEOUT: &str = "附件传输超时，请重新上传。";

#[derive(Default)]
pub(crate) struct Uploads {
    stages: HashMap<String, Stage>,
    running: Vec<Lease>,
    // Bounded tombstones suppress late continuations after a timer notification.
    // No payload or filename is retained.
    retired: VecDeque<Retired>,
}

struct Retired {
    at: Instant,
    owner: Transfer,
    replies: VecDeque<String>,
}

struct Lease {
    peer: u64,
    thread: String,
    bytes: usize,
    token: Weak<()>,
}

#[derive(Clone)]
pub(super) struct Transfer {
    pub peer: u64,
    pub thread: String,
    pub upload: String,
    pub request: Option<String>,
}

impl Transfer {
    pub(super) fn matches(&self, peer: u64, m: &Value) -> bool {
        self.peer == peer && m["thread_id"] == self.thread && m["upload_id"] == self.upload
    }
}

struct Stage {
    owner: Transfer,
    began: Instant,
    bytes: usize,
    parts: Vec<String>,
}

impl Stage {
    fn active(&self) -> bool {
        self.began.elapsed() < TTL
    }
}

pub(crate) struct Work {
    source: Source,
    _lease: Arc<()>,
}

enum Source {
    Inline(Value),
    Chunked(Stage),
}

pub(crate) struct Parsed {
    pub names: Vec<String>,
    pub text: String,
    pub digest: String,
    pub images: Vec<Image>,
}

pub(crate) struct Image {
    pub mime: String,
    pub data: String,
}

impl Uploads {
    #[cfg(test)]
    pub(super) fn owner_for_test(&self, thread: &str) -> (u64, String) {
        let owner = &self.stages[thread].owner;
        (owner.peer, owner.upload.clone())
    }

    #[cfg(test)]
    pub(super) fn age_for_test(&mut self, thread: &str) -> (u64, String) {
        let stage = self.stages.get_mut(thread).unwrap();
        stage.began -= TTL;
        (stage.owner.peer, stage.owner.upload.clone())
    }

    pub(super) fn cancel_stage(&mut self, thread: Option<&str>) -> Vec<Transfer> {
        self.stages
            .extract_if(|key, _| thread.is_none_or(|t| t == key))
            .map(|(_, stage)| stage.owner)
            .collect()
    }
    pub(super) fn has_stage(&self) -> bool {
        self.stages.values().any(Stage::active)
    }
    pub(super) fn staging_for(&self, id: &str) -> bool {
        self.stage_owner(id).is_some()
    }
    pub(super) fn stage_owner(&self, id: &str) -> Option<u64> {
        self.stages
            .get(id)
            .filter(|s| s.active())
            .map(|s| s.owner.peer)
    }
    pub(super) fn abort_stage(&mut self, peer: u64, id: &str) -> bool {
        if self.stage_owner(id) == Some(peer) {
            self.stages.remove(id);
            true
        } else {
            false
        }
    }

    fn retire(&mut self, transfer: Transfer) {
        if self.retired.len() >= MAX_RETIRED {
            self.retired.pop_front();
        }
        self.retired.push_back(Retired {
            at: Instant::now(),
            owner: transfer,
            replies: VecDeque::new(),
        });
    }

    #[cfg(test)]
    pub(super) fn expired_for(&self, peer: u64, m: &Value) -> bool {
        self.retired
            .iter()
            .any(|t| t.at.elapsed() < TTL && t.owner.matches(peer, m))
    }

    // A late part without an RPC id needs no second notification. An RPC
    // retry with a fresh id needs a correlated response, even after a tick.
    pub(super) fn late_reply(&mut self, peer: u64, m: &Value) -> Option<bool> {
        let t = self
            .retired
            .iter_mut()
            .find(|t| t.at.elapsed() < TTL && t.owner.matches(peer, m))?;
        let Some(id) = m["id"]
            .as_str()
            .filter(|id| !id.is_empty() && id.len() <= 256)
        else {
            return Some(false);
        };
        if t.owner.request.as_deref() == Some(id) || t.replies.iter().any(|r| r == id) {
            return Some(false);
        }
        if t.replies.len() >= 8 {
            t.replies.pop_front();
        }
        t.replies.push_back(id.to_owned());
        Some(true)
    }

    pub(super) fn expire(&mut self) -> Vec<Transfer> {
        while self.retired.front().is_some_and(|t| t.at.elapsed() >= TTL) {
            self.retired.pop_front();
        }
        let expired: Vec<_> = self
            .stages
            .extract_if(|_, s| !s.active())
            .map(|(_, s)| s.owner)
            .collect();
        for transfer in &expired {
            self.retire(transfer.clone());
        }
        expired
    }

    pub(crate) fn disconnect(&mut self, peer: u64) {
        self.stages.retain(|_, s| s.owner.peer != peer);
        self.retired.retain(|t| t.owner.peer != peer);
    }

    pub(crate) fn prepare(&mut self, peer: u64, m: &mut Value) -> Result<Option<Work>> {
        let thread = m["thread_id"]
            .as_str()
            .filter(|s| !s.is_empty() && s.len() <= 256 && !s.chars().any(char::is_control))
            .ok_or(INVALID)?
            .to_owned();
        let kind = m["type"].as_str().ok_or(INVALID)?;
        if !matches!(kind, "file.upload.part" | "file.upload")
            || ["path", "dir_path", "file_path"]
                .iter()
                .any(|k| m.get(k).is_some())
        {
            return Err(INVALID.into());
        }

        // A cancelled worker owns its budget until it really drops the bytes.
        // Inline JSON is already bounded by the socket; reserve one full frame
        // without copying or serializing it on the UI thread.
        self.running.retain(|w| w.token.strong_count() > 0);
        if self.running.iter().any(|w| w.thread == thread) {
            return Err(BUSY.into());
        }
        // Keep one parser available for a second paired connection. A worker
        // keeps its slot after disconnect/cancellation until it really exits.
        let parser_busy =
            self.running.len() >= MAX_PARSERS || self.running.iter().any(|w| w.peer == peer);
        let used = self
            .stages
            .values()
            .map(|s| s.bytes)
            .chain(self.running.iter().map(|w| w.bytes))
            .sum::<usize>();
        let remaining = MAX_WIRE.saturating_sub(used);
        let source = if kind == "file.upload.part" || m.get("upload_id").is_some() {
            let id = m["upload_id"]
                .as_str()
                .filter(|s| {
                    s.len() == 36
                        && s.bytes().all(|b| matches!(b,b'a'..=b'f'|b'0'..=b'9'|b'-'))
                        && uuid::Uuid::parse_str(s).is_ok()
                })
                .ok_or(PARTS)?;
            if self.late_reply(peer, m).is_some() {
                return Err(TIMEOUT.into());
            }
            let index = m["index"].as_u64();
            let request = m["id"]
                .as_str()
                .filter(|s| s.len() <= 256)
                .map(str::to_owned);
            let mut stage = if let Some(s) = self.stages.get(&thread) {
                if !s.owner.matches(peer, m) {
                    return Err(if index == Some(0) { BUSY } else { PARTS }.into());
                }
                // Take first. Ambiguous or oversized batches cannot subsequently
                // be completed with different or missing parts.
                let stage = self.stages.remove(&thread).ok_or(PARTS)?;
                if !stage.active() {
                    // The deadline can cross between dispatch and this frame.
                    // Report to this caller and suppress a later timer duplicate.
                    self.retire(stage.owner);
                    self.late_reply(peer, m);
                    return Err(TIMEOUT.into());
                }
                stage
            } else if kind == "file.upload.part" && index == Some(0) {
                if self.stages.len() >= MAX_STAGES
                    || self
                        .stages
                        .values()
                        .filter(|s| s.owner.peer == peer)
                        .count()
                        >= MAX_PEER_STAGES
                {
                    return Err(BUSY.into());
                }
                Stage {
                    owner: Transfer {
                        peer,
                        thread: thread.clone(),
                        upload: id.into(),
                        request: None,
                    },
                    began: Instant::now(),
                    bytes: 0,
                    parts: vec![],
                }
            } else {
                return Err(PARTS.into());
            };
            if m.get("files").is_some() {
                return Err(PARTS.into());
            }
            if kind == "file.upload.part" {
                let Value::String(data) = m["data"].take() else {
                    return Err(PARTS.into());
                };
                if index != Some(stage.parts.len() as u64)
                    || stage.parts.len() >= MAX_WIRE.div_ceil(MIB)
                    || data.is_empty()
                    || data.len() > 2 * MIB
                    || stage.bytes + data.len() > MAX_WIRE
                    || m.get("part_count").is_some()
                {
                    return Err(PARTS.into());
                }
                if data.len() > remaining {
                    return Err(BUSY.into());
                }
                // JS slices at UTF-16 boundaries. Check the rare non-ASCII
                // overrun on the worker, without scanning a MiB per UI event.
                stage.bytes += data.len();
                stage.parts.push(data);
                if request.is_some() {
                    stage.owner.request = request;
                }
                self.stages.insert(thread, stage);
                return Ok(None);
            }
            if m["part_count"].as_u64() != Some(stage.parts.len() as u64)
                || index.is_some()
                || m.get("data").is_some()
            {
                return Err(PARTS.into());
            }
            if parser_busy {
                return Err(BUSY.into());
            }
            let map = m.as_object_mut().ok_or(PARTS)?;
            map.remove("upload_id");
            map.remove("part_count");
            Source::Chunked(stage)
        } else {
            if self.stages.contains_key(&thread) || parser_busy || super::wire::MAX_MSG > remaining
            {
                return Err(BUSY.into());
            }
            if ["part_count", "index", "data"]
                .iter()
                .any(|k| m.get(k).is_some())
            {
                return Err(PARTS.into());
            }
            let files = m
                .as_object_mut()
                .and_then(|o| o.remove("files"))
                .ok_or(INVALID)?;
            if !files
                .as_array()
                .is_some_and(|a| (1..=10).contains(&a.len()))
            {
                return Err(INVALID.into());
            }
            Source::Inline(files)
        };
        let lease = Arc::new(());
        let bytes = match &source {
            Source::Inline(_) => super::wire::MAX_MSG,
            Source::Chunked(s) => s.bytes,
        };
        self.running.push(Lease {
            peer,
            thread,
            bytes,
            token: Arc::downgrade(&lease),
        });
        Ok(Some(Work {
            source,
            _lease: lease,
        }))
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct File {
    name: String,
    #[serde(rename = "type")]
    mime: String,
    content: String,
    size: Option<usize>,
    #[serde(rename = "compressed")]
    _compressed: Option<bool>,
}

// Limit the number of objects during deserialization, not after allocating
// an untrusted array. The WS reader already bounds inline JSON structure.
struct Files(Vec<File>);
impl<'de> Deserialize<'de> for Files {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> std::result::Result<Self, D::Error> {
        struct Visitor;
        impl<'de> serde::de::Visitor<'de> for Visitor {
            type Value = Files;
            fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
                f.write_str("one to ten attachments")
            }
            fn visit_seq<A: serde::de::SeqAccess<'de>>(
                self,
                mut seq: A,
            ) -> std::result::Result<Files, A::Error> {
                let mut files = vec![];
                while let Some(file) = seq.next_element()? {
                    if files.len() >= 10 {
                        return Err(serde::de::Error::custom(INVALID));
                    }
                    files.push(file);
                }
                if files.is_empty() {
                    return Err(serde::de::Error::custom(INVALID));
                }
                Ok(Files(files))
            }
        }
        d.deserialize_seq(Visitor)
    }
}

pub(super) fn selected_text(ext: &str, bytes: &[u8], stop: &AtomicBool) -> Result<String> {
    check(stop)?;
    if bytes.len() > MAX_DOC {
        return Err(INVALID.into());
    }
    document::extract(ext, "application/octet-stream", bytes, stop)
}

pub(super) fn selected_manifest(bytes: &[u8], stop: &AtomicBool) -> Result<String> {
    if bytes.len() > MAX_DOC || !bytes.starts_with(b"PK\x03\x04") {
        return Err("请选择包含单个 SKILL.md 的 ZIP。".into());
    }
    worker::extract(b'k', bytes, stop)
}

pub(super) fn template_manifest(bytes: &[u8], zip: bool, stop: &AtomicBool) -> Result<Value> {
    let error = "无法读取模板。请选择单个 pack.yaml 或只包含它的 ZIP。";
    if bytes.is_empty() || bytes.len() > if zip { MIB } else { 64 * 1024 } {
        return Err(error.into());
    }
    let text = worker::extract(if zip { b'z' } else { b'y' }, bytes, stop).map_err(|_| error)?;
    serde_json::from_str(&text).map_err(|_| error.into())
}

fn check(stop: &AtomicBool) -> Result<()> {
    if stop.load(Ordering::Acquire) {
        Err(CANCELLED.into())
    } else {
        Ok(())
    }
}

// Match Companion's file-chunker.ts estimator exactly, including the UTF-16
// length for supplementary characters. The byte cap still applies separately.
fn token_estimate(body: &str) -> usize {
    body.chars()
        .map(|c| match c {
            '一'..='鿿' | '㐀'..='䶿' => 6,
            _ => c.len_utf16(),
        })
        .sum::<usize>()
        .div_ceil(4)
}

impl Work {
    pub(crate) fn parse(self, stop: &AtomicBool) -> Result<Parsed> {
        self.parse_with_limits(stop, UploadLimits::default())
    }

    pub(super) fn parse_with_limits(
        self,
        stop: &AtomicBool,
        limits: UploadLimits,
    ) -> Result<Parsed> {
        check(stop)?;
        let Files(files) = match self.source {
            Source::Inline(v) => serde_json::from_value(v).map_err(|_| INVALID)?,
            Source::Chunked(s) => {
                let mut joined = String::with_capacity(s.bytes);
                for chunk in s.parts {
                    check(stop)?;
                    if chunk.len() > MIB && chunk.encode_utf16().count() > MIB {
                        return Err(PARTS.into());
                    }
                    joined.push_str(&chunk);
                }
                serde_json::from_str(&joined).map_err(|_| PARTS)?
            }
        };
        let mut names = vec![];
        let mut text = String::new();
        let mut images = vec![];
        let mut budget = picture::Budget::default();
        let mut context = Context::new(&SHA256);
        context.update(b"cmspark.attachments.v1");
        for f in files {
            check(stop)?;
            if f.name.trim().is_empty() || f.name.len()>512 || f.name.starts_with('.')
                || f.name.chars().any(|c| c.is_control() || matches!(c,'/'|'\\'|':'|'"'|'<'|'>'|'\u{200b}'..='\u{200f}'|'\u{202a}'..='\u{202e}'|'\u{2066}'..='\u{2069}'|'\u{feff}'))
                || f.mime.len()>256 || f.mime.chars().any(char::is_control)
                || f.content.is_empty() || f.content.len()>MAX_DOC.div_ceil(3)*4 {
                return Err(INVALID.into());
            }
            let mime = f
                .mime
                .split(';')
                .next()
                .unwrap_or("")
                .trim()
                .to_ascii_lowercase();
            if mime.is_empty() {
                return Err(INVALID.into());
            }
            let data = STANDARD.decode(f.content).map_err(|_| INVALID)?;
            if data.is_empty() || data.len() > MAX_DOC || f.size.is_some_and(|n| n != data.len()) {
                return Err(INVALID.into());
            }
            for field in [f.name.as_bytes(), mime.as_bytes(), &data] {
                context.update(&(field.len() as u64).to_be_bytes());
                context.update(field);
            }
            let ext = f
                .name
                .rsplit_once('.')
                .map(|(_, e)| e.to_ascii_lowercase())
                .unwrap_or_default();
            if matches!(ext.as_str(), "heic" | "heif" | "svg" | "wps" | "dps" | "et") {
                return Err(INVALID.into());
            }
            if mime.starts_with("image/") {
                images.push(budget.add(&mime, &data)?);
            } else {
                if data.len() > limits.max_file_size {
                    return Err("文档超过已设置的单文件大小，请拆分后再发送。".into());
                }
                let body = document::extract(&ext, &mime, &data, stop)?;
                if token_estimate(&body) > limits.max_file_tokens {
                    return Err("文档超过已设置的 Token 上限，请拆分后再发送。".into());
                }
                let attachment = serde_json::json!({"filename":&f.name,"text":body}).to_string();
                if text.len() + attachment.len() + 1 > MAX_TEXT {
                    return Err(TOO_LONG.into());
                }
                text.push_str(&attachment);
                text.push('\n');
            }
            names.push(f.name);
        }
        check(stop)?;
        Ok(Parsed {
            names,
            text,
            digest: hex::encode(context.finish()),
            images,
        })
    }
}
