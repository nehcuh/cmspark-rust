//! Job-backed meeting archive. A review never changes its source file. A
//! separate transcript job is created for each save, so older minutes stay
//! bound to exactly the transcript that produced them.
use super::jobs::extension::shared::{private_file, version};
use super::review_labels::{ReviewLabels, signature};
use super::{
    Connection, OptionalExtension, Result, Store,
    jobs::{Job, Kind},
    params,
};
use std::{
    fs::File,
    io::{Read, Write},
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
};
use uuid::Uuid;

mod acoustic;
mod knowledge;
mod replay;
mod response;
pub(crate) use knowledge::KnowledgePreview;
pub use response::PendingResponse;
#[cfg(test)]
mod tests;
#[cfg(test)]
pub(crate) use tests::waveform;

const MAX_TEXT: usize = 2 * 1024 * 1024;
const MAX_ROWS: usize = 20_000;
const MISSING: &str = "找不到已保存的会议文件，请检查本机目录";
const CHANGED: &str = "会议文件已变化，请重新打开再复核";
const INVALID: &str = "无法读取转写分段或说话人标记";
const WRITE: &str = "未能保存文件，请检查目录权限和可用空间";
const STOPPED: &str = "已取消会议处理";

fn check(stop: &AtomicBool) -> Result<()> {
    if stop.load(Ordering::Acquire) {
        Err(STOPPED.into())
    } else {
        Ok(())
    }
}

#[derive(Clone, PartialEq, Eq)]
pub struct Row {
    pub stamp: String,
    pub speaker: String,
    pub content: String,
    pub verified: bool,
}

#[derive(Clone)]
pub struct Document {
    pub job: Job,
    pub related: Vec<Job>,
    pub rows: Vec<Row>,
    pub notes: String,
    note_offsets: Vec<usize>,
    pub audio: Option<u64>,
    pub previous: Option<u64>,
    pub extension: String,
    hash: String,
    version: Version,
    audio_version: Option<Version>,
    grouping: acoustic::Session,
}

impl Document {
    pub(crate) fn page_count(&self) -> usize {
        self.note_offsets.len().saturating_sub(1)
    }

    pub(crate) fn page(&self, index: usize) -> Option<&str> {
        let first = *self.note_offsets.get(index)?;
        let last = *self.note_offsets.get(index.checked_add(1)?)?;
        self.notes.get(first..last)
    }

    pub fn edit(
        &mut self,
        index: usize,
        speaker: &str,
        content: &str,
        same_name: bool,
    ) -> Result<()> {
        let speaker = speaker.trim();
        let body = content.trim();
        if speaker.chars().count() > 32
            || speaker.contains(['：', ':'])
            || speaker.chars().any(char::is_control)
        {
            return Err("署名最多 32 个字，不含冒号或换行".into());
        }
        if body.is_empty() || body.len() > 128 * 1024 || body.chars().any(char::is_control) {
            return Err("请为此段输入单行非空正文，最多 128 KiB".into());
        }
        let segment = self.rows.get_mut(index).ok_or(INVALID)?;
        if same_name && segment.speaker.is_empty() {
            return Err("请先选择一段已有署名的文字".into());
        }
        let old = std::mem::replace(&mut segment.speaker, speaker.to_owned());
        segment.content = body.into();
        segment.verified = true;
        self.grouping.protect(index);
        if same_name && old != speaker {
            for (i, row) in self.rows.iter_mut().enumerate() {
                if i != index && row.speaker == old {
                    row.speaker = speaker.to_owned();
                    row.verified = false;
                    self.grouping.protect(i);
                }
            }
        }
        Ok(())
    }

    fn render(&self) -> Result<String> {
        if self.job.kind.notes() {
            return Ok(self.notes.clone());
        }
        if self.rows.is_empty() {
            return Err(INVALID.into());
        }
        let mut body = String::new();
        for row in &self.rows {
            body.push_str(&row.stamp);
            body.push(' ');
            if !row.speaker.is_empty() {
                body.push_str(&row.speaker);
                body.push('：');
            }
            body.push_str(&row.content);
            body.push('\n');
            if body.len() > MAX_TEXT {
                return Err("复核稿超过 2 MiB，请精简后再保存".into());
            }
        }
        Ok(body)
    }
}

// Compute offsets once on the archive worker. Prefer line breaks and never
// split a grapheme, a multibyte character or a CRLF sequence between pages.
fn paginate(text: &str) -> Vec<usize> {
    use unicode_segmentation::UnicodeSegmentation;
    let mut offsets = vec![0];
    let mut count = 0;
    for (at, symbol) in text.grapheme_indices(true) {
        count += 1;
        if count == 1600 || (count >= 1000 && symbol.ends_with('\n')) {
            offsets.push(at + symbol.len());
            count = 0;
        }
    }
    if count > 0 {
        offsets.push(text.len());
    }
    offsets
}

fn exists(db: &Connection, name: &str) -> Result<bool> {
    db.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE type='table' AND name=?)",
        [name],
        |r| r.get(0),
    )
    .map_err(|_| MISSING.into())
}

fn parse_rows(text: &str, labels: &[(String, bool)]) -> Result<Vec<Row>> {
    let mut result = vec![];
    for (i, line) in text.lines().enumerate() {
        if i >= MAX_ROWS {
            return Err("分段超过复核上限，请导出后分批处理".into());
        }
        let (stamp, body) = line.split_once("] ").ok_or(INVALID)?;
        if !stamp.starts_with('[')
            || stamp.len() > 64
            || stamp.chars().any(char::is_control)
            || body.trim().is_empty()
        {
            return Err(INVALID.into());
        }
        let (speaker, verified) = labels.get(i).cloned().unwrap_or_default();
        let content = if speaker.is_empty() {
            body
        } else {
            body.strip_prefix(&speaker)
                .and_then(|b| b.strip_prefix('：'))
                .ok_or(CHANGED)?
        };
        result.push(Row {
            stamp: format!("{stamp}]"),
            speaker,
            verified,
            content: content.into(),
        });
    }
    if result.is_empty() || (!labels.is_empty() && labels.len() != result.len()) {
        return Err(CHANGED.into());
    }
    Ok(result)
}

// Keep a small revision token in the UI, never an open media handle.
#[derive(Clone, Copy, PartialEq, Eq)]
struct Version {
    identity: super::jobs::extension::shared::Version,
    length: u64,
}

// Verify both names and open handles, and reject a replaced file after reading.
// Large media is streamed or decoded only on an explicit action.
struct Source {
    path: PathBuf,
    file: File,
    before: Version,
    text_hash: Option<String>,
}

impl Source {
    fn open(db: &Store, job: &Job) -> Result<Self> {
        if !job.kind.meeting() || !job.saved() || job.archive_only() {
            return Err(MISSING.into());
        }
        let path = job.existing(&db.meeting_dir()?)?;
        let (file, identity) = private_file(&path).map_err(|_| MISSING)?;
        let length = file.metadata().map_err(|_| MISSING)?.len();
        if length == 0 {
            return Err(MISSING.into());
        }
        let source = Self {
            path,
            file,
            before: Version { identity, length },
            text_hash: None,
        };
        source.check()?;
        Ok(source)
    }

    fn check(&self) -> Result<()> {
        let (current, identity) = private_file(&self.path).map_err(|_| CHANGED)?;
        if identity != self.before.identity || !version(&self.file).is_ok_and(|v| v == identity) {
            return Err(CHANGED.into());
        }
        // A lock wait or model response can cross a same-length rewrite
        // within one filesystem tick. Compare approved text, not just times.
        if let Some(expected) = &self.text_hash {
            let mut text = zeroize::Zeroizing::new(String::new());
            current
                .take(MAX_TEXT as u64 + 1)
                .read_to_string(&mut text)
                .map_err(|_| CHANGED)?;
            if text.len() as u64 != self.before.length || signature(&text) != *expected {
                return Err(CHANGED.into());
            }
        }
        Ok(())
    }

    fn read_text(&mut self) -> Result<String> {
        if self.before.length > MAX_TEXT as u64 {
            return Err(INVALID.into());
        }
        let mut bytes = vec![0; self.before.length as usize];
        self.file.read_exact(&mut bytes).map_err(|_| CHANGED)?;
        self.check()?;
        if bytes.contains(&0) {
            return Err(INVALID.into());
        }
        let text = String::from_utf8(bytes).map_err(|_| INVALID)?;
        self.text_hash = Some(signature(&text));
        Ok(text)
    }
}

pub struct Archive(Store);
impl Store {
    pub fn archive_handle(&self) -> Result<Archive> {
        self.meeting_worker().map(Archive)
    }
}

impl Archive {
    fn related(&self, id: u64) -> Result<Vec<Job>> {
        self.0.meeting_family(id, true)
    }

    pub fn load(&self, id: u64, stop: &AtomicBool) -> Result<Document> {
        check(stop)?;
        let job = self.0.job(id)?;
        let mut source = Source::open(&self.0, &job)?;
        let extension = source
            .path
            .extension()
            .and_then(|s| s.to_str())
            .ok_or(MISSING)?
            .to_owned();
        let related = self.related(id)?;
        let mut doc = Document {
            job,
            related,
            rows: vec![],
            notes: String::new(),
            note_offsets: Vec::new(),
            audio: None,
            previous: None,
            extension,
            hash: String::new(),
            version: source.before,
            audio_version: None,
            grouping: acoustic::Session::default(),
        };
        if !doc.job.kind.media() {
            let text = source.read_text()?;
            if doc.job.kind == Kind::Visual && !self.0.visual_verified(id, &text) {
                return Err(CHANGED.into());
            }
            doc.hash = signature(&text);
            if doc.job.kind == Kind::Transcribe {
                let mut labels = vec![];
                if exists(&self.0.db, "speaker_reviews")?
                    && let Some((previous, digest, data)) = self
                        .0
                        .db
                        .query_row(
                            "SELECT previous,digest,labels FROM speaker_reviews WHERE job=?",
                            [id],
                            |r| {
                                Ok((
                                    r.get::<_, Option<u64>>(0)?,
                                    r.get::<_, String>(1)?,
                                    r.get::<_, String>(2)?,
                                ))
                            },
                        )
                        .optional()
                        .map_err(|_| INVALID)?
                {
                    if digest != doc.hash {
                        return Err(CHANGED.into());
                    }
                    doc.previous = previous;
                    labels = serde_json::from_str(&data).map_err(|_| INVALID)?;
                }
                doc.rows = parse_rows(&text, &labels)?;
                // A missing recording must not prevent manual review. Limit
                // this lookup to the direct parent, even in a large archive.
                if let Some(id) = doc.job.parent
                    && let Ok(job) = self.0.job(id)
                    && job.can_transcribe()
                    && let Ok(audio) = Source::open(&self.0, &job)
                {
                    doc.audio = Some(id);
                    doc.audio_version = Some(audio.before);
                }
            } else {
                doc.note_offsets = paginate(&text);
                doc.notes = text;
            }
        }
        source.check()?;
        check(stop)?;
        Ok(doc)
    }

    fn check_revision(&self, doc: &Document) -> Result<Source> {
        let job = self.0.job(doc.job.id)?;
        let mut source = Source::open(&self.0, &job)?;
        if doc.job.archive_only()
            || job.kind != doc.job.kind
            || job.parent != doc.job.parent
            || source.before != doc.version
            || (!job.kind.media() && signature(&source.read_text()?) != doc.hash)
        {
            return Err(CHANGED.into());
        }
        Ok(source)
    }

    pub fn group(&self, doc: &mut Document, k: usize, stop: &AtomicBool) -> Result<usize> {
        self.group_using(doc, k, None, stop)
    }

    pub(crate) fn group_using(
        &self,
        doc: &mut Document,
        k: usize,
        model: Option<&Path>,
        stop: &AtomicBool,
    ) -> Result<usize> {
        check(stop)?;
        self.check_revision(doc)?;
        let audio = doc.audio.ok_or("此转写没有唯一可读取的原始录音")?;
        let job = self.0.job(audio)?;
        let source = Source::open(&self.0, &job)?;
        if doc.audio_version != Some(source.before) {
            return Err(CHANGED.into());
        }
        let suggestions = if let Some(model) = model {
            use crate::transcription::catalog::speaker;
            speaker::require_registration(&self.0, model)?;
            let suggestions = acoustic::suggest_with_model(&source, doc, k, model, stop)?;
            speaker::require_registration(&self.0, model)?;
            suggestions
        } else {
            acoustic::suggest(&source, doc, k, stop)?
        };
        source.check()?;
        self.check_revision(doc)?;
        check(stop)?;
        Ok(suggestions.apply(doc))
    }

    pub fn save(&self, doc: &Document, stop: &AtomicBool) -> Result<u64> {
        check(stop)?;
        if doc.job.kind != Kind::Transcribe {
            return Err(INVALID.into());
        }
        let source = self.check_revision(doc)?;
        let text = doc.render()?;
        let labels = doc
            .rows
            .iter()
            .map(|r| (r.speaker.clone(), r.verified))
            .collect::<Vec<_>>();
        let output = super::migrate::stage::Output::open(&self.0)?;
        let name = format!("{}.txt", Uuid::new_v4());
        let mut staged = output.text(&text, stop)?;
        let labels = ReviewLabels::new(&text, &labels)?;
        let detail = format!(
            "复核稿 · 源转写 #{} · 已核对 {}/{} 段",
            doc.job.id,
            doc.rows.iter().filter(|r| r.verified).count(),
            doc.rows.len()
        );
        let (id, mut staged) = super::migrate::save::transaction(
            &self.0.db,
            stop,
            STOPPED,
            WRITE,
            |tx| {
                output.check()?;
                source.check()?;
                // The row can change while waiting for the SQLite write lock,
                // even when the original file has not changed at all.
                let current = self.0.job(doc.job.id)?;
                if !current.saved()
                    || current.archive_only()
                    || current.kind != Kind::Transcribe
                    || current.parent != doc.job.parent
                    || current.path(source.path.parent().ok_or(MISSING)?)? != source.path
                {
                    return Err(CHANGED.into());
                }
                tx.execute(
                    "INSERT INTO native_jobs(kind,parent,started,state,file,detail)
            VALUES ('Transcribe',?,?,'done',?,?)",
                    params![
                        doc.job.parent,
                        chrono::Local::now().timestamp(),
                        name,
                        detail
                    ],
                )
                .map_err(|_| WRITE)?;
                let id = tx.last_insert_rowid();
                // Copy source job's provenance in the same transaction so speaker-corrected
                // revisions preserve PrivateLocal / mixed taints (R12-P2-02).
                let src_mask: Option<i64> = tx
                    .query_row(
                        "SELECT mask FROM job_taints WHERE job=?",
                        [doc.job.id as i64],
                        |r| r.get(0),
                    )
                    .optional()
                    .map_err(|_| WRITE)?;
                if let Some(mask) = src_mask {
                    tx.execute(
                        "INSERT OR REPLACE INTO job_taints(job,mask) VALUES(?,?)",
                        params![id, mask],
                    )
                    .map_err(|_| WRITE)?;
                }
                ReviewLabels::prepare(tx)?;
                labels.save(tx, id, Some(doc.job.id))?;
                check(stop)?;
                staged.publish(&name)?;
                Ok((id, staged))
            },
            |(_, staged)| {
                output.check()?;
                source.check()?;
                staged.verify()
            },
        )?;
        staged.finish();
        Ok(id as u64)
    }

    pub fn export(&self, doc: &Document, path: &Path, stop: &AtomicBool) -> Result<()> {
        check(stop)?;
        if !path.is_absolute()
            || !path
                .extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case(doc.extension.as_str()))
            || path.symlink_metadata().is_ok()
        {
            return Err("请另选未使用的文件名，并保留原扩展名".into());
        }
        let name = path.file_name().and_then(|s| s.to_str()).ok_or(WRITE)?;
        let output = super::migrate::stage::Output::for_export(path.parent().ok_or(WRITE)?)?;
        let mut source = self.check_revision(doc)?;
        let mut staged = output.stage(stop, |temp| {
            if doc.job.kind.media() {
                let mut left = source.before.length;
                let mut block = vec![0; 256 * 1024];
                while left > 0 {
                    check(stop)?;
                    let n = left.min(block.len() as u64) as usize;
                    source
                        .file
                        .read_exact(&mut block[..n])
                        .map_err(|_| CHANGED)?;
                    temp.write_all(&block[..n]).map_err(|_| WRITE)?;
                    left -= n as u64;
                }
            } else {
                temp.write_all(doc.render()?.as_bytes())
                    .map_err(|_| WRITE)?;
            }
            Ok(())
        })?;
        source.check()?;
        output.check()?;
        check(stop)?;
        staged.publish(name)?;
        output.check()?;
        staged.verify()?;
        check(stop)?;
        staged.finish();
        Ok(())
    }
}

#[cfg(test)]
pub(crate) fn synthetic_file(path: impl AsRef<Path>, bytes: impl AsRef<[u8]>) {
    crate::store::migrate::publish_private(
        path.as_ref(),
        &AtomicBool::default(),
        |f| f.write_all(bytes.as_ref()).map_err(|_| WRITE.into()),
        |_| Ok(()),
    )
    .unwrap();
}
