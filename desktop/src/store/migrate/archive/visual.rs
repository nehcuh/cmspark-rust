//! Preserve legacy visual facts as a read-only text attachment. No images,
//! endpoints, provider profiles or model instructions become usable settings.
use super::*;
use std::fmt::Write;
const FILE: &str = "visual-evidence.json";
const MAX: usize = 2 * 1024 * 1024;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Frame {
    frame_id: String,
    recording_id: String,
    meeting_id: String,
    time_ms: u64,
    width: u32,
    height: u32,
    mime: String,
    sha256: String,
    recognized_text: String,
    description: String,
    uncertainties: Vec<String>,
    status: String,
    model: String,
    profile_id: String,
    endpoint: String,
    analyzed_at: String,
}
fn valid(frame: &Frame, id: &str) -> bool {
    valid_id(&frame.frame_id, 100)
        && valid_id(&frame.recording_id, 100)
        && frame.meeting_id == id
        && frame.status == "completed"
        && frame.time_ms <= 9_007_199_254_740_991
        && (1..=1600).contains(&frame.width)
        && (1..=1600).contains(&frame.height)
        && matches!(
            frame.mime.as_str(),
            "image/png" | "image/jpeg" | "image/webp"
        )
        && frame.sha256.len() == 64
        && frame
            .sha256
            .bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
        && !frame.model.trim().is_empty()
        && !frame.endpoint.trim().is_empty()
        && !frame.profile_id.trim().is_empty()
        && date(&frame.analyzed_at).is_ok()
        && frame.recognized_text.encode_utf16().count() <= 6000
        && frame.description.encode_utf16().count() <= 4000
        && !(frame.recognized_text.trim().is_empty() && frame.description.trim().is_empty())
        && frame.uncertainties.len() <= 1000
        && frame.uncertainties.iter().all(|s| !s.trim().is_empty())
        && frame
            .uncertainties
            .iter()
            .map(|s| s.encode_utf16().count())
            .sum::<usize>()
            <= 1000
}

fn readable(value: String, counts: &mut Counts) -> String {
    let mut text = clean(value, counts);
    text.retain(|c| {
        matches!(c, '\n' | '\t')
            || !(c.is_control() || matches!(c,'\u{202a}'..='\u{202e}'|'\u{2066}'..='\u{2069}'))
    });
    text
}

pub(super) struct Evidence {
    pub body: String,
    pub count: usize,
    pub recovered: bool,
}

impl Evidence {
    pub fn key(&self, id: &str) -> String {
        key(
            if self.recovered {
                "meeting-visual-partial"
            } else {
                "meeting-visual"
            },
            id,
        )
    }
}

// Require one array and a contiguous prefix. Only an unexpected EOF at
// the next value/delimiter is recoverable. Never scan forward for an
// object inside a string, nested field or malformed/foreign record.
fn parse(bytes: &[u8], id: &str) -> Option<(Vec<Frame>, bool)> {
    let space = |c: char| matches!(c, ' ' | '\t' | '\r' | '\n');
    let mut tail = std::str::from_utf8(bytes)
        .ok()?
        .trim_start_matches(space)
        .strip_prefix('[')?;
    let mut frames = vec![];
    let mut seen = HashSet::new();
    loop {
        tail = tail.trim_start_matches(space);
        if tail.is_empty() {
            return (!frames.is_empty()).then_some((frames, true));
        }
        if let Some(end) = tail.strip_prefix(']') {
            return end
                .trim_start_matches(space)
                .is_empty()
                .then_some((frames, false));
        }
        if frames.len() == 240 {
            return None;
        }
        if !frames.is_empty() {
            tail = tail.strip_prefix(',')?.trim_start_matches(space);
            if tail.is_empty() {
                return Some((frames, true));
            }
        }
        if !tail.starts_with('{') {
            return None;
        }
        let mut stream = serde_json::Deserializer::from_str(tail).into_iter::<Frame>();
        match stream.next()? {
            Ok(f) if valid(&f, id) && seen.insert(f.frame_id.clone()) => frames.push(f),
            Err(e) if e.is_eof() && !frames.is_empty() => return Some((frames, true)),
            _ => return None,
        }
        tail = &tail[stream.byte_offset()..];
    }
}

pub(super) fn read(scan: &mut Scan<'_>, dir: &Folder<'_>, id: &str) -> Result<Option<Evidence>> {
    if !dir.has(FILE) {
        return Ok(None);
    }
    let bytes = scan.json_bytes(dir, FILE)?;
    let Some((frames, recovered)) = parse(&bytes, id) else {
        scan.batch.counts.damaged_visuals += 1;
        scan.batch.counts.skip("画面记录损坏或归属不符，需核对原件");
        return Ok(None);
    };
    if frames.is_empty() {
        return Ok(None);
    }
    let mut body = String::new();
    if recovered {
        scan.batch.counts.damaged_visuals += 1;
        writeln!(body, "截断文件的部分恢复副本 · 仅含前 {} 帧完整记录\n原件 visual-evidence.json · {} 字节\n原件 SHA-256 {}\n其余内容未经恢复，请与旧目录原件和录屏核对。修复后可重新导入完整版本。\n",frames.len(),bytes.len(),hash(&bytes)).map_err(|_| INVALID)?;
    }
    body.push_str(
        "旧版画面文字 · 只读副本\n时间与图像摘要来自旧版，未复制或重新分析图片。请结合原录屏核对。\n",
    );
    let count = frames.len();
    for (i, f) in frames.into_iter().enumerate() {
        check(scan.stop)?;
        let t = f.time_ms;
        writeln!(
            body,
            "\n第 {} 帧 · {:02}:{:02}:{:02}.{:03} · {} × {}\nSHA-256 {}",
            i + 1,
            t / 3_600_000,
            t / 60_000 % 60,
            t / 1000 % 60,
            t % 1000,
            f.width,
            f.height,
            f.sha256
        )
        .map_err(|_| INVALID)?;
        for (name, value) in [
            ("识别文字", f.recognized_text),
            ("画面描述", f.description),
            ("待核对", f.uncertainties.join("\n")),
        ] {
            if !value.trim().is_empty() {
                let text = readable(value, &mut scan.batch.counts);
                writeln!(body, "{name}\n{text}").map_err(|_| INVALID)?;
            }
        }
        if body.len() > MAX {
            return Err(LIMIT.into());
        }
    }
    Ok(Some(Evidence {
        body,
        count,
        recovered,
    }))
}
