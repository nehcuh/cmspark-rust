//! A user can share exactly one saved transcript, optionally together with
//! one directly derived minutes file. Keep file versions for revalidation.
//! No media, sibling revisions, draft prompts or paths enter the response.
use super::*;
use crate::store::review_labels::signature;
use rusqlite::OptionalExtension;
use std::io::Read;

const GONE: &str = "会议档案已变化或无法打开，请重新选择。";
#[cfg(unix)]
pub(crate) type Version = (u64, u64, i64, i64, u64);
#[cfg(windows)]
pub(crate) type Version = directory::Stamp;

#[cfg(unix)]
pub(in crate::store) fn version(file: &File) -> Result<Version> {
    let m = file.metadata().map_err(|_| GONE)?;
    if !m.is_file()
        || m.nlink() != 1
        || m.mode() & 0o077 != 0
        || m.uid() != unsafe { libc::geteuid() }
    {
        return Err(GONE.into());
    }
    #[cfg(target_os = "macos")]
    {
        use std::os::macos::fs::MetadataExt as _;
        if m.st_flags() & 0x4000_0000 != 0 {
            return Err(GONE.into());
        }
    }
    Ok((m.dev(), m.ino(), m.ctime(), m.ctime_nsec(), m.len()))
}

#[cfg(windows)]
pub(in crate::store) fn version(file: &File) -> Result<Version> {
    verify_private(file)?;
    directory::stamp(file).map_err(|_| GONE.into())
}

pub(crate) fn private_file(path: &Path) -> Result<(File, Version)> {
    let file = crate::library::directory::selected(path, true).map_err(|_| GONE)?;
    let version = version(&file)?;
    Ok((file, version))
}

#[derive(PartialEq, Eq)]
struct Source {
    id: u64,
    parent: Option<u64>,
    path: PathBuf,
    kind: Kind,
    started: i64,
    version: Version,
}

impl Source {
    fn open(db: &Store, id: u64) -> Result<(Self, File)> {
        let job = db.job(id)?;
        if !job.shareable_text() {
            return Err(GONE.into());
        }
        let path = job.existing(&db.meeting_dir()?)?;
        let (file, version) = private_file(&path)?;
        let started = db
            .db
            .query_row("SELECT started FROM native_jobs WHERE id=?", [id], |r| {
                r.get(0)
            })
            .map_err(|_| GONE)?;
        Ok((
            Self {
                id,
                parent: job.parent,
                path,
                kind: job.kind,
                started,
                version,
            },
            file,
        ))
    }
    fn current(&self, db: &Store) -> bool {
        Self::open(db, self.id).is_ok_and(|(current, _)| current == *self)
    }
    fn text_hash(&self, db: &Store, text: &str) -> Result<String> {
        let hash = signature(text);
        // A reviewed document already has a signed content reference in
        // the archive. Do not treat an external rewrite as a new version.
        let has_labels:bool=db.db.query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE type='table' AND name='speaker_reviews')",
            [],|r|r.get(0)).map_err(|_|GONE)?;
        if has_labels {
            let previous = db
                .db
                .query_row(
                    "SELECT digest FROM speaker_reviews WHERE job=?",
                    [self.id],
                    |r| r.get::<_, String>(0),
                )
                .optional()
                .map_err(|_| GONE)?;
            if previous.is_some_and(|digest| digest != hash) {
                return Err(GONE.into());
            }
        }
        Ok(hash)
    }
    fn read(db: &Store, id: u64) -> Result<(Self, String)> {
        let (source, mut file) = Self::open(db, id)?;
        let size = file.metadata().map_err(|_| GONE)?.len();
        if !(1..=MAX_TEXT).contains(&size) {
            return Err("文件超过共享上限，请先精简会议内容。".into());
        }
        let mut text = String::new();
        Read::by_ref(&mut file)
            .take(size + 1)
            .read_to_string(&mut text)
            .map_err(|_| GONE)?;
        if text.len() as u64 != size
            || text.trim().is_empty()
            || version(&file)? != source.version
            || !source.current(db)
        {
            return Err(GONE.into());
        }
        Ok((source, text))
    }
}

impl Job {
    /// Read just the selected document. Unlike a paired export, following up
    /// on minutes does not also grant access to the underlying transcript.
    pub(in crate::store) fn delivery_text(&self, db: &Store) -> Result<(String, String)> {
        let (doc, text) = Source::read(db, self.id)?;
        let seal = doc.text_hash(db, &text)?;
        Ok((text, seal))
    }

    pub(crate) fn shareable_text(&self) -> bool {
        self.saved()
            && !self.archive_only()
            && matches!(self.kind, Kind::Transcribe | Kind::Minutes)
            && self.detail != "Chrome 扩展 · 参考笔记"
            && (self.kind != Kind::Minutes || self.parent.is_some())
    }
}

#[derive(PartialEq, Eq)]
pub(crate) struct Selection {
    transcript: Source,
    minutes: Option<Source>,
    transcript_hash: String,
    minutes_hash: Option<String>,
}
impl Selection {
    pub(crate) fn load(db: &Store, id: u64) -> Result<(Self, String, Option<String>)> {
        let (doc, text) = Source::read(db, id)?;
        if doc.kind == Kind::Transcribe {
            return Ok((
                Self {
                    transcript_hash: doc.text_hash(db, &text)?,
                    transcript: doc,
                    minutes: None,
                    minutes_hash: None,
                },
                text,
                None,
            ));
        }
        let (transcript, body) = Source::read(db, doc.parent.ok_or(GONE)?)?;
        if transcript.kind != Kind::Transcribe || !doc.current(db) {
            return Err(GONE.into());
        }
        Ok((
            Self {
                transcript_hash: transcript.text_hash(db, &body)?,
                transcript,
                minutes: Some(doc),
                minutes_hash: Some(signature(&text)),
            },
            body,
            Some(text),
        ))
    }
    pub(crate) fn current(&self, db: &Store) -> bool {
        self.transcript.current(db) && self.minutes.as_ref().is_none_or(|s| s.current(db))
    }
    // Metadata-only checks during the idle poll are a fast invalidation
    // signal. At confirmation and on each read verify the authorized bytes
    // too, including equal-length edits on coarse-timestamp filesystems.
    pub(crate) fn verified(&self, db: &Store) -> bool {
        let id = self.minutes.as_ref().unwrap_or(&self.transcript).id;
        Self::load(db, id).is_ok_and(|(selection, ..)| *self == selection)
    }
    pub(crate) fn text_id(&self) -> u64 {
        self.transcript.id
    }
    pub(crate) fn started(&self) -> i64 {
        self.transcript.started
    }
}

#[test]
fn file_contents_are_bound_even_with_the_same_inode_size_and_times() {
    let root = crate::store::private_test_dir();
    let db = Store::open(root.path()).unwrap();
    let dir = db.meeting_dir().unwrap();
    let raw = Writer::stage(&dir, Kind::Transcribe, "[1] A\n").unwrap();
    raw.commit(&db, false).unwrap();
    raw.commit(&db, true).unwrap();
    let path = raw.path.clone();
    drop(raw);
    let id = db.jobs(true, 1).unwrap()[0].id;
    let (mut selection, _, _) = Selection::load(&db, id).unwrap();
    std::fs::write(&path, "[1] B\n").unwrap();
    selection.transcript.version = Source::open(&db, id).unwrap().0.version;
    assert!(selection.current(&db));
    assert!(!selection.verified(&db));
    let review = revision::Revision::stage(&dir, &[serde_json::json!({"text":"A"})])
        .unwrap()
        .publish(&db, None)
        .unwrap();
    let path = review.path.clone();
    drop(review);
    let id = db.jobs(true, 1).unwrap()[0].id;
    let (_, body, _) = Selection::load(&db, id).unwrap();
    std::fs::write(&path, body.replace('A', "B")).unwrap();
    assert!(Selection::load(&db, id).is_err());
}
