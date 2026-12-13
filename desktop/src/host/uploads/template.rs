//! Runs exclusively in the disposable document worker. Only pack.yaml, at the
//! root or inside one directory, can be read. No archive member hits disk.
use super::{INVALID, Result};
use serde_yaml_ng::Value;
use std::io::{Cursor, Read};
use zip::ZipArchive;

const MAX: usize = 64 * 1024;

fn archive(data: &[u8]) -> Result<String> {
    let mut zip = ZipArchive::new(Cursor::new(data)).map_err(|_| INVALID)?;
    // A minimal ZIP consists of a single pack.yaml plus an optional directory.
    if !(1..=2).contains(&zip.len()) {
        return Err(INVALID.into());
    }
    let mut entry = None;
    let mut parent = None;
    let mut folder = None;
    for index in 0..zip.len() {
        let file = zip.by_index_raw(index).map_err(|_| INVALID)?;
        let name = file.name();
        if file.encrypted()
            || file.is_symlink()
            || file.enclosed_name().is_none()
            || name.contains(['\\', ':', '\0'])
            || name.as_bytes() != file.name_raw()
        {
            return Err(INVALID.into());
        }
        if file.is_dir() {
            let label = name
                .strip_suffix('/')
                .filter(|s| crate::library::policy::visible(s))
                .ok_or(INVALID)?;
            if file.size() != 0 || folder.is_some() {
                return Err(INVALID.into());
            }
            folder = Some(label.to_owned());
            continue;
        }
        if !file.is_file()
            || entry.is_some()
            || file.size() == 0
            || file.size() > MAX as u64
            || file.size() > file.compressed_size().saturating_mul(100)
        {
            return Err(INVALID.into());
        }
        if name != "pack.yaml" {
            let label = name
                .strip_suffix("/pack.yaml")
                .filter(|s| crate::library::policy::visible(s))
                .ok_or(INVALID)?;
            parent = Some(label.to_owned());
        }
        entry = Some((index, file.size()));
    }
    if folder.is_some() && folder != parent {
        return Err(INVALID.into());
    }
    let (index, len) = entry.ok_or(INVALID)?;
    let file = zip.by_index(index).map_err(|_| INVALID)?;
    let mut text = String::new();
    file.take(len + 1)
        .read_to_string(&mut text)
        .map_err(|_| INVALID)?;
    if text.len() as u64 != len {
        return Err(INVALID.into());
    }
    Ok(text)
}

fn bounded(value: &Value, depth: usize, left: &mut usize) -> bool {
    if *left == 0 || depth > 6 {
        return false;
    }
    *left -= 1;
    match value {
        Value::Tagged(_) => false,
        Value::Mapping(m) => m.iter().all(|(k, v)| {
            k.as_str().is_some_and(|s| s.len() <= 64 && s != "<<") && bounded(v, depth + 1, left)
        }),
        Value::Sequence(rows) => rows.iter().all(|v| bounded(v, depth + 1, left)),
        _ => true,
    }
}

pub(super) fn parse(data: &[u8], zip: bool) -> Result<String> {
    let owned;
    let raw = if zip {
        if !data.starts_with(b"PK\x03\x04") {
            return Err(INVALID.into());
        }
        owned = archive(data)?;
        &owned
    } else {
        if data.len() > MAX {
            return Err(INVALID.into());
        }
        std::str::from_utf8(data).map_err(|_| INVALID)?
    };
    // Reject anchors before deserialization, including in flow maps. The
    // legacy writer uses noRefs. Anchor-free aliases cannot resolve, and tags
    // or merge keys never cross the shape check below.
    if raw.contains('&') || raw.lines().count() > 2048 || raw.contains('\0') {
        return Err(INVALID.into());
    }
    let value = serde_yaml_ng::from_str::<Value>(raw).map_err(|_| INVALID)?;
    if !value.is_mapping() || !bounded(&value, 0, &mut 2048) {
        return Err(INVALID.into());
    }
    let json = serde_json::to_string(&value).map_err(|_| INVALID)?;
    if json.len() > MAX {
        return Err(INVALID.into());
    }
    Ok(json)
}
