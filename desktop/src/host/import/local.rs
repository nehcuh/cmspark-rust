//! Scan a native selection once on a worker. Return validated text and
//! counts only. No path or ambient directory is sent to the model or panel.
use super::*;
use crate::{
    library::{
        directory::{Listing, Root},
        policy,
    },
    store::host_resources::import::{Batch, MAX_FILES},
};
use std::{fs::File, io::Read, path::Path};
use zeroize::Zeroizing;

const INVALID: &str = "无法安全读取所选资料。请选择未加密的本机普通文件或目录。";
const CHANGED: &str = "文件或目录在读取时已变化，请重新选择。";
const MAX_FILE: usize = 10 * 1024 * 1024;
const MAX_BYTES: usize = 32 * 1024 * 1024;
const MAX_ENTRIES: usize = 4096;
fn running(stop: &AtomicBool, started: Instant) -> Result<()> {
    if stop.load(Ordering::Acquire) || started.elapsed() > TTL {
        return Err(CANCELLED.into());
    }
    Ok(())
}
fn read(file: &File, size: usize) -> Result<Zeroizing<Vec<u8>>> {
    if size > MAX_FILE {
        return Err("文件超过 10 MiB。".into());
    }
    let mut data = Zeroizing::new(Vec::with_capacity(size));
    file.take(size as u64 + 1)
        .read_to_end(&mut data)
        .map_err(|_| INVALID)?;
    if data.len() != size {
        return Err(CHANGED.into());
    }
    Ok(data)
}
fn selected(path: &Path) -> Result<Zeroizing<Vec<u8>>> {
    let file = crate::library::directory::selected(path, false).map_err(|_| INVALID)?;
    let metadata = file.metadata().map_err(|_| INVALID)?;
    #[cfg(target_os = "macos")]
    {
        use std::os::macos::fs::MetadataExt;
        if metadata.st_flags() & (0x4000_0000 | libc::UF_HIDDEN) != 0 {
            return Err(INVALID.into());
        }
    }
    let bytes = read(&file, metadata.len().try_into().map_err(|_| INVALID)?)?;
    let again = crate::library::directory::selected(path, false).map_err(|_| CHANGED)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let stamp = |m: &std::fs::Metadata| {
            (
                m.dev(),
                m.ino(),
                m.size(),
                m.mtime(),
                m.mtime_nsec(),
                m.ctime(),
                m.ctime_nsec(),
            )
        };
        if stamp(&metadata) != stamp(&again.metadata().map_err(|_| CHANGED)?) {
            return Err(CHANGED.into());
        }
    }
    #[cfg(windows)]
    {
        use crate::library::directory::stamp;
        if stamp(&file).map_err(|_| CHANGED)? != stamp(&again).map_err(|_| CHANGED)? {
            return Err(CHANGED.into());
        }
    }
    Ok(bytes)
}

/// Read a single regular file picked by the desktop user. File paths stay
/// on this side of the parser boundary, including on failure.
pub(in crate::host) fn selected_attachment(
    path: &Path,
    database: &Path,
) -> Result<Zeroizing<Vec<u8>>> {
    if !database.is_absolute() {
        return Err(INVALID.into());
    }
    if !allowed(path, database, Kind::KnowledgeFile) {
        return Err("未添加附件。所选位置或文件名受限，请从普通文档目录选择可分享的文件。".into());
    }
    selected(path)
}

/// Called on a worker for one explicit desktop selection. The existing
/// document parser receives only file bytes and a validated extension.
pub(crate) fn read_minutes_file(path: &Path, database: &Path) -> Result<String> {
    if !allowed(path, database, Kind::KnowledgeFile) {
        return Err(INVALID.into());
    }
    let ext = path
        .extension()
        .and_then(|s| s.to_str())
        .ok_or(INVALID)?
        .to_ascii_lowercase();
    if !matches!(ext.as_str(), "md" | "txt" | "docx") {
        return Err("请选择 Markdown、TXT 或 DOCX 文件。".into());
    }
    let data = selected(path)?;
    let text = uploads::selected_text(&ext, &data, &AtomicBool::default())?;
    Ok(store::host_resources::minutes_text(&text, ext == "md")?.to_owned())
}

pub(super) fn prepare(
    source: Source,
    kind: Kind,
    stop: &AtomicBool,
    started: Instant,
) -> Result<Prepared> {
    running(stop, started)?;
    let result = match (kind, source) {
        (Kind::RemovePack, Source::Removal(change)) => Prepared::Template(change),
        (Kind::PackFolder | Kind::PackFile, Source::Selection(path)) => {
            let legacy = legacy_pack(&path, kind);
            let file = if kind == Kind::PackFolder {
                path.join("pack.yaml")
            } else {
                path.clone()
            };
            let zip = file
                .extension()
                .is_some_and(|e| e.eq_ignore_ascii_case("zip"));
            if !zip && file.file_name().is_none_or(|n| n != "pack.yaml") {
                return Err(INVALID.into());
            }
            let data = selected(&file)?;
            let parsed = uploads::template_manifest(&data, zip, stop)?;
            Prepared::Template(store::packs::install::Change::read(parsed, legacy)?)
        }
        (Kind::KnowledgeDir, Source::Selection(path)) => {
            let root = Root::open(&path).map_err(|_| INVALID)?;
            let mut scan = Scan {
                stop,
                started,
                entries: 0,
                bytes: 0,
                batch: Batch::default(),
            };
            scan.directory(&root.directory, "", 0)?;
            if !root.unchanged(&path) {
                return Err(CHANGED.into());
            }
            Prepared::Directory(scan.batch)
        }
        (Kind::KnowledgeFile, Source::Selection(path)) => {
            let data = selected(&path)?;
            let ext = path
                .extension()
                .and_then(|e| e.to_str())
                .ok_or(INVALID)?
                .to_ascii_lowercase();
            Prepared::preview(uploads::selected_text(&ext, &data, stop)?)?
        }
        (Kind::SkillDir, Source::Selection(path)) => {
            let root = Root::open(&path).map_err(|_| INVALID)?;
            let data = selected(&path.join("SKILL.md"))?;
            if !root.unchanged(&path) {
                return Err(CHANGED.into());
            }
            Prepared::skill(std::str::from_utf8(&data).map_err(|_| INVALID)?.into())?
        }
        (Kind::SkillZip, source) => {
            let bytes = match source {
                Source::Selection(path) => selected(&path)?,
                Source::Removal(_) => return Err(INVALID.into()),
                Source::Zip(raw) => {
                    use base64::{Engine as _, engine::general_purpose::STANDARD};
                    Zeroizing::new(STANDARD.decode(raw).map_err(|_| INVALID)?)
                }
            };
            Prepared::skill(uploads::selected_manifest(&bytes, stop)?)?
        }
        _ => return Err(INVALID.into()),
    };
    running(stop, started)?;
    Ok(result)
}

struct Scan<'a> {
    stop: &'a AtomicBool,
    started: Instant,
    entries: usize,
    bytes: usize,
    batch: Batch,
}
impl Scan<'_> {
    fn directory(&mut self, dir: &File, folder: &str, depth: usize) -> Result<()> {
        let mut listing = Listing::new(dir).map_err(|_| INVALID)?;
        while let Some(entry) = listing.next().map_err(|_| INVALID)? {
            running(self.stop, self.started)?;
            if self.entries >= MAX_ENTRIES || self.batch.scanned >= MAX_FILES {
                self.batch.truncated = true;
                return Ok(());
            }
            self.entries += 1;
            let Ok(name) = entry.name.to_str() else {
                self.batch.unsupported += 1;
                continue;
            };
            if !policy::visible(name) {
                self.batch.unsupported += 1;
                continue;
            }
            let Some(child) = entry.inspect(dir) else {
                self.batch.unsupported += 1;
                continue;
            };
            if child.is_directory() {
                if depth >= 8 {
                    self.batch.unsupported += 1;
                    continue;
                }
                let Some(file) = child.open(dir) else {
                    self.batch.failed += 1;
                    continue;
                };
                let path = if folder.is_empty() {
                    name.to_owned()
                } else {
                    format!("{folder}/{name}")
                };
                self.directory(&file, &path, depth + 1)?;
                if !child.unchanged(dir, &file) {
                    return Err(CHANGED.into());
                }
                if self.batch.truncated {
                    break;
                }
                continue;
            }
            let meta = name == "_folder.md";
            if !meta {
                self.batch.scanned += 1;
            }
            let ext = name
                .rsplit_once('.')
                .map(|(_, e)| e.to_ascii_lowercase())
                .unwrap_or_default();
            if !matches!(
                ext.as_str(),
                "txt"
                    | "md"
                    | "markdown"
                    | "docx"
                    | "xlsx"
                    | "pptx"
                    | "pdf"
                    | "odt"
                    | "ods"
                    | "odp"
                    | "csv"
                    | "tsv"
                    | "html"
                    | "htm"
            ) {
                self.batch.unsupported += 1;
                continue;
            }
            if child.size() > MAX_FILE {
                self.batch.oversize += 1;
                continue;
            }
            if self.bytes + child.size() > MAX_BYTES {
                self.batch.truncated = true;
                break;
            }
            let Some(file) = child.open(dir) else {
                self.batch.failed += 1;
                continue;
            };
            self.bytes += child.size();
            let bytes = read(&file, child.size())?;
            if !child.unchanged(dir, &file) {
                return Err(CHANGED.into());
            }
            if meta {
                if std::str::from_utf8(&bytes)
                    .map_err(|_| INVALID.into())
                    .and_then(|text| self.batch.description(folder, text))
                    .is_err()
                {
                    self.batch.metadata_dropped += 1;
                }
            } else if uploads::selected_text(&ext, &bytes, self.stop)
                .and_then(|text| self.batch.add(folder, text))
                .is_err()
            {
                self.batch.failed += 1;
            }
        }
        Ok(())
    }
}

// The sole hidden-directory exception is one explicitly selected legacy
// user manifest. No sibling file or profile is opened.
fn legacy_pack(path: &Path, kind: Kind) -> Option<&str> {
    let folder = match kind {
        Kind::PackFile if path.file_name()? == "pack.yaml" => path.parent()?,
        Kind::PackFolder => path,
        _ => return None,
    };
    let id = folder.file_name()?.to_str()?;
    let root = folder.ancestors().nth(3)?;
    if !store::packs::install::identifier(id)
        || !policy::visible(id)
        || folder != root.join("packs").join("installed").join(id)
        || policy::legacy_root(root)? != ".cmspark-agent"
    {
        return None;
    }
    Some(id)
}
pub(super) fn allowed(path: &Path, database: &Path, kind: Kind) -> bool {
    if (policy::root(path).is_none() && legacy_pack(path, kind).is_none())
        || path.as_os_str().len() > 4096
    {
        return false;
    }
    let lower = |p: &Path| PathBuf::from(p.to_string_lossy().to_lowercase());
    let file = lower(path);
    let db = lower(database);
    !file.starts_with(&db) && !db.starts_with(&file)
}

#[cfg(test)]
mod minutes_tests {
    use super::read_minutes_file;
    use crate::execution::fixture_project;
    use std::{
        fs,
        io::{Cursor, Write},
    };
    use zip::{ZipWriter, write::SimpleFileOptions};

    #[test]
    fn restricted_attachment_explains_the_location_without_exposing_the_path() {
        let fixture = fixture_project();
        let root = fixture.path().canonicalize().unwrap();
        let path = root.join("AppData").join("private-note.txt");
        let error = super::selected_attachment(&path, &root.join("database")).unwrap_err();
        assert!(error.contains("位置或文件名受限"));
        assert!(!error.contains("AppData") && !error.contains("private-note"));
    }

    #[test]
    fn minutes_file_accepts_only_complete_protected_text_and_passive_docx() {
        let fixture = fixture_project();
        let root = fixture.path().canonicalize().unwrap();
        let database = root.join("database");
        fs::create_dir(&database).unwrap();
        let read = |name: &str| read_minutes_file(&root.join(name), &database);
        fs::write(
            root.join("SKILL.md"),
            "\u{feff}---\nname: local-source\n---\n仅供本场参考\n",
        )
        .unwrap();
        assert_eq!(read("SKILL.md").unwrap(), "仅供本场参考");
        fs::write(root.join("notes.TXT"), "会议背景\n核对编号").unwrap();
        assert_eq!(read("notes.TXT").unwrap(), "会议背景\n核对编号");
        let mut archive = ZipWriter::new(Cursor::new(Vec::new()));
        for (path, text) in [
            (
                "word/document.xml",
                "<w:document><w:body><w:p><w:r><w:t>参考正文</w:t></w:r></w:p></w:body></w:document>",
            ),
            ("word/_rels/document.xml.rels", "UNREAD"),
            ("word/vbaProject.bin", "UNREAD"),
        ] {
            archive
                .start_file(path, SimpleFileOptions::default())
                .unwrap();
            archive.write_all(text.as_bytes()).unwrap();
        }
        fs::write(
            root.join("brief.docx"),
            archive.finish().unwrap().into_inner(),
        )
        .unwrap();
        assert_eq!(read("brief.docx").unwrap(), "参考正文");
        for (name, text) in [
            ("database/notes.txt", "私有记录"),
            ("hidden.exe", "不可读取"),
            (".hidden.txt", "不可读取"),
            ("broken.docx", "not a document"),
            ("empty.md", "---\nname: empty\n---\n"),
            ("broken.md", "---\nname: hidden\nincomplete"),
            ("unsafe.md", "-----BEGIN PRIVATE KEY-----"),
            ("control.txt", "text\u{202e}hidden"),
        ] {
            fs::write(root.join(name), text).unwrap();
            assert!(read(name).is_err(), "{name}");
        }
        fs::write(root.join("long.md"), "x".repeat(100_001)).unwrap();
        assert!(read("long.md").is_err());
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(root.join("notes.TXT"), root.join("linked.txt")).unwrap();
            assert!(read("linked.txt").is_err());
            fs::hard_link(root.join("notes.TXT"), root.join("alias.txt")).unwrap();
            assert!(read("alias.txt").is_err());
        }
        assert_eq!(fs::read_dir(database).unwrap().count(), 1);
    }
}
