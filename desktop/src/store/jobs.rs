//! Journal only state and locally minted file names. A crashed job is never
//! replayed. In particular a missing browser acknowledgement cannot imply failure.
use super::{Connection, Result, Store, db_error, params};
use chrono::{DateTime, Datelike, Local};
use std::path::{Path, PathBuf};
use uuid::Uuid;

pub(crate) mod archive;
#[cfg(feature = "native-runtime")]
pub(crate) mod extension;
mod minutes;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Service {
    Meeting,
    Web,
    Files,
    Goals,
    Tools,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Plan,
    Draft,
    Terminal,
    Mcp,
    Agent,
    Folder,
    Microphone,
    Screen,
    ScreenAndMic,
    Import,
    Transcribe,
    Minutes,
    Visual,
    Translation,
    MeetingAnswer,
    Open,
    Read,
    Navigate,
    Back,
    Click,
    Fill,
    Suggest,
    Close,
}

impl Kind {
    pub fn service(self) -> Service {
        if self.meeting() {
            Service::Meeting
        } else if self == Self::Folder {
            Service::Files
        } else if matches!(self, Self::Plan | Self::Draft) {
            Service::Goals
        } else if matches!(self, Self::Terminal | Self::Mcp | Self::Agent) {
            Service::Tools
        } else {
            Service::Web
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            Self::Plan => "生成任务清单",
            Self::Draft => "分步处理文字任务",
            Self::Terminal => "运行本机命令",
            Self::Mcp => "调用 MCP 服务",
            Self::Agent => "委派 ACP 智能体",
            Self::Folder => "读取工作目录",
            Self::Microphone => "麦克风录音",
            Self::Screen => "屏幕与系统声音",
            Self::ScreenAndMic => "屏幕、系统声音与麦克风",
            Self::Import => "导入会议",
            Self::Transcribe => "本机转写",
            Self::Minutes => "整理纪要",
            Self::Visual => "旧版画面文字",
            Self::Translation => "段落翻译",
            Self::MeetingAnswer => "会议问答",
            Self::Open => "打开浏览器",
            Self::Close => "关闭浏览器",
            Self::Read => "读取网页",
            Self::Navigate => "打开网页",
            Self::Back => "返回上一页",
            Self::Click => "点击网页控件",
            Self::Fill => "填写网页字段",
            Self::Suggest => "分析网页",
        }
    }
    fn parse(name: &str) -> Option<Self> {
        use Kind::*;
        [
            Plan,
            Draft,
            Terminal,
            Mcp,
            Agent,
            Folder,
            Microphone,
            Screen,
            ScreenAndMic,
            Import,
            Transcribe,
            Minutes,
            Visual,
            Translation,
            MeetingAnswer,
            Open,
            Read,
            Navigate,
            Back,
            Click,
            Fill,
            Suggest,
            Close,
        ]
        .into_iter()
        .find(|k| format!("{k:?}") == name)
    }
    pub fn media(self) -> bool {
        matches!(
            self,
            Self::Microphone | Self::Screen | Self::ScreenAndMic | Self::Import
        )
    }
    pub fn meeting(self) -> bool {
        self.media() || self == Self::Transcribe || self.notes()
    }
    pub fn notes(self) -> bool {
        matches!(self, Self::Minutes | Self::Visual) || self.review_result()
    }
    pub fn review_result(self) -> bool {
        matches!(self, Self::Translation | Self::MeetingAnswer)
    }
    fn extension_allowed(self, ext: &str) -> bool {
        match self {
            Self::Microphone => ext == "wav",
            Self::Screen | Self::ScreenAndMic => ext == "mp4",
            Self::Import => {
                matches!(ext, "mp4" | "wav" | "m4a" | "webm")
                    || cfg!(target_os = "macos") && ext == "mp3"
            }
            Self::Transcribe | Self::Visual => ext == "txt",
            k if k.notes() => ext == "md",
            _ => ext.is_empty(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Job {
    pub id: u64,
    pub kind: Kind,
    pub parent: Option<u64>,
    pub state: String,
    pub detail: String,
    pub date: String,
    file: String,
    archive_only: bool,
}

impl Job {
    pub(crate) fn archived(&self) -> bool {
        self.state == "archived" || self.purging()
    }
    pub(crate) fn purging(&self) -> bool {
        self.state == "purging"
    }
    pub fn archive_only(&self) -> bool {
        self.archive_only
    }
    pub fn can_transcribe(&self) -> bool {
        self.saved()
            && self.kind.media()
            && !self.archive_only()
            && (cfg!(target_os = "macos")
                || self.file.ends_with(".wav")
                || self.file.ends_with(".webm"))
    }
    pub fn saved(&self) -> bool {
        self.state == "done"
    }
    pub fn active(&self) -> bool {
        self.state == "running"
    }
    pub fn status(&self) -> &'static str {
        match self.state.as_str() {
            "running" => "进行中",
            "archived" => "已归档",
            "purging" => "待继续清理",
            "done" if self.kind.meeting() => "已保存",
            "done" => "已返回",
            "stopped" => "已停止",
            "error" => "未完成",
            _ => "已中断",
        }
    }

    pub fn path(&self, directory: &Path) -> Result<PathBuf> {
        let (id, ext) = self.file.rsplit_once('.').ok_or("找不到会议文件")?;
        if !self.kind.meeting()
            || !self.kind.extension_allowed(ext)
            || !Uuid::parse_str(id).is_ok_and(|uid| uid.to_string() == id)
        {
            return Err("会议文件名无效".into());
        }
        let path = directory.join(&self.file);
        if directory.is_symlink() || path.is_symlink() || !directory.is_dir() {
            return Err("会议文件路径已更改".into());
        }
        Ok(path)
    }
    pub fn existing(&self, directory: &Path) -> Result<PathBuf> {
        if self.archived() {
            return Err("请先恢复已归档的会议".into());
        }
        let path = self.path(directory)?;
        #[cfg(not(target_os = "macos"))]
        {
            #[cfg(target_os = "linux")]
            let result = crate::library::directory::selected(&path, true);
            #[cfg(windows)]
            let result = crate::library::directory::inspect_private(&path);
            let _file = result.map_err(|_| "请检查会议文件的路径与访问权限")?;
            #[cfg(windows)]
            super::migrate::verify_private(&_file)?;
        }
        if !path.is_file() {
            return Err("会议文件已被移动或删除".into());
        }
        Ok(path)
    }
}

pub(super) fn recover(db: &Connection) -> Result<()> {
    let tx = db.unchecked_transaction().map_err(db_error)?;
    tx.execute_batch("
      CREATE TABLE IF NOT EXISTS native_jobs (
        id INTEGER PRIMARY KEY AUTOINCREMENT, kind TEXT NOT NULL, parent INTEGER REFERENCES native_jobs(id),
        started INTEGER NOT NULL, state TEXT NOT NULL, file TEXT NOT NULL, detail TEXT NOT NULL DEFAULT '',
        archive_only INTEGER NOT NULL DEFAULT 0 CHECK(archive_only IN (0,1))
      );
      CREATE INDEX IF NOT EXISTS native_jobs_parent ON native_jobs(parent,id);
      CREATE TABLE IF NOT EXISTS native_minutes_context (
        transcript INTEGER PRIMARY KEY REFERENCES native_jobs(id) ON DELETE CASCADE,
        snapshot TEXT NOT NULL
      );
      CREATE TABLE IF NOT EXISTS native_minutes_drafts (
        transcript INTEGER PRIMARY KEY REFERENCES native_jobs(id) ON DELETE CASCADE,
        run INTEGER NOT NULL, binding TEXT NOT NULL,
        total INTEGER NOT NULL CHECK(total BETWEEN 2 AND 96),
        verified INTEGER NOT NULL DEFAULT 0 CHECK(verified BETWEEN 0 AND total),
        sections TEXT NOT NULL DEFAULT '[]'
      );
      CREATE TRIGGER IF NOT EXISTS retire_published_minutes_draft
        AFTER UPDATE OF state ON native_jobs WHEN NEW.kind='Minutes' AND NEW.state='done'
        BEGIN DELETE FROM native_minutes_drafts WHERE transcript=NEW.parent AND run=NEW.id; END;
      UPDATE native_jobs SET state='interrupted', detail='运行意外中断，请先核对结果。' WHERE state='running';
    ").map_err(db_error)?;
    // Older importers minted plain .webm names for both complete recordings
    // and interrupted .partial.webm captures. No audio was verified. Do not
    // infer decodability from labels or decode hours of media on startup.
    if !tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM pragma_table_info('native_jobs') WHERE name='archive_only')",
        [], |r| r.get::<_,bool>(0)
    ).map_err(db_error)? {
        tx.execute_batch("
            ALTER TABLE native_jobs ADD COLUMN archive_only INTEGER NOT NULL DEFAULT 0 CHECK(archive_only IN (0,1));
            UPDATE native_jobs SET archive_only=1 WHERE kind='Import' AND file LIKE '%.webm';
        ").map_err(db_error)?;
    }
    tx.commit().map_err(db_error)
}

pub(super) fn decode(row: &rusqlite::Row<'_>) -> rusqlite::Result<Job> {
    let name: String = row.get(1)?;
    let kind = Kind::parse(&name).ok_or(rusqlite::Error::InvalidQuery)?;
    let date = DateTime::from_timestamp(row.get(3)?, 0)
        .ok_or(rusqlite::Error::InvalidQuery)?
        .with_timezone(&Local);
    let date = if date.year() == Local::now().year() {
        date.format("%m/%d  %H:%M")
    } else {
        date.format("%Y/%m/%d  %H:%M")
    }
    .to_string();
    Ok(Job {
        id: row.get(0)?,
        kind,
        parent: row.get(2)?,
        date,
        state: row.get(4)?,
        file: row.get(5)?,
        detail: row.get(6)?,
        archive_only: row.get(7)?,
    })
}

impl Store {
    #[cfg(unix)]
    pub fn meeting_dir(&self) -> Result<PathBuf> {
        use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
        let root = self
            .db
            .path()
            .and_then(|p| Path::new(p).parent())
            .ok_or("未打开本机数据目录")?;
        let dir = root.join("Meetings");
        if !dir.exists() {
            std::fs::DirBuilder::new()
                .mode(0o700)
                .create(&dir)
                .map_err(|_| "无法创建会议目录")?;
        }
        use std::os::unix::fs::MetadataExt;
        if dir.is_symlink()
            || !dir.is_dir()
            || !dir
                .metadata()
                .is_ok_and(|m| m.uid() == unsafe { libc::geteuid() })
            || dir
                .metadata()
                .map_err(|_| "无法打开会议目录")?
                .permissions()
                .mode()
                & 0o077
                != 0
        {
            return Err("请检查本机会议目录的路径和访问权限".into());
        }
        Ok(dir)
    }
    pub fn job(&self, id: u64) -> Result<Job> {
        self.db
            .query_row(
                "SELECT id,kind,parent,started,state,file,detail,archive_only FROM native_jobs WHERE id=?",
                [id],
                decode,
            )
            .map_err(db_error)
    }
    pub fn jobs(&self, meetings: bool, limit: usize) -> Result<Vec<Job>> {
        self.jobs_view(meetings, limit, false)
    }
    pub(crate) fn jobs_view(
        &self,
        meetings: bool,
        limit: usize,
        archived: bool,
    ) -> Result<Vec<Job>> {
        let mut stmt = self
            .db
            .prepare(
                "SELECT id,kind,parent,started,state,file,detail,archive_only FROM native_jobs
            WHERE (?1=0 OR file<>'') AND (state IN ('archived','purging'))=?3 ORDER BY (state='running') DESC,id DESC LIMIT ?2",
            )
            .map_err(db_error)?;
        stmt.query_map(params![meetings, limit, archived], decode)
            .map_err(db_error)?
            .collect::<rusqlite::Result<Vec<_>>>()
            .map_err(db_error)
    }
    pub fn start_job(&self, kind: Kind, parent: Option<u64>, ext: &str) -> Result<Job> {
        self.start_job_inner(kind, parent, ext, None)
    }

    pub(crate) fn start_job_with_taints(
        &self,
        kind: Kind,
        parent: Option<u64>,
        ext: &str,
        taints: &super::taints::TaintSet,
    ) -> Result<Job> {
        self.start_job_inner(kind, parent, ext, Some(taints))
    }

    fn start_job_inner(
        &self,
        kind: Kind,
        parent: Option<u64>,
        ext: &str,
        taints: Option<&super::taints::TaintSet>,
    ) -> Result<Job> {
        if !kind.extension_allowed(ext) {
            return Err("无法识别的任务文件格式".into());
        }
        let source = parent.map(|id| self.job(id)).transpose()?;
        let valid = match kind {
            Kind::Visual => false, // immutable, signed archive import only
            Kind::Draft => source.is_some_and(|s| s.kind == Kind::Plan && s.saved()),
            Kind::Transcribe => source.is_some_and(|s| s.can_transcribe()),
            k if k.notes() => {
                source.is_some_and(|s| s.kind == Kind::Transcribe && s.saved() && !s.archive_only())
            }
            _ => source.is_none(),
        };
        if !valid {
            return Err("请先确认上一项任务已保存".into());
        }
        let file = if kind.meeting() {
            format!("{}.{ext}", Uuid::new_v4())
        } else {
            String::new()
        };
        self.db
            .execute_batch("SAVEPOINT cmspark_start_job")
            .map_err(db_error)?;
        let res: Result<Job> = (|| {
            let job = self
                .db
                .query_row(
                    "INSERT INTO native_jobs(kind,parent,started,state,file) VALUES(?,?,?,'running',?)
                RETURNING id,kind,parent,started,state,file,detail,archive_only",
                    params![format!("{kind:?}"), parent, Local::now().timestamp(), file],
                    decode,
                )
                .map_err(db_error)?;
            if let Some(t) = taints {
                super::taints::write_job_taints(&self.db, job.id, t)?;
            }
            Ok(job)
        })();
        match res {
            Ok(job) => {
                self.db
                    .execute_batch("RELEASE SAVEPOINT cmspark_start_job")
                    .map_err(db_error)?;
                Ok(job)
            }
            Err(e) => {
                let _ = self.db.execute_batch(
                    "ROLLBACK TO SAVEPOINT cmspark_start_job; RELEASE SAVEPOINT cmspark_start_job;",
                );
                Err(e)
            }
        }
    }
    pub fn finish_job(&self, id: u64, state: &str, detail: &str) -> Result<bool> {
        if !matches!(state, "done" | "error" | "stopped") {
            return Err("无效的任务状态".into());
        }
        let changed = self
            .db
            .execute(
                "UPDATE native_jobs SET state=?, detail=? WHERE id=? AND state='running'",
                params![state, detail.chars().take(240).collect::<String>(), id],
            )
            .map_err(db_error)?;
        Ok(changed == 1)
    }
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use super::*;

    #[test]
    fn crash_retains_media_but_never_replays_an_action_or_claims_success() {
        let tmp = tempfile::tempdir().unwrap();
        let db = Store::open(tmp.path()).unwrap();
        let rec = db.start_job(Kind::Microphone, None, "wav").unwrap();
        let path = rec.path(&db.meeting_dir().unwrap()).unwrap();
        std::fs::write(&path, b"interrupted").unwrap();
        let other = db.start_job(Kind::Click, None, "").unwrap();
        assert!(db.start_job(Kind::Transcribe, Some(rec.id), "txt").is_err());
        drop(db);
        let db = Store::open(tmp.path()).unwrap();
        for job in db.jobs(false, 10).unwrap() {
            assert_eq!(job.state, "interrupted")
        }
        assert!(!db.finish_job(other.id, "done", "").unwrap());
        assert_eq!(db.jobs(true, 10).unwrap().len(), 1);
        assert_eq!(
            db.job(rec.id)
                .unwrap()
                .existing(&db.meeting_dir().unwrap())
                .unwrap(),
            path
        );
    }

    #[test]
    fn task_chain_and_minted_file_names_are_enforced() {
        let tmp = tempfile::tempdir().unwrap();
        let db = Store::open(tmp.path()).unwrap();
        let dir = db.meeting_dir().unwrap();
        assert!(db.start_job(Kind::Import, None, "../escape").is_err());
        let mut job = db.start_job(Kind::Import, None, "m4a").unwrap();
        assert!(db.finish_job(job.id, "done", "").unwrap());
        assert!(!db.finish_job(job.id, "error", "").unwrap());
        assert!(db.start_job(Kind::Minutes, Some(job.id), "md").is_err());
        let trans = db.start_job(Kind::Transcribe, Some(job.id), "txt").unwrap();
        assert!(!trans.saved());
        let target = job.path(&dir).unwrap();
        std::os::unix::fs::symlink(tmp.path(), target).unwrap();
        assert!(job.path(&dir).is_err());
        job.file = "../private.m4a".into();
        assert!(job.path(&dir).is_err());
    }
}

#[test]
fn webm_upgrade_never_trusts_a_title_or_reclassifies_unknown_provenance() {
    let db = Connection::open_in_memory().unwrap();
    db.execute_batch(
        "CREATE TABLE native_jobs (
        id INTEGER PRIMARY KEY, kind TEXT NOT NULL, parent INTEGER,
        started INTEGER NOT NULL, state TEXT NOT NULL, file TEXT NOT NULL, detail TEXT NOT NULL
    );",
    )
    .unwrap();
    let cases = [
        ("正常标题 · 旧版录制 1", "webm", true),
        ("标题 · 旧版录制 7 · 旧版未完整录制 1", "webm", true),
        ("没有来源", "webm", true),
        ("旧录音", "wav", false),
    ];
    for (title, ext, _) in cases {
        db.execute(
            "INSERT INTO native_jobs(kind,started,state,file,detail) VALUES('Import',1,'done',?,?)",
            params![format!("{}.{}", Uuid::new_v4(), ext), title],
        )
        .unwrap();
    }
    recover(&db).unwrap();
    recover(&db).unwrap();
    for (i, (_, _, expected)) in cases.into_iter().enumerate() {
        let job=db.query_row("SELECT id,kind,parent,started,state,file,detail,archive_only FROM native_jobs WHERE id=?", [i+1],decode).unwrap();
        assert_eq!(job.archive_only(), expected);
    }
}
