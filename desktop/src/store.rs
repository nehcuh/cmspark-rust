//! The standalone database only imports reviewed archives. Saved credentials live in a separate encrypted vault.
use chrono::Local;
use rusqlite::{Connection, OpenFlags, OptionalExtension, params};
use serde_json::{Value, json};
use std::fs::{self, File};
use std::path::Path;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
type Result<T> = std::result::Result<T, String>;

#[cfg(feature = "native-runtime")]
pub(crate) mod delivery;
#[cfg(feature = "native-runtime")]
pub(crate) mod diagnostics;
#[cfg(feature = "native-runtime")]
pub(crate) mod fleet;
#[cfg(feature = "native-runtime")]
pub(crate) mod host_activity;
#[cfg(feature = "native-runtime")]
pub(crate) mod host_config;
#[cfg(feature = "native-runtime")]
pub(crate) mod host_resources;
#[cfg(feature = "native-runtime")]
pub(crate) mod host_search;
pub(crate) mod host_threads;
#[cfg(feature = "native-runtime")]
pub mod jobs;
#[cfg(feature = "native-runtime")]
pub mod migrate;
#[cfg(feature = "native-runtime")]
mod observations;
#[cfg(feature = "native-runtime")]
pub(crate) mod packs;
#[cfg(feature = "native-runtime")]
pub mod plans;
#[cfg(feature = "native-runtime")]
mod projects;
#[cfg(feature = "native-runtime")]
pub(crate) mod recall;
#[cfg(feature = "native-runtime")]
mod review_labels;
#[cfg(feature = "native-runtime")]
pub(crate) mod schedules;
#[cfg(feature = "native-runtime")]
pub mod speakers;
#[cfg(feature = "native-runtime")]
pub(crate) mod task_loop;
// Same predicate and source bytes as the selected Anneal unit in verification/.
#[path = "../../lease/src/revision.rs"]
pub(crate) mod revision;

#[derive(Debug)]
pub struct Thread {
    pub id: i64,
    pub public_id: String,
    pub title: String,
    pub date: String,
    pub pinned: bool,
}

/// Only the stable wire ID is searchable. A short word such as "a" should
/// not match every sixteenth thread unless the user enters "#a".
#[derive(Default)]
struct ThreadLookup<'a> {
    id: Option<&'a str>,
    prefix: bool,
}

impl<'a> ThreadLookup<'a> {
    /// A lone marker means the user has just started typing an ID. Keep the
    /// same list (and archive scope) visible until a search term follows.
    fn list_query(raw: &'a str) -> &'a str {
        match raw.trim() {
            "#" => "",
            query => query,
        }
    }

    fn new(query: &'a str) -> Self {
        let id = query.strip_prefix('#').unwrap_or(query);
        Self {
            id: valid_thread_id(id).then_some(id),
            prefix: query.starts_with('#') || id.len() >= 4,
        }
    }

    // Used in both lists before sorting and paging. Bind the user's
    // literal ID and prefix flag at ?3 and ?4 respectively.
    const SQL: &str = "CASE WHEN ?3 IS NULL THEN 0
        WHEN public_id=?3 THEN 3
        WHEN public_id=?3 COLLATE NOCASE THEN 2
        WHEN ?4 AND instr(lower(public_id),lower(?3))=1 THEN 1
        ELSE 0 END";

    #[cfg(feature = "native-runtime")]
    fn rank(&self, id: &str) -> u8 {
        match self.id {
            Some(q) if id == q => 3,
            Some(q) if id.eq_ignore_ascii_case(q) => 2,
            Some(q)
                if self.prefix && id.get(..q.len()).is_some_and(|s| s.eq_ignore_ascii_case(q)) =>
            {
                1
            }
            _ => 0,
        }
    }
}

pub(crate) fn valid_thread_id(id: &str) -> bool {
    (1..=64).contains(&id.len())
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
}

#[derive(Debug)]
pub struct Line {
    pub user: bool,
    pub desktop_web: bool,
    pub desktop_app: bool,
    pub body: String,
    pub state: String,
}

impl Line {
    fn check_replay(&self) -> Result<()> {
        if self.desktop_app {
            return Err("请重新选择应用，核对任务后再发送。".into());
        }
        if self.desktop_web {
            return Err("请重新编辑网页任务，核对后再发送。".into());
        }
        Ok(())
    }
}

const UNSAVED_STOP: &str = "已中止，停止状态未能保存";

pub struct Request {
    pub ticket: u64,
    pub cancel: Arc<AtomicBool>,
    pub messages: Vec<Value>,
}

#[derive(Default)]
struct Submission<'a> {
    desktop_web: bool,
    desktop_app: bool,
    client: Option<&'a str>,
    attachment: Option<&'a str>,
    #[cfg(feature = "native-runtime")]
    project: Option<(&'a str, i64)>,
}

#[cfg(feature = "native-runtime")]
impl Submission<'_> {
    // The origin belongs to the pending reply, regardless of which editor
    // owns the request. It must survive cancellation before the first call.
    fn desktop(delivery: crate::Delivery) -> Self {
        let mut submission = Self::default();
        match delivery {
            crate::Delivery::Text | crate::Delivery::Automatic => {}
            crate::Delivery::Chrome => submission.desktop_web = true,
            #[cfg(target_os = "macos")]
            crate::Delivery::App => submission.desktop_app = true,
        }
        submission
    }
}

impl Request {
    // Keep the existing template prefix stable and the time reference
    // constant for the entire turn, including subsequent tool calls.
    pub(crate) fn with_local_date(mut self, now: chrono::DateTime<chrono::FixedOffset>) -> Self {
        use chrono::Datelike;
        let weekday = ["一", "二", "三", "四", "五", "六", "日"]
            [now.weekday().num_days_from_monday() as usize];
        let reference = format!(
            "设备本地日期 {}（星期{weekday}，UTC{}）。以此理解本轮的今天、昨天等相对日期。\
             本地日期和对话历史不能证明实时情况。涉及最新信息时，核对来源的发布日期、数据对应时间和时区。\
             没有可核实的最新来源时，请明确说明，勿编造数据或声称已联网查询。",
            now.date_naive(),
            now.format("%:z")
        );
        if let Some(Value::String(prefix)) = self
            .messages
            .first_mut()
            .filter(|m| m["role"] == "system")
            .and_then(|m| m.get_mut("content"))
        {
            prefix.push_str("\n\n");
            prefix.push_str(&reference);
        } else {
            self.messages
                .insert(0, json!({"role":"system", "content":reference}));
        }
        self
    }

    #[cfg(feature = "native-runtime")]
    // References are per request. Never persist the expanded text in the dialogue.
    pub(crate) fn with_reference(mut self, text: Option<&str>) -> Self {
        if let Some(background) = text.filter(|v| !v.is_empty())
            && let Some(last) = self.messages.last_mut()
        {
            last["content"] = json!(format!(
                "{}\n\n本轮用户请求\n{}",
                background,
                last["content"].as_str().unwrap_or_default()
            ));
        }
        self
    }
}

struct Run {
    ticket: u64,
    cancel: Arc<AtomicBool>,
    row: i64,
    thread: i64,
    body: String,
}

// A terminal fork in another thread may inherit an open file description
// until exec. Release the lock explicitly only after the last real database
// owner (including a migration or recording worker) has closed SQLite.
struct DirectoryLock(
    File,
    // Workers share the same locked file description. Only one archive
    // transfer may use its recovery log at a time.
    #[cfg(feature = "native-runtime")] std::sync::Mutex<()>,
);
impl std::ops::Deref for DirectoryLock {
    type Target = File;
    fn deref(&self) -> &File {
        &self.0
    }
}
impl Drop for DirectoryLock {
    fn drop(&mut self) {
        let _ = self.0.unlock();
    }
}

pub struct Store {
    db: Connection,
    _lock: Option<Arc<DirectoryLock>>,
    seq: u64,
    runs: Vec<Run>,
    pub selected: i64,
    #[cfg(feature = "native-runtime")]
    draft_pack: Option<Box<Value>>,
    pub lines: Vec<Line>,
}

fn db_error(e: rusqlite::Error) -> String {
    format!("无法读写本地会话 ({e})")
}

fn changed_thread(result: rusqlite::Result<usize>) -> Result<()> {
    if result.map_err(db_error)? == 1 {
        Ok(())
    } else {
        Err("未找到所选对话，请刷新后重试".into())
    }
}

#[cfg(unix)]
fn protect_storage(file: &File, directory: bool) -> Result<()> {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    let meta = file.metadata().map_err(|e| e.to_string())?;
    // Only the dedicated app directory and its own regular, single-link files
    // can be tightened. Never chmod a symlink target or another user's files.
    if meta.uid() != unsafe { libc::geteuid() }
        || (directory && !meta.is_dir())
        || (!directory && (!meta.is_file() || meta.nlink() != 1))
        || meta.mode() & 0o022 != 0
    {
        return Err("本机数据目录或文件的所有者、权限或链接不安全，请检查后重试。".into());
    }
    if meta.mode() & 0o077 != 0 {
        file.set_permissions(fs::Permissions::from_mode(if directory {
            0o700
        } else {
            0o600
        }))
        .map_err(|_| "无法将本机数据设为仅自己可读写".to_owned())?;
    }
    Ok(())
}

impl Store {
    pub fn open(path: &Path) -> Result<Self> {
        #[cfg(unix)]
        use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
        let mut dir = fs::DirBuilder::new();
        #[cfg(unix)]
        dir.mode(0o700);
        dir.recursive(true)
            .create(path)
            .map_err(|e| e.to_string())?;
        if path.is_symlink() {
            return Err("本地数据目录不能是符号链接".into());
        }
        #[cfg(unix)]
        {
            let handle = File::options()
                .read(true)
                .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW)
                .open(path)
                .map_err(|e| e.to_string())?;
            protect_storage(&handle, true)?;
        }
        // Resolve system directory aliases (e.g. /var on macOS) before applying
        // SQLite's NOFOLLOW check. Never resolve either file through a link.
        let path = path.canonicalize().map_err(|e| e.to_string())?;
        let lock_path = path.join("native.lock");
        let db_path = path.join("conversations.sqlite3");
        if lock_path.is_symlink() || db_path.is_symlink() {
            return Err("本地数据文件不能是符号链接".into());
        }
        let mut options = File::options();
        options.read(true).write(true).create(true).truncate(false);
        #[cfg(unix)]
        options
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
        let lock = options.open(lock_path).map_err(|e| e.to_string())?;
        #[cfg(unix)]
        protect_storage(&lock, false)?;
        lock.try_lock()
            .map_err(|_| "已有原生窗口正在使用这个数据目录".to_string())?;
        // Create with 0600 before SQLite opens the file. A previous installation
        // may have used SQLite's 0644 default under a private parent directory.
        #[cfg(unix)]
        protect_storage(&options.open(&db_path).map_err(|e| e.to_string())?, false)?;
        let db = Connection::open_with_flags(
            db_path,
            OpenFlags::default() | OpenFlags::SQLITE_OPEN_NOFOLLOW,
        )
        .map_err(db_error)?;
        let lock = DirectoryLock(
            lock,
            #[cfg(feature = "native-runtime")]
            std::sync::Mutex::new(()),
        );
        let store = Self::init(db, Some(Arc::new(lock)))?;
        #[cfg(feature = "native-runtime")]
        migrate::recovery::recover(&store)?;
        Ok(store)
    }

    #[cfg(any(test, feature = "snapshot"))]
    pub fn memory() -> Self {
        Self::init(Connection::open_in_memory().unwrap(), None).unwrap()
    }

    fn init(db: Connection, lock: Option<Arc<DirectoryLock>>) -> Result<Self> {
        db.execute_batch(
            "
          PRAGMA foreign_keys=ON;
          PRAGMA secure_delete=ON;
          BEGIN IMMEDIATE;
          CREATE TABLE IF NOT EXISTS threads (
            id INTEGER PRIMARY KEY AUTOINCREMENT, title TEXT NOT NULL,
            updated INTEGER NOT NULL, pinned INTEGER NOT NULL DEFAULT 0,
            archived INTEGER NOT NULL DEFAULT 0
          );
          CREATE TABLE IF NOT EXISTS lines (
            id INTEGER PRIMARY KEY, thread INTEGER REFERENCES threads ON DELETE CASCADE,
            user INTEGER NOT NULL, body TEXT NOT NULL, state TEXT NOT NULL
          );
          CREATE INDEX IF NOT EXISTS transcript ON lines(thread,id);
          CREATE TABLE IF NOT EXISTS drafts (thread INTEGER PRIMARY KEY, body TEXT NOT NULL);
          CREATE TABLE IF NOT EXISTS preferences (k TEXT PRIMARY KEY, v TEXT NOT NULL);
          UPDATE lines SET state='上次生成意外中断' WHERE state='live';
          COMMIT;",
        )
        .map_err(db_error)?;
        #[cfg(feature = "native-runtime")]
        jobs::recover(&db)?;
        host_threads::init(&db)?;
        #[cfg(feature = "native-runtime")]
        host_config::init(&db)?;
        #[cfg(feature = "native-runtime")]
        {
            // These initializers do not manage transactions of their own.
            // Avoid a durable commit per schema statement on a fresh profile.
            let setup = db.unchecked_transaction().map_err(db_error)?;
            host_threads::reviews::init(&setup)?;
            fleet::init(&setup)?;
            host_resources::init(&setup)?;
            projects::init(&setup)?;
            packs::init(&setup)?;
            diagnostics::init(&setup)?;
            plans::init(&setup)?;
            delivery::init(&setup)?;
            schedules::init(&setup)?;
            if lock.is_some() {
                migrate::recovery::init(&setup)?;
            }
            setup.commit().map_err(db_error)?;
        }
        #[cfg(feature = "native-runtime")]
        host_activity::init(&db)?;
        Ok(Self {
            db,
            _lock: lock,
            seq: 0,
            runs: vec![],
            selected: 0,
            #[cfg(feature = "native-runtime")]
            draft_pack: None,
            lines: Vec::new(),
        })
    }

    #[cfg(feature = "native-runtime")]
    pub fn directory(&self) -> Result<&Path> {
        self.db
            .path()
            .map(Path::new)
            .and_then(Path::parent)
            .filter(|p| p.is_absolute())
            .ok_or_else(|| "配对需要独立的本地数据目录".into())
    }
    pub fn get(&self, k: &str) -> Result<Option<String>> {
        self.db
            .query_row("SELECT v FROM preferences WHERE k=?", [k], |r| r.get(0))
            .optional()
            .map_err(db_error)
    }

    pub fn set(&self, k: &str, v: &str) -> Result<()> {
        self.db
            .execute("INSERT OR REPLACE INTO preferences VALUES (?,?)", [k, v])
            .map_err(db_error)?;
        Ok(())
    }

    pub fn set_connection(&self, base: &str, model: &str) -> Result<()> {
        // A remote authorization must never become a startup preference.
        let tx = self.db.unchecked_transaction().map_err(db_error)?;
        self.write_connection(base, model)?;
        tx.commit().map_err(db_error)
    }
    fn write_connection(&self, base: &str, model: &str) -> Result<()> {
        crate::inference::validate_base(base)?;
        let written = self
            .db
            .execute(
                "INSERT INTO preferences(k, v) VALUES ('base', ?1), ('model', ?2)
             ON CONFLICT(k) DO UPDATE SET v=excluded.v",
                params![base, model],
            )
            .map_err(db_error)?;
        if written != 2 {
            return Err("未能完整保存模型连接".into());
        }
        Ok(())
    }

    pub fn public_id(&self, id: i64) -> Result<String> {
        self.db
            .query_row(
                "SELECT public_id FROM host_threads WHERE thread=?",
                [id],
                |r| r.get(0),
            )
            .map_err(db_error)
    }

    pub fn list(&self, query: &str, archived: bool) -> Result<Vec<Thread>> {
        let query = ThreadLookup::list_query(query);
        let lookup = ThreadLookup::new(query);
        let mut stmt = self
            .db
            .prepare(&format!(
                "SELECT t.id,COALESCE(NULLIF(t.title,''),'新对话'),t.updated,t.pinned,h.public_id,{} AS id_rank FROM threads t
                 JOIN host_threads h ON h.thread=t.id
                 WHERE t.archived=?1 AND h.trashed IS NULL
                   AND NOT EXISTS(SELECT 1 FROM native_workers w WHERE w.child=t.id)
                   AND (?2='' OR id_rank>0 OR instr(lower(t.title), lower(?2))>0
                     OR instr(lower(json_extract(h.metadata,'$.topic_folder')), lower(?2))>0
                     OR instr(lower(json_extract(h.metadata,'$.digest.tldr')), lower(?2))>0
                     OR EXISTS(SELECT 1 FROM json_each(h.metadata,'$.user_tags')
                               WHERE type='text' AND instr(lower(value), lower(?2))>0)
                     OR EXISTS(SELECT 1 FROM json_each(h.metadata,'$.digest.tags')
                               WHERE type='text' AND instr(lower(value), lower(?2))>0)
                     OR EXISTS(SELECT 1 FROM json_each(h.metadata,'$.digest.bullets')
                               WHERE type='text' AND instr(lower(value), lower(?2))>0)
                     OR EXISTS(SELECT 1 FROM lines WHERE thread=t.id AND instr(lower(body), lower(?2))>0))
                 ORDER BY id_rank DESC, t.pinned DESC, t.updated DESC, t.id DESC",
                ThreadLookup::SQL
            ))
            .map_err(db_error)?;
        stmt.query_map(params![archived, query, lookup.id, lookup.prefix], |r| {
            let stamp: i64 = r.get(2)?;
            let date = chrono::DateTime::from_timestamp_millis(stamp)
                .map(|d| d.with_timezone(&Local).format("%Y-%m-%d").to_string())
                .unwrap_or_default();
            Ok(Thread {
                id: r.get(0)?,
                public_id: r.get(4)?,
                title: r.get(1)?,
                date,
                pinned: r.get(3)?,
            })
        })
        .map_err(db_error)?
        .collect::<rusqlite::Result<_>>()
        .map_err(db_error)
    }

    pub fn select(&mut self, id: i64) -> Result<()> {
        self.lines = self.read_lines(id)?;
        self.selected = id;
        Ok(())
    }
    fn read_lines(&self, id: i64) -> Result<Vec<Line>> {
        let mut stmt = self
            .db
            .prepare(
                "SELECT user,body,state,EXISTS(SELECT 1 FROM desktop_web_turns WHERE line=lines.id),
                      EXISTS(SELECT 1 FROM desktop_app_turns WHERE line=lines.id)
                      FROM lines WHERE thread=? ORDER BY id",
            )
            .map_err(db_error)?;
        let mut lines: Vec<Line> = stmt
            .query_map([id], |r| {
                Ok(Line {
                    user: r.get(0)?,
                    body: r.get(1)?,
                    state: r.get(2)?,
                    desktop_web: r.get(3)?,
                    desktop_app: r.get(4)?,
                })
            })
            .map_err(db_error)?
            .collect::<rusqlite::Result<_>>()
            .map_err(db_error)?;
        if id != 0
            && lines.is_empty()
            && !self
                .db
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM threads WHERE id=?)",
                    [id],
                    |r| r.get::<_, bool>(0),
                )
                .map_err(db_error)?
        {
            return Err("找不到这段对话".into());
        }
        let mut inactive = lines.len();
        if let Some(run) = self.runs.iter().find(|r| r.thread == id)
            && let Some(last) = lines.last_mut()
        {
            last.body.clone_from(&run.body);
            inactive -= 1;
        }
        for line in lines[..inactive]
            .iter_mut()
            .filter(|line| line.state == "live")
        {
            line.state = UNSAVED_STOP.into();
        }
        Ok(lines)
    }

    pub fn draft(&self) -> Result<String> {
        Ok(self
            .db
            .query_row(
                "SELECT body FROM drafts WHERE thread=?",
                [self.selected],
                |r| r.get(0),
            )
            .optional()
            .map_err(db_error)?
            .unwrap_or_default())
    }

    pub fn save_draft(&self, body: &str) -> Result<()> {
        if body.is_empty() {
            self.db
                .execute("DELETE FROM drafts WHERE thread=?", [self.selected])
                .map_err(db_error)?;
        } else {
            self.db
                .execute(
                    "INSERT OR REPLACE INTO drafts VALUES (?,?)",
                    params![self.selected, body],
                )
                .map_err(db_error)?;
        }
        Ok(())
    }

    pub fn rename(&self, title: &str) -> Result<()> {
        if title.trim().is_empty() || title.chars().count() > 120 {
            return Err("请输入 1 到 120 个字的标题".into());
        }
        changed_thread(self.db.execute(
            "UPDATE threads SET title=? WHERE id=?",
            params![title.trim(), self.selected],
        ))
    }
    pub fn pin(&self) -> Result<()> {
        changed_thread(self.db.execute(
            "UPDATE threads SET pinned=1-pinned WHERE id=?",
            [self.selected],
        ))
    }
    pub fn archive(&mut self, archived: bool) -> Result<()> {
        if self.sending() {
            return Err("请先停止当前回复".into());
        }
        #[cfg(feature = "native-runtime")]
        self.ensure_parent_removable(self.selected)?;
        changed_thread(self.db.execute(
            "UPDATE threads SET archived=? WHERE id=?",
            params![archived, self.selected],
        ))?;
        self.select(0)
    }
    pub fn delete(&mut self) -> Result<()> {
        if self.sending() || self.selected == 0 {
            return Err("当前对话不能删除".into());
        }
        #[cfg(feature = "native-runtime")]
        self.ensure_parent_removable(self.selected)?;
        let tx = self.db.transaction().map_err(db_error)?;
        tx.execute("DELETE FROM drafts WHERE thread=?", [self.selected])
            .map_err(db_error)?;
        changed_thread(tx.execute("DELETE FROM threads WHERE id=?", [self.selected]))?;
        tx.commit().map_err(db_error)?;
        self.select(0)
    }

    pub fn busy(&self) -> bool {
        !self.runs.is_empty()
    }
    pub fn sending(&self) -> bool {
        self.runs.iter().any(|r| r.thread == self.selected)
    }
    #[cfg(feature = "native-runtime")]
    pub(crate) fn begin_web(&mut self, body: &str) -> Result<Request> {
        self.begin_for(
            self.selected,
            body,
            false,
            Submission::desktop(crate::Delivery::Chrome),
            true,
            None,
        )
    }

    #[cfg(all(target_os = "macos", feature = "native-runtime"))]
    pub(crate) fn begin_app(&mut self, body: &str) -> Result<Request> {
        self.begin_for(
            self.selected,
            body,
            false,
            Submission::desktop(crate::Delivery::App),
            true,
            None,
        )
    }

    pub fn begin(&mut self, body: &str, retry: bool) -> Result<Request> {
        if retry && let Some(reply) = self.lines.last() {
            reply.check_replay()?;
        }
        self.begin_for(
            self.selected,
            body,
            retry,
            Submission::default(),
            true,
            None,
        )
    }
    #[cfg(all(test, feature = "native-runtime"))]
    pub(crate) fn begin_quick(
        &mut self,
        thread: &str,
        body: &str,
    ) -> Result<(Request, host_threads::Turn)> {
        self.commit_quick(thread, body, Submission::default())
    }

    #[cfg(all(test, feature = "native-runtime"))]
    pub(crate) fn begin_quick_with(
        &mut self,
        thread: &str,
        body: &str,
        project: Option<(&str, i64)>,
        files: Option<(&[String], &str, &str)>,
    ) -> Result<(Request, host_threads::Turn)> {
        self.begin_quick_turn(thread, body, project, files, crate::Delivery::Text)
    }

    /// Only the validated local file selection for this request is accepted.
    /// The caller sends its pictures to inference directly, never to SQLite.
    #[cfg(feature = "native-runtime")]
    pub(crate) fn begin_quick_turn(
        &mut self,
        thread: &str,
        body: &str,
        project: Option<(&str, i64)>,
        files: Option<(&[String], &str, &str)>,
        delivery: crate::Delivery,
    ) -> Result<(Request, host_threads::Turn)> {
        if !thread.is_empty() {
            if project.is_some() {
                return Err("请先在项目菜单中调整当前对话的归属。".into());
            }
            self.quick_target(thread)?.reply()?;
        }
        let mut submission = Submission {
            project,
            ..Submission::desktop(delivery)
        };
        let Some((names, reference, digest)) = files else {
            return self.commit_quick(thread, body, submission);
        };
        if submission.desktop_web || submission.desktop_app {
            return Err("操作网页或应用前请移除附件，或选择仅发送对话。".into());
        }
        if body.len() > 128 * 1024
            || !(1..=10).contains(&names.len())
            || names.iter().any(|name| {
                name.trim().is_empty() || name.len() > 512 || name.chars().any(char::is_control)
            })
            || digest.len() != 64
            || !digest
                .bytes()
                .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())
        {
            return Err("消息过长或附件信息无效，请重新选择。".into());
        }
        // Distinguish one-shot local uploads from panel and archive receipts.
        // All receipts still prevent regeneration without the original files.
        let receipt = format!("quick:{digest}");
        submission.attachment = Some(&receipt);
        let display = format!("{}\n📎 {}", body, names.join(", "));
        let (request, turn) = self.commit_quick(thread, &display, submission)?;
        Ok((request.with_reference(Some(reference)), turn))
    }

    #[cfg(feature = "native-runtime")]
    fn commit_quick(
        &mut self,
        thread: &str,
        body: &str,
        submission: Submission<'_>,
    ) -> Result<(Request, host_threads::Turn)> {
        let id = if thread.is_empty() {
            0
        } else {
            self.host_id(thread, false)?
        };
        let request = self.begin_for(id, body, false, submission, false, None)?;
        // Host identifiers are minted by the same SQLite triggers as a
        // normal desktop turn. If they cannot be read, do not start a model
        // or leave a live ticket that no window can address.
        match self.host_turn(request.ticket) {
            Ok(turn) => Ok((request, turn)),
            Err(error) => {
                request.cancel.store(true, Ordering::Release);
                if self.finish(request.ticket, Err(error.clone())).is_err() {
                    self.discard_cancelled_ticket(request.ticket);
                }
                Err(error)
            }
        }
    }

    /// Hand off a draft without selecting it or starting a turn. The window
    /// owner first stashes its own editor and verifies any live ticket.
    #[cfg(feature = "native-runtime")]
    pub(crate) fn expand_quick(
        &self,
        thread: &str,
        project: Option<(&str, i64)>,
        draft: &str,
    ) -> Result<i64> {
        if draft.len() > 128 * 1024 {
            return Err("请将草稿缩短至 128 KB 以内再展开。".into());
        }
        let tx = self.db.unchecked_transaction().map_err(db_error)?;
        let id = if thread.is_empty() {
            // Never copy unsent text into the title exposed to paired clients.
            let id = Self::insert_thread(&tx, "", Local::now().timestamp_millis())?;
            if let Some((project, expected)) = project {
                projects::bind_new(&tx, id, project, expected)?;
            }
            id
        } else {
            if project.is_some() {
                return Err("请先在项目菜单中调整当前对话的归属。".into());
            }
            let id = self.host_id(thread, false)?;
            if self.ticket_for(id).is_some() && !draft.is_empty() {
                return Err("请等待本轮结束后再展开草稿。".into());
            }
            if let Some(reason) = self.quick_restriction(id)? {
                return Err(reason.into());
            }
            // An empty journal is valid. A nonempty one must still have a
            // public message ID for its actual last line.
            let _ = self.last_message_id(id)?;
            id
        };
        if !draft.is_empty() {
            changed_thread(tx.execute(
                "INSERT INTO drafts(thread,body) VALUES(?,?)
                 ON CONFLICT(thread) DO UPDATE SET body=excluded.body WHERE drafts.body=''",
                params![id, draft],
            ))?;
        }
        tx.commit().map_err(db_error)?;
        Ok(id)
    }

    fn insert_thread(tx: &Connection, title: &str, now: i64) -> Result<i64> {
        changed_thread(tx.execute(
            "INSERT INTO threads(title,updated) VALUES (?,?)",
            params![title, now],
        ))?;
        Ok(tx.last_insert_rowid())
    }

    fn begin_for(
        &mut self,
        thread: i64,
        body: &str,
        retry: bool,
        submission: Submission<'_>,
        foreground: bool,
        replace_from: Option<i64>,
    ) -> Result<Request> {
        if self.runs.len() >= 8 || self.runs.iter().any(|r| r.thread == thread) {
            return Err("已有回复正在生成，请稍后重试".into());
        }
        #[cfg(feature = "native-runtime")]
        if thread != 0 && self.worker_parent(thread)?.is_some() {
            return Err("子任务记录仅供复核，请在父对话发起新任务。".into());
        }
        // At most ten validated 512-byte filenames plus the display marker.
        // The wire request has a separate 128 KiB bound on the original text.
        let limit = 128 * 1024
            + if submission.attachment.is_some() {
                10 * 512 + 24
            } else {
                0
            };
        if body.trim().is_empty() || body.len() > limit {
            return Err("单条消息须在 128 KB 以内且不能为空".into());
        }
        let ticket = self.seq.checked_add(1).ok_or("请重启后继续")?;
        let title: String = body
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
            .chars()
            .take(30)
            .collect();
        let now = Local::now().timestamp_millis();
        #[cfg(feature = "native-runtime")]
        let prefix = if thread == 0 && !foreground {
            None
        } else {
            self.pack_prefix(thread)?
        };
        let mut id = thread;
        let other;
        let lines: &[Line] = if thread == 0 && !foreground {
            &[]
        } else if thread == self.selected {
            &self.lines
        } else {
            other = self.read_lines(thread)?;
            &other
        };
        let tx = self.db.transaction().map_err(db_error)?;
        if id == 0 {
            id = Self::insert_thread(&tx, &title, now)?;
            #[cfg(feature = "native-runtime")]
            if let Some((project, expected)) = submission.project {
                projects::bind_new(&tx, id, project, expected)?;
            }
            #[cfg(feature = "native-runtime")]
            if foreground && let Some(pack) = &self.draft_pack {
                tx.execute(
                    "INSERT INTO active_packs(thread,pack,snapshot) VALUES(?,?,?)",
                    params![id,pack["id"].as_str(),pack.to_string()],
                ).map_err(db_error)?;
            }
        } else if tx
            .execute(
                "UPDATE threads SET updated=?1,title=CASE WHEN title='' THEN ?3 ELSE title END WHERE id=?2 AND archived=0 AND NOT EXISTS (SELECT 1 FROM host_threads WHERE thread=?2 AND trashed IS NOT NULL)",
                params![now, id, title],
            )
            .map_err(db_error)?
            != 1
        {
            return Err("请先恢复已归档的对话".into());
        }
        if retry || replace_from.is_some() {
            let missing:bool=tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM host_files WHERE line=COALESCE(?1,(SELECT max(id) FROM lines WHERE user=1 AND thread=?2)))",
                params![replace_from,id],|r|r.get(0)).map_err(db_error)?;
            if missing {
                return Err("请重新附上原始文件后发送".into());
            }
        }
        let keep = if let Some(row) = replace_from {
            let count: usize = tx
                .query_row(
                    "SELECT count(*) FROM lines WHERE thread=? AND id<?",
                    params![id, row],
                    |r| r.get(0),
                )
                .map_err(db_error)?;
            if count >= lines.len() || !lines[count].user {
                return Err("对话记录已变化".into());
            }
            // Panel edits and retries can address either side of a turn. Check
            // the paired assistant before deleting its desktop origin marker.
            if let Some(reply) = lines.get(count + 1) {
                reply.check_replay()?;
            }
            // A later retry of an edited or pruned prompt must never run as a new instruction.
            tx.execute("INSERT OR IGNORE INTO retired_submissions(thread,submission)
                SELECT m.thread,m.submission FROM host_messages m JOIN lines l ON m.line=l.id
                WHERE m.thread=?1 AND (m.line>?2 OR (m.line=?2 AND l.body<>?3)) AND m.submission IS NOT NULL",params![id,row,body]).map_err(db_error)?;
            if lines[count].body != body {
                tx.execute("UPDATE host_messages SET submission=NULL,public_id=lower(hex(randomblob(16))) WHERE line=?",[row]).map_err(db_error)?;
            }
            tx.execute(
                "DELETE FROM lines WHERE thread=? AND id>?",
                params![id, row],
            )
            .map_err(db_error)?;
            let changed = tx
                .execute(
                    "UPDATE lines SET body=? WHERE id=? AND thread=? AND user=1",
                    params![body, row, id],
                )
                .map_err(db_error)?;
            if changed != 1 {
                return Err("对话记录已变化".into());
            }
            count
        } else {
            lines.len()
        };
        let lines = &lines[..keep];
        // Keep completed turns intact and avoid sending failed or unfinished answers.
        let mut pairs = Vec::new();
        let mut total = body.len();
        #[cfg(feature = "native-runtime")]
        let history = host_threads::reviews::dialogue(&tx, id, lines)?;
        #[cfg(not(feature = "native-runtime"))]
        let history = lines;
        let (turns, remainder) = history.as_chunks::<2>();
        if !remainder.is_empty() {
            return Err("对话记录不完整，请重新核对历史".into());
        }
        for pair in turns.iter().rev() {
            if !pair[0].user || pair[1].user {
                return Err("对话角色异常，请重新核对历史".into());
            }
            if !pair[1].state.is_empty() {
                continue;
            }
            total += pair[0].body.len() + pair[1].body.len();
            if total > 192 * 1024 || pairs.len() == 32 {
                break;
            }
            pairs.push(pair);
        }
        let mut messages = Vec::new();
        #[cfg(feature = "native-runtime")]
        if let Some(text) = prefix {
            messages.push(json!({"role":"system","content":text}));
        }
        for pair in pairs.into_iter().rev() {
            messages.push(json!({"role":"user","content":pair[0].body}));
            messages.push(json!({"role":"assistant","content":pair[1].body}));
        }
        messages.push(json!({"role":"user","content":body}));
        if retry {
            if !lines.last().is_some_and(|l| !l.state.is_empty())
                || lines
                    .iter()
                    .rev()
                    .nth(1)
                    .is_none_or(|l| !l.user || l.body != body)
            {
                return Err("只能重试刚才失败或中断的消息".into());
            }
            let changed = tx
                .execute(
                    "DELETE FROM lines WHERE id=(SELECT max(id) FROM lines WHERE thread=?)
                 AND user=0 AND state NOT IN ('','live')",
                    [id],
                )
                .map_err(db_error)?;
            if changed != 1 {
                return Err("对话记录已变化，无法重试".into());
            }
        } else if replace_from.is_none() {
            if foreground {
                tx.execute("DELETE FROM drafts WHERE thread=?", [thread])
                    .map_err(db_error)?;
            }
            Self::append_prompt(&tx, id, body, submission.client, submission.attachment)?;
        }
        let row = Self::append_pending(&tx, id)?;
        // Persist the origin in the same transaction as the assistant line. A
        // stop or crash can precede the first tool request and its journal.
        if submission.desktop_app {
            tx.execute("INSERT INTO desktop_app_turns(line) VALUES(?)", [row])
                .map_err(db_error)?;
        }
        if submission.desktop_web {
            tx.execute("INSERT INTO desktop_web_turns(line) VALUES(?)", [row])
                .map_err(db_error)?;
        }
        tx.commit().map_err(db_error)?;
        if foreground {
            #[cfg(feature = "native-runtime")]
            if thread == 0 {
                self.draft_pack = None;
            }
            self.selected = id;
        }
        if id == self.selected {
            self.lines.truncate(keep);
            if retry {
                self.lines.pop();
            } else {
                self.lines.push(Line {
                    user: true,
                    desktop_web: false,
                    desktop_app: false,
                    body: body.into(),
                    state: String::new(),
                });
            }
            self.lines.push(Line {
                user: false,
                desktop_web: submission.desktop_web,
                desktop_app: submission.desktop_app,
                body: String::new(),
                state: "live".into(),
            });
        }
        Ok(self.activate(id, row, ticket, messages))
    }
    fn append_prompt(
        tx: &Connection,
        id: i64,
        body: &str,
        submission: Option<&str>,
        attachment: Option<&str>,
    ) -> Result<()> {
        tx.execute(
            "INSERT INTO lines(thread,user,body,state) VALUES (?,1,?,'')",
            params![id, body],
        )
        .map_err(db_error)?;
        let line = tx.last_insert_rowid();
        if let Some(digest) = attachment {
            tx.execute(
                "INSERT INTO host_files(line,digest) VALUES (?,?)",
                params![line, digest],
            )
            .map_err(db_error)?;
        }
        if let Some(client) = submission {
            host_threads::identify(tx, line, client)?;
        }

        Ok(())
    }
    fn append_pending(tx: &Connection, id: i64) -> Result<i64> {
        tx.execute(
            "INSERT INTO lines(thread,user,body,state) VALUES (?,0,'','live')",
            [id],
        )
        .map_err(db_error)?;
        let row = tx.last_insert_rowid();

        Ok(row)
    }
    fn activate(&mut self, id: i64, row: i64, ticket: u64, messages: Vec<Value>) -> Request {
        self.seq = ticket;
        let cancel = Arc::new(AtomicBool::new(false));
        self.runs.push(Run {
            ticket,
            cancel: cancel.clone(),
            row,
            thread: id,
            body: String::new(),
        });
        Request {
            ticket,
            cancel,
            messages,
        }
    }
    pub fn delta(&mut self, ticket: u64, chunk: &str) -> bool {
        let Some(run) = self
            .runs
            .iter_mut()
            .find(|r| revision::matches_revision(r.ticket, ticket))
        else {
            return false;
        };
        run.body.push_str(chunk);
        if run.thread == self.selected
            && let Some(last) = self.lines.last_mut()
        {
            last.body.push_str(chunk);
            return true;
        }
        false
    }
    /// True only for the ticket that actually committed a response.
    pub fn finish(&mut self, ticket: u64, result: Result<()>) -> Result<bool> {
        let Some(run) = self
            .runs
            .iter()
            .find(|r| revision::matches_revision(r.ticket, ticket))
        else {
            return Ok(false);
        };
        let state = match result {
            Ok(()) => String::new(),
            Err(e) if e.trim().is_empty() || e.trim() == "live" => "生成失败".to_owned(),
            Err(e) => e,
        };
        let changed = self
            .db
            .execute(
                "UPDATE lines SET body=?,state=? WHERE id=? AND thread=? AND state='live'",
                params![run.body, state, run.row, run.thread],
            )
            .map_err(db_error)?;
        if changed != 1 {
            // A conflicting writer retired this row. Keep the current editor's
            // draft attached to its thread while reloading the durable result.
            let thread = run.thread;
            run.cancel.store(true, Ordering::Release);
            self.runs.retain(|r| r.ticket != ticket);
            if self.selected == thread {
                self.lines.clear();
                self.select(thread)?;
            }
            return Err("对话内容已变化，回复未保存，请重新打开对话".into());
        }
        if run.thread == self.selected
            && let Some(last) = self.lines.last_mut()
        {
            last.state = state;
        }
        self.runs.retain(|r| r.ticket != ticket);
        Ok(true)
    }
    pub fn stop(&mut self) -> Result<()> {
        let ids: Vec<_> = self.runs.iter().map(|r| r.thread).collect();
        let mut result = Ok(());
        for id in ids {
            if let Err(e) = self.stop_thread(id) {
                result = Err(e);
            }
        }
        result
    }
    #[cfg(feature = "native-runtime")]
    pub(crate) fn signal_stop(&self, thread: i64) {
        if let Some(run) = self.runs.iter().find(|r| r.thread == thread) {
            run.cancel.store(true, Ordering::Release);
        }
    }
    // A failed SQLite update must not let a late Done event save success
    // after the host revoked a tool. Startup repairs remaining live markers.
    #[cfg(feature = "native-runtime")]
    pub(crate) fn discard_cancelled_ticket(&mut self, ticket: u64) {
        let Some(at) = self
            .runs
            .iter()
            .position(|run| run.ticket == ticket && run.cancel.load(Ordering::Acquire))
        else {
            return;
        };
        let run = self.runs.remove(at);
        if self.selected == run.thread
            && let Some(last) = self.lines.last_mut().filter(|l| l.state == "live")
        {
            last.state = UNSAVED_STOP.into();
        }
    }
    pub fn stop_thread(&mut self, thread: i64) -> Result<bool> {
        if let Some(run) = self.runs.iter().find(|r| r.thread == thread) {
            run.cancel.store(true, Ordering::Release);
            self.finish(run.ticket, Err("已停止生成".into()))
        } else {
            Ok(false)
        }
    }
}
impl Drop for Store {
    fn drop(&mut self) {
        let _ = self.stop();
    }
}

/// Test stores must satisfy the same ownership rules on every runner, even
/// when the process inherits a permissive umask. Never change process umask.
#[cfg(test)]
pub(crate) fn private_test_dir() -> tempfile::TempDir {
    let mut builder = tempfile::Builder::new();
    builder.prefix("cmspark-private-");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        builder.permissions(fs::Permissions::from_mode(0o700));
    }
    builder.tempdir().unwrap()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(feature = "native-runtime")]
    #[test]
    fn startup_schema_batch_rolls_back_on_incompatible_project_table() {
        let dir = private_test_dir();
        let path = dir.path().join("conversations.sqlite3");
        let db = Connection::open(&path).unwrap();
        db.execute_batch("CREATE TABLE project_bindings(thread INTEGER PRIMARY KEY);")
            .unwrap();
        assert!(Store::init(db, None).is_err());
        let db = Connection::open(&path).unwrap();
        let registered = |name: &str| {
            db.query_row(
                "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name=?)",
                [name],
                |r| r.get::<_, bool>(0),
            )
            .unwrap()
        };
        assert!(registered("threads") && registered("project_bindings"));
        assert!(!registered("panel_documents") && !registered("projects"));
        db.execute_batch("DROP TABLE project_bindings;").unwrap();
        let store = Store::init(db, None).unwrap();
        assert!(store.db.is_autocommit());
        assert_eq!(store.quick_projects().unwrap().0, 0);
    }
    #[cfg(feature = "native-runtime")]
    #[test]
    fn locked_profile_rolls_back_schema_when_recovery_setup_fails() {
        let dir = private_test_dir();
        let path = dir.path().join("conversations.sqlite3");
        let db = Connection::open(&path).unwrap();
        db.execute_batch(
            "CREATE TABLE archive_recovery(incompatible INTEGER);
                          INSERT INTO archive_recovery VALUES(88);",
        )
        .unwrap();
        drop(db);
        assert!(Store::open(dir.path()).is_err());
        let db = Connection::open(&path).unwrap();
        let retained: i64 = db
            .query_row("SELECT incompatible FROM archive_recovery", [], |r| {
                r.get(0)
            })
            .unwrap();
        assert_eq!(retained, 88);
        let partial: i64 = db
            .query_row(
                "SELECT count(*) FROM sqlite_master WHERE type='table' AND name IN
             ('external_reviews','native_plans','native_schedules')",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(partial, 0);
        db.execute_batch("DROP TABLE archive_recovery").unwrap();
        drop(db);
        let store = Store::open(dir.path()).unwrap();
        let size: i64 = store
            .db
            .query_row(
                "SELECT length(secret) FROM archive_recovery WHERE id=1",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(size, 32);
    }

    #[cfg(feature = "native-runtime")]
    #[test]
    fn incompatible_schedule_rolls_back_the_entire_plan_schema() {
        let dir = private_test_dir();
        let path = dir.path().join("conversations.sqlite3");
        let db = Connection::open(&path).unwrap();
        db.execute_batch(
            "CREATE TABLE native_schedules(plan INTEGER PRIMARY KEY);
             INSERT INTO native_schedules VALUES(77);",
        )
        .unwrap();
        assert!(Store::init(db, None).is_err());
        let db = Connection::open(&path).unwrap();
        let retained: i64 = db
            .query_row("SELECT plan FROM native_schedules", [], |row| row.get(0))
            .unwrap();
        assert_eq!(retained, 77);
        let partial: i64 = db
            .query_row(
                "SELECT count(*) FROM sqlite_master WHERE type='table' AND name IN
             ('native_plans','native_plan_drafts','projects','panel_documents','external_reviews')",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(partial, 0);
        db.execute_batch("DROP TABLE native_schedules").unwrap();
        let store = Store::init(db, None).unwrap();
        assert!(store.db.is_autocommit());
        let scheduled: i64 = store
            .db
            .query_row("SELECT count(*) FROM native_schedules", [], |row| {
                row.get(0)
            })
            .unwrap();
        assert_eq!(scheduled, 0);
    }

    #[cfg(unix)]
    #[test]
    fn writable_by_others_is_rejected_before_any_store_file_is_created() {
        use std::os::unix::fs::PermissionsExt;
        let tmp = private_test_dir();
        assert_eq!(
            fs::metadata(tmp.path()).unwrap().permissions().mode() & 0o777,
            0o700
        );
        let child = tmp.path().join("unsafe");
        fs::create_dir(&child).unwrap();
        for mode in [0o770, 0o707] {
            fs::set_permissions(&child, fs::Permissions::from_mode(mode)).unwrap();
            assert!(Store::open(&child).is_err());
            assert_eq!(
                fs::metadata(&child).unwrap().permissions().mode() & 0o777,
                mode
            );
            assert_eq!(fs::read_dir(&child).unwrap().count(), 0);
        }
    }

    #[cfg(unix)]
    #[test]
    fn symlinked_directory_lock_or_database_never_writes_through() {
        use std::os::unix::fs::{DirBuilderExt, PermissionsExt, symlink};
        let tmp = private_test_dir();
        let target = tmp.path().join("target");
        let path = tmp.path().join("data");
        fs::create_dir(&target).unwrap();
        symlink(&target, &path).unwrap();
        assert!(Store::open(&path).is_err());
        assert_eq!(fs::read_dir(&target).unwrap().count(), 0);
        fs::remove_file(&path).unwrap();
        fs::DirBuilder::new().mode(0o700).create(&path).unwrap();
        for name in ["native.lock", "conversations.sqlite3"] {
            let other = target.join(name);
            symlink(&other, path.join(name)).unwrap();
            assert!(Store::open(&path).is_err());
            assert!(!other.exists());
            File::create(&other).unwrap();
            assert!(Store::open(&path).is_err());
            assert_eq!(fs::metadata(&other).unwrap().len(), 0);
            fs::remove_file(path.join(name)).unwrap();
        }
        drop(Store::open(&path).unwrap());
        assert_eq!(
            fs::metadata(path.join("native.lock"))
                .unwrap()
                .permissions()
                .mode()
                & 0o077,
            0
        );
    }

    #[cfg(unix)]
    #[test]
    fn existing_store_is_private_and_never_tightens_a_hardlink_target() {
        use std::os::unix::fs::PermissionsExt;
        let tmp = private_test_dir();
        let root = tmp.path().join("native");
        let db = root.join("conversations.sqlite3");
        drop(Store::open(&root).unwrap());
        for (path, mode) in [(&root, 0o755), (&db, 0o644)] {
            fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
        }
        drop(Store::open(&root).unwrap());
        for path in [&root, &db, &root.join("native.lock")] {
            assert_eq!(fs::metadata(path).unwrap().permissions().mode() & 0o077, 0);
        }
        let other = tmp.path().join("other");
        fs::hard_link(&db, &other).unwrap();
        fs::set_permissions(&other, fs::Permissions::from_mode(0o644)).unwrap();
        assert!(Store::open(&root).is_err());
        assert_eq!(
            fs::metadata(&other).unwrap().permissions().mode() & 0o777,
            0o644
        );
    }

    #[test]
    fn malformed_failure_is_never_success_or_a_live_reply() {
        for error in ["", "  ", "live", " live "] {
            let mut s = Store::memory();
            let ticket = s.begin("问题", false).unwrap().ticket;
            s.finish(ticket, Err(error.into())).unwrap();
            assert_eq!(s.lines.last().unwrap().state, "生成失败");
            assert!(s.begin("问题", true).is_ok());
        }
    }

    #[test]
    fn stale_mutations_cannot_report_success_or_overwrite_a_closed_reply() {
        let mut s = Store::memory();
        assert!(s.rename("不存在").is_err());
        assert!(s.pin().is_err());
        assert!(s.archive(true).is_err());
        let req = s.begin("开场", false).unwrap();
        let id = s.selected;
        s.save_draft("草稿").unwrap();
        s.delta(req.ticket, "迟到消息");
        s.db.execute(
            "UPDATE lines SET body='先前保存的回答',state='' WHERE state='live'",
            [],
        )
        .unwrap();
        assert!(s.finish(req.ticket, Ok(())).is_err());
        assert!(!s.busy());
        assert!(!s.delta(req.ticket, "迟到消息"));
        assert!(req.cancel.load(Ordering::Acquire));
        assert_eq!(s.selected, id);
        assert_eq!(s.draft().unwrap(), "草稿");
        assert_eq!(s.lines[1].body, "先前保存的回答");
        s.db.execute("DELETE FROM threads WHERE id=?", [id])
            .unwrap();
        assert!(s.delete().is_err());
        assert_eq!(s.draft().unwrap(), "草稿");
    }

    #[test]
    fn retry_cannot_remove_an_answer_that_has_finished_since_selection() {
        let mut s = Store::memory();
        let req = s.begin("开场", false).unwrap();
        s.finish(req.ticket, Err("网络中断".into())).unwrap();
        s.db.execute("UPDATE lines SET body='已完成',state='' WHERE user=0", [])
            .unwrap();
        assert!(s.begin("开场", true).is_err());
        s.select(s.selected).unwrap();
        assert_eq!(s.lines[1].body, "已完成");
        s.db.execute("DELETE FROM lines WHERE user=0", []).unwrap();
        s.select(s.selected).unwrap();
        assert!(s.begin("不应附加到不完整的历史", false).is_err());
        assert!(!s.busy());
    }

    #[test]
    fn connection_settings_rollback_together_on_partial_write() {
        let s = Store::memory();
        s.set("theme", "dark").unwrap();
        s.set_connection("http://127.0.0.1:1234", "local-a")
            .unwrap();
        for forbidden in [
            "https://provider.test/v1",
            "http://localhost:1234",
            "http://127.0.0.1:8000/v1?token=x",
        ] {
            assert!(s.set_connection(forbidden, "unapproved").is_err());
        }
        s.db.execute_batch(
            "CREATE TEMP TRIGGER skip_model BEFORE UPDATE ON preferences
         WHEN NEW.k='model' BEGIN SELECT RAISE(IGNORE); END;",
        )
        .unwrap();
        assert!(
            s.set_connection("http://127.0.0.1:5678", "local-b")
                .is_err()
        );
        assert_eq!(
            s.get("base").unwrap().as_deref(),
            Some("http://127.0.0.1:1234")
        );
        assert_eq!(s.get("model").unwrap().as_deref(), Some("local-a"));
        assert_eq!(s.get("theme").unwrap().as_deref(), Some("dark"));
        s.db.execute_batch("DROP TRIGGER skip_model").unwrap();
        s.set_connection("http://127.0.0.1:5678", "local-b")
            .unwrap();
        assert_eq!(
            s.get("base").unwrap().as_deref(),
            Some("http://127.0.0.1:5678")
        );
        assert_eq!(s.get("model").unwrap().as_deref(), Some("local-b"));
    }

    #[test]
    fn desktop_date_is_stable_for_the_day_and_recomputed_on_retry() {
        let mut db = Store::memory();
        let prompt = "帮我查看下今天大盘运行情况";
        let send = |db: &mut Store, retry, stamp: &str| {
            db.begin(prompt, retry)
                .unwrap()
                .with_local_date(chrono::DateTime::parse_from_rfc3339(stamp).unwrap())
        };
        let first = send(&mut db, false, "2026-12-16T00:01:02+05:45");
        let reference = first.messages[0]["content"].as_str().unwrap();
        assert!(reference.contains("2026-12-16（星期三，UTC+05:45）"));
        assert!(reference.contains("发布日期") && reference.contains("数据对应时间"));
        db.stop().unwrap();
        let same = send(&mut db, true, "2026-12-16T23:59:59+05:45");
        assert_eq!(same.messages, first.messages);
        db.stop().unwrap();
        let later = send(&mut db, true, "2026-12-17T00:00:00+05:45");
        let updated = later.messages[0]["content"].as_str().unwrap();
        assert!(updated.contains("2026-12-17（星期四，UTC+05:45）"));
        assert!(!updated.contains("2026-12-16"));
        assert_eq!(later.messages.len(), 2);
        assert_eq!(later.messages[1], json!({"role":"user","content":prompt}));
        assert!(db.delta(later.ticket, "请核对来源"));
        db.finish(later.ticket, Ok(())).unwrap();
        let next = db.begin("继续", false).unwrap();
        assert_eq!(
            next.messages,
            [
                json!({"role":"user","content":prompt}),
                json!({"role":"assistant","content":"请核对来源"}),
                json!({"role":"user","content":"继续"}),
            ]
        );
    }

    #[cfg(feature = "native-runtime")]
    #[test]
    fn desktop_web_date_preserves_the_template_and_retry_guard() {
        let mut db = Store::memory();
        db.host_create(&json!({"id":"dated"})).unwrap();
        let id = db.host_id("dated", false).unwrap();
        db.pack_request(
            &json!({"type":"pack.save_user","user_gesture":true,"name":"核验来源",
                "system_prompt_append":"列出原始来源","apply_thread_id":"dated"}),
            |_| false,
        )
        .unwrap();
        db.select(id).unwrap();
        let prefix = db.pack_prefix(id).unwrap().unwrap();
        let prompt = "查看当前网页";
        let req = db.begin_web(prompt).unwrap().with_local_date(
            chrono::DateTime::parse_from_rfc3339("2026-12-20T23:59:59-03:30").unwrap(),
        );
        assert_eq!(req.messages.len(), 2);
        assert_eq!(req.messages[0]["role"], "system");
        assert!(
            req.messages[0]["content"]
                .as_str()
                .unwrap()
                .starts_with(&format!(
                    "{prefix}\n\n设备本地日期 2026-12-20（星期日，UTC-03:30）"
                ))
        );
        assert_eq!(req.messages[1], json!({"role":"user","content":prompt}));
        let req = req.with_reference(Some("已核对的参考材料"));
        assert!(
            req.messages[0]["content"]
                .as_str()
                .unwrap()
                .starts_with(&prefix)
        );
        assert_eq!(
            req.messages[1]["content"],
            format!("已核对的参考材料\n\n本轮用户请求\n{prompt}")
        );
        assert_eq!(db.pack_prefix(id).unwrap().unwrap(), prefix);
        db.stop().unwrap();
        assert!(db.begin(prompt, true).is_err());
        assert_eq!(db.lines[0].body, prompt);
    }

    #[test]
    fn stop_then_retry_rejects_late_events() {
        let mut s = Store::memory();
        let a = s.begin("你好", false).unwrap();
        assert!(s.begin("busy", false).is_err());
        assert!(s.delta(a.ticket, "old"));
        s.save_draft("next").unwrap();
        s.stop().unwrap();
        assert!(a.cancel.load(Ordering::Acquire));
        let b = s.begin("你好", true).unwrap();
        assert!(!s.delta(a.ticket, "污染"));
        s.finish(a.ticket, Ok(())).unwrap();
        assert!(s.sending());
        assert!(s.delta(b.ticket, "新的"));
        s.finish(b.ticket, Ok(())).unwrap();
        assert_eq!(s.lines[1].body, "新的");
        assert_eq!(s.draft().unwrap(), "next");
        assert_eq!(s.begin("下一条", false).unwrap().messages.len(), 3);
    }
    #[test]
    #[cfg(unix)]
    fn inherited_descriptor_does_not_own_the_reopened_store() {
        let dir = private_test_dir();
        let db = Store::open(dir.path()).unwrap();
        let owner = db._lock.as_ref().unwrap().clone();
        let inherited = owner.try_clone().unwrap();
        drop(db);
        assert!(Store::open(dir.path()).is_err());
        drop(owner);
        let reopened = Store::open(dir.path()).unwrap();
        drop(inherited);
        assert!(Store::open(dir.path()).is_err());
        drop(reopened);
        assert!(Store::open(dir.path()).is_ok());
    }

    #[test]
    fn persistence_search_archive_and_lock() {
        let dir = private_test_dir();
        let mut s = Store::open(dir.path()).unwrap();
        assert!(Store::open(dir.path()).is_err());
        let a = s.begin("标题", false).unwrap();
        let id = s.selected;
        let public_id = s.list("", false).unwrap().remove(0).public_id;
        let prefix = format!("#{}", public_id[..8].to_uppercase());
        s.select(0).unwrap();
        assert!(!s.delta(a.ticket, "关键字"));
        s.finish(a.ticket, Ok(())).unwrap();
        assert!(s.lines.is_empty());
        s.select(id).unwrap();
        s.pin().unwrap();
        s.rename("重命名").unwrap();
        s.save_draft("new").unwrap();
        drop(s);
        let mut s = Store::open(dir.path()).unwrap();
        let rows = s.list("关键字", false).unwrap();
        assert!(rows[0].pinned);
        assert_eq!(rows[0].title, "重命名");
        assert_eq!(rows[0].public_id, public_id);
        for query in [&prefix, &public_id] {
            assert_eq!(s.list(query, false).unwrap()[0].id, id);
        }
        s.select(id).unwrap();
        assert_eq!(s.draft().unwrap(), "new");
        s.archive(true).unwrap();
        assert!(s.list("", false).unwrap().is_empty());
        assert!(s.list(&prefix, false).unwrap().is_empty());
        assert_eq!(s.list(&prefix, true).unwrap()[0].public_id, public_id);
        assert_eq!(s.list("", true).unwrap().len(), 1);
        s.select(id).unwrap();
        assert!(s.begin("test", false).is_err());
        s.archive(false).unwrap();
        s.select(id).unwrap();
        s.delete().unwrap();
        assert!(s.select(id).is_err());
        assert!(s.list("", false).unwrap().is_empty());
    }
}
