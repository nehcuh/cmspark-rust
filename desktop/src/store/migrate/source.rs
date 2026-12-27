//! Access only the documented files under an explicitly selected data root.
//! Read through checked descriptors on both passes. Never traverse audio/
//! (temporary retention), links, attachments, profiles or external paths.
use super::*;
use crate::library::directory::{Entry, Listing};
use serde::de::DeserializeOwned;
use std::{collections::BTreeMap, io::Read};
use zeroize::Zeroizing;

const MAX_JSON: usize = 32 * 1024 * 1024;
const MAX_JSON_TOTAL: usize = 128 * 1024 * 1024;
const MAX_RECORDING: usize = 32 * 1024 * 1024 * 1024;
const MAX_RECORDINGS_TOTAL: u64 = 128 * 1024 * 1024 * 1024;

pub(super) struct Folder<'a> {
    dir: &'a File,
    children: BTreeMap<String, Entry>,
}
impl Folder<'_> {
    pub fn has(&self, name: &str) -> bool {
        self.children.contains_key(name)
    }
    pub fn names(&self) -> impl Iterator<Item = &str> {
        self.children.keys().map(String::as_str)
    }
    fn checked<T>(
        &self,
        name: &str,
        directory: bool,
        use_file: impl FnOnce(&mut File, usize) -> Result<T>,
    ) -> Result<T> {
        let entry = self.children.get(name).ok_or(INVALID)?;
        let child = entry.inspect(self.dir).ok_or(INVALID)?;
        if child.is_directory() != directory {
            return Err(INVALID.into());
        }
        let mut file = child.open(self.dir).ok_or(CHANGED)?;
        let result = use_file(&mut file, child.size())?;
        if !child.unchanged(self.dir, &file) {
            return Err(CHANGED.into());
        }
        Ok(result)
    }
}

pub(super) struct Scan<'a> {
    pub batch: Batch,
    pub only: Option<&'a Scope>,
    pub stop: &'a AtomicBool,
    pub(super) known: HashMap<String, String>,
    output: Option<&'a recovery::Journal<'a>>,
    remaining: usize,
    pub(super) remaining_messages: usize,
    json: usize,
    media: u64,
    seal: Context,
}

impl Scan<'_> {
    pub(super) fn seal_project_revision(&mut self, revision: i64) {
        self.seal.update(b"projects-revision");
        self.seal.update(&revision.to_le_bytes());
    }
    fn list<'a>(&mut self, dir: &'a File) -> Result<Folder<'a>> {
        let mut stream = Listing::new(dir).map_err(|_| INVALID)?;
        let mut children = BTreeMap::new();
        while let Some(entry) = stream.next().map_err(|_| INVALID)? {
            check(self.stop)?;
            self.remaining = self.remaining.checked_sub(1).ok_or(LIMIT)?;
            if let Ok(name) = entry.name.to_str() {
                children.insert(name.to_owned(), entry);
            }
        }
        Ok(Folder { dir, children })
    }

    pub fn sub<T>(
        &mut self,
        parent: &Folder<'_>,
        name: &str,
        read: impl FnOnce(&mut Self, &Folder<'_>) -> Result<T>,
    ) -> Result<T> {
        check(self.stop)?;
        parent.checked(name, true, |file, _| {
            self.identify(name, file)?;
            let sub = self.list(file)?;
            read(self, &sub)
        })
    }

    fn identify(&mut self, name: &str, file: &File) -> Result<()> {
        let m = file.metadata().map_err(|_| INVALID)?;
        self.seal.update(name.as_bytes());
        self.seal.update(&[0]);
        #[cfg(windows)]
        windows::identify(&mut self.seal, file)?;
        #[cfg(unix)]
        {
            self.seal.update(&m.dev().to_le_bytes());
            self.seal.update(&m.ino().to_le_bytes());
            self.seal.update(&m.ctime().to_le_bytes());
            self.seal.update(&m.ctime_nsec().to_le_bytes());
        }
        self.seal.update(&m.len().to_le_bytes());
        Ok(())
    }

    pub fn json<T: DeserializeOwned>(&mut self, dir: &Folder<'_>, name: &str) -> Result<T> {
        serde_json::from_slice(&self.json_bytes(dir, name)?).map_err(|_| INVALID.into())
    }

    // Invalid optional sidecar contents are distinct from a missing,
    // over-limit, moved or linked source. The latter abort the whole import.
    pub fn json_bytes(&mut self, dir: &Folder<'_>, name: &str) -> Result<Zeroizing<Vec<u8>>> {
        check(self.stop)?;
        dir.checked(name, false, |file, size| {
            if size > MAX_JSON || size > MAX_JSON_TOTAL - self.json {
                return Err(LIMIT.into());
            }
            self.json += size;
            self.identify(name, file)?;
            let mut bytes = Zeroizing::new(vec![0; size]);
            file.read_exact(&mut bytes).map_err(|_| INVALID)?;
            self.seal.update(&bytes);
            Ok(bytes)
        })
    }

    pub fn item<T: Serialize>(&mut self, key: String, data: T) -> Result<Option<Item<T>>> {
        let revision = hash(&serde_json::to_vec(&data).map_err(|_| INVALID)?);
        if let Some(old) = self.known.get(&key) {
            if *old == revision {
                self.batch.counts.duplicates += 1
            } else {
                self.batch.counts.conflicts += 1
            }
            return Ok(None);
        }
        Ok(Some(Item {
            key,
            revision,
            data,
        }))
    }

    pub fn recording(
        &mut self,
        dir: &Folder<'_>,
        name: &str,
        ext: &str,
        key: &str,
    ) -> Result<Recording> {
        check(self.stop)?;
        dir.checked(name, false, |file, size| {
            if size <= 44 {
                return Err(INVALID.into());
            }
            if size > MAX_RECORDING || size as u64 > MAX_RECORDINGS_TOTAL - self.media {
                return Err(LIMIT.into());
            }
            self.media += size as u64;
            self.identify(name, file)?;
            let mut head = [0; 44];
            file.read_exact(&mut head).map_err(|_| INVALID)?;
            let valid = match ext {
                "wav" => &head[..4] == b"RIFF" && &head[8..12] == b"WAVE",
                "mp4" => &head[4..8] == b"ftyp",
                "webm" => head[..4] == [0x1a, 0x45, 0xdf, 0xa3],
                _ => false,
            };
            if !valid {
                return Err(INVALID.into());
            }
            self.seal.update(&head);
            let mut staged = None;
            // Preview needs only metadata and the signature. Stream the rest
            // on confirmation, with a stop check at each bounded block.
            if let Some(output) = self.output
                && !self.known.contains_key(key)
            {
                staged = Some(output.stage(self.stop, ext, |tmp| {
                    tmp.append(&head)?;
                    let mut remaining = size - head.len();
                    let mut block = vec![0u8; 256 * 1024];
                    while remaining > 0 {
                        check(self.stop)?;
                        let n = remaining.min(block.len());
                        file.read_exact(&mut block[..n]).map_err(|_| CHANGED)?;
                        tmp.append(&block[..n])?;
                        remaining -= n;
                    }
                    Ok(())
                })?);
            }
            let meta = file.metadata().map_err(|_| CHANGED)?;
            Ok(Recording {
                name: name.into(),
                ext: ext.into(),
                size,
                #[cfg(unix)]
                modified: (meta.mtime(), meta.mtime_nsec()),
                #[cfg(windows)]
                modified: windows::modified(&meta),
                partial: name.ends_with(".partial.webm"),
                staged,
            })
        })
    }
}

pub(super) fn load(
    root: &Root,
    db: &Connection,
    output: Option<&recovery::Journal<'_>>,
    stop: &AtomicBool,
    only: Option<&Scope>,
) -> Result<Batch> {
    let known = save::read(db, stop, || save::known(db))?;
    let mut scan = Scan {
        batch: Batch::default(),
        only,
        stop,
        known,
        output,
        remaining: 30_000,
        remaining_messages: archive::transcript::MAX_BATCH,
        json: 0,
        media: 0,
        seal: Context::new(&SHA256),
    };
    let files = scan.list(&root.directory)?;
    let threads = files.has("threads");
    let meetings = files.has("meetings");
    let config = files.has("config.json");
    let hidden = files.has("mini-hidden");
    if !threads && !meetings && !config && !hidden {
        return Err("未找到旧版档案，请选择旧版数据目录或完整备份。".into());
    }
    let kind = only.map(|s| s.kind);
    if threads && kind != Some(Kind::Project) {
        // Recheck the linked source dialog of a single meeting, but do not
        // queue that dialog, any other records or optional preferences.
        let owner = if meetings && kind == Some(Kind::Meeting) {
            scan.sub(&files, "meetings", archive::selected_owner)?
        } else {
            None
        };
        scan.sub(&files, "threads", |scan, dir| {
            archive::dialogs(scan, dir, db, owner.as_deref())
        })?;
    }
    if files.has("projects.json") && matches!(kind, None | Some(Kind::Project | Kind::Membership)) {
        groups::read(&mut scan, &files, db)?;
    }
    if meetings && matches!(kind, None | Some(Kind::Meeting)) {
        scan.sub(&files, "meetings", archive::meetings)?;
    }
    if only.is_some()
        && (scan.batch.counts.rows.len() != 1 || Some(&scan.batch.counts.rows[0].scope) != only)
    {
        return Err("旧版索引中已找不到这项记录或标识不唯一，请重新预检完整目录。".into());
    }
    if config && only.is_none() {
        archive::settings(&mut scan, &files, db)?;
    }
    // DesktopMini and WindowsMini both create an empty marker when hiding
    // Mini. Seal it on both passes without reading unrelated desktop files.
    if hidden && only.is_none() {
        files.checked("mini-hidden", false, |file, size| {
            if size != 0 {
                return Err(INVALID.into());
            }
            scan.identify("mini-hidden", file)
        })?;
    }
    // Partial dialog/meeting exports alone cannot establish the tray default.
    if only.is_none() && (config || hidden) {
        save::read(db, stop, || {
            scan.batch.counts.preferences.offer_mini(db, !hidden)
        })?;
    }
    check(stop)?;
    scan.batch.seal = hex::encode(scan.seal.finish());
    Ok(scan.batch)
}
