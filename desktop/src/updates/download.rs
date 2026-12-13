//! Manual Native ZIP export. Revalidate the release before downloading,
//! write only to an exclusive staging file and publish without replacement.
mod archive;
#[cfg(not(target_os = "macos"))]
mod portable;
use super::{Native, Release, installed, platform};
use crate::transport::{self, TlsTarget};
use http_body_util::{BodyExt, Full, Limited};
use hyper::{
    Request, Response, StatusCode, Uri,
    body::{Bytes, Incoming},
    header::{ACCEPT, CONNECTION, CONTENT_ENCODING, CONTENT_LENGTH, HOST, LOCATION, USER_AGENT},
};
#[cfg(not(target_os = "macos"))]
use portable::quarantine;
#[cfg(windows)]
use portable::same_file;
use ring::digest::{Context, SHA256};
#[cfg(unix)]
use std::os::unix::fs::MetadataExt;
use std::{
    fs::{self, File},
    io::{Read, Seek, Write},
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};
use tempfile::TempPath;
use tokio::time::timeout;

const MAX_ZIP: u64 = 512 * 1024 * 1024;
const CANCELLED: &str = "已取消下载。";
const CHANGED: &str = "发布信息已变更，请重新检查更新。";
const TARGET: &str = "请选择新的 .zip 文件，不能覆盖已有文件。";
const STORAGE: &str = "无法保存安装包，请检查目录权限和可用空间。";
const VERIFY: &str = "文件大小、SHA-256 或独立版 ZIP 内容不匹配，已停止保存。";
const REDIRECT: &str = "安装包来源不符合 GitHub 发布规则，已拒绝跳转。";
const FAILED: &str = "无法读取 GitHub 安装包，请重新检查更新。";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Package {
    pub name: String,
    pub size: u64,
    id: u64,
    sha256: String,
    version: super::Version,
}

impl Release {
    fn package_for(&self, current: super::Version, arch: &str) -> Option<Package> {
        let Native::Published {
            name,
            sha256,
            id,
            size,
        } = &self.native
        else {
            return None;
        };
        if self.version <= current
            || !(1..=MAX_ZIP).contains(size)
            || *name != format!("CMspark-Native-v{}-{arch}.zip", self.version)
        {
            return None;
        }
        Some(Package {
            name: name.clone(),
            size: *size,
            id: *id,
            sha256: sha256.clone(),
            version: self.version,
        })
    }
}

impl super::State {
    pub fn package(&self) -> Option<Package> {
        if self.busy() || self.error.is_some() {
            return None;
        }
        self.last.as_ref()?.package_for(installed()?, platform()?)
    }
}

#[derive(Default)]
pub struct State {
    pub active: Option<Arc<Job>>,
    pub message: String,
}

impl Drop for State {
    fn drop(&mut self) {
        if let Some(job) = self.active.take() {
            job.cancel();
        }
    }
}

#[derive(Default)]
pub struct Job {
    cancelled: AtomicBool,
    // The UI can unlink the staging path on cancellation/quit even when the
    // worker is stalled on a socket. Dropping TempPath never touches the target.
    stage: Mutex<Option<TempPath>>,
}

impl Job {
    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::Release);
        self.stage.lock().unwrap_or_else(|e| e.into_inner()).take();
    }

    fn check(&self) -> Result<(), String> {
        if self.cancelled.load(Ordering::Acquire) {
            Err(CANCELLED.into())
        } else {
            Ok(())
        }
    }
}

// Keep the unlink handle available to the UI while I/O runs. On any return
// path (including an unwind), remove an unpublished file while the job lives.
struct Cleanup<'a>(&'a Job);
impl Drop for Cleanup<'_> {
    fn drop(&mut self) {
        self.0
            .stage
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take();
    }
}

impl Package {
    fn path(&self) -> String {
        format!(
            "/nehcuh/cmspark/releases/download/v{}/{}",
            self.version, self.name
        )
    }

    pub fn save(
        &self,
        destination: &Path,
        job: &Job,
        progress: impl FnMut(u64),
    ) -> Result<(), String> {
        let target = new_path(destination)?;
        job.check()?;
        // A replaced asset, changed digest or superseded version requires a
        // fresh user decision, even if the publisher reused the same filename.
        let result = super::check(&job.cancelled);
        job.check()?;
        let latest = result?;
        self.save_checked(
            &latest,
            &target,
            job,
            progress,
            |host| TlsTarget::new(host.to_owned(), 443),
            quarantine,
        )
    }

    fn save_checked(
        &self,
        latest: &Release,
        target: &Path,
        job: &Job,
        progress: impl FnMut(u64),
        connect: impl Fn(&str) -> TlsTarget,
        mark: impl FnOnce(&File, &Path, &str) -> Result<(), String>,
    ) -> Result<(), String> {
        if latest
            .package_for(installed().ok_or(CHANGED)?, platform().ok_or(CHANGED)?)
            .as_ref()
            != Some(self)
        {
            return Err(CHANGED.into());
        }
        job.check()?;
        let target = new_path(target)?;
        #[cfg(not(target_os = "macos"))]
        let parent = portable::parent(&target)?;
        let pending = tempfile::Builder::new()
            .prefix(".cmspark-")
            .suffix(if cfg!(windows) { ".part.zip" } else { ".part" })
            .tempfile_in(target.parent().ok_or(TARGET)?)
            .map_err(|_| STORAGE)?;
        let (mut file, path) = pending.into_parts();
        let staging = path.to_path_buf();
        {
            let mut slot = job.stage.lock().map_err(|_| STORAGE)?;
            job.check()?;
            if slot.is_some() {
                return Err(STORAGE.into());
            }
            *slot = Some(path);
        }
        let _cleanup = Cleanup(job);
        transport::run(|| job.check(), async {
            timeout(
                Duration::from_secs(15 * 60),
                self.transfer(&mut file, job, progress, connect),
            )
            .await
            .map_err(|_| FAILED)?
        })?;
        job.check()?;
        file.sync_all().map_err(|_| STORAGE)?;
        archive::verify_layout(&mut file, self.size).map_err(|_| VERIFY)?;
        job.check()?;
        same_file(&file, &staging, self.size)?;
        // Record the stable public source. Never persist a signed CDN query.
        let marked = mark(
            &file,
            &staging,
            &format!("https://github.com{}", self.path()),
        );
        job.check()?;
        marked?;
        // Inspect the actual file after the OS has processed it. Matching
        // length and inode alone would not detect a same-size edit.
        verify_file(&mut file, self, job)?;
        same_file(&file, &staging, self.size)?;
        let stage = job
            .stage
            .lock()
            .map_err(|_| STORAGE)?
            .take()
            .ok_or(CANCELLED)?;
        job.check()?;
        #[cfg(not(target_os = "macos"))]
        if !parent.same_directory(target.parent().ok_or(TARGET)?) {
            return Err(TARGET.into());
        }
        stage.persist_noclobber(target).map_err(|_| TARGET)?;
        Ok(())
    }

    async fn transfer(
        &self,
        file: &mut File,
        job: &Job,
        mut progress: impl FnMut(u64),
        connect: impl Fn(&str) -> TlsTarget,
    ) -> Result<(), String> {
        let mut reply = get(&connect, "github.com", &self.path(), job).await?;
        if matches!(reply.status().as_u16(), 301 | 302 | 303 | 307 | 308) {
            if reply.headers().get_all(LOCATION).iter().count() != 1 {
                return Err(REDIRECT.into());
            }
            let uri = redirect(reply.headers()[LOCATION].to_str().map_err(|_| REDIRECT)?)?;
            drop(reply);
            reply = get(
                &connect,
                uri.host().ok_or(REDIRECT)?,
                uri.path_and_query().ok_or(REDIRECT)?.as_str(),
                job,
            )
            .await?;
        }
        if reply.status().is_redirection() {
            return Err(REDIRECT.into());
        }
        if reply.status() != StatusCode::OK {
            return Err(FAILED.into());
        }
        if reply.headers().contains_key(CONTENT_ENCODING)
            || reply.headers().get(CONTENT_LENGTH).is_some_and(|length| {
                length.to_str().ok().and_then(|s| s.parse::<u64>().ok()) != Some(self.size)
            })
        {
            return Err(VERIFY.into());
        }
        let mut body = Limited::new(reply.into_body(), self.size as usize);
        let mut hash = Context::new(&SHA256);
        let mut received = 0u64;
        let mut percent = 0;
        while let Some(frame) = timeout(Duration::from_secs(30), body.frame())
            .await
            .map_err(|_| FAILED)?
        {
            job.check()?;
            let Ok(data) = frame.map_err(|_| FAILED)?.into_data() else {
                continue;
            };
            file.write_all(&data).map_err(|_| STORAGE)?;
            hash.update(&data);
            received += data.len() as u64;
            let now = received * 100 / self.size;
            if now != percent {
                progress(received);
                percent = now;
            }
        }
        if received != self.size || self.sha256 != hex::encode(hash.finish().as_ref()) {
            return Err(VERIFY.into());
        }
        Ok(())
    }
}

#[cfg(unix)]
fn same_file(file: &File, path: &Path, size: u64) -> Result<(), String> {
    let opened = file.metadata().map_err(|_| STORAGE)?;
    let current = fs::symlink_metadata(path).map_err(|_| STORAGE)?;
    if !current.is_file()
        || current.nlink() != 1
        || opened.dev() != current.dev()
        || opened.ino() != current.ino()
        || opened.len() != size
    {
        return Err(STORAGE.into());
    }
    Ok(())
}

fn new_path(path: &Path) -> Result<PathBuf, String> {
    #[cfg(not(target_os = "macos"))]
    let _parent = portable::parent(path)?;
    if !path.is_absolute()
        || path.extension().and_then(|s| s.to_str()) != Some("zip")
        || !matches!(fs::symlink_metadata(path),Err(e) if e.kind()==std::io::ErrorKind::NotFound)
    {
        return Err(TARGET.into());
    }
    #[cfg(windows)]
    return Ok(path.to_owned());
    #[cfg(unix)]
    {
        let parent = path
            .parent()
            .ok_or(TARGET)?
            .canonicalize()
            .map_err(|_| TARGET)?;
        if !parent.is_dir() {
            return Err(TARGET.into());
        }
        Ok(parent.join(path.file_name().ok_or(TARGET)?))
    }
}

fn redirect(raw: &str) -> Result<Uri, String> {
    if raw.len() > 16 * 1024 || raw.contains(['#', '\\']) {
        return Err(REDIRECT.into());
    }
    let uri: Uri = raw.parse().map_err(|_| REDIRECT)?;
    let Some(authority) = uri.authority() else {
        return Err(REDIRECT.into());
    };
    if uri.scheme_str() != Some("https")
        || !matches!(
            authority.as_str(),
            "release-assets.githubusercontent.com" | "objects.githubusercontent.com"
        )
        || !(uri.path().starts_with("/github-production-release-asset/")
            || uri
                .path()
                .starts_with("/github-production-release-asset-2e65be/"))
        || uri.path().contains('%')
        || uri.path().split('/').any(|part| matches!(part, "." | ".."))
    {
        return Err(REDIRECT.into());
    }
    Ok(uri)
}

async fn get(
    connect: &impl Fn(&str) -> TlsTarget,
    host: &str,
    path: &str,
    job: &Job,
) -> Result<Response<Incoming>, String> {
    job.check()?;
    let request = Request::get(path)
        .header(HOST, host)
        .header(USER_AGENT, "CMspark-Native-Download")
        .header(ACCEPT, "application/octet-stream")
        .header(CONNECTION, "close")
        .body(Full::new(Bytes::new()))
        .map_err(|_| FAILED)?;
    timeout(Duration::from_secs(30), async {
        let socket = connect(host).connect().await?;
        transport::exchange(socket, request, || job.check()).await
    })
    .await
    .map_err(|_| FAILED)?
}

fn verify_file(file: &mut File, package: &Package, job: &Job) -> Result<(), String> {
    file.rewind().map_err(|_| STORAGE)?;
    let mut buffer = [0u8; 64 * 1024];
    let mut hash = Context::new(&SHA256);
    loop {
        job.check()?;
        let read = file.read(&mut buffer).map_err(|_| STORAGE)?;
        if read == 0 {
            break;
        }
        hash.update(&buffer[..read]);
    }
    if package.sha256 != hex::encode(hash.finish().as_ref())
        || file.metadata().map_err(|_| STORAGE)?.len() != package.size
    {
        return Err(VERIFY.into());
    }
    Ok(())
}

#[cfg(target_os = "macos")]
fn quarantine(file: &File, path: &Path, source: &str) -> Result<(), String> {
    use objc2::rc::autoreleasepool;
    use objc2_core_services::{
        kLSQuarantineDataURLKey, kLSQuarantineTypeKey, kLSQuarantineTypeWebDownload,
    };
    use objc2_foundation::{NSDictionary, NSString, NSURL, NSURLQuarantinePropertiesKey};
    use std::os::fd::AsRawFd;
    const ERROR: &str = "系统无法标记下载来源，请换用支持 macOS 扩展属性的目录。";
    autoreleasepool(|_| {
        let url = NSURL::from_file_path(path).ok_or(ERROR)?;
        let origin = NSURL::URLWithString(&NSString::from_str(source)).ok_or(ERROR)?;
        // SAFETY: Launch Services exports immutable, toll-free bridged keys.
        // Apple requires a string type and the real download URL for this dictionary.
        unsafe {
            let kind: &NSString = kLSQuarantineTypeWebDownload.as_ref();
            let kind_key: &NSString = kLSQuarantineTypeKey.as_ref();
            let data_key: &NSString = kLSQuarantineDataURLKey.as_ref();
            let fields: objc2::rc::Retained<NSDictionary<NSString, objc2::runtime::AnyObject>> =
                NSDictionary::from_slices(&[kind_key, data_key], &[kind, &origin]);
            url.setResourceValue_forKey_error(Some(&fields), NSURLQuarantinePropertiesKey)
                .map_err(|_| ERROR)?;
        }
        // Some filesystems ignore unsupported URL resource keys. Confirm that
        // the marker is present on the exact file we wrote before publishing.
        // SAFETY: the borrowed descriptor stays open, and a null buffer with a
        // zero length requests only the attribute size.
        let size = unsafe {
            libc::fgetxattr(
                file.as_raw_fd(),
                c"com.apple.quarantine".as_ptr(),
                std::ptr::null_mut(),
                0,
                0,
                0,
            )
        };
        if size <= 0 {
            return Err(ERROR.into());
        }
        Ok(())
    })
}

#[cfg(test)]
mod tests;
