//! Exercise the shipped portable installer in a disposable profile.
//! CI supplies the actual release artifacts, independently of Cargo's test binary.
use ring::digest::{Context, SHA256};
use std::{
    env,
    fs::{self, File},
    io::{self, Read, Seek, Write},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::{Duration, Instant},
};
use zip::ZipArchive;

// Check the same flat ZIP layout that the updater accepts. The ZIP reader
// alone indexes by name and can collapse duplicate directory entries.
#[path = "../src/updates/download/archive.rs"]
mod archive;
const MAX_ZIP: u64 = 512 * 1024 * 1024;
const VERSION: &str = env!("CARGO_PKG_VERSION");
const PROFILE: &[&str] = &[
    "USERPROFILE",
    "HOME",
    "APPDATA",
    "LOCALAPPDATA",
    "TEMP",
    "TMP",
    "TMPDIR",
    "XDG_DATA_HOME",
    "XDG_CONFIG_HOME",
    "XDG_CACHE_HOME",
    "XDG_STATE_HOME",
];
type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

fn sha256(mut file: File) -> io::Result<String> {
    let mut hash = Context::new(&SHA256);
    let mut buf = [0; 64 * 1024];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            return Ok(hex::encode(hash.finish().as_ref()));
        }
        hash.update(&buf[..n]);
    }
}

fn private_dir(path: &Path) -> io::Result<()> {
    #[cfg_attr(not(unix), allow(unused_mut))]
    let mut builder = fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.create(path)
}

fn invoke(root: &Path, program: &Path, flag: &str, expected: i32) -> Result<String> {
    // Files keep both streams draining even when --licenses exceeds a pipe buffer.
    let mut stdout = tempfile::tempfile_in(root)?;
    let mut stderr = tempfile::tempfile_in(root)?;
    let mut command = Command::new(program);
    command
        .arg(flag)
        .current_dir(root)
        .env_clear()
        .stdin(Stdio::null())
        .stdout(stdout.try_clone()?)
        .stderr(stderr.try_clone()?);
    for key in ["PATH", "SystemRoot", "WINDIR", "LD_LIBRARY_PATH"] {
        if let Some(value) = env::var_os(key) {
            command.env(key, value);
        }
    }
    for key in PROFILE {
        command.env(key, root.join(key));
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(windows_sys::Win32::System::Threading::CREATE_NO_WINDOW);
    }
    let deadline = Instant::now() + Duration::from_secs(15);
    let mut child = command.spawn()?;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) if Instant::now() <= deadline => break status,
            Ok(None) if Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(10));
            }
            result => {
                let _ = child.kill();
                child.wait()?;
                let _ = result?;
                return Err(format!("{flag} exceeded 15 seconds").into());
            }
        }
    };
    // Match the old process runner's 1 MiB per-stream limit.
    for stream in [&stdout, &stderr] {
        assert!(
            stream.metadata()?.len() <= 1024 * 1024,
            "{flag} output overflow"
        );
    }
    if status.code() != Some(expected) {
        stderr.rewind()?;
        let mut details = String::new();
        stderr.read_to_string(&mut details)?;
        return Err(format!("{flag} expected exit {expected}, got {status}: {details}").into());
    }
    stdout.rewind()?;
    let mut text = String::new();
    stdout.read_to_string(&mut text)?;
    Ok(text.trim().to_owned())
}

#[test]
#[ignore = "requires CMSPARK_TEST_NATIVE_ARCHIVE and CMSPARK_TEST_NATIVE_BINARY from the release build"]
fn verify_portable_installer() -> Result<()> {
    let (target, name) = match (env::consts::OS, env::consts::ARCH) {
        ("windows", "x86_64") => ("windows-x64", "CMsparkNative.exe"),
        ("linux", "x86_64") => ("linux-x64", "cmspark-native"),
        ("linux", "aarch64") => ("linux-arm64", "cmspark-native"),
        _ => return Err("expected a Windows x64 or Linux x64/arm64 build".into()),
    };
    let zip = PathBuf::from(env::var_os("CMSPARK_TEST_NATIVE_ARCHIVE").ok_or("missing archive")?);
    let binary = PathBuf::from(env::var_os("CMSPARK_TEST_NATIVE_BINARY").ok_or("missing binary")?);
    let filename = format!("CMspark-Native-v{VERSION}-{target}.zip");
    assert_eq!(zip.file_name(), Some(std::ffi::OsStr::new(&filename)));
    let mut file = File::open(&zip)?;
    let size = file.metadata()?.len();
    assert!((1..=MAX_ZIP).contains(&size));
    assert_eq!(
        fs::read_to_string(zip.with_extension("zip.sha256"))?.trim(),
        format!("{}  {filename}", sha256(file.try_clone()?)?)
    );
    archive::verify_layout(&mut file, size)?;
    file.rewind()?;
    let mut package = ZipArchive::new(file)?;
    assert!(
        package
            .file_names()
            .eq([name, "README.txt", "audio-licenses.txt"])
    );
    let mut licenses = String::new();
    package
        .by_name("audio-licenses.txt")?
        .read_to_string(&mut licenses)?;

    let mut profile = tempfile::Builder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        profile.permissions(fs::Permissions::from_mode(0o700));
    }
    let scratch = profile.prefix("CMspark preview ").tempdir()?;
    let root = scratch.path();
    for key in PROFILE {
        private_dir(&root.join(key))?;
    }
    let exe = root.join(name);
    let release_hash = sha256(File::open(&binary)?)?;
    {
        let mut extracted = File::create_new(&exe)?;
        let entry = package.by_name(name)?;
        let length = binary.metadata()?.len();
        assert_eq!(entry.size(), length);
        assert_eq!(
            io::copy(&mut entry.take(length + 1), &mut extracted)?,
            length
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            extracted.set_permissions(fs::Permissions::from_mode(0o700))?;
        }
    }
    assert_eq!(sha256(File::open(&exe)?)?, release_hash);
    let run = |flag, code| invoke(root, &exe, flag, code);
    let label = format!("CMspark Native {VERSION}");
    assert_eq!(run("--version", 0)?, label);
    assert_eq!(run("--licenses", 0)?, licenses.trim());

    let (data, program, menu) = if cfg!(windows) {
        let local = root.join("LOCALAPPDATA");
        (
            local.join("CMspark Native"),
            local.join("Programs/CMspark Native").join(name),
            root.join("APPDATA/Microsoft/Windows/Start Menu/Programs/CMspark Native.lnk"),
        )
    } else {
        let local = root.join("XDG_DATA_HOME");
        (
            local.join("cmspark-native"),
            local.join("cmspark-native-app").join(name),
            local.join("applications/io.cmspark.Native.desktop"),
        )
    };
    private_dir(&data)?;
    let marker = data.join("conversations.sqlite3");
    let mut options = File::options();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    options.open(&marker)?.write_all(b"retained")?;
    run("--uninstall-user", 1)?;
    let reply: serde_json::Value = serde_json::from_str(&run("--install-user", 0)?)?;
    assert_eq!(reply["ok"], true);
    assert_eq!(
        Path::new(reply["program"].as_str().ok_or("missing program")?),
        program
    );
    assert_eq!(
        Path::new(reply["menu"].as_str().ok_or("missing menu")?),
        menu
    );
    assert_eq!(sha256(File::open(&program)?)?, release_hash);
    let entry = fs::read(&menu)?;
    if cfg!(windows) {
        assert!(entry.starts_with(&76u32.to_le_bytes()));
    } else {
        assert!(
            std::str::from_utf8(&entry)?.contains(&format!("Exec=\"{}\"\n", program.display()))
        );
    }
    assert_eq!(invoke(root, &program, "--version", 0)?, label);
    run("--install-user", 0)?;
    run("--rollback-user", 1)?;
    fs::write(&menu, b"foreign")?;
    run("--uninstall-user", 1)?;
    assert_eq!(fs::read(&menu)?, b"foreign");
    fs::write(&menu, entry)?;
    run("--uninstall-user", 0)?;
    for removed in [program, menu] {
        assert_eq!(
            removed.symlink_metadata().unwrap_err().kind(),
            io::ErrorKind::NotFound
        );
    }
    assert_eq!(fs::read(&marker)?, b"retained");
    scratch.close()?;
    Ok(())
}
