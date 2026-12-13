use super::*;
use std::{env, fs};
use windows_sys::Win32::System::Threading::{OpenProcess, PROCESS_SYNCHRONIZE};

const FIXTURE: &str = "execution::platform::tests::job_fixture";

#[test]
#[ignore = "subprocess of cancel_owns_the_tree, requires a fresh isolated project"]
fn job_fixture() {
    let cwd = env::current_dir().unwrap();
    assert!(
        cwd.file_name()
            .unwrap()
            .to_str()
            .unwrap()
            .starts_with("cmspark-tools-")
    );
    assert_eq!(env::var_os("USERPROFILE"), env::var_os("TMPDIR"));
    assert_eq!(env::var_os("APPDATA"), env::var_os("TMPDIR"));
    assert!(env::var_os("CARGO_HOME").is_none());
    assert_eq!(fs::read("invocation").unwrap(), b"private-process-test");
    if env::var_os("TOOL_TEST_CHILD").is_some() {
        fs::write("pid", std::process::id().to_string()).unwrap();
        thread::sleep(Duration::from_secs(20));
    } else {
        let status = Command::new(env::current_exe().unwrap())
            .args(["--exact", "--ignored", FIXTURE])
            .env("TOOL_TEST_CHILD", "1")
            .status()
            .unwrap();
        assert!(status.success());
    }
}

#[test]
fn cancel_owns_the_tree() {
    let dir = fixture_project();
    let pid_path = dir.path().join("pid");
    fs::write(dir.path().join("invocation"), b"private-process-test").unwrap();
    let args = serde_json::json!(["--exact", "--ignored", FIXTURE]).to_string();
    let invocation = Prepared::inspect(
        Mode::Terminal,
        &env::current_exe().unwrap(),
        dir.path(),
        &args,
        "",
        "",
    )
    .unwrap();
    let stop = AtomicBool::new(false);
    thread::scope(|scope| {
        let work = scope.spawn(|| invocation.execute(&stop));
        let deadline = Instant::now() + Duration::from_secs(10);
        let pid = loop {
            if let Some(pid) = fs::read_to_string(&pid_path)
                .ok()
                .and_then(|s| s.parse::<u32>().ok())
            {
                break pid;
            }
            if work.is_finished() || Instant::now() >= deadline {
                stop.store(true, Ordering::Release);
                panic!("synthetic child failed to start: {:?}", work.join());
            }
            thread::sleep(Duration::from_millis(10));
        };
        // SAFETY: open only for observation and keep this handle through
        // cancellation. The test never signals a process by its numeric PID.
        let handle = unsafe {
            let raw = OpenProcess(PROCESS_SYNCHRONIZE, 0, pid);
            assert!(!raw.is_null());
            OwnedHandle::from_raw_handle(raw)
        };
        let wait = |ms| {
            // SAFETY: the borrowed handle remains open for both observations.
            unsafe { WaitForSingleObject(handle.as_raw_handle(), ms) }
        };
        assert_eq!(wait(0), WAIT_TIMEOUT);
        stop.store(true, Ordering::Release);
        assert!(work.join().unwrap().is_err());
        assert_eq!(wait(5000), WAIT_OBJECT_0);
    });
}

#[test]
fn batch_device_names_and_post_review_replacements_fail_before_spawn() {
    let root = fixture_project();
    let inspect = |name: &str| {
        Prepared::inspect(
            Mode::List,
            &root.path().join(name),
            root.path(),
            "[]",
            "",
            "",
        )
    };
    for name in ["service.cmd", "service.bat"] {
        fs::write(root.path().join(name), []).unwrap();
        assert!(inspect(name).is_err());
    }
    assert!(inspect("NUL.exe").is_err());
    assert!(inspect("stream:child.exe").is_err());
    let path = root.path().join("service.exe");
    fs::write(&path, b"fixture").unwrap();
    let Route::Local(program) = inspect("service.exe").unwrap().route else {
        panic!()
    };
    fs::write(&path, b"replacement").unwrap();
    assert!(program.directory().is_err());
}
