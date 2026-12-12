//! Job-backed meeting archive. A review never changes its source file. A
//! separate transcript job is created for each save, so older minutes stay
//! bound to exactly the transcript that produced them.
use super::{
    Connection, OptionalExtension, Result, Store,
    jobs::{Job, Kind},
    params,
};
use ring::digest::{SHA256, digest};
use std::{
    fs::{self, File, OpenOptions},
    io::{Read, Write},
    os::unix::fs::{MetadataExt, OpenOptionsExt},
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
};
use tempfile::NamedTempFile;
use uuid::Uuid;

mod acoustic;
#[cfg(test)]
mod tests;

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

fn signature(text: &str) -> String {
    hex::encode(digest(&SHA256, text.as_bytes()))
}

#[derive(Clone)]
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
    pub audio: Option<u64>,
    pub previous: Option<u64>,
    pub extension: String,
    hash: String,
}

impl Document {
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
        if same_name && old != speaker {
            for (i, row) in self.rows.iter_mut().enumerate() {
                if i != index && row.speaker == old {
                    row.speaker = speaker.to_owned();
                    row.verified = false;
                }
            }
        }
        Ok(())
    }

    fn render(&self) -> Result<String> {
        if self.job.kind == Kind::Minutes {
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

fn exists(db: &Connection, name: &str) -> Result<bool> {
    db.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE type='table' AND name=?)",
        [name],
        |r| r.get(0),
    )
    .map_err(|_| MISSING.into())
}

pub(super) fn remember(
    db: &Connection,
    job: i64,
    previous: Option<u64>,
    text: &str,
    labels: &[(String, bool)],
) -> Result<()> {
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS speaker_reviews(
        job INTEGER PRIMARY KEY REFERENCES native_jobs(id) ON DELETE CASCADE,
        previous INTEGER REFERENCES native_jobs(id), digest TEXT NOT NULL, labels TEXT NOT NULL);",
    )
    .map_err(|_| WRITE)?;
    let data = serde_json::to_string(labels).map_err(|_| INVALID)?;
    db.execute(
        "INSERT INTO speaker_reviews(job,previous,digest,labels) VALUES (?,?,?,?)",
        params![job, previous, signature(text), data],
    )
    .map_err(|_| WRITE)?;
    Ok(())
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

// Verify both names and open handles, and reject a replaced file after reading.
// Large media is streamed or decoded only on an explicit action.
struct Source {
    path: PathBuf,
    file: File,
    before: fs::Metadata,
}

impl Source {
    fn open(db: &Store, job: &Job) -> Result<Self> {
        if !job.kind.meeting() || !job.saved() {
            return Err(MISSING.into());
        }
        let path = job.existing(&db.meeting_dir()?)?;
        let file = OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NONBLOCK | libc::O_NOFOLLOW)
            .open(&path)
            .map_err(|_| MISSING)?;
        let before = file.metadata().map_err(|_| MISSING)?;
        if !before.is_file() || before.nlink() != 1 || before.len() == 0 {
            return Err(MISSING.into());
        }
        let source = Self { path, file, before };
        source.check()?;
        Ok(source)
    }

    fn check(&self) -> Result<()> {
        let same = |m: &fs::Metadata| {
            m.ino() == self.before.ino()
                && m.dev() == self.before.dev()
                && m.ctime() == self.before.ctime()
                && m.ctime_nsec() == self.before.ctime_nsec()
                && m.len() == self.before.len()
                && m.nlink() == 1
                && m.is_file()
        };
        if self.file.metadata().is_ok_and(|m| same(&m))
            && self.path.symlink_metadata().is_ok_and(|m| same(&m))
            && self.path.parent().is_some_and(|p| !p.is_symlink())
        {
            Ok(())
        } else {
            Err(CHANGED.into())
        }
    }

    fn read_text(&mut self) -> Result<String> {
        if self.before.len() > MAX_TEXT as u64 {
            return Err(INVALID.into());
        }
        let mut bytes = vec![0; self.before.len() as usize];
        self.file.read_exact(&mut bytes).map_err(|_| CHANGED)?;
        self.check()?;
        if bytes.contains(&0) {
            return Err(INVALID.into());
        }
        String::from_utf8(bytes).map_err(|_| INVALID.into())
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
        let db = &self.0.db;
        let mut edges = String::from(
            "SELECT id AS a,parent AS b FROM native_jobs WHERE parent IS NOT NULL AND state='done'",
        );
        if exists(db, "speaker_reviews")? {
            edges.push_str(
                " UNION ALL SELECT job,previous FROM speaker_reviews WHERE previous IS NOT NULL",
            );
        }
        if exists(db, "archive_assets")? {
            edges.push_str(" UNION ALL SELECT a.job,b.first FROM archive_assets a
                JOIN (SELECT origin,min(job) AS first FROM archive_assets GROUP BY origin) b ON a.origin=b.origin");
        }
        let query = format!(
            "WITH RECURSIVE edges AS ({edges}), family(id) AS (
            SELECT ?1 UNION SELECT b FROM edges JOIN family ON family.id=a
            UNION SELECT a FROM edges JOIN family ON family.id=b)
            SELECT id FROM family WHERE id<>?1 ORDER BY id DESC LIMIT 201"
        );
        let mut stmt = db.prepare(&query).map_err(|_| MISSING)?;
        let ids = stmt
            .query_map([id], |r| r.get::<_, u64>(0))
            .map_err(|_| MISSING)?;
        ids.map(|id| self.0.job(id.map_err(|_| MISSING)?)).collect()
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
            audio: None,
            previous: None,
            extension,
            hash: String::new(),
        };
        if !doc.job.kind.media() {
            let text = source.read_text()?;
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
                doc.audio = doc.job.parent.filter(|id| {
                    doc.related
                        .iter()
                        .any(|j| j.id == *id && j.kind.media() && j.saved() && !j.archive_only())
                });
            } else {
                doc.notes = text;
            }
        }
        check(stop)?;
        Ok(doc)
    }

    fn check_revision(&self, doc: &Document) -> Result<()> {
        let job = self.0.job(doc.job.id)?;
        let mut source = Source::open(&self.0, &job)?;
        if job.kind != doc.job.kind
            || job.parent != doc.job.parent
            || signature(&source.read_text()?) != doc.hash
        {
            return Err(CHANGED.into());
        }
        Ok(())
    }

    pub fn group(&self, doc: &mut Document, k: usize, stop: &AtomicBool) -> Result<usize> {
        check(stop)?;
        self.check_revision(doc)?;
        let audio = doc.audio.ok_or("此转写没有唯一可读取的原始录音")?;
        let job = self.0.job(audio)?;
        let source = Source::open(&self.0, &job)?;
        let suggestions = acoustic::suggest(&source.path, &doc.rows, k, stop)?;
        source.check()?;
        self.check_revision(doc)?;
        check(stop)?;
        let mut n = 0;
        for (row, label) in doc.rows.iter_mut().zip(suggestions) {
            if let Some(label) = label
                && row.speaker.is_empty()
                && !row.verified
            {
                row.speaker = format!("发言人 {label}");
                n += 1;
            }
        }
        if n == 0 {
            return Err("没有可供建议的未署名片段".into());
        }
        Ok(n)
    }

    pub fn save(&self, doc: &Document, stop: &AtomicBool) -> Result<u64> {
        check(stop)?;
        if doc.job.kind != Kind::Transcribe {
            return Err(INVALID.into());
        }
        self.check_revision(doc)?;
        let text = doc.render()?;
        let labels = doc
            .rows
            .iter()
            .map(|r| (r.speaker.clone(), r.verified))
            .collect::<Vec<_>>();
        let dir = self.0.meeting_dir()?;
        let name = format!("{}.txt", Uuid::new_v4());
        let mut tmp = NamedTempFile::new_in(&dir).map_err(|_| WRITE)?;
        tmp.write_all(text.as_bytes()).map_err(|_| WRITE)?;
        tmp.as_file().sync_all().map_err(|_| WRITE)?;
        let tx = self.0.db.unchecked_transaction().map_err(|_| WRITE)?;
        let detail = format!(
            "复核稿 · 源转写 #{} · 已核对 {}/{} 段",
            doc.job.id,
            doc.rows.iter().filter(|r| r.verified).count(),
            doc.rows.len()
        );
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
        remember(&tx, id, Some(doc.job.id), &text, &labels)?;
        check(stop)?;
        let output = dir.join(name);
        let mut published = super::migrate::save::Published::default();
        published.place(tmp, output)?;
        check(stop)?;
        tx.commit().map_err(|_| WRITE)?;
        published.finish();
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
        let parent = path.parent().ok_or(WRITE)?;
        if parent.is_symlink() {
            return Err(WRITE.into());
        }
        let mut temp = NamedTempFile::new_in(parent).map_err(|_| WRITE)?;
        if doc.job.kind.media() {
            let mut source = Source::open(&self.0, &doc.job)?;
            let mut left = source.before.len();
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
            source.check()?;
        } else {
            self.check_revision(doc)?;
            temp.write_all(doc.render()?.as_bytes())
                .map_err(|_| WRITE)?;
        }
        temp.as_file().sync_all().map_err(|_| WRITE)?;
        check(stop)?;
        temp.persist_noclobber(path).map_err(|_| WRITE)?;
        Ok(())
    }
}
