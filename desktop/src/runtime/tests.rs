use super::*;
use crate::inference::tests::serve;
use serde_json::{Value, json};
use std::fs;
#[cfg(unix)]
use std::os::unix::fs::{PermissionsExt, symlink};
use std::{sync::mpsc, time::Duration};
use tempfile::TempDir;
mod segmented_minutes;

const TRANSCRIPT: &str =
    "[00:00:00.000–00:00:01.200] 周一检查\n[00:00:01.200–00:00:02.300] 周五交付\n";

#[test]
fn reject_unfinished_webm_before_import_renames_the_file() {
    for name in ["partial.webm", "meeting.PARTIAL.WEBM", "PARTIAL.WebM"] {
        assert!(Request::Import(name.into()).spec().is_err());
    }
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        let unreadable = std::ffi::OsStr::from_bytes(b"\xff.partial.webm");
        assert!(Request::Import(unreadable.into()).spec().is_err());
    }
    assert_eq!(
        Request::Import("complete.webm".into()).spec().unwrap().2,
        "webm"
    );
}

struct Fixture {
    runtime: Runtime,
    db: Store,
    _root: TempDir,
    tx: async_channel::Sender<Event>,
    rx: async_channel::Receiver<Event>,
}

impl Fixture {
    fn new() -> Self {
        let root = crate::store::private_test_dir();
        let db = Store::open(root.path()).unwrap();
        let (tx, rx) = async_channel::unbounded();
        Self {
            runtime: Runtime::default(),
            db,
            _root: root,
            tx,
            rx,
        }
    }

    fn start(&mut self, request: Request) -> u64 {
        self.runtime.submit(&self.db, &self.tx, request).unwrap();
        let run = &self.runtime.running()[0];
        assert!(self.db.job(run.id).unwrap().active());
        run.id
    }

    fn receive(&self) -> Update {
        let deadline = if self.runtime.running()[0].kind == Kind::Transcribe {
            120
        } else {
            5
        };
        let event = tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()
            .unwrap()
            .block_on(async {
                tokio::time::timeout(Duration::from_secs(deadline), self.rx.recv())
                    .await
                    .expect("worker did not send a terminal event")
                    .unwrap()
            });
        let Event::Work(update) = event else {
            panic!("unexpected unrelated event")
        };
        *update
    }

    fn finish(&mut self) -> Job {
        let update = self.receive();
        let job = self.runtime.apply(&self.db, update).unwrap().unwrap();
        assert!(!self.runtime.busy(Service::Meeting));
        assert_eq!(self.db.job(job.id).unwrap().state, job.state);
        job
    }
}

impl Fixture {
    fn path(&self, job: &Job) -> PathBuf {
        job.path(&self.db.meeting_dir().unwrap()).unwrap()
    }

    fn wav(&self) -> PathBuf {
        // One second of generated 16 kHz mono PCM, no microphone access.
        let path = self._root.path().join("input.WAV");
        let mut bytes = b"RIFF\x24\x7d\0\0WAVEfmt \x10\0\0\0\x01\0\x01\0\x80\x3e\0\0\0\x7d\0\0\x02\0\x10\0data\0\x7d\0\0".to_vec();
        for frame in 0..16000 {
            let amplitude: i16 = if frame % 80 < 40 { 4096 } else { -4096 };
            bytes.extend(amplitude.to_le_bytes());
        }
        fs::write(&path, bytes).unwrap();
        path
    }

    fn transcript(&mut self) -> Job {
        self.start(Request::Import(self.wav()));
        let media = self.finish();
        assert!(media.saved());
        // CI never discovers or loads model weights. Feed a known transcript
        // at the journal boundary and exercise the real minutes worker.
        let job = self
            .db
            .start_job_with_taints(
                Kind::Transcribe,
                Some(media.id),
                "txt",
                &crate::store::taints::TaintSet::singleton(
                    crate::store::taints::TaintClass::PrivateLocal,
                ),
            )
            .unwrap();
        write_text(&self.path(&job), TRANSCRIPT, &AtomicBool::new(false)).unwrap();
        assert!(self.db.finish_job(job.id, "done", "").unwrap());
        self.db.job(job.id).unwrap()
    }

    fn minutes(&mut self, parent: u64, line: usize, quote: &str) -> Job {
        let quote = quote.to_owned();
        let text = fs::read_to_string(self.path(&self.db.job(parent).unwrap())).unwrap();
        let (sent, received) = mpsc::channel();
        let (endpoint, server) = serve(move |stream, headers, body| {
            assert!(headers.starts_with("POST /v1/chat/completions HTTP/1.1"));
            assert!(!headers.to_ascii_lowercase().contains("authorization:"));
            let request: Value = serde_json::from_slice(&body).unwrap();
            let rows: Value =
                serde_json::from_str(request["messages"][1]["content"].as_str().unwrap()).unwrap();
            assert_eq!(rows.as_object().unwrap().len(), 1);
            assert_eq!(rows["transcript"][line - 1]["line"], line);
            assert_eq!(
                rows["transcript"][line - 1]["text"],
                text.lines().nth(line - 1).unwrap()
            );
            let notes = json!({"items":[{"point":"会议要点","line":line,"quote":quote}]});
            let delta = json!({"choices":[{"delta":{"content":notes.to_string()}}]});
            write!(stream, "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n\r\ndata: {delta}\n\ndata: [DONE]\n\n").unwrap();
            sent.send(()).unwrap();
        });
        let reviewed = MinutesSource::read(&self.path(&self.db.job(parent).unwrap())).unwrap();
        self.start(Request::Minutes(parent, model(endpoint), reviewed));
        let item = self.finish();
        assert_eq!(item.parent, Some(parent));
        received
            .recv_timeout(Duration::from_secs(3))
            .expect("model response was never sent");
        server.join().unwrap();
        item
    }
}

fn model(endpoint: String) -> Model {
    Model {
        endpoint: crate::inference::Endpoint::local(&endpoint, "").unwrap(),
        name: "loopback-fixture".into(),
        usage: false,
    }
}

#[test]
fn import_is_exclusive_and_late_stop_or_old_events_cannot_lose_a_saved_file() {
    let mut f = Fixture::new();
    assert!(Store::open(f._root.path()).is_err());
    let input = f.wav();
    let id = f.start(Request::Import(input.clone()));
    assert!(
        f.runtime
            .submit(&f.db, &f.tx, Request::Import(input.clone()))
            .is_err()
    );
    assert_eq!(f.db.jobs(true, 5).unwrap().len(), 1);
    let terminal = f.receive();
    f.runtime.stop(id);
    let media = f.runtime.apply(&f.db, terminal).unwrap().unwrap();
    assert!(media.saved());
    let path = f.path(&media);
    assert_ne!(input, path);
    assert_eq!(fs::read(&path).unwrap(), fs::read(input).unwrap());
    #[cfg(unix)]
    assert_eq!(path.metadata().unwrap().permissions().mode() & 0o077, 0);
    #[cfg(windows)]
    crate::store::migrate::verify_private(&File::open(path.clone()).unwrap()).unwrap();
    let missing = f._root.path().join("nonexistent.bin");
    let next = f.start(Request::Transcribe(id, missing));
    f.runtime.stop(id);
    #[cfg(target_os = "macos")]
    assert!(f.runtime.apply(&f.db, Update::Ready(id)).unwrap().is_none());
    let stale = Update::Finished {
        id,
        browser: None,
        result: Err("stale".into()),
    };
    assert!(f.runtime.apply(&f.db, stale).unwrap().is_none());
    let run = &f.runtime.running()[0];
    assert_eq!(run.id, next);
    assert!(!run.stopping() && run.ready.is_none());
    let failed = f.finish();
    assert_eq!(failed.state, "error");
    assert!(failed.detail.contains("Whisper"), "{}", failed.detail);
    assert!(!f.path(&failed).exists());
    assert!(path.is_file() && f.db.job(id).unwrap().saved());
}

#[test]
fn early_stop_does_not_hide_a_recording_that_needs_review() {
    for (kind, ext) in [
        (Kind::Microphone, "wav"),
        #[cfg(target_os = "macos")]
        (Kind::Screen, "mp4"),
    ] {
        for (message, expected) in [
            (crate::meeting::CANCELLED, "stopped"),
            ("可能有录制残片", "error"),
        ] {
            let mut f = Fixture::new();
            let id = f.db.start_job(kind, None, ext).unwrap().id;
            f.runtime.runs.push(Running {
                id,
                kind,
                parent: None,
                ready: None,
                stop: Arc::new(AtomicBool::new(true)),
                uses_model: false,
                revocation: f.db.receiver_revocation_watch(),
                worker: None,
            });
            let job = f
                .runtime
                .apply(
                    &f.db,
                    Update::Finished {
                        id,
                        browser: None,
                        result: Err(message.into()),
                    },
                )
                .unwrap()
                .unwrap();
            assert_eq!(job.state, expected);
            #[cfg(not(target_os = "macos"))]
            assert_eq!(f.runtime.mic_retry, expected == "error");
            if expected == "error" {
                assert_eq!(f.runtime.media_status, message);
                assert!(!job.detail.contains(message));
            }
        }
    }
}

#[test]
fn invalid_imports_never_publish_a_copy_or_leave_a_temporary_file() {
    let mut f = Fixture::new();
    let input = f.wav();
    let wrong = input.with_extension("exe");
    assert!(
        f.runtime
            .submit(&f.db, &f.tx, Request::Import(wrong))
            .is_err()
    );
    assert!(f.db.jobs(true, 5).unwrap().is_empty());
    let link = input.with_file_name("link.wav");
    #[cfg(unix)]
    symlink(&input, &link).unwrap();
    #[cfg(windows)]
    fs::hard_link(&input, &link).unwrap();
    let bad = input.with_extension("mp4");
    fs::copy(&input, &bad).unwrap();
    let webm = input.with_file_name("broken.webm");
    fs::write(&webm, [0x1a, 0x45, 0xdf, 0xa3, 0, 1, 2, 3, 0, 0, 0, 0]).unwrap();
    let truncated = input.with_file_name("broken.wav");
    fs::write(&truncated, b"RIFF").unwrap();
    #[cfg(not(target_os = "macos"))]
    assert!(Request::Import(bad).spec().is_err());
    for invalid in [
        link,
        #[cfg(target_os = "macos")]
        bad,
        truncated,
        webm,
    ] {
        f.start(Request::Import(invalid));
        let job = f.finish();
        assert_eq!(job.state, "error");
        assert!(!f.path(&job).exists());
    }
    assert_eq!(
        fs::read_dir(f.db.meeting_dir().unwrap()).unwrap().count(),
        0
    );
    assert!(input.is_file());
}

// Finder hides ~/Library on a regular Mac. Running under the usual visible
// temporary test directory misses this private-store read failure.
#[cfg(target_os = "macos")]
#[test]
fn minutes_from_private_store_under_finder_hidden_library() {
    use crate::library::directory::{Root, selected};
    use std::{os::fd::AsRawFd, process::Command};
    const CHILD: &str = "CMSPARK_TEST_HIDDEN_LIBRARY_HOME";
    let Some(home) = std::env::var_os(CHILD) else {
        let root = crate::store::private_test_dir();
        let home = root.path().canonicalize().unwrap();
        let library = home.join("Library");
        fs::create_dir(&library).unwrap();
        let dir = File::open(&library).unwrap();
        // SAFETY: only change the Finder flag on this disposable directory.
        assert_eq!(
            unsafe { libc::fchflags(dir.as_raw_fd(), libc::UF_HIDDEN) },
            0
        );
        let thread = std::thread::current();
        let name = thread.name().unwrap();
        let output = Command::new(std::env::current_exe().unwrap())
            .env(CHILD, &home)
            .env("HOME", &home)
            .args(["--exact", name, "--color=never"])
            .output()
            .unwrap();
        let log = String::from_utf8_lossy(&output.stdout);
        assert!(
            output.status.success() && log.contains("test result: ok. 1 passed;"),
            "{log} {}",
            String::from_utf8_lossy(&output.stderr)
        );
        return;
    };
    let home = PathBuf::from(home);
    assert!(
        home.file_name()
            .unwrap()
            .to_string_lossy()
            .starts_with("cmspark-private-")
    );
    let base = crate::data_path(|k| std::env::var_os(k).map(PathBuf::from)).unwrap();
    assert_eq!(
        base,
        home.join("Library/Application Support/CMspark Native")
    );
    assert!(!base.exists(), "expected an unused, isolated store");
    let mut f = Fixture {
        db: Store::open(&base).unwrap(),
        ..Fixture::new()
    };
    let transcript = f.transcript();
    let path = f.path(&transcript);
    let dir = path.parent().unwrap();
    assert!(Root::open(dir).is_err());
    assert!(selected(&path, false).is_err());
    assert_eq!(MinutesSource::read(&path).unwrap().count, 1);
    let notes = f.minutes(transcript.id, 2, "周五交付");
    assert!(notes.saved(), "{}", notes.detail);
    assert!(
        fs::read_to_string(f.path(&notes))
            .unwrap()
            .contains("周五交付")
    );
    assert!(f.db.weight_path("ggml-medium.bin").is_ok());
    let foreign = home.join("Library/Application Support/Other/Meetings");
    fs::create_dir_all(&foreign).unwrap();
    let other = foreign.join("same.txt");
    fs::copy(&path, &other).unwrap();
    assert!(MinutesSource::read(&other).is_err());
    for folder in [base.join("Other"), dir.join("sub")] {
        fs::create_dir(&folder).unwrap();
        fs::set_permissions(&folder, fs::Permissions::from_mode(0o700)).unwrap();
        let nested = folder.join("copy.txt");
        fs::copy(&path, &nested).unwrap();
        assert!(MinutesSource::read(&nested).is_err());
    }
    let hidden = dir.join("hidden.txt");
    fs::copy(&path, &hidden).unwrap();
    let leaf = File::open(&hidden).unwrap();
    // SAFETY: only hide the disposable copy in the isolated profile.
    assert_eq!(
        unsafe { libc::fchflags(leaf.as_raw_fd(), libc::UF_HIDDEN) },
        0
    );
    assert!(MinutesSource::read(&hidden).is_err());
    let alias = dir.join("alias.txt");
    symlink(&path, &alias).unwrap();
    assert!(MinutesSource::read(&alias).is_err());
    fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
    assert!(MinutesSource::read(&path).is_err());
    fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
    let hard = dir.join("second.txt");
    fs::hard_link(&path, &hard).unwrap();
    assert!(MinutesSource::read(&path).is_err());
    fs::remove_file(hard).unwrap();
    fs::set_permissions(dir, fs::Permissions::from_mode(0o755)).unwrap();
    assert!(MinutesSource::read(&path).is_err());
    fs::set_permissions(dir, fs::Permissions::from_mode(0o700)).unwrap();
    let parent = File::open(&base).unwrap();
    // SAFETY: a second hidden component inside our sandbox must still fail.
    assert_eq!(
        unsafe { libc::fchflags(parent.as_raw_fd(), libc::UF_HIDDEN) },
        0
    );
    assert!(MinutesSource::read(&path).is_err());
    // SAFETY: restore the original flag on the same disposable directory.
    assert_eq!(unsafe { libc::fchflags(parent.as_raw_fd(), 0) }, 0);
    let stop = AtomicBool::new(false);
    let archive = f.db.plan_archive(transcript.id, false).unwrap();
    assert_eq!(f.db.move_archive(&archive, &stop).unwrap(), 3);
    let purge = f.db.plan_purge(transcript.id, &stop).unwrap();
    assert_eq!(f.db.purge_meeting(&purge, &stop).unwrap(), 3);
    assert!(!path.exists() && hidden.exists() && other.exists());
}

#[test]
fn minutes_publish_only_when_the_selected_row_supports_the_quote() {
    let mut f = Fixture::new();
    let transcript = f.transcript();
    let bad = f.minutes(transcript.id, 1, "周五交付");
    assert_eq!(bad.state, "error");
    assert!(!f.path(&bad).exists());
    let good = f.minutes(transcript.id, 2, "周五交付");
    assert!(good.saved(), "{}", good.detail);
    let notes = fs::read_to_string(f.path(&good)).unwrap();
    assert!(notes.contains("[00:00:01.200–00:00:02.300]") && notes.contains("周五交付"));
    assert!(!notes.contains("周一检查"));
    assert_eq!(fs::read_to_string(f.path(&transcript)).unwrap(), TRANSCRIPT);
}

#[test]
fn minutes_use_only_the_selected_materials_and_require_transcript_evidence() {
    let mut f = Fixture::new();
    let transcript = f.transcript();
    let path = f.path(&transcript);
    for valid in [false, true] {
        let mut source = MinutesSource::read(&path).unwrap();
        let local_mask = crate::store::taints::TaintSet::singleton(
            crate::store::taints::TaintClass::PrivateLocal,
        )
        .to_mask();
        source.context = MinutesContext {
            template: "## 决议\n## 待办\n## 未涉及的话题\n".into(),
            reference: "甲方别名".into(),
            selected: vec![
                json!({"kind":"skill","name":"复盘","text":"优先列出分工","key":"local-id","source_taints":local_mask}),
                json!({"kind":"knowledge","name":"背景","text":"资料声称周六交付","source_taints":local_mask}),
            ],
        };
        let (base, server) = serve(move |socket, _, bytes| {
            let wire: Value = serde_json::from_slice(&bytes).unwrap();
            let messages = &wire["messages"];
            let system = messages[0]["content"].as_str().unwrap();
            assert!(system.contains("section") && system.contains("transcript"));
            assert!(!system.contains("优先列出分工") && !system.contains("甲方别名"));
            let request: Value =
                serde_json::from_str(messages[1]["content"].as_str().unwrap()).unwrap();
            assert_eq!(request["template"], "## 决议\n## 待办\n## 未涉及的话题\n");
            assert_eq!(request["reference"], "甲方别名");
            assert_eq!(
                request["selected"],
                json!([
                    {"kind":"skill","name":"复盘","text":"优先列出分工"},
                    {"kind":"knowledge","name":"背景","text":"资料声称周六交付"}
                ])
            );
            let notes = json!({"items":[
                {"section":2,"point":"开展检查","line":1,"quote":"周一检查"},
                {"section":"决议","point":"交付日期","line":2,"quote":if valid {"周五交付"}else{"周六交付"}}
            ]});
            let delta = json!({"choices":[{"delta":{"content":notes.to_string()}}]});
            write!(socket,"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n\r\ndata: {delta}\n\ndata: [DONE]\n\n").unwrap();
        });
        f.start(Request::Minutes(transcript.id, model(base), source));
        let notes = f.finish();
        server.join().unwrap();
        assert_eq!(notes.saved(), valid, "{}", notes.detail);
        if valid {
            let text = fs::read_to_string(f.path(&notes)).unwrap();
            assert!(text.find("## 决议").unwrap() < text.find("## 待办").unwrap());
            assert!(text.contains("[00:00:01.200–00:00:02.300]　「周五交付」"));
            assert!(
                !text.contains("周六") && !text.contains("未涉及") && !text.contains("甲方别名")
            );
        } else {
            assert!(!f.path(&notes).exists());
        }
        assert_eq!(fs::read_to_string(&path).unwrap(), TRANSCRIPT);
    }
}

#[test]
fn cancelling_a_waiting_minutes_worker_disconnects_without_partial_output() {
    let mut f = Fixture::new();
    let transcript = f.transcript();
    let (sent, ready) = mpsc::channel();
    let (endpoint, server) = serve(move |socket, _, _| {
        sent.send(()).unwrap();
        // No response. The client must stop without waiting for server EOF.
        assert_eq!(socket.read(&mut [0u8]).unwrap(), 0);
    });
    let approved = MinutesSource::read(&f.path(&transcript)).unwrap();
    let id = f.start(Request::Minutes(transcript.id, model(endpoint), approved));
    ready.recv_timeout(Duration::from_secs(3)).unwrap();
    f.runtime.stop(id);
    assert!(f.runtime.running()[0].stopping());
    let stopped = f.finish();
    server.join().unwrap();
    assert_eq!(stopped.state, "stopped");
    assert!(!f.path(&stopped).exists());
    assert_eq!(fs::read_to_string(f.path(&transcript)).unwrap(), TRANSCRIPT);
}

#[cfg(target_os = "macos")]
#[test]
fn incomplete_or_disguised_mp3_is_never_published() {
    let mut f = Fixture::new();
    let source = f._root.path().join("speech.MP3");
    let mut frame = vec![0u8; 417];
    frame[..4].copy_from_slice(&[0xff, 0xfb, 0x90, 0]);
    let mut truncated = frame.repeat(4);
    truncated.pop();
    let mut mismatch = frame.repeat(4);
    mismatch[36..40].copy_from_slice(b"Xing");
    mismatch[43] = 1;
    mismatch[47] = 9;
    for bytes in [
        fs::read(f.wav()).unwrap(),
        b"ID3\x04\0\0\x7f\x7f\x7f\x7f\0\0".to_vec(),
        b"ID3\x04\0\0\0\0\0\0https://localhost/".to_vec(),
        truncated,
        mismatch,
    ] {
        fs::write(&source, &bytes).unwrap();
        f.start(Request::Import(source.clone()));
        let job = f.finish();
        assert_eq!(job.state, "error");
        assert!(!f.path(&job).exists());
        assert_eq!(fs::read(&source).unwrap(), bytes);
    }
    assert_eq!(
        fs::read_dir(f.db.meeting_dir().unwrap()).unwrap().count(),
        0
    );
}

#[cfg(target_os = "macos")]
#[test]
#[ignore = "Requires explicitly supplied synthetic MP3 speech and a catalogued local GGML weight"]
fn synthetic_mp3_import_to_whisper_replay_cache_and_cited_minutes() {
    speech_pipeline("CMSPARK_SYNTHETIC_MP3", "mp3");
}

#[cfg(target_os = "macos")]
#[test]
#[ignore = "Requires an explicit synthetic speech WAV and a catalogued local GGML weight"]
fn synthetic_speech_import_to_whisper_and_cited_minutes() {
    speech_pipeline("CMSPARK_SYNTHETIC_WAV", "wav");
}

#[cfg(target_os = "macos")]
#[test]
#[ignore = "Requires a synthetic WebM+Opus fixture and catalogued local GGML weight"]
fn synthetic_webm_import_to_whisper_and_cited_minutes() {
    speech_pipeline("CMSPARK_SYNTHETIC_WEBM", "webm");
}

#[cfg(not(target_os = "macos"))]
#[test]
#[ignore = "Requires an explicit synthetic speech WAV and a catalogued local GGML weight"]
fn synthetic_speech_import_to_whisper() {
    speech_pipeline("CMSPARK_SYNTHETIC_WAV", "wav");
}

#[cfg(not(target_os = "macos"))]
#[test]
#[ignore = "Requires a synthetic WebM+Opus fixture and catalogued local GGML weight"]
fn synthetic_webm_import_to_whisper() {
    speech_pipeline("CMSPARK_SYNTHETIC_WEBM", "webm");
}

fn speech_pipeline(key: &str, ext: &str) {
    let mut f = Fixture::new();
    let speech = PathBuf::from(std::env::var_os(key).expect("synthetic speech fixture"));
    let model =
        PathBuf::from(std::env::var_os("CMSPARK_TEST_WHISPER_GGML").expect("catalogued weight"));
    assert!(
        speech.is_absolute()
            && speech
                .extension()
                .is_some_and(|e| e.eq_ignore_ascii_case(ext))
    );
    f.start(Request::Import(speech));
    let media = f.finish();
    assert!(media.saved(), "{}", f.runtime.media_status);
    #[cfg(target_os = "macos")]
    if ext == "mp3" {
        let track = crate::transcription::track::Track::prepare(
            &f.path(&media),
            None,
            &AtomicBool::default(),
        )
        .unwrap();
        assert!(track.frames > 16000 && track.peaks.iter().any(|&p| p > 100));
    }
    f.start(Request::Transcribe(media.id, model));
    let transcript = f.finish();
    assert!(transcript.saved(), "{}", f.runtime.media_status);
    assert_eq!(transcript.parent, Some(media.id));
    let text = fs::read_to_string(f.path(&transcript)).unwrap();
    let (stamp, first) = text.lines().next().unwrap().split_once("] ").unwrap();
    assert!(stamp.starts_with("[00:") && stamp.contains('–'));
    assert!(!first.trim().is_empty());
    {
        let quote: String = first.chars().take(25).collect();
        let notes = f.minutes(transcript.id, 1, &quote);
        assert!(notes.saved(), "{}", notes.detail);
        let content = fs::read_to_string(f.path(&notes)).unwrap();
        assert!(content.contains(stamp) && content.contains(&quote));
    }
}

#[test]
#[ignore = "real private Chrome with a synthetic local site and model"]
fn web_advice_does_not_click_or_persist_page_content() {
    let mut f = Fixture::new();
    let site = crate::browser::tests::Site::start();
    f.start(Request::Open(format!("{}/?private=SUPPRESSED", site.base)));
    let opened = f.finish();
    assert!(opened.saved(), "{}", opened.detail);
    let page = f.runtime.snapshot.as_ref().unwrap();
    let button = page.elements.iter().find(|e| e.label == "确认").unwrap().id;
    let edit = page.elements.iter().find(|e| e.editable).unwrap().id;
    for (id, ok) in [(edit, false), (u64::MAX, false), (button, true)] {
        let (endpoint, server) = serve(move |stream, _, body| {
            let request: Value = serde_json::from_slice(&body).unwrap();
            let page = request["messages"][1]["content"].as_str().unwrap();
            assert!(
                !page.contains("SUPPRESSED")
                    && !page.contains("INPUT_MUST_BE_PRIVATE")
                    && !page.contains("PRIVATE_")
            );
            assert!(page.contains("合成网页") && !page.contains("填写说明"));
            let suggestion = json!({"answer":"可选择确认","click":id});
            let delta = json!({"choices":[{"delta":{"content":suggestion.to_string()}}]});
            write!(stream,"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n\r\ndata: {delta}\n\ndata: [DONE]\n\n").unwrap();
        });
        f.start(Request::Suggest("EXAMPLE_GOAL".into(), model(endpoint)));
        let response = f.finish();
        server.join().unwrap();
        assert_eq!(response.saved(), ok);
        assert_eq!(
            f.runtime.advice.as_ref().and_then(|p| p.click),
            ok.then_some(button)
        );
        assert!(!f.runtime.snapshot.as_ref().unwrap().text.contains("收到"));
    }
    let (endpoint, server) = serve(move |stream, _, _| {
        let result = json!({"answer":"完成","click":null});
        let delta = json!({"choices":[{"delta":{"content":result.to_string()}}]});
        write!(stream,"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n\r\ndata: {delta}\n\ndata: [DONE]\n\n").unwrap();
    });
    f.start(Request::Suggest("只读分析".into(), model(endpoint)));
    assert!(f.runtime.connected());
    let reply = f.receive();
    f.runtime.stop_model_jobs();
    let job = f.runtime.apply(&f.db, reply).unwrap().unwrap();
    server.join().unwrap();
    assert_eq!(job.state, "stopped");
    assert!(job.detail.contains("未执行网页操作"));
    assert!(f.runtime.connected() && f.runtime.snapshot.is_some() && f.runtime.advice.is_none());
    // A proposal cannot mutate the page. A new explicit request is required.
    f.start(Request::Operate(Action::Click(button)));
    assert!(f.finish().saved());
    assert!(f.runtime.snapshot.as_ref().unwrap().text.contains("收到"));
    assert!(f.runtime.advice.is_none());
    f.start(Request::Close);
    assert!(f.finish().saved());
    assert!(!f.runtime.connected() && f.runtime.snapshot.is_none());
    assert!(
        f.db.jobs(false, 20)
            .unwrap()
            .iter()
            .all(|j| !j.detail.contains("合成网页")
                && !j.detail.contains("EXAMPLE_GOAL")
                && !j.detail.contains("SUPPRESSED"))
    );
}
#[test]
fn selected_folder_is_memory_only_and_never_takes_browser_ownership() {
    let mut f = Fixture::new();
    let sample = crate::execution::fixture_project();
    let dir = sample.path().canonicalize().unwrap().join("public");
    fs::create_dir(&dir).unwrap();
    let note = dir.join("notes.md");
    fs::write(&note, "讨论标题 唯一字样").unwrap();
    f.runtime.web_status = "网页保持原样".into();
    let id = crate::execution::patch::workspace_id(&dir).unwrap();
    fs::rename(&dir, sample.path().join("prior")).unwrap();
    fs::create_dir(&dir).unwrap();
    fs::write(dir.join("other.md"), "unapproved").unwrap();
    f.start(Request::Folder(dir.clone(), Some(id)));
    assert!(!f.finish().saved());
    assert!(f.runtime.library.is_none());
    fs::remove_dir_all(&dir).unwrap();
    fs::rename(sample.path().join("prior"), &dir).unwrap();
    f.start(Request::Folder(dir, Some(id)));
    let job = f.finish();
    assert!(job.saved(), "{}", job.detail);
    assert_eq!(f.runtime.web_status, "网页保持原样");
    fs::write(note, "changed").unwrap();
    let lib = f.runtime.library.as_ref().unwrap();
    assert_eq!(lib.search("唯一字样"), [0]);
    assert_eq!(lib.text(0), "讨论标题 唯一字样");
    assert!(!job.detail.contains("notes") && !job.detail.contains("唯一字样"));
    assert!(f.db.jobs(true, 20).unwrap().is_empty());
}

#[cfg(target_os = "macos")]
#[test]
fn independent_services_do_not_steal_each_others_cancel_or_completion() {
    let mut f = Fixture::new();
    let media = f.start(Request::Import(f.wav()));
    let browse = f.db.start_job(Kind::Read, None, "").unwrap().id;
    f.runtime.runs.push(Running {
        id: browse,
        kind: Kind::Read,
        parent: None,
        uses_model: false,
        worker: None,
        ready: None,
        stop: Arc::new(AtomicBool::new(false)),
        revocation: f.db.receiver_revocation_watch(),
    });
    assert!(f.runtime.busy(Service::Web) && f.runtime.busy(Service::Meeting));
    f.runtime.stop(browse);
    assert!(!f.runtime.running()[0].stopping());
    assert!(f.runtime.running()[1].stopping());
    let item = f.finish();
    assert!(item.saved() && item.id == media && f.runtime.busy(Service::Web));
    let late = Update::Finished {
        id: media,
        browser: None,
        result: Ok(Output::Closed),
    };
    assert!(f.runtime.apply(&f.db, late).unwrap().is_none());
    assert_eq!(f.runtime.running()[0].id, browse);
    let end = Update::Finished {
        id: browse,
        browser: None,
        result: Err("已停止".into()),
    };
    let stopped = f.runtime.apply(&f.db, end).unwrap().unwrap();
    assert_eq!(stopped.id, browse);
    assert_eq!(stopped.state, "stopped");
    assert!(f.runtime.running().is_empty());
    assert!(f.db.job(media).unwrap().saved())
}

#[test]
fn plans_require_separate_verification_and_late_cancel_wins() {
    let mut f = Fixture::new();
    let id = f.start(Request::Plan("整理任务\n核对原文".into(), None));
    assert!(f.finish().saved());
    let mut saved = f.db.plan(Some(id)).unwrap().unwrap();
    assert_eq!(saved.plan.steps().len(), 2);
    assert!(!saved.plan.finished());
    assert!(saved.plan.finish().is_err());
    let late = f.start(Request::Plan("第二项".into(), None));
    let event = f.receive();
    f.runtime.stop(late);
    let job = f.runtime.apply(&f.db, event).unwrap().unwrap();
    assert_eq!(job.state, "stopped");
    assert!(f.db.plan(Some(late)).unwrap().is_none());
}
#[cfg(target_os = "macos")]
#[test]
fn command_journal_keeps_neither_input_nor_output() {
    use crate::execution::{Mode, Prepared};
    let mut f = Fixture::new();
    let wd = tempfile::Builder::new()
        .prefix("job-")
        .tempdir_in("/private/tmp")
        .unwrap();
    let prepare = || {
        Request::Execute(Box::new(
            Prepared::inspect(
                Mode::Terminal,
                Path::new("/usr/bin/printf"),
                wd.path(),
                r#"["%s","private-stdout"]"#,
                "",
                "",
            )
            .unwrap(),
        ))
    };
    f.start(prepare());
    assert!(f.runtime.submit(&f.db, &f.tx, prepare()).is_err());
    let job = f.finish();
    assert_eq!(job.state, "done");
    assert_eq!(f.runtime.tool_output.as_deref(), Some("private-stdout"));
    assert!(!job.detail.contains("private-stdout"));
    let id = f.start(prepare());
    f.runtime.stop(id);
    assert_eq!(f.finish().state, "stopped");
    assert!(f.runtime.tool_output.is_none());
}

#[test]
fn step_drafting_ignores_private_evidence_and_needs_separate_signoff() {
    let mut f = Fixture::new();
    let id = f.start(Request::Plan("撰写开头\n撰写结尾".into(), None));
    f.finish();
    let mut saved = f.db.plan(Some(id)).unwrap().unwrap();
    saved.plan.record(0, "private evidence").unwrap();
    f.db.update_plan(id, 0, &saved.plan).unwrap();
    let (endpoint, server) = serve(move |stream, _, body| {
        let request: Value = serde_json::from_slice(&body).unwrap();
        let payload: Value =
            serde_json::from_str(request["messages"][1]["content"].as_str().unwrap()).unwrap();
        assert_eq!(payload["step"], "撰写结尾");
        assert!(!request.to_string().contains("private evidence"));
        let delta = json!({"choices":[{"delta":{"content":"结尾草稿"}}]});
        write!(stream,"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n\r\ndata: {delta}\n\ndata: [DONE]\n\n").unwrap();
    });
    let m = model(endpoint.clone());
    f.db.grant_receiver_category(
        &crate::store::taints::Receiver::from_endpoint(&m.endpoint, &m.name),
        crate::store::taints::DataCategory::LocalFilesDisclosure,
    )
    .unwrap();
    assert!(
        f.runtime
            .submit(&f.db, &f.tx, Request::Draft(id, 0, model(endpoint.clone())))
            .is_err()
    );
    f.start(Request::Draft(id, 1, model(endpoint.clone())));
    assert!(f.db.delete_plan(id, 1).is_err());
    let event = f.receive();
    assert!(matches!(event, Update::Step { index: 1, .. }));
    assert!(f.runtime.apply(&f.db, event).unwrap().is_none());
    assert_eq!(f.finish().state, "done");
    server.join().unwrap();
    let result = f.db.plan(Some(id)).unwrap().unwrap();
    assert_eq!(result.drafts[&1], "结尾草稿");
    assert!(!result.plan.finished());
    assert_eq!(result.plan.steps()[1].1, None);
    assert!(
        f.runtime
            .submit(&f.db, &f.tx, Request::Draft(id, 1, model(endpoint)))
            .is_err()
    );
    f.db.delete_plan(id, 1).unwrap();
    assert!(f.db.plan(Some(id)).unwrap().is_none());
}
#[test]
fn cancelled_draft_cannot_write_a_late_result_or_start_the_next_call() {
    let mut f = Fixture::new();
    let id = f.start(Request::Plan("撰写开头\n撰写结尾".into(), None));
    f.finish();
    let (endpoint, server) = serve(move |stream, _, _| {
        let delta = json!({"choices":[{"delta":{"content":"late"}}]});
        write!(stream,"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n\r\ndata: {delta}\n\ndata: [DONE]\n\n").unwrap();
    });
    let m = model(endpoint.clone());
    f.db.grant_receiver_category(
        &crate::store::taints::Receiver::from_endpoint(&m.endpoint, &m.name),
        crate::store::taints::DataCategory::LocalFilesDisclosure,
    )
    .unwrap();
    let run = f.start(Request::Draft(id, 0, model(endpoint)));
    assert_eq!(f.runtime.running()[0].parent, Some(id));
    let event = f.receive();
    f.runtime.stop(run);
    f.runtime.apply(&f.db, event).unwrap();
    assert_eq!(f.finish().state, "stopped");
    server.join().unwrap();
    assert!(f.db.plan(Some(id)).unwrap().unwrap().drafts.is_empty());
}

#[test]
fn dropping_workspace_joins_worker_even_if_final_channel_is_full() {
    let (tx, rx) = async_channel::bounded(1);
    tx.send_blocking(Event::Disconnected).unwrap();
    let mut rt = Runtime::default();
    let db = Store::memory();
    rt.submit(&db, &tx, Request::Plan("一项任务".into(), None))
        .unwrap();
    let stop = rt.running()[0].stop.clone();
    rt.stop_model_jobs();
    assert!(!stop.load(Ordering::Acquire));
    drop(rt);
    assert_eq!(Arc::strong_count(&stop), 1);
    assert!(matches!(rx.try_recv(), Ok(Event::Disconnected)));
}

#[cfg(target_os = "macos")]
#[test]
fn worker_diagnostics_are_not_journaled() {
    let mut f = Fixture::new();
    for kind in [
        Kind::Open,
        Kind::Folder,
        Kind::Plan,
        Kind::Microphone,
        Kind::Terminal,
    ] {
        let ext = if kind == Kind::Microphone { "wav" } else { "" };
        let id = f.db.start_job(kind, None, ext).unwrap().id;
        f.runtime.runs.push(Running {
            id,
            kind,
            parent: None,
            ready: None,
            uses_model: false,
            stop: Default::default(),
            revocation: f.db.receiver_revocation_watch(),
            worker: None,
        });
        let sensitive = "private-file?query=secret";
        let finished = Update::Finished {
            id,
            browser: None,
            result: Err(sensitive.into()),
        };
        f.runtime.apply(&f.db, finished).unwrap();
        let job = f.db.job(id).unwrap();
        assert_eq!(job.state, "error");
        assert!(!job.detail.contains(sensitive));
        let shown = match kind.service() {
            Service::Goals => &f.runtime.plan_status,
            Service::Files => &f.runtime.file_status,
            Service::Meeting => &f.runtime.media_status,
            Service::Web => &f.runtime.web_status,
            Service::Tools => &f.runtime.tool_status,
        };
        assert_eq!(shown, sensitive);
    }
}

#[test]
fn changed_transcript_never_starts_the_model_request() {
    let mut f = Fixture::new();
    let transcript = f.transcript();
    let file = f.path(&transcript);
    let approved = MinutesSource::read(&file).unwrap();
    fs::write(&file, TRANSCRIPT.replace("检查", "核对")).unwrap();
    let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    server.set_nonblocking(true).unwrap();
    let base = format!("http://{}/v1", server.local_addr().unwrap());
    f.start(Request::Minutes(transcript.id, model(base), approved));
    assert_eq!(f.finish().state, "error");
    assert!(f.runtime.media_status.contains("已变化"));
    assert_eq!(
        server.accept().unwrap_err().kind(),
        std::io::ErrorKind::WouldBlock
    );
}

#[cfg(target_os = "macos")]
#[test]
fn private_publication_rejects_an_open_directory_or_parent_replacement() {
    use crate::store::migrate::publish_private;
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().canonicalize().unwrap().join("Meetings");
    let stale = tmp.path().join("stale");
    fs::create_dir(&dir).unwrap();
    let out = dir.join(format!("{}.txt", uuid::Uuid::new_v4()));
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o755)).unwrap();
    let stop = AtomicBool::new(false);
    assert!(write_text(&out, "原文", &stop).is_err());
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o700)).unwrap();
    let result = publish_private(
        &out,
        &stop,
        |f| {
            f.write_all(b"text").unwrap();
            Ok(())
        },
        |_| {
            fs::rename(&dir, &stale).unwrap();
            fs::create_dir(&dir).unwrap();
            Ok(())
        },
    );
    assert!(result.is_err());
    assert_eq!(fs::read_dir(&dir).unwrap().count(), 0);
    assert_eq!(fs::read_dir(&stale).unwrap().count(), 0);
}

mod review;
