use super::*;
mod item_retry;
pub(super) mod recovery;
use crate::store::jobs::Kind;
use serde_json::{Value, json};
#[cfg(unix)]
use std::os::unix::fs::symlink;

const AT: &str = "2026-12-12T12:29:26.977Z";
const MEETING: &str = "meetings/mtg_10c22d9da06de783";
const RECORDING: &str = "recordings/5ba65d37-91f5-4366-9d95-621cf4042cfc.wav";

fn write(path: impl AsRef<Path>, data: Value) {
    fs::write(path, serde_json::to_vec(&data).unwrap()).unwrap();
}

fn messages(text: &str) -> Value {
    let mut rows = Vec::new();
    for (i, (role, content)) in [
        ("user", text),
        ("assistant", "先看日历。"),
        ("tool", "private tool output"),
        ("assistant", "周五。"),
        ("user", "password=private fixture"),
        ("assistant", "已收到"),
    ]
    .into_iter()
    .enumerate()
    {
        rows.push(json!({"role":role,"content":content,"thread_id":"fixture_thread",
            "id":format!("fixture_thread_{i}"),"created_at":AT,"reasoning_content":"private thinking"}));
    }
    json!({"messages":rows})
}

struct Fixture {
    db: Store,
    source: PathBuf,
    stop: AtomicBool,
    _temp: tempfile::TempDir,
}

impl Fixture {
    fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let source = temp.path().canonicalize().unwrap().join(".cmspark-agent");
        fs::create_dir_all(source.join("threads")).unwrap();
        write(
            source.join("threads/index.json"),
            json!({"threads":[
                {"id":"fixture_thread","alias":"发布计划","created_at":AT,"updated_at":AT,"last_message_at":AT,
                 "active_skill_ids":["browse"],"config_override":{"api_key":"private override"}},
                {"id":"trash","alias":"已删除","created_at":AT,"updated_at":AT,"trashed_at":AT},
            ]}),
        );
        write(
            source.join("threads/fixture_thread.json"),
            messages("什么时候发布？"),
        );
        write(
            source.join("config.json"),
            json!({"llm":{
            "base_url":"http://127.0.0.1:11434/v1","model_name":"fixture-only",
            "protocol":"openai","api_key":"private fixture"
        },"vision":{"api_key":"private vision"},"auto_approve":true}),
        );
        let meeting = source.join(MEETING);
        fs::create_dir_all(meeting.join("recordings")).unwrap();
        write(
            meeting.join("meta.json"),
            json!({"id":"mtg_10c22d9da06de783","title":"工作例会",
            "thread_id":"fixture_thread","started_at":AT,"status":"ready",
            "privacy":{"stt_engine":"none","audio_retained":false}}),
        );
        write(
            meeting.join("transcript.json"),
            json!([
                {"text":"本周五发布","t0":0.25,"t1":1.5,"speaker":"发言人一","source":"stt"},
                {"text":"后补说明","source":"paste"}
            ]),
        );
        write(
            meeting.join("minutes.json"),
            json!({"raw_md":"# 发布会议\n本周五发布","stale":true}),
        );
        let mut pcm=b"RIFF\x24\x7d\0\0WAVEfmt \x10\0\0\0\x01\0\x01\0\x80\x3e\0\0\0\x7d\0\0\x02\0\x10\0data\0\x7d\0\0".to_vec();
        pcm.resize(32_044, 0);
        fs::write(meeting.join(RECORDING), pcm).unwrap();
        // Temporary audio and material sidecars must never be dereferenced.
        #[cfg(unix)]
        {
            symlink(source.join("config.json"), meeting.join("audio")).unwrap();
            symlink(source.join("config.json"), meeting.join("reference.json")).unwrap();
        }
        #[cfg(windows)]
        {
            fs::write(meeting.join("audio"), b"not a recording").unwrap();
            fs::write(meeting.join("reference.json"), b"invalid JSON").unwrap();
        }
        let db = Store::open(&temp.path().join("native")).unwrap();
        Self {
            db,
            source,
            stop: AtomicBool::new(false),
            _temp: temp,
        }
    }
    fn plan(&self) -> Result<Preview> {
        self.db
            .migration_target(false)?
            .preview(self.source.clone(), &self.stop)
    }
    fn confirm(&self, plan: Preview, model: bool) -> Result<Counts> {
        self.db
            .migration_target(true)?
            .import(plan, model, &self.stop)
    }
    fn empty(&self) {
        assert!(self.db.list("", false).unwrap().is_empty());
        assert!(self.db.jobs(true, 10).unwrap().is_empty());
        assert!(self.db.get("base").unwrap().is_none());
        assert!(save::known(&self.db.db).unwrap().is_empty());
        assert_eq!(
            fs::read_dir(self.db.meeting_dir().unwrap())
                .unwrap()
                .count(),
            0
        );
    }
}

#[test]
fn only_confirmed_fields_survive_and_the_local_chat_can_continue() {
    let mut f = Fixture::new();
    let source = f.source.join(MEETING).join(RECORDING);
    let before = source.metadata().unwrap();
    let preview = f.plan().unwrap();
    let counts = &preview.counts;
    assert_eq!(
        (
            counts.threads,
            counts.messages,
            counts.meetings,
            counts.transcripts,
            counts.minutes,
            counts.recordings
        ),
        (1, 5, 1, 1, 1, 1)
    );
    assert_eq!(
        (counts.masked, counts.skipped, counts.media_bytes),
        (1, 2, 32_044)
    );
    assert!(f.db.list("", false).unwrap().is_empty());
    let destination = Path::new(f.db.db.path().unwrap());
    assert!(!destination.parent().unwrap().join("Meetings").exists());
    f.confirm(preview, true).unwrap();
    assert_eq!(
        f.db.get("base").unwrap().as_deref(),
        Some("http://127.0.0.1:11434/v1")
    );
    assert_eq!(f.db.get("model").unwrap().as_deref(), Some("fixture-only"));
    let db_bytes = fs::read(destination).unwrap();
    assert!(!String::from_utf8_lossy(&db_bytes).contains("private "));
    let jobs = f.db.jobs(true, 10).unwrap();
    assert_eq!(jobs.len(), 3);
    let dir = f.db.meeting_dir().unwrap();
    assert_eq!(jobs[0].kind, Kind::Minutes);
    assert_eq!(jobs[0].parent, Some(jobs[1].id));
    assert_eq!(jobs[1].parent, Some(jobs[2].id));
    assert!(jobs[0].detail.contains("原文有更新"));
    assert_eq!(
        fs::read_to_string(jobs[1].existing(&dir).unwrap()).unwrap(),
        "[00:00:00.250–00:00:01.500] 发言人一：本周五发布\n[原文第 2 行] 后补说明\n"
    );
    assert_eq!(
        fs::read(jobs[2].existing(&dir).unwrap()).unwrap(),
        fs::read(&source).unwrap()
    );
    let after = source.metadata().unwrap();
    assert_eq!(before.modified().unwrap(), after.modified().unwrap());
    #[cfg(unix)]
    assert_eq!(
        (before.ino(), before.mtime_nsec()),
        (after.ino(), after.mtime_nsec())
    );
    let rows = f.db.list("发布", false).unwrap();
    let id = rows[0].id;
    for job in &jobs {
        assert_eq!(f.db.meeting_dialog(job), Some(id));
    }
    f.db.select(id).unwrap();
    assert_eq!(f.db.lines[1].body, "先看日历。\n\n周五。");
    assert!(f.db.lines[2].body.contains("已隐藏"));
    let request = f.db.begin("下一步", false).unwrap();
    assert_eq!(request.messages.len(), 3);
    assert_eq!(request.messages[0]["content"], "什么时候发布？");
    assert!(f.db.migration_target(false).is_err());
    f.db.finish(request.ticket, Ok(())).unwrap();
}

#[test]
fn repeated_import_and_source_conflicts_never_overwrite_new_local_edits() {
    let mut f = Fixture::new();
    f.confirm(f.plan().unwrap(), false).unwrap();
    assert!(f.db.get("base").unwrap().is_none());
    let id = f.db.list("", false).unwrap()[0].id;
    f.db.select(id).unwrap();
    f.db.rename("保留的本机标题").unwrap();
    let repeated = f.plan().unwrap();
    assert_eq!(repeated.counts.duplicates, 2);
    f.confirm(repeated, false).unwrap();
    write(
        f.source.join("threads/fixture_thread.json"),
        messages("原版已修改"),
    );
    let updated = f.plan().unwrap();
    assert_eq!(
        (updated.counts.conflicts, updated.counts.duplicates),
        (1, 1)
    );
    f.confirm(updated, false).unwrap();
    let rows = f.db.list("", false).unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].title, "保留的本机标题");
    assert_eq!(f.db.jobs(true, 10).unwrap().len(), 3);
    assert_eq!(
        fs::read_dir(f.db.meeting_dir().unwrap()).unwrap().count(),
        3
    );
}

#[test]
fn changed_source_and_cancellation_leave_no_files_or_database_rows() {
    let f = Fixture::new();
    let plan = f.plan().unwrap();
    write(
        f.source.join("threads/fixture_thread.json"),
        messages("修改"),
    );
    assert!(f.confirm(plan, true).is_err());
    f.empty();
    let plan = f.plan().unwrap();
    f.stop.store(true, Ordering::Release);
    assert!(f.confirm(plan, true).is_err());
    assert!(f.plan().is_err());
    f.empty();
}

#[test]
fn database_failure_after_media_publication_rolls_back_all_new_state() {
    let f = Fixture::new();
    let plan = f.plan().unwrap();
    f.db.db
        .execute_batch(
            "CREATE TRIGGER fixture_failure BEFORE INSERT ON preferences
        WHEN NEW.k='model' BEGIN SELECT RAISE(ABORT,'simulated write failure'); END;",
        )
        .unwrap();
    let dir = f.db.meeting_dir().unwrap();
    let existing = dir.join("prior.txt");
    fs::write(&existing, "prior data").unwrap();
    assert!(f.confirm(plan, true).is_err());
    assert_eq!(fs::read_to_string(&existing).unwrap(), "prior data");
    fs::remove_file(existing).unwrap();
    f.empty();
}

#[test]
fn malformed_ownership_and_links_cannot_inject_data() {
    let f = Fixture::new();
    let history = f.source.join("threads/fixture_thread.json");
    let mut exchange = messages("foreign");
    exchange["messages"][0]["thread_id"] = json!("another");
    write(&history, exchange);
    assert!(f.plan().is_err());
    fs::remove_file(&history).unwrap();
    #[cfg(unix)]
    {
        symlink(f.source.join("config.json"), &history).unwrap();
        assert!(f.plan().is_err());
        fs::remove_file(&history).unwrap();
    }
    let other = f._temp.path().join("other");
    write(&other, messages("linked"));
    fs::hard_link(&other, &history).unwrap();
    assert!(f.plan().is_err());
    fs::remove_file(&history).unwrap();
    write(&history, messages("正常"));
    let meta = f.source.join(MEETING).join("meta.json");
    write(
        meta,
        json!({"id":"mtg_mismatch","title":"假","started_at":AT,"status":"done"}),
    );
    assert!(f.plan().is_err());
    f.empty();
}

#[test]
fn connection_import_is_opt_in_loopback_only_and_never_replaces_existing_settings() {
    let f = Fixture::new();
    let path = f.source.join("config.json");
    for (base, model) in [
        ("https://example.org/v1", "model"),
        ("http://127.0.0.1:11434/v1?api_key=test", "model"),
        ("http://127.0.0.1:11434/v1", "sk-not-a-real-secret"),
    ] {
        write(&path, json!({"llm":{"base_url":base,"model_name":model}}));
        assert!(f.plan().unwrap().counts.connection.is_none());
    }
    write(
        &path,
        json!({"llm":{"base_url":"http://127.0.0.1:11434/v1","model_name":"other"}}),
    );
    let plan = f.plan().unwrap();
    f.db.set_connection("http://127.0.0.1:8000/v1", "keep-me")
        .unwrap();
    assert!(f.confirm(plan, true).is_err());
    let new_plan = f.plan().unwrap();
    assert!(new_plan.counts.connection.is_none());
    f.confirm(new_plan, true).unwrap();
    assert_eq!(f.db.get("model").unwrap().as_deref(), Some("keep-me"));
}

#[test]
fn transcript_only_sessions_need_no_placeholder_media_and_keep_archived_threads() {
    let f = Fixture::new();
    fs::remove_file(f.source.join(MEETING).join(RECORDING)).unwrap();
    write(
        f.source.join("threads/index.json"),
        json!({"threads":[
            {"id":"fixture_thread","alias":"旧对话","created_at":AT,"updated_at":AT,"archived_at":AT}
        ]}),
    );
    f.confirm(f.plan().unwrap(), false).unwrap();
    assert_eq!(f.db.list("", true).unwrap().len(), 1);
    assert!(f.db.list("", false).unwrap().is_empty());
    let jobs = f.db.jobs(true, 5).unwrap();
    assert_eq!(jobs.len(), 2);
    assert_eq!(jobs[1].kind, Kind::Transcribe);
    assert_eq!(jobs[1].parent, None);
    assert_eq!(jobs[0].parent, Some(jobs[1].id));
}

#[test]
fn worker_timeout_and_canonical_overlap_are_checked_before_creating_output() {
    let tmp = tempfile::tempdir().unwrap();
    let base = tmp.path().canonicalize().unwrap();
    let parent = base.join("real");
    fs::create_dir(&parent).unwrap();
    #[cfg(unix)]
    let alias = {
        let alias = base.join("alias");
        symlink(&parent, &alias).unwrap();
        alias
    };
    #[cfg(windows)]
    let alias = &parent;
    let db = Store::open(&alias.join("native")).unwrap();
    let native = parent.join("native");
    assert_eq!(
        Path::new(db.db.path().unwrap()).parent(),
        Some(native.as_path())
    );
    let timeout = |db: &Connection| {
        db.pragma_query_value(None, "busy_timeout", |row| row.get::<_, u32>(0))
            .unwrap()
    };
    assert_eq!(timeout(&db.db), 5000);
    let nested = native.join("backup");
    fs::create_dir_all(nested.join("threads")).unwrap();
    let stop = AtomicBool::new(false);
    for path in [&parent, &native, &nested] {
        let target = db.migration_target(true).unwrap();
        assert_eq!(timeout(&target.worker.db), 5000);
        let error = target.preview(path.clone(), &stop).err().unwrap();
        assert!(error.contains("分开"));
    }
    assert!(!native.join("Meetings").exists());
}

#[test]
fn confirmation_cannot_be_redirected_or_reopen_a_replaced_database() {
    let f = Fixture::new();
    let plan = f.plan().unwrap();
    let other_root = f._temp.path().join("other");
    let other = Store::open(&other_root).unwrap();
    let target = other.migration_target(true).unwrap();
    assert_eq!(
        target.import(plan, true, &f.stop).err().as_deref(),
        Some(CHANGED)
    );
    assert!(!other_root.join("Meetings").exists());
    assert!(other.list("", false).unwrap().is_empty());
    let path = Path::new(f.db.db.path().unwrap());
    let old = path.with_extension("old");
    // The Windows VFS denies delete sharing while SQLite holds the file.
    #[cfg(windows)]
    assert!(fs::rename(path, &old).is_err());
    #[cfg(unix)]
    {
        fs::rename(path, &old).unwrap();
        fs::copy(&old, path).unwrap();
        assert!(f.db.migration_target(true).is_err());
        fs::remove_file(path).unwrap();
        fs::rename(&old, path).unwrap();
    }
    let lock = path.with_file_name("native.lock");
    fs::rename(&lock, lock.with_extension("moved")).unwrap();
    fs::write(&lock, []).unwrap();
    assert!(f.db.migration_target(true).is_err());
    assert!(!path.with_file_name("Meetings").exists());
}

// Observe the actual archive worker without polling the directory while
// files and their recovery records are still being written. The competing
// connection must own its real SQLite lock throughout staging and retries.
#[derive(Debug, PartialEq)]
enum Progress {
    Staged(std::time::Instant),
    BusyBegin,
    BusyCommit,
}

thread_local! {
    static IMPORT_WATCH: std::cell::Cell<Option<std::sync::mpsc::Sender<Progress>>> =
        const { std::cell::Cell::new(None) };
}

pub(super) fn observed_staging() {
    if let Some(sender) = IMPORT_WATCH.take() {
        let _ = sender.send(Progress::Staged(std::time::Instant::now()));
        IMPORT_WATCH.set(Some(sender));
    }
}

pub(super) fn observed_busy(db: &Connection) {
    if let Some(sender) = IMPORT_WATCH.take() {
        // A failed BEGIN leaves autocommit enabled; a busy COMMIT leaves
        // the current transaction open. A preflight read busy before the
        // staging signal is a test failure rather than a passing sample.
        let _ = sender.send(if db.is_autocommit() {
            Progress::BusyBegin
        } else {
            Progress::BusyCommit
        });
    }
}

fn observed_import(
    target: Target,
    plan: Preview,
    stop: &AtomicBool,
    sender: std::sync::mpsc::Sender<Progress>,
) -> Result<Counts> {
    IMPORT_WATCH.set(Some(sender));
    target.import(plan, true, stop)
}

fn await_contention(path: &Path, events: std::sync::mpsc::Receiver<Progress>, expected: Progress) {
    use std::time::Duration;
    // Archive preflight and durable staging are prerequisites for testing
    // contention. Time the real blocked transaction from the worker's
    // staged signal, including the checks of all three on-disk entries.
    let Progress::Staged(start) = events.recv().expect("import failed before staging") else {
        panic!("blocked before staging");
    };
    let limit = Duration::from_secs(3);
    let busy = events
        .recv_timeout(limit.saturating_sub(start.elapsed()))
        .expect("no SQLite lock contention after staging");
    assert_eq!(busy, expected);
    let mut extensions: Vec<_> = fs::read_dir(path)
        .unwrap()
        .map(|entry| {
            let entry = entry.unwrap();
            assert!(entry.file_type().unwrap().is_file());
            entry.path().extension().unwrap().to_owned()
        })
        .collect();
    extensions.sort();
    if expected == Progress::BusyBegin {
        assert_eq!(extensions, ["part", "part", "part"]);
    } else {
        assert_eq!(extensions, ["md", "txt", "wav"]);
    }
    assert!(
        start.elapsed() < limit,
        "checking {expected:?} took too long"
    );
}

#[test]
fn competing_writer_can_release_after_every_file_has_been_staged() {
    let f = Fixture::new();
    let plan = f.plan().unwrap();
    let target = f.db.migration_target(true).unwrap();
    let dir = f.db.meeting_dir().unwrap();
    let stop = &f.stop;
    f.db.db.execute_batch("BEGIN IMMEDIATE").unwrap();
    std::thread::scope(|scope| {
        let (notify, events) = std::sync::mpsc::channel();
        let worker = scope.spawn(move || observed_import(target, plan, stop, notify));
        // Seeing all three while the other writer owns the lock proves that
        // recording, transcript and minutes are staged outside BEGIN IMMEDIATE.
        await_contention(&dir, events, Progress::BusyBegin);
        assert!(!worker.is_finished());
        f.db.db.execute_batch("ROLLBACK").unwrap();
        let result = worker.join().unwrap().unwrap();
        assert_eq!((result.meetings, result.recordings), (1, 1));
    });
    assert_eq!(fs::read_dir(&dir).unwrap().count(), 3);
    assert_eq!(f.db.jobs(true, 10).unwrap().len(), 3);
    assert_eq!(f.db.list("", false).unwrap().len(), 1);
}

#[test]
fn cancellation_during_begin_or_commit_releases_staged_and_published_files() {
    use std::{sync::mpsc, time::Duration};
    for before_begin in [true, false] {
        let f = Fixture::new();
        let plan = f.plan().unwrap();
        let target = f.db.migration_target(true).unwrap();
        let dir = f.db.meeting_dir().unwrap();
        let lock = if before_begin {
            "BEGIN IMMEDIATE"
        } else {
            "BEGIN; SELECT * FROM threads"
        };
        f.db.db.execute_batch(lock).unwrap();
        let stop = &f.stop;
        let (tx, rx) = mpsc::channel();
        std::thread::scope(|scope| {
            let (notify, events) = mpsc::channel();
            scope.spawn(move || {
                tx.send(observed_import(target, plan, stop, notify).err())
                    .unwrap()
            });
            // A reader allows the exclusive renames but prevents the SQLite
            // COMMIT. A competing writer prevents even BEGIN IMMEDIATE.
            let blocked = if before_begin {
                Progress::BusyBegin
            } else {
                Progress::BusyCommit
            };
            await_contention(&dir, events, blocked);
            stop.store(true, Ordering::Release);
            let done = rx.recv_timeout(Duration::from_secs(2));
            f.db.db.execute_batch("ROLLBACK").unwrap();
            assert_eq!(done.unwrap().as_deref(), Some(CANCEL));
        });
        f.empty();
    }
}

#[test]
fn many_recordings_close_their_handles_and_do_not_claim_the_whole_transcript() {
    let f = Fixture::new();
    let original = f.source.join(MEETING).join(RECORDING);
    for _ in 0..265 {
        let file = original.with_file_name(format!("{}.wav", uuid::Uuid::new_v4()));
        fs::copy(&original, file).unwrap();
    }
    let plan = f.plan().unwrap();
    assert_eq!(plan.counts.recordings, 266);
    f.confirm(plan, false).unwrap();
    let jobs = f.db.jobs(true, 5).unwrap();
    assert_eq!(jobs[1].kind, Kind::Transcribe);
    assert_eq!(jobs[1].parent, None);
    assert_eq!(jobs[0].parent, Some(jobs[1].id));
    assert_eq!(
        fs::read_dir(f.db.meeting_dir().unwrap()).unwrap().count(),
        268
    );
}

#[cfg(unix)]
#[test]
fn collisions_and_replaced_staging_names_never_remove_someone_elses_file() {
    let f = Fixture::new();
    let output = Output::open(&f.db).unwrap();
    let dir = f.db.meeting_dir().unwrap();
    let existing = dir.join("prior.txt");
    fs::write(&existing, "prior").unwrap();
    let mut first = output.text("pending", &f.stop).unwrap();
    assert!(first.publish("prior.txt").is_err());
    drop(first);
    assert_eq!(fs::read_to_string(existing).unwrap(), "prior");
    let mut second = output.text("pending", &f.stop).unwrap();
    let file = fs::read_dir(&dir)
        .unwrap()
        .flatten()
        .find(|e| e.path().extension().is_some_and(|ext| ext == "part"))
        .unwrap()
        .path();
    fs::rename(&file, dir.join("old")).unwrap();
    fs::write(&file, "other").unwrap();
    assert!(second.publish("new.txt").is_err());
    drop(second);
    assert_eq!(fs::read_to_string(file).unwrap(), "other");
    assert!(!dir.join("new.txt").exists());
    let mut third = output.text("pending", &f.stop).unwrap();
    third.publish("accepted.txt").unwrap();
    let moved = dir.with_file_name("moved");
    fs::rename(&dir, &moved).unwrap();
    fs::create_dir(&dir).unwrap();
    fs::write(dir.join("accepted.txt"), "replacement").unwrap();
    assert!(output.check().is_err());
    drop(third);
    assert!(!moved.join("accepted.txt").exists());
    assert_eq!(
        fs::read_to_string(dir.join("accepted.txt")).unwrap(),
        "replacement"
    );
}

#[cfg(unix)]
#[test]
fn commit_retry_revalidates_publication_instead_of_adopting_a_replacement() {
    let f = Fixture::new();
    let target = f.db.migration_target(true).unwrap();
    let plan = f.plan().unwrap();
    let stop = &f.stop;
    let dir = f.db.meeting_dir().unwrap();
    f.db.db
        .execute_batch("BEGIN; SELECT * FROM threads")
        .unwrap();
    std::thread::scope(|scope| {
        let (notify, events) = std::sync::mpsc::channel();
        let worker = scope.spawn(move || observed_import(target, plan, stop, notify));
        await_contention(&dir, events, Progress::BusyCommit);
        let notes = fs::read_dir(&dir)
            .unwrap()
            .flatten()
            .map(|e| e.path())
            .find(|p| p.extension().is_some_and(|ext| ext == "md"))
            .unwrap();
        let moved = f._temp.path().join("saved.md");
        fs::rename(&notes, &moved).unwrap();
        fs::write(&notes, "unrelated file").unwrap();
        // Keep the reader lock until the retry observes the changed inode.
        assert_eq!(worker.join().unwrap().err().as_deref(), Some(CHANGED));
        f.db.db.execute_batch("ROLLBACK").unwrap();
        assert_eq!(fs::read_to_string(&notes).unwrap(), "unrelated file");
        fs::remove_file(notes).unwrap();
    });
    f.empty();
}

#[test]
fn cancelling_a_blocked_read_restores_the_default_worker_timeout() {
    use std::{sync::mpsc, time::Duration};
    let f = Fixture::new();
    let target = f.db.migration_target(false).unwrap();
    let stop = &f.stop;
    let (tx, rx) = mpsc::channel();
    f.db.db.execute_batch("BEGIN EXCLUSIVE").unwrap();
    std::thread::scope(|scope| {
        let worker = scope.spawn(move || {
            let db = &target.worker.db;
            let mut first = true;
            let result = save::read(db, stop, || {
                if first {
                    tx.send(()).unwrap();
                    first = false;
                }
                save::known(db)
            });
            assert_eq!(result.err().as_deref(), Some(CANCEL));
            db.pragma_query_value(None, "busy_timeout", |row| row.get::<_, u32>(0))
                .unwrap()
        });
        rx.recv_timeout(Duration::from_secs(2)).unwrap();
        stop.store(true, Ordering::Release);
        assert_eq!(worker.join().unwrap(), 5000);
    });
    f.db.db.execute_batch("ROLLBACK").unwrap();
    f.empty();
}

#[test]
fn audit_finder_metadata_alone_does_not_invalidate_a_meetings_only_backup() {
    let f = Fixture::new();
    let threads = f.source.join("threads");
    fs::remove_file(threads.join("index.json")).unwrap();
    fs::remove_file(threads.join("fixture_thread.json")).unwrap();
    fs::write(threads.join(".DS_Store"), [0, 0xff]).unwrap();
    let plan = f.plan().unwrap();
    assert_eq!((plan.counts.threads, plan.counts.meetings), (0, 1));
    f.confirm(plan, false).unwrap();
    assert_eq!(f.db.jobs(true, 10).unwrap().len(), 3);
    fs::write(threads.join("unindexed.json"), "{}").unwrap();
    assert!(f.plan().is_err());
}

#[test]
fn ordinary_model_limits_and_bearer_explanations_survive_the_migration_filter() {
    let mut f = Fixture::new();
    write(
        f.source.join("threads/fixture_thread.json"),
        messages("max_token: 4096\neos_token: 2\nBearer token authentication"),
    );
    write(
        f.source.join(MEETING).join("minutes.json"),
        json!({"raw_md":"Bearer 鉴权方式说明"}),
    );
    let plan = f.plan().unwrap();
    assert_eq!(plan.counts.masked, 1);
    f.confirm(plan, false).unwrap();
    f.db.select(f.db.list("", false).unwrap()[0].id).unwrap();
    assert_eq!(
        f.db.lines[0].body,
        "max_token: 4096\neos_token: 2\nBearer token authentication"
    );
    assert!(f.db.lines[2].body.contains("已隐藏"));
    let jobs = f.db.jobs(true, 3).unwrap();
    let notes = jobs[0].existing(&f.db.meeting_dir().unwrap()).unwrap();
    assert_eq!(fs::read_to_string(notes).unwrap(), "Bearer 鉴权方式说明");
}

#[test]
fn header_only_webm_stays_in_archive_even_if_named_complete() {
    let mut payload = [0u8; 128];
    payload[..4].copy_from_slice(&[0x1a, 0x45, 0xdf, 0xa3]);
    archive_webm(&payload, false);
}

#[test]
#[ignore = "Requires a synthetic WebM+Opus fixture"]
fn synthetic_webm_archive_checks_audio_and_preserves_partial_provenance() {
    let payload = fs::read(std::env::var_os("CMSPARK_SYNTHETIC_WEBM").unwrap()).unwrap();
    archive_webm(&payload, true);
}

fn archive_webm(payload: &[u8], valid: bool) {
    for partial in [false, true] {
        let f = Fixture::new();
        let wav = f.source.join(MEETING).join(RECORDING);
        let name = if partial { "partial.webm" } else { "webm" };
        fs::remove_file(&wav).unwrap();
        fs::write(wav.with_extension(name), payload).unwrap();
        // The archive reader accepts UUID v4 + exact legacy suffix only.
        // Neither a bare name nor an unknown case may enter the job table,
        // even if the bytes happen to be a fully playable Chrome recording.
        for alias in [
            "partial.webm",
            "5ba65d37-91f5-4366-9d95-621cf4042cfa.PARTIAL.WEBM",
        ] {
            fs::write(wav.with_file_name(alias), payload).unwrap();
        }
        let plan = f.plan().unwrap();
        f.confirm(plan, false).unwrap();
        let mut media =
            f.db.jobs(true, 10)
                .unwrap()
                .into_iter()
                .filter(|j| j.kind.media());
        let job = media.next().unwrap();
        assert!(media.next().is_none());
        assert_eq!(job.archive_only(), partial || !valid);
        assert_eq!(
            fs::read(job.existing(&f.db.meeting_dir().unwrap()).unwrap()).unwrap(),
            payload
        );
        let child =
            f.db.start_job(crate::store::jobs::Kind::Transcribe, Some(job.id), "txt");
        assert_eq!(child.is_err(), partial || !valid);
    }
}
#[cfg(windows)]
#[test]
fn pinned_windows_output_refuses_collisions_and_replacement_and_rolls_back_by_handle() {
    let f = Fixture::new();
    let output = Output::open(&f.db).unwrap();
    let dir = f.db.meeting_dir().unwrap();
    let existing = dir.join("prior.txt");
    fs::write(&existing, "prior").unwrap();
    let mut pending = output.text("pending", &f.stop).unwrap();
    assert!(pending.publish("prior.txt").is_err());
    assert_eq!(fs::read_to_string(existing).unwrap(), "prior");
    pending.publish("accepted.txt").unwrap();
    let accepted = dir.join("accepted.txt");
    assert!(fs::rename(&accepted, dir.join("stolen.txt")).is_err());
    assert!(fs::write(&accepted, "other").is_err());
    assert!(fs::rename(&dir, dir.with_file_name("moved")).is_err());
    pending.verify().unwrap();
    drop(pending);
    assert!(!accepted.exists());
}

#[cfg(windows)]
#[test]
fn windows_picker_ignores_devices_network_paths_and_file_streams() {
    for name in [
        "foo:bar",
        "NUL",
        "con.txt",
        "COM1",
        "LPT¹.txt",
        "..",
        "name. ",
        "a/b",
        "a\\b",
    ] {
        assert!(!directory::component(name), "{name}");
    }
    assert!(directory::component(".cmspark-agent"));
    for path in [
        r"\\localhost\share",
        r"\\.\C:\Users",
        r"\\?\UNC\host\share",
        "relative",
    ] {
        assert!(Root::open(Path::new(path)).is_err());
    }
}

#[cfg(unix)]
#[test]
fn sharing_destination_after_preview_refuses_import_before_media_creation() {
    use std::os::unix::fs::PermissionsExt;
    for target in ["", "native.lock", "conversations.sqlite3"] {
        let f = Fixture::new();
        let preview = f.plan().unwrap();
        let root = Path::new(f.db.db.path().unwrap()).parent().unwrap();
        let path = root.join(target);
        let previous = fs::metadata(&path).unwrap().permissions();
        fs::set_permissions(&path, fs::Permissions::from_mode(previous.mode() | 0o040)).unwrap();
        assert!(f.confirm(preview, true).is_err());
        fs::set_permissions(&path, previous).unwrap();
        assert!(!root.join("Meetings").exists());
        f.empty();
    }
}

#[test]
fn groups_keep_incarnations_and_local_edits_and_share_the_chat_transaction() {
    let f = Fixture::new();
    let project = "7959cf2e-b139-4463-8f51-aead04034cea";
    let archive = json!({"format_version":1,"revision":3,"projects":[
        {"id":project,"name":"资料汇总","created_at":AT,"updated_at":AT,"archived_at":null,"creation_name":"old","creation_operation_id":project}
    ],"bindings":[{"thread_id":"fixture_thread","thread_created_at":AT,"project_id":project}]});
    let path = f.source.join("projects.json");
    write(&path, archive.clone());
    let plan = f.plan().unwrap();
    assert_eq!((plan.counts.projects, plan.counts.memberships), (1, 1));
    let mut replacement = archive.clone();
    replacement["bindings"][0]["thread_created_at"] = json!("2022-01-05T00:01:02Z");
    write(&path, replacement);
    assert_eq!(f.plan().unwrap().counts.memberships, 0);
    assert!(f.confirm(plan, false).is_err());
    f.empty();
    write(&path, archive);
    let plan = f.plan().unwrap();
    let local = f.db.project_request(
        &json!({"type":"project.create","user_gesture":true,"name":"资料汇总",
        "operation_id":project,"expected_revision":0}),
        |_| false,
    );
    assert_eq!(local["revision"], 1);
    assert!(f.confirm(plan, false).is_err());
    f.empty();
    f.db.db.execute_batch("CREATE TRIGGER reject_group BEFORE INSERT ON project_bindings BEGIN SELECT RAISE(ABORT,'stop'); END;").unwrap();
    assert!(f.confirm(f.plan().unwrap(), false).is_err());
    f.empty();
    f.db.db.execute_batch("DROP TRIGGER reject_group;").unwrap();
    f.confirm(f.plan().unwrap(), false).unwrap();
    let groups =
        f.db.project_request(&json!({"type":"project.list"}), |_| false);
    assert_eq!(groups["projects"].as_array().unwrap().len(), 2);
    let thread = &f.db.host_list(&json!({})).unwrap()["threads"][0];
    assert_eq!(thread["project_id"], groups["projects"][1]["id"]);
    assert_ne!(thread["project_id"], project);
    assert_ne!(thread["project_id"], local["project"]["id"]);
    let moved=f.db.project_request(&json!({"type":"thread.project.set","user_gesture":true,"thread_id":thread["id"],
        "operation_id":uuid::Uuid::new_v4().to_string(),"expected_revision":groups["revision"],"project_id":null}),|_|false);
    assert_eq!(moved["type"], "project.changed");
    let repeated = f.plan().unwrap();
    assert_eq!(
        (repeated.counts.projects, repeated.counts.memberships),
        (0, 0)
    );
    f.confirm(repeated, false).unwrap();
    assert!(f.db.host_list(&json!({})).unwrap()["threads"][0]["project_id"].is_null());
}

#[test]
fn original_speech_and_corrections_keep_their_labels_media_and_minutes_separate() {
    let f = Fixture::new();
    let path = f.source.join(MEETING).join("original-transcript.json");
    write(
        &path,
        json!([{"text":"周四发布","source":"stt","speaker":"甲","t0":0.125,"t1":0.5},
        {"text":"password=private raw fixture","speaker":"sensitive"}]),
    );
    let before = fs::read(&path).unwrap();
    let preview = f.plan().unwrap();
    assert_eq!(
        (
            preview.counts.transcripts,
            preview.counts.originals,
            preview.counts.masked
        ),
        (2, 1, 2)
    );
    f.confirm(preview, false).unwrap();
    let jobs = f.db.jobs(true, 10).unwrap();
    assert_eq!(jobs.len(), 4);
    let (notes, edit, raw, recording) = (&jobs[0], &jobs[1], &jobs[2], &jobs[3]);
    assert_eq!(notes.parent, Some(edit.id));
    assert_eq!(raw.parent, Some(recording.id));
    assert_eq!(edit.parent, Some(recording.id));
    assert!(raw.detail.contains("识别原稿"));
    let previous: u64 =
        f.db.db
            .query_row(
                "SELECT previous FROM speaker_reviews WHERE job=?",
                [edit.id],
                |r| r.get(0),
            )
            .unwrap();
    assert_eq!(previous, raw.id);
    let dir = f.db.meeting_dir().unwrap();
    let body = fs::read_to_string(raw.existing(&dir).unwrap()).unwrap();
    assert!(body.contains("[00:00:00.125–00:00:00.500] 甲：周四发布"));
    assert!(!body.contains("private raw fixture"));
    assert!(
        fs::read_to_string(edit.existing(&dir).unwrap())
            .unwrap()
            .contains("本周五发布")
    );
    assert_eq!(fs::read(&path).unwrap(), before);
    assert_eq!(f.plan().unwrap().counts.meetings, 0);
    #[cfg(all(target_os = "macos", feature = "native-runtime"))]
    {
        let worker = f.db.archive_handle().unwrap();
        let restored = worker.load(raw.id, &f.stop).unwrap();
        assert_eq!(restored.related.len(), 3);
        assert_eq!(restored.rows[0].speaker, "甲");
        assert_eq!(restored.audio, Some(recording.id));
        let track = worker.replay(&restored, 0, &f.stop).unwrap();
        assert_eq!(track.frames, 6000);
    }
}

#[test]
fn older_import_can_add_only_the_missing_original_and_never_overwrite_a_local_copy() {
    let f = Fixture::new();
    f.confirm(f.plan().unwrap(), false).unwrap();
    let previous = f.db.jobs(true, 10).unwrap();
    let dir = f.db.meeting_dir().unwrap();
    let current = previous[1].existing(&dir).unwrap();
    let untouched = fs::read(&current).unwrap();
    let path = f.source.join(MEETING).join("original-transcript.json");
    write(&path, json!([{"text":"旧原稿","source":"stt"}]));
    let preview = f.plan().unwrap();
    assert_eq!(
        (
            preview.counts.meetings,
            preview.counts.transcripts,
            preview.counts.originals,
            preview.counts.recordings,
            preview.counts.minutes
        ),
        (1, 1, 1, 0, 0)
    );
    f.confirm(preview, false).unwrap();
    let jobs = f.db.jobs(true, 10).unwrap();
    assert_eq!(jobs.len(), 4);
    assert_eq!(jobs[0].parent, Some(previous[2].id));
    let family:i64=f.db.db.query_row("SELECT count(*) FROM archive_assets WHERE origin=(SELECT origin FROM archive_assets WHERE job=?)",[jobs[0].id],|r|r.get(0)).unwrap();
    assert_eq!(family, 4);
    assert_eq!(fs::read(current).unwrap(), untouched);
    assert_eq!(f.plan().unwrap().counts.meetings, 0);
    write(&path, json!([{"text":"试图覆盖已导入原稿","source":"stt"}]));
    let conflict = f.plan().unwrap();
    assert_eq!(
        (conflict.counts.conflicts, conflict.counts.meetings),
        (1, 0)
    );
    assert!(
        fs::read_to_string(jobs[0].existing(&dir).unwrap())
            .unwrap()
            .contains("旧原稿")
    );
}

#[test]
fn identical_raw_copy_is_not_duplicated_and_newly_changed_or_malformed_raw_text_is_rejected() {
    let f = Fixture::new();
    let dir = f.source.join(MEETING);
    let raw = dir.join("original-transcript.json");
    fs::copy(dir.join("transcript.json"), &raw).unwrap();
    let preview = f.plan().unwrap();
    assert_eq!(
        (preview.counts.transcripts, preview.counts.originals),
        (1, 0)
    );
    write(&raw, json!([{"text":"changed"}]));
    assert!(f.confirm(preview, false).is_err());
    f.empty();
    write(&raw, json!([{"text":"invalid","t0":1,"t1":0}]));
    assert!(f.plan().is_err());
    f.empty();
    fs::remove_file(&raw).unwrap();
    fs::hard_link(dir.join("transcript.json"), raw).unwrap();
    assert!(f.plan().is_err());
    f.empty();
}

fn visual_row() -> Value {
    json!({"meetingId":"mtg_10c22d9da06de783","recordingId":"recording_1","frameId":"frame_1",
        "timeMs":127805,"sha256":"a".repeat(64),"width":1280,"height":720,"mime":"image/png",
        "status":"completed","analyzedAt":AT,"model":"sensitive-model","profileId":"sensitive-profile",
        "endpoint":"https://fixture.invalid/private","recognizedText":"发布排期","description":"两列日期",
        "uncertainties":["password=private-value"]})
}
#[test]
fn visuals_are_read_only_linked_and_digest_checked_even_when_supplemented() {
    for existing in [false, true] {
        let f = Fixture::new();
        if existing {
            f.confirm(f.plan().unwrap(), false).unwrap();
        }
        let source = f.source.join(MEETING).join("visual-evidence.json");
        write(&source, json!([visual_row()]));
        let before = fs::read(&source).unwrap();
        let plan = f.plan().unwrap();
        assert_eq!(plan.counts.visual_frames, 1);
        assert_eq!(plan.counts.meetings, 1);
        f.confirm(plan, false).unwrap();
        assert_eq!(fs::read(&source).unwrap(), before);
        let jobs = f.db.jobs(true, 20).unwrap();
        assert_eq!(jobs.len(), 4);
        let visual = &jobs[0];
        assert_eq!(visual.kind, Kind::Visual);
        assert_eq!(visual.parent, Some(jobs[2].id));
        assert!(!visual.shareable_text());
        assert!(!visual.can_transcribe());
        let text = f.db.visual_text(visual.id, &f.stop).unwrap();
        assert!(
            text.contains("00:02:07.805") && text.contains("发布排期") && text.contains("两列日期")
        );
        for banned in [
            "fixture.invalid",
            "sensitive-profile",
            "sensitive-model",
            "private-value",
        ] {
            assert!(!text.contains(banned))
        }
        #[cfg(target_os = "macos")]
        {
            let worker = f.db.archive_handle().unwrap();
            let doc = worker.load(visual.id, &f.stop).unwrap();
            assert!(doc.rows.is_empty());
            assert_eq!(doc.page(0), Some(text.as_str()));
        }
        assert_eq!(f.db.plan_archive(visual.id, false).unwrap().len(), 4);
        assert_eq!(f.plan().unwrap().counts.visual_frames, 0);
        let mut changed = visual_row();
        changed["description"] = json!("replacement");
        write(&source, json!([changed]));
        assert_eq!(f.plan().unwrap().counts.conflicts, 1);
        let output = visual.existing(&f.db.meeting_dir().unwrap()).unwrap();
        fs::write(output, text.replace("发布排期", "原文改变")).unwrap();
        assert!(f.db.visual_text(visual.id, &f.stop).is_err());
    }
}
#[test]
fn corrupt_and_foreign_visual_evidence_stays_in_place_and_cannot_be_swapped_after_preview() {
    let f = Fixture::new();
    let file = f.source.join(MEETING).join("visual-evidence.json");
    let mut other = visual_row();
    other["meetingId"] = json!("elsewhere");
    for body in [
        vec![0xff, 0],
        serde_json::to_vec(&json!([other])).unwrap(),
        serde_json::to_vec(&json!([visual_row(), visual_row()])).unwrap(),
    ] {
        fs::write(&file, &body).unwrap();
        let plan = f.plan().unwrap();
        assert_eq!(plan.counts.damaged_visuals, 1);
        assert_eq!(plan.counts.visual_frames, 0);
        assert_eq!(fs::read(&file).unwrap(), body);
        write(&file, json!([visual_row()]));
        assert!(f.confirm(plan, false).is_err());
        f.empty();
    }
    fs::write(&file, b"broken").unwrap();
    f.confirm(f.plan().unwrap(), false).unwrap();
    assert_eq!(fs::read(&file).unwrap(), b"broken");
    assert_eq!(f.db.jobs(true, 20).unwrap().len(), 3);
    write(&file, json!([visual_row()]));
    assert_eq!(f.plan().unwrap().counts.visual_frames, 1);
    fs::hard_link(&file, f.source.join("unexpected")).unwrap();
    assert!(f.plan().is_err());
}

#[test]
fn truncated_visuals_are_opt_in_and_cannot_block_a_later_complete_import() {
    let f = Fixture::new();
    let source = f.source.join(MEETING).join("visual-evidence.json");
    let partial = format!("[{}, {{\"frameId\":\"incomplete", visual_row());
    fs::write(&source, &partial).unwrap();
    let preview = f.plan().unwrap();
    assert_eq!(preview.counts.recoverable_frames, 1);
    assert!(!preview.include_recovered);
    f.confirm(preview, false).unwrap();
    assert_eq!(f.db.jobs(true, 20).unwrap().len(), 3);
    let mut preview = f.plan().unwrap();
    assert_eq!(preview.counts.meetings, 0);
    assert_eq!(preview.counts.recoverable_meetings, 1);
    preview.include_recovered = true;
    fs::write(&source, format!("{partial}X")).unwrap();
    assert!(f.confirm(preview, false).is_err());
    fs::write(&source, &partial).unwrap();
    let mut preview = f.plan().unwrap();
    preview.include_recovered = true;
    f.confirm(preview, false).unwrap();
    assert_eq!(fs::read_to_string(&source).unwrap(), partial);
    let restored = f.db.jobs(true, 20).unwrap()[0].clone();
    let text = f.db.visual_text(restored.id, &f.stop).unwrap();
    assert!(restored.detail.contains("部分恢复"));
    assert!(text.contains("发布排期") && text.contains(&hash(partial.as_bytes())));
    assert!(!text.contains("incomplete") && !text.contains("private-value"));
    assert_eq!(f.plan().unwrap().counts.recoverable_frames, 0);
    let mut second = visual_row();
    second["frameId"] = json!("repaired");
    write(&source, json!([visual_row(), second]));
    let complete = f.plan().unwrap();
    assert_eq!(complete.counts.visual_frames, 2);
    f.confirm(complete, false).unwrap();
    let jobs = f.db.jobs(true, 20).unwrap();
    assert_eq!(jobs.len(), 5);
    assert_eq!(f.db.plan_archive(restored.id, false).unwrap().len(), 5);
    assert_eq!(f.db.visual_text(restored.id, &f.stop).unwrap(), text);
    assert!(
        !f.db
            .visual_text(jobs[0].id, &f.stop)
            .unwrap()
            .contains("部分恢复")
    );
}

#[test]
fn malformed_or_foreign_rows_never_become_recovery_candidates() {
    let f = Fixture::new();
    let file = f.source.join(MEETING).join("visual-evidence.json");
    let mut foreign = visual_row();
    foreign["meetingId"] = json!("foreign1");
    for tail in [
        format!(",{foreign}"),
        format!(",{}", visual_row()),
        String::from(",]"),
        String::from("]garbage"),
        String::from(", ["),
        String::from(", {\"frameId\":false}"),
    ] {
        fs::write(&file, format!("[{}{tail}", visual_row())).unwrap();
        let counts = f.plan().unwrap().counts;
        assert_eq!(counts.damaged_visuals, 1);
        assert_eq!((counts.visual_frames, counts.recoverable_frames), (0, 0));
    }
}

#[test]
fn purge_of_archived_copies_removes_only_their_receipts_and_allows_explicit_reimport() {
    let f = Fixture::new();
    let source = f.source.join(MEETING);
    let recording = fs::read(source.join(RECORDING)).unwrap();
    f.confirm(f.plan().unwrap(), false).unwrap();
    write(source.join("visual-evidence.json"), json!([visual_row()]));
    f.confirm(f.plan().unwrap(), false).unwrap();
    let db = f.db.meeting_worker().unwrap();
    let id = db.jobs(true, 1).unwrap()[0].id;
    let dir = db.meeting_dir().unwrap();
    let unrelated = dir.join(format!("{}.txt", uuid::Uuid::new_v4()));
    fs::write(&unrelated, "unrelated").unwrap();
    assert!(db.plan_purge(id, &f.stop).is_err());
    db.move_archive(&db.plan_archive(id, false).unwrap(), &f.stop)
        .unwrap();
    let plan = db.plan_purge(id, &f.stop).unwrap();
    assert!(plan.detail().contains("共 4 项"));
    assert!(db.purge_meeting(&plan, &AtomicBool::new(true)).is_err());
    assert_eq!(db.jobs_view(true, 10, true).unwrap().len(), 4);
    assert_eq!(db.purge_meeting(&plan, &f.stop).unwrap(), 4);
    assert!(db.purge_meeting(&plan, &f.stop).is_err());
    assert!(db.jobs_view(true, 10, true).unwrap().is_empty());
    assert!(db.jobs(true, 10).unwrap().is_empty());
    assert_eq!(fs::read_dir(dir).unwrap().count(), 1);
    assert_eq!(fs::read_to_string(unrelated).unwrap(), "unrelated");
    assert_eq!(fs::read(source.join(RECORDING)).unwrap(), recording);
    let plan = f.plan().unwrap();
    assert_eq!(plan.counts.threads, 0);
    assert_eq!((plan.counts.recordings, plan.counts.visual_frames), (1, 1));
    f.confirm(plan, false).unwrap();
    assert_eq!(f.db.jobs(true, 10).unwrap().len(), 4);
}

#[test]
fn passive_settings_require_a_separate_choice_and_do_not_replace_saved_values() {
    let f = Fixture::new();
    let cfg = f.source.join("config.json");
    let source = json!({"summoner":{"conversation_font_size":"large","send_shortcut":"Cmd+Enter","enabled":true,"resume_idle_minutes":30},
        "llm":{"base_url":"https://private.example/","api_key":"fixture-secret","max_tokens":2345},
        "file_upload":{"max_file_size":2*1024*1024,"max_file_tokens":3456,"enable_vision_analysis":true},
        "thread_digest":{"enabled":true,"max_per_day":6,"on_idle_hours":8},
        "trusted_domains":["private.example"],"auto_approve_dangerous":true});
    write(&cfg, source.clone());
    let draft = f.plan().unwrap();
    assert!(draft.counts.preferences.available());
    assert!(!draft.include_preferences);
    assert!(!draft.counts.preferences.summary().contains("private"));
    f.confirm(draft, true).unwrap();
    assert!(f.db.get("host_data").unwrap().is_none());
    let mut stale = f.plan().unwrap();
    stale.include_preferences = true;
    f.db.set("send_shortcut", "Enter").unwrap();
    assert!(f.confirm(stale, false).is_err());
    assert!(f.db.get("chat_output_limit").unwrap().is_none());
    let mut changed = f.plan().unwrap();
    changed.include_preferences = true;
    write(&cfg, json!({"llm":{"max_tokens":123}}));
    assert!(f.confirm(changed, false).is_err());
    write(&cfg, source);
    let before = f.db.host_config(&json!({"type":"config.get"})).response;
    assert_eq!(f.db.quick_idle(), 10);
    let mut accepted = f.plan().unwrap();
    accepted.include_preferences = true;
    f.confirm(accepted, false).unwrap();
    let now = f.db.imported_config().unwrap();
    assert_eq!(f.db.quick_idle(), 30);
    assert_eq!(now["summoner"]["conversation_font_size"], "large");
    assert_eq!(now["summoner"]["send_shortcut"], "Enter");
    assert_eq!(now["llm"]["max_tokens"], 2345);
    assert_eq!(now["thread_digest"]["enabled"], false);
    assert_eq!(now["thread_digest"]["max_per_day"], 6);
    assert_eq!(now["file_upload"]["enable_vision_analysis"], false);
    assert_eq!(now["file_upload"]["max_file_tokens"], 3456);
    assert!(!now.to_string().contains("private.example"));
    assert!(!now.to_string().contains("fixture-secret"));
    assert_eq!(
        f.db.host_config(
            &json!({"type":"config.set","config_revision":before["config_revision"],
        "config":{"summoner":{"conversation_font_size":"small"}}})
        )
        .response["type"],
        "config.conflict"
    );
    assert!(!f.plan().unwrap().counts.preferences.available());
}
#[test]
#[cfg(target_os = "macos")]
fn quick_hotkey_import_only_offers_a_known_inactive_suggestion() {
    use crate::menu::hotkey::{HINT, PREF};
    let f = Fixture::new();
    let source = f.source.join("config.json");
    for raw in ["cmd+space", "alt+space", "ctrl+shift+space", "ctrl+alt+d"] {
        write(&source, json!({"summoner":{"hotkey":raw}}));
        assert!(!f.plan().unwrap().counts.preferences.available());
    }
    write(
        &source,
        json!({"summoner":{"hotkey":"ctrl+alt+k"},"quick_chat_hotkey":"ctrl+alt+c"}),
    );
    let plan = f.plan().unwrap();
    assert!(!plan.include_preferences);
    assert!(plan.counts.preferences.summary().contains("⌃⌥K（未启用）"));
    f.confirm(plan, false).unwrap();
    assert!(f.db.get(HINT).unwrap().is_none());
    let mut selected = f.plan().unwrap();
    selected.include_preferences = true;
    f.confirm(selected, false).unwrap();
    assert_eq!(f.db.get(HINT).unwrap().as_deref(), Some("ctrl+alt+k"));
    assert!(f.db.get(PREF).unwrap().is_none());
    assert!(!f.plan().unwrap().counts.preferences.available());

    let other = Fixture::new();
    write(
        other.source.join("config.json"),
        json!({"summoner":{"hotkey":"ctrl+alt+c"}}),
    );
    let mut stale = other.plan().unwrap();
    stale.include_preferences = true;
    other.db.set(PREF, "off").unwrap();
    assert!(other.confirm(stale, false).is_err());
    assert!(!other.plan().unwrap().counts.preferences.available());
    assert!(other.db.get(HINT).unwrap().is_none());
}

#[test]
fn mini_visibility_is_opt_in_independent_of_general_preferences_and_respects_local_changes() {
    let f = Fixture::new();
    let marker = f.source.join("mini-hidden");
    write(
        f.source.join("config.json"),
        json!({
            "summoner": { "conversation_font_size":"large" },
            "mini_visible": false, "enable_tools": true, "background_on_close": "0"
        }),
    );
    let mut plan = f.plan().unwrap();
    assert_eq!(plan.counts.preferences.mini_visible, Some(true));
    assert!(!plan.include_mini);
    plan.include_preferences = true;
    let imported = f.confirm(plan, false).unwrap();
    assert_eq!(imported.preferences.mini_visible, None);
    assert!(f.db.get("mini_visible").unwrap().is_none());
    assert!(f.db.get("background_on_close").unwrap().is_none());
    assert_eq!(
        f.db.get("conversation_font_size").unwrap().as_deref(),
        Some("large")
    );

    let mut stale = f.plan().unwrap();
    stale.include_mini = true;
    fs::write(&marker, []).unwrap();
    assert!(f.confirm(stale, false).is_err());
    let mut hidden = f.plan().unwrap();
    assert_eq!(hidden.counts.preferences.mini_visible, Some(false));
    hidden.include_mini = true;
    f.db.set("mini_visible", "1").unwrap();
    assert!(f.confirm(hidden, false).is_err());
    assert_eq!(f.db.get("mini_visible").unwrap().as_deref(), Some("1"));
    assert_eq!(f.plan().unwrap().counts.preferences.mini_visible, None);
}

#[test]
fn mini_marker_is_sealed_and_can_restore_without_the_configuration_file() {
    let f = Fixture::new();
    fs::remove_file(f.source.join("config.json")).unwrap();
    assert_eq!(f.plan().unwrap().counts.preferences.mini_visible, None);
    let marker = f.source.join("mini-hidden");
    fs::write(&marker, []).unwrap();
    let mut plan = f.plan().unwrap();
    assert_eq!(plan.counts.preferences.mini_visible, Some(false));
    plan.include_mini = true;
    fs::rename(&marker, f.source.join("retired")).unwrap();
    fs::write(&marker, []).unwrap();
    assert!(f.confirm(plan, false).is_err());
    f.empty();
    assert!(f.db.get("mini_visible").unwrap().is_none());

    let mut plan = f.plan().unwrap();
    plan.include_mini = true;
    let imported = f.confirm(plan, false).unwrap();
    assert_eq!(imported.preferences.mini_visible, Some(false));
    assert_eq!(f.db.get("mini_visible").unwrap().as_deref(), Some("0"));
    assert_eq!(f.plan().unwrap().counts.preferences.mini_visible, None);
    assert_eq!(fs::metadata(&marker).unwrap().len(), 0);
}

#[test]
fn mini_marker_rejects_links_non_files_and_nonempty_content() {
    let f = Fixture::new();
    let marker = f.source.join("mini-hidden");
    fs::create_dir(&marker).unwrap();
    assert!(f.plan().is_err());
    fs::remove_dir(&marker).unwrap();
    let other = f._temp.path().join("other");
    fs::write(&other, []).unwrap();
    #[cfg(unix)]
    {
        symlink(&other, &marker).unwrap();
        assert!(f.plan().is_err());
        fs::remove_file(&marker).unwrap();
    }
    fs::hard_link(&other, &marker).unwrap();
    assert!(f.plan().is_err());
    fs::remove_file(&marker).unwrap();
    fs::write(&marker, b"unexpected content").unwrap();
    assert!(f.plan().is_err());
    assert!(f.db.get("mini_visible").unwrap().is_none());
    f.empty();
}

#[test]
fn unsafe_or_malformed_archive_settings_never_become_defaults() {
    let f = Fixture::new();
    write(
        f.source.join("config.json"),
        json!({"llm":{"max_tokens":393217},
        "summoner":{"send_shortcut":"Cmd+X","conversation_font_size":"<b>"},
        "file_upload":{"max_file_size":400000000,"max_file_tokens":0,"enable_vision_analysis":true},
        "thread_digest":{"enabled":true,"max_per_day":101}}),
    );
    assert!(!f.plan().unwrap().counts.preferences.available());
}

mod dialog;
mod history;
mod ownership;
