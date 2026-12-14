//! Reuse the archive's private, no-clobber output and rollback primitives.
//! Models live in a separate application directory, never under Meetings.
use super::*;

pub(crate) struct Staged(stage::Staged);
impl Staged {
    pub(crate) fn retain(mut self) {
        self.0.finish()
    }
}
impl Store {
    pub(crate) fn weight_path(&self, name: &str) -> Result<PathBuf> {
        if !matches!(
            name,
            "ggml-small.bin"
                | "ggml-medium.bin"
                | "ggml-large-v3-turbo.bin"
                | crate::transcription::catalog::speaker::NAME
        ) {
            return Err(WRITE.into());
        }
        let base = self.directory()?;
        let root = Root::open_store(base).map_err(|_| INVALID)?;
        let path = base.join("SpeechModels");
        if !path.try_exists().map_err(|_| WRITE)? {
            #[cfg(unix)]
            {
                use std::os::fd::AsRawFd;
                // SAFETY: use a constant NUL-terminated component inside the
                // descriptor checked above; never follow a parent replacement.
                if unsafe {
                    libc::mkdirat(root.directory.as_raw_fd(), c"SpeechModels".as_ptr(), 0o700)
                } != 0
                {
                    return Err(WRITE.into());
                }
            }
            #[cfg(windows)]
            stage::create_private_directory(&path)?;
        }
        #[cfg(not(target_os = "macos"))]
        if !root.same_directory(base) {
            return Err(CHANGED.into());
        }
        #[cfg(target_os = "macos")]
        if identity(&root.directory.metadata().map_err(|_| CHANGED)?)
            != identity(
                &Root::open_store(base)
                    .map_err(|_| CHANGED)?
                    .directory
                    .metadata()
                    .map_err(|_| CHANGED)?,
            )
        {
            return Err(CHANGED.into());
        }
        Root::open_store(&path).map_err(|_| CHANGED)?;
        Output::private(path.clone())?.check()?;
        Ok(path.join(name))
    }
    pub(crate) fn install_weight(
        &self,
        name: &str,
        stop: &AtomicBool,
        write: impl FnOnce(&mut File) -> Result<()>,
    ) -> Result<Staged> {
        let dest = self.weight_path(name)?;
        let output = Output::private(dest.parent().ok_or(WRITE)?.to_owned())?;
        #[cfg(unix)]
        let mut file = output.stage(stop, write)?;
        #[cfg(windows)]
        let mut file = output.stage_with_suffix(stop, "", write)?;
        check(stop)?;
        output.check()?;
        file.publish(name)?;
        output.check()?;
        check(stop)?;
        Ok(Staged(file))
    }
}
