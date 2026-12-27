//! Export one explicitly selected saved artifact. Neither its media nor
//! siblings, context documents or old prompts enter the passive collection.
use super::{Archive, CHANGED, Document, Kind, Result, WRITE, check, signature};
use serde_json::{Value, json};
use std::{
    sync::{Arc, atomic::AtomicBool},
    time::{Duration, Instant},
};

const EXPIRED: &str = "本次确认已过期，请重新核对会议内容。";
const DUPLICATE: &str = "本机知识库中已有相同正文，未重复添加或覆盖。";

/// Intentionally not Clone. One prompt covers one version for at most 90 s.
pub(crate) struct KnowledgePreview {
    pub(crate) source: Arc<Document>,
    pub(crate) description: String,
    created: Instant,
    hash: String,
}

fn markdown(doc: &Document) -> Result<(String, usize)> {
    if !doc.job.saved()
        || doc.job.archive_only()
        || !matches!(doc.job.kind, Kind::Transcribe | Kind::Minutes)
    {
        return Err("只能选择已保存的本版转写或纪要。".into());
    }
    let title = format!("会议 · {} #{}", doc.job.kind.label(), doc.job.id);
    let body = doc.render()?;
    // Keep source metadata separate from the text so the panel can detect
    // identical content even if a transcript was copied into another job.
    let content = format!(
        "---\ntitle: {}\ntype: domain_knowledge\ntags: [meeting]\n---\n{body}",
        json!(title)
    );
    Ok((content, body.chars().count()))
}

impl Archive {
    pub(crate) fn preview_knowledge(
        &self,
        doc: Arc<Document>,
        stop: &AtomicBool,
    ) -> Result<KnowledgePreview> {
        check(stop)?;
        let (content, count) = markdown(&doc)?;
        let saved = self.load(doc.job.id, stop)?;
        if saved.version != doc.version
            || saved.hash != doc.hash
            || saved.rows != doc.rows
            || saved.notes != doc.notes
        {
            return Err(CHANGED.into());
        }
        let reply = self
            .0
            .host_resources(&json!({"type":"knowledge.preview","content":content}))?
            .response;
        check(stop)?;
        reject_duplicate(&reply)?;
        let kind = if doc.job.kind == Kind::Transcribe {
            "本版全部转写、时间和署名"
        } else {
            "本版纪要全文及已有引文"
        };
        let description = format!(
            "会议文件 #{} · {kind}，共 {count} 字。\n仅添加这一份文字，不包含录音、视频或其他版本。已配对的 Chrome 侧栏可查看内容。后续对话选用这份资料时，文字可能发送到所选模型。\n本次不会调用模型，也不会自动加入对话。",
            doc.job.id
        );
        Ok(KnowledgePreview {
            source: doc,
            description,
            created: Instant::now(),
            hash: signature(&content),
        })
    }

    pub(crate) fn publish_knowledge(
        &self,
        preview: KnowledgePreview,
        stop: &AtomicBool,
    ) -> Result<String> {
        check(stop)?;
        if preview.created.elapsed() >= Duration::from_secs(90) {
            return Err(EXPIRED.into());
        }
        let source = self.check_revision(&preview.source)?;
        let (content, _) = markdown(&preview.source)?;
        if preview.hash != signature(&content) {
            return Err(CHANGED.into());
        }
        let source_taints = self.0.job_taints(preview.source.job.id)?;
        let request = json!({
            "type": "knowledge.import",
            "user_gesture": true,
            "content": content,
            "source_taints": source_taints.to_mask(),
        });
        let tx = self.0.db.unchecked_transaction().map_err(|_| WRITE)?;
        let reply = self.0.write_host_knowledge(&request)?.response;
        reject_duplicate(&reply)?;
        if reply["type"] != "knowledge.list" {
            return Err(WRITE.into());
        }
        let id = reply["imported"]["id"].as_str().ok_or(WRITE)?;
        source.check()?;
        check(stop)?;
        if preview.created.elapsed() >= Duration::from_secs(90) {
            return Err(EXPIRED.into());
        }
        tx.commit().map_err(|_| WRITE)?;
        Ok(id.to_owned())
    }
}

fn reject_duplicate(reply: &Value) -> Result<()> {
    if reply.get("duplicate_of").is_some() || reply["type"] == "knowledge.import_rejected" {
        return Err(DUPLICATE.into());
    }
    Ok(())
}
