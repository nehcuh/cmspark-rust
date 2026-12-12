use super::*;
use crate::store::jobs::Kind;
use serde_json::{Value, json};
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
        symlink(source.join("config.json"), meeting.join("audio")).unwrap();
        symlink(source.join("config.json"), meeting.join("reference.json")).unwrap();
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
    assert_eq!(
        (before.ino(), before.mtime_nsec()),
        (after.ino(), after.mtime_nsec())
    );
    let rows = f.db.list("发布", false).unwrap();
    let id = rows[0].id;
    let related:i64=f.db.db.query_row("SELECT count(*) FROM archive_assets a
        JOIN archive_imports m ON a.origin=m.origin JOIN archive_imports t ON t.origin=m.source_thread WHERE t.thread=?",[id],|r|r.get(0)).unwrap();
    assert_eq!(related, 3);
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
    symlink(f.source.join("config.json"), &history).unwrap();
    assert!(f.plan().is_err());
    fs::remove_file(&history).unwrap();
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
