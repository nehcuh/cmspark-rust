//! A completed request may still be cancelled while waiting for GPUI.
//! Keep only a private, self-cleaning staged file until the job is accepted.
use super::*;
use crate::store::migrate::stage::{Output, Staged};
use std::sync::Arc;

pub struct PendingResponse {
    job: Job,
    destination: PathBuf,
    source: Source,
    original: Job,
    output: Arc<Output>,
    file: Staged,
}

impl Archive {
    pub fn respond(
        &self,
        doc: &Document,
        job: Job,
        stop: &AtomicBool,
        generate: impl FnOnce() -> Result<String>,
    ) -> Result<PendingResponse> {
        check(stop)?;
        if !job.active()
            || !job.kind.review_result()
            || job.parent != Some(doc.job.id)
            || doc.job.kind != Kind::Transcribe
            || !doc.job.saved()
            || doc.job.archive_only()
        {
            return Err(CHANGED.into());
        }
        // A review can have unconfirmed edits in memory. Its file hash alone
        // does not prove that the text and speaker labels match the saved rows.
        let saved = self.load(doc.job.id, stop)?;
        if saved.rows != doc.rows || saved.job.archive_only() {
            return Err(CHANGED.into());
        }
        let source = self.check_revision(doc)?;
        let info = source.file.metadata().map_err(|_| CHANGED)?;
        if info.uid() != unsafe { libc::geteuid() } || info.mode() & 0o077 != 0 {
            return Err("转写文件权限异常，请先检查。".into());
        }
        let destination = job.path(&self.0.meeting_dir()?)?;
        let output = Output::open(&self.0)?;
        let current = self.0.job(job.id)?;
        if !current.active()
            || current.parent != job.parent
            || current.kind != job.kind
            || current.path(&self.0.meeting_dir()?)? != destination
        {
            return Err(CHANGED.into());
        }
        source.check()?;
        check(stop)?;
        let text = zeroize::Zeroizing::new(generate()?);
        check(stop)?;
        source.check()?;
        if text.trim().is_empty() || text.len() > MAX_TEXT {
            return Err("模型结果为空或过长，未保存。".into());
        }
        let file = output.text(&text, stop)?;
        Ok(PendingResponse {
            job,
            destination,
            source,
            original: doc.job.clone(),
            output,
            file,
        })
    }
}

impl PendingResponse {
    pub fn publish(mut self, db: &Store, id: u64, kind: Kind, stop: &AtomicBool) -> Result<Job> {
        check(stop)?;
        if id != self.job.id || kind != self.job.kind {
            return Err(CHANGED.into());
        }
        let tx = db.db.unchecked_transaction().map_err(|_| WRITE)?;
        let current = db.job(id)?;
        let original = db.job(self.original.id)?;
        let dir = db.meeting_dir()?;
        if !current.active()
            || current.kind != kind
            || current.parent != Some(original.id)
            || current.path(&dir)? != self.destination
            || !original.saved()
            || original.kind != Kind::Transcribe
            || original.archive_only()
            || original.parent != self.original.parent
            || original.existing(&dir)? != self.source.path
        {
            return Err(CHANGED.into());
        }
        self.output.check()?;
        self.source.check()?;
        let name = self
            .destination
            .file_name()
            .and_then(|v| v.to_str())
            .ok_or(WRITE)?;
        self.file.publish(name)?;
        if !db.finish_job(id, "done", "已保存独立副本，请对照来源核实。")? {
            return Err(CHANGED.into());
        }
        let done = db.job(id)?;
        self.output.check()?;
        self.source.check()?;
        self.file.verify()?;
        check(stop)?;
        tx.commit().map_err(|_| WRITE)?;
        self.file.finish();
        Ok(done)
    }
}
