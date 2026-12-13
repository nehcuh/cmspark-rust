//! Consume only bytes selected and previewed by the desktop. The store
//! never resolves a path. Lists go to peers; document bodies never do.
use super::*;
use std::collections::{HashMap, HashSet};

pub(crate) const MAX_FILES: usize = 200;
#[derive(Default)]
pub(crate) struct Batch {
    entries: Vec<Document>,
    descriptions: HashMap<String, String>,
    size: usize,
    pub scanned: usize,
    pub unsupported: usize,
    pub oversize: usize,
    pub failed: usize,
    pub truncated: bool,
    pub flattened: usize,
    pub metadata_dropped: usize,
}
pub(crate) enum Prepared {
    Template(crate::store::packs::install::Change),
    Directory(Batch),
    Skill(Document),
    Preview(String),
}
impl Prepared {
    pub(crate) fn skill(content: String) -> Result<Self> {
        let doc = Document::parse(&json!({"type":"skill.import","content":content}), true)?;
        Ok(Self::Skill(doc))
    }
    pub(crate) fn preview(content: String) -> Result<Self> {
        Document::parse(
            &json!({"type":"knowledge.preview","content":content}),
            false,
        )?;
        Ok(Self::Preview(content))
    }
    pub(crate) fn review(&self) -> (&'static str, String, &'static str) {
        match self {
            Self::Template(change) => change.review(),
            Self::Directory(b) => (
                "向本机知识库导入这些文档？",
                format!(
                    "已扫描 {} 个文件，候选 {} 篇，跳过 {} 项。{}\n重复正文会跳过。目录最多保留三层。资料会出现在配对面板中，后续可能作为模型上下文。不会发送原始路径。",
                    b.scanned,
                    b.entries.len(),
                    b.oversize + b.unsupported + b.failed,
                    if b.truncated {
                        "已达扫描上限。"
                    } else {
                        ""
                    }
                ),
                "导入资料",
            ),
            Self::Skill(doc) => (
                "保存为本机技能？",
                format!(
                    "名称 {}\n只保存 SKILL.md 文本。配对面板可查看和选用，后续可能作为模型上下文。不会安装或运行脚本，也不会自动激活。\n\n{}",
                    doc.id(),
                    excerpt(&doc.body)
                ),
                "保存文本技能",
            ),
            Self::Preview(text) => (
                "将解析后的完整正文交给已配对的面板预览？",
                format!(
                    "共 {} 个字符。此步不入库，回到面板确认后才保存。\n\n{}",
                    text.chars().count(),
                    excerpt(text)
                ),
                "发送预览",
            ),
        }
    }
}
fn excerpt(text: &str) -> String {
    text.chars().take(180).map(|c|if c.is_control()||matches!(c,'\u{200b}'..='\u{200f}'|'\u{202a}'..='\u{202e}'|'\u{2066}'..='\u{2069}'|'\u{feff}'){' '}else{c}).collect()
}
impl Batch {
    /// Invalid metadata never discards an otherwise safe sibling.
    pub(crate) fn description(&mut self, folder: &str, text: &str) -> Result<()> {
        if folder.is_empty() || self.descriptions.len() >= LIMIT {
            return Err(INVALID.into());
        }
        let (front, _) = crate::markdown::split(text).ok_or(INVALID)?;
        let fields = document::front_fields(front)?;
        let description = fields["description"]
            .as_str()
            .filter(|s| !s.trim().is_empty())
            .ok_or(INVALID)?;
        document::label(description, 500)?;
        self.descriptions
            .entry(folder.into())
            .or_insert_with(|| description.into());
        Ok(())
    }
    pub(crate) fn add(&mut self, folder: &str, text: String) -> Result<()> {
        if self.entries.len() >= MAX_FILES || self.size + text.len() > 8 * 1024 * 1024 {
            return Err(INVALID.into());
        }
        let mut doc = Document::parse(&json!({"type":"knowledge.import","content":text}), false)?;
        if !folder.is_empty() {
            let dest = folder.split('/').take(3).collect::<Vec<_>>().join("/");
            if folders::path(&dest).is_ok() {
                if dest != folder {
                    self.flattened += 1;
                }
                doc.meta["folder"] = json!(dest);
            } else {
                self.metadata_dropped += 1;
            }
        }
        self.size += text.len();
        self.entries.push(doc);
        Ok(())
    }
}

#[derive(Default)]
struct Catalog {
    folders: HashSet<(String, String)>,
    counts: HashMap<(String, String), usize>,
}
impl Catalog {
    fn existing(list: &Value) -> Result<Self> {
        let mut c = Self::default();
        for f in list["folders"].as_array().ok_or(INVALID)? {
            let key = (
                required(f, "bucket")?.to_owned(),
                required(f, "path")?.to_owned(),
            );
            if let Some((parent, _)) = key.1.rsplit_once('/') {
                *c.counts.entry((key.0.clone(), parent.into())).or_default() += 1;
            }
            c.folders.insert(key);
        }
        for doc in list["docs"].as_array().ok_or(INVALID)? {
            if let Some(folder) = doc["folder"].as_str().filter(|s| !s.is_empty()) {
                *c.counts
                    .entry((folders::bucket(doc).into(), folder.into()))
                    .or_default() += 1;
            }
        }
        Ok(c)
    }
    fn place(
        &mut self,
        db: &Store,
        doc: &mut Document,
        descriptions: &HashMap<String, String>,
    ) -> Result<bool> {
        let bucket = folders::bucket(&doc.meta);
        let original = doc.meta["folder"].as_str().ok_or(INVALID)?;
        let mut path = String::new();
        for part in original.split('/').filter(|p| !p.is_empty()) {
            let next = if path.is_empty() {
                part.into()
            } else {
                format!("{path}/{part}")
            };
            let key = (bucket.to_string(), next.clone());
            if !self.folders.contains(&key) {
                if self.folders.len() >= LIMIT {
                    break;
                }
                if !path.is_empty() {
                    let used = self
                        .counts
                        .entry((bucket.into(), path.clone()))
                        .or_default();
                    if *used >= 50 {
                        break;
                    }
                    *used += 1;
                }
                let description = descriptions
                    .get(&next)
                    .map(String::as_str)
                    .unwrap_or_default();
                db.db
                    .execute(
                        "INSERT INTO panel_folders(bucket,path,description) VALUES(?,?,?)",
                        params![bucket, next, description],
                    )
                    .map_err(db_error)?;
                self.folders.insert(key);
            }
            path = next;
        }
        while !path.is_empty() {
            let n = self
                .counts
                .entry((bucket.into(), path.clone()))
                .or_default();
            if *n < 50 {
                *n += 1;
                break;
            }
            path.truncate(path.rfind('/').unwrap_or(0));
        }
        let overflow = path != original;
        doc.meta["folder"] = json!(path);
        Ok(overflow)
    }
}
impl Store {
    pub(crate) fn import_reviewed(&self, batch: Prepared) -> Result<Reply> {
        if let Prepared::Preview(text) = batch {
            let mut reply =
                self.host_resources(&json!({"type":"knowledge.preview","content":text}))?;
            reply.response["import_content"] = json!(text);
            return Ok(reply);
        }
        let tx = self.db.unchecked_transaction().map_err(db_error)?;
        let (response, broadcast) = match batch {
            Prepared::Template(change) => self.install_reviewed(change)?,
            Prepared::Skill(doc) => {
                self.write_document(true, &doc, false)?;
                let list = self.panel_list(true)?;
                (list.clone(), vec![list])
            }
            Prepared::Directory(b) => {
                let mut catalog = Catalog::existing(&self.panel_list(false)?)?;
                let mut imported = 0;
                let mut overflow = 0;
                let mut duplicates = 0;
                for mut doc in b.entries {
                    let duplicate:bool=self.db.query_row("SELECT EXISTS(SELECT 1 FROM panel_documents WHERE skill=0 AND fingerprint=?)",
                        [fingerprint(&doc.body)],|r|r.get(0)).map_err(db_error)?;
                    if duplicate {
                        duplicates += 1;
                        continue;
                    }
                    if catalog.place(self, &mut doc, &b.descriptions)? {
                        overflow += 1
                    }
                    self.write_document(false, &doc, false)?;
                    imported += 1;
                }
                self.check_tree()?;
                let list = self.panel_list(false)?;
                let response = json!({
                    "type":"knowledge.import_directory_result","imported":imported,
                    "skippedOversize":b.oversize,"skippedUnsupported":b.unsupported,"skippedDuplicate":duplicates,
                    "failed":b.failed,"totalScanned":b.scanned,"flattenedDepth":b.flattened,"layerOverflow":overflow,
                    "folderMetaDropped":b.metadata_dropped,"truncated":b.truncated,"maxFiles":MAX_FILES,
                    "native_limit":true,
                    "errors":[],"docs":list["docs"],"folders":list["folders"]
                });
                (response, vec![list])
            }
            Prepared::Preview(_) => return Err(INVALID.into()),
        };
        tx.commit().map_err(db_error)?;
        Ok(Reply {
            response,
            broadcast,
        })
    }
}

#[test]
fn review_failure_rolls_back_documents_and_folders_together() {
    let db = Store::memory();
    let mut batch = Batch::default();
    batch.add("team", "First".into()).unwrap();
    db.db.execute_batch("CREATE TEMP TRIGGER fail_import BEFORE INSERT ON panel_documents BEGIN SELECT RAISE(ABORT,'synthetic'); END;").unwrap();
    assert!(db.import_reviewed(Prepared::Directory(batch)).is_err());
    let list = db.panel_list(false).unwrap();
    assert_eq!(list["docs"], json!([]));
    assert_eq!(list["folders"], json!([]));
}
