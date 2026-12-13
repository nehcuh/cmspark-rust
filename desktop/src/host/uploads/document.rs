use super::{AtomicBool, INVALID, MAX_TEXT, MIB, Result, TOO_LONG, worker};
use quick_xml::{Reader, events::Event};
use std::io::{Cursor, Read};
use zip::ZipArchive;

const UNSUPPORTED: &str = "请使用 UTF-8 文本、CSV、PDF、DOCX、XLSX、PPTX、ODT、ODS 或 ODP。旧版 Office 和 WPS 请先另存为上述格式。";

pub(super) fn extract(ext: &str, mime: &str, data: &[u8], stop: &AtomicBool) -> Result<String> {
    let normal = matches!(mime, "application/octet-stream" | "binary/octet-stream");
    let text = match ext {
        "pdf" if normal || matches!(mime, "application/pdf" | "application/wps-office.pdf") => {
            worker::extract(b'p', data, stop)?
        }
        "docx" | "xlsx" | "pptx" | "odt" | "ods" | "odp" => {
            let (kind, expected) = match ext {
                "docx" => (
                    b'w',
                    "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
                ),
                "xlsx" => (
                    b'x',
                    "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
                ),
                "pptx" => (
                    b's',
                    "application/vnd.openxmlformats-officedocument.presentationml.presentation",
                ),
                "odt" => (b'o', "application/vnd.oasis.opendocument.text"),
                "ods" => (b'o', "application/vnd.oasis.opendocument.spreadsheet"),
                _ => (b'o', "application/vnd.oasis.opendocument.presentation"),
            };
            if !normal
                && mime != expected
                && mime.strip_prefix("application/wps-office.") != Some(ext)
            {
                return Err(INVALID.into());
            }
            worker::extract(kind, data, stop)?
        }
        "txt" | "md" | "markdown" | "csv" | "tsv" | "json" | "jsonl" | "html" | "htm" | "log"
            if normal
                || mime.starts_with("text/")
                || matches!(mime, "application/json" | "application/vnd.ms-excel") =>
        {
            if data.len() > MAX_TEXT {
                return Err(TOO_LONG.into());
            }
            let body = std::str::from_utf8(data).map_err(|_| UNSUPPORTED)?;
            body.strip_prefix('\u{feff}').unwrap_or(body).to_owned()
        }
        _ => return Err(UNSUPPORTED.into()),
    };
    if text.trim().is_empty()
        || text
            .chars()
            .any(|c| c.is_control() && !matches!(c, '\r' | '\n' | '\t' | '\u{c}'))
    {
        return Err(INVALID.into());
    }
    Ok(text)
}

// Read only known document bodies. Ignore all relations, embedded objects,
// styles, scripts, macros and media. Never expand a ZIP into the filesystem.
pub(super) fn office(kind: u8, data: &[u8]) -> Result<String> {
    let mut zip = ZipArchive::new(Cursor::new(data)).map_err(|_| INVALID)?;
    if zip.len() > 2048 {
        return Err(INVALID.into());
    }
    let mut members = vec![];
    let mut total = 0;
    for index in 0..zip.len() {
        let member = zip.by_index_raw(index).map_err(|_| INVALID)?;
        if member.encrypted()
            || member.is_symlink()
            || member.enclosed_name().is_none()
            || member.name().contains(['\\', ':'])
        {
            return Err(INVALID.into());
        }
        let name = member.name();
        let number = |prefix: &str| {
            name.strip_prefix(prefix)?
                .strip_suffix(".xml")?
                .parse::<u32>()
                .ok()
                .filter(|n| *n > 0)
        };
        let key = match (kind, name) {
            (b'w', "word/document.xml") | (b'o', "content.xml") => Some(1),
            (b'x', "xl/sharedStrings.xml") => Some(0),
            (b'x', _) => number("xl/worksheets/sheet"),
            (b's', _) => number("ppt/slides/slide"),
            _ => None,
        };
        if let Some(key) = key {
            let size = member.size();
            if !member.is_file()
                || size > 8 * MIB as u64
                || size > member.compressed_size().saturating_mul(200)
            {
                return Err(INVALID.into());
            }
            total += size;
            if total > 24 * MIB as u64 || members.len() >= 256 {
                return Err(INVALID.into());
            }
            members.push((key, index, size));
        }
    }
    members.sort_unstable();
    if members.windows(2).any(|pair| pair[0].0 == pair[1].0) {
        return Err(INVALID.into());
    }
    let mut shared = vec![];
    let mut out = String::new();
    for (key, index, size) in members {
        let member = zip.by_index(index).map_err(|_| INVALID)?;
        let mut xml = vec![];
        member
            .take(size + 1)
            .read_to_end(&mut xml)
            .map_err(|_| INVALID)?;
        if xml.len() as u64 != size {
            return Err(INVALID.into());
        }
        if kind == b'x' && key > 0 {
            out.push_str(&format!("\n[工作表 {key}]\n"));
        }
        if kind == b's' {
            out.push_str(&format!("\n[幻灯片 {key}]\n"));
        }
        parse_xml(kind, key, &xml, &mut shared, &mut out)?;
    }
    Ok(out)
}

fn parse_xml(
    kind: u8,
    key: u32,
    xml: &[u8],
    shared: &mut Vec<String>,
    out: &mut String,
) -> Result<()> {
    let mut r = Reader::from_reader(xml);
    r.config_mut().expand_empty_elements = true;
    let mut depth = 0usize;
    let mut root = false;
    let mut capture = None;
    let mut shared_cell = false;
    let mut field = String::new();
    let mut chars = 0usize;
    let base = out.len();
    loop {
        match r.read_event().map_err(|_| INVALID)? {
            Event::Start(tag) => {
                if depth == 0 {
                    if root {
                        return Err(INVALID.into());
                    }
                    let wanted: &[u8] = match (kind, key) {
                        (b'w', _) => b"document",
                        (b'x', 0) => b"sst",
                        (b'x', _) => b"worksheet",
                        (b's', _) => b"sld",
                        _ => b"document-content",
                    };
                    if tag.local_name().as_ref() != wanted {
                        return Err(INVALID.into());
                    }
                    root = true;
                }
                depth += 1;
                if depth > 96 {
                    return Err(INVALID.into());
                }
                match (kind, tag.local_name().as_ref()) {
                    (b'x', b"c") => {
                        shared_cell = tag
                            .try_get_attribute("t")
                            .map_err(|_| INVALID)?
                            .is_some_and(|attr| attr.value.as_ref() == b"s");
                        field.clear();
                    }
                    (b'x', b"si") => field.clear(),
                    (b'x', b"v" | b"t") | (b'w' | b's', b"t") | (b'o', b"p" | b"h") => {
                        capture = Some(depth)
                    }
                    (b'w' | b's', b"br") | (b'o', b"line-break") => out.push('\n'),
                    (b'w' | b'o', b"tab") => out.push('\t'),
                    (b'o', b"s") => out.push(' '),
                    _ => (),
                }
            }
            Event::End(tag) => {
                if capture == Some(depth) {
                    capture = None;
                }
                match (kind, tag.local_name().as_ref()) {
                    (b'x', b"si") if key == 0 => {
                        if shared.len() >= 32768 {
                            return Err(TOO_LONG.into());
                        }
                        shared.push(std::mem::take(&mut field));
                    }
                    (b'x', b"c") if key > 0 => {
                        if shared_cell {
                            let i = field.trim().parse::<usize>().map_err(|_| INVALID)?;
                            out.push_str(shared.get(i).ok_or(INVALID)?);
                        } else {
                            out.push_str(&field);
                        }
                        field.clear();
                        out.push('\t');
                    }
                    (b'x', b"row") | (b'w' | b's', b"p") | (b'o', b"p" | b"h" | b"table-row") => {
                        out.push('\n')
                    }
                    (b'w', b"tc") | (b'o', b"table-cell") => out.push('\t'),
                    _ => (),
                }
                depth = depth.checked_sub(1).ok_or(INVALID)?;
            }
            Event::DocType(_) => return Err(INVALID.into()),
            Event::Eof => break,
            event if capture.is_some() => {
                let body = match event {
                    Event::Text(t) => t.decode().map_err(|_| INVALID)?.into_owned(),
                    Event::CData(t) => t.decode().map_err(|_| INVALID)?.into_owned(),
                    Event::GeneralRef(t) => {
                        let raw = std::str::from_utf8(&t).map_err(|_| INVALID)?;
                        quick_xml::escape::unescape(&format!("&{raw};"))
                            .map_err(|_| INVALID)?
                            .into_owned()
                    }
                    _ => continue,
                };
                chars += body.len();
                if chars > MAX_TEXT {
                    return Err(TOO_LONG.into());
                }
                if kind == b'x' {
                    field.push_str(&body);
                } else {
                    out.push_str(&body);
                }
            }
            _ => (),
        }
        if out.len() > MAX_TEXT {
            return Err(TOO_LONG.into());
        }
    }
    if !root || depth != 0 || key > 0 && out[base..].trim().is_empty() {
        return Err(INVALID.into());
    }
    Ok(())
}

/// A skill archive supplies a single passive text document. Ignore all
/// auxiliary assets, never unpack files and reject ambiguous package roots.
pub(super) fn skill_manifest(data: &[u8]) -> Result<String> {
    let mut zip = ZipArchive::new(Cursor::new(data)).map_err(|_| INVALID)?;
    if zip.len() > 2048 {
        return Err(INVALID.into());
    }
    let mut candidate = None;
    for index in 0..zip.len() {
        let file = zip.by_index_raw(index).map_err(|_| INVALID)?;
        let name = file.name();
        if file.encrypted()
            || file.is_symlink()
            || file.enclosed_name().is_none()
            || name.contains(['\\', ':', '\0'])
            || name.split('/').any(|s| matches!(s, "." | ".."))
        {
            return Err(INVALID.into());
        }
        if name.rsplit('/').next() != Some("SKILL.md") {
            continue;
        }
        if candidate.is_some()
            || !file.is_file()
            || name.split('/').count() > 2
            || !name.split('/').all(crate::library::policy::visible)
            || file.size() == 0
            || file.size() > MAX_TEXT as u64
            || file.size() > file.compressed_size().saturating_mul(100)
        {
            return Err(INVALID.into());
        }
        candidate = Some((index, file.size()));
    }
    let (index, len) = candidate.ok_or(INVALID)?;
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
