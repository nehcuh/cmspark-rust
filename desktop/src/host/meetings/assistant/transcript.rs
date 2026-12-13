//! Local text transforms. An edit creates a reviewable version and never
//! rewrites a recording, a prior version, or a speech worker's original.
use super::*;
use crate::store::jobs::extension::revision::Revision;
use std::collections::BTreeSet;

pub(super) const LANE: &str = "meeting.local_edit";
const IMPORT: &str = "meeting.import_text";
const APPEND: &str = "meeting.append_transcript";
const SET: &str = "meeting.set_transcript";
const CUT: &str = "meeting.apply_silence_cut";
const BULK: &str = "meeting.bulk_speaker";
const ASSIGN: &str = "meeting.set_speakers";
const MAX: usize = 200_000;
const ROWS: usize = 2000;
const SOFT: usize = 280;

pub(super) fn handles(kind: &str) -> bool {
    matches!(kind, IMPORT | APPEND | SET | CUT | BULK | ASSIGN)
}

fn label(value: &Value) -> Api<Option<String>> {
    if value.is_null() {
        return Ok(None);
    }
    let name = clean(value.as_str().ok_or(BAD)?, 32)?.trim();
    if name.contains([':', '：']) || name.contains(char::is_control) {
        return Err(BAD);
    }
    Ok((!name.is_empty()).then(|| name.to_owned()))
}
fn rename(line: &mut Value, name: &Option<String>) {
    if let Some(name) = name {
        line["speaker"] = json!(name);
    } else if let Some(row) = line.as_object_mut() {
        row.remove("speaker");
    }
}
fn add(out: &mut Vec<Value>, s: &str, source: &str, parse: bool) -> Api<()> {
    if out.len() >= ROWS {
        return Err("too_long");
    }
    let mut row = json!({"text":s,"source":source});
    // The same explicit prefix heuristic used by the meeting editor. Never
    // infer an identity from silence, a clock, a URL or a discourse label.
    if parse && let Some((head, body)) = s.split_once([':', '：']) {
        let name = head.trim();
        let body = body.trim();
        if !body.is_empty()
            && !body.starts_with("//")
            && !name.is_empty()
            && len(name) <= 32
            && name.chars().any(char::is_alphabetic)
            && !name.contains(char::is_control)
            && !matches!(
                name.to_lowercase().as_str(),
                "注意"
                    | "提醒"
                    | "备注"
                    | "结论"
                    | "建议"
                    | "摘要"
                    | "总结"
                    | "附录"
                    | "风险"
                    | "待办"
                    | "决议"
                    | "他说"
                    | "她说"
                    | "他们说"
                    | "有人说"
                    | "例如"
                    | "比如"
                    | "说明"
                    | "提示"
                    | "警告"
                    | "问题"
                    | "回答"
                    | "注"
                    | "ps"
                    | "note"
                    | "todo"
                    | "fyi"
                    | "的"
                    | "了"
                    | "吗"
                    | "呢"
                    | "吧"
                    | "啊"
                    | "哦"
                    | "嗯"
            )
        {
            row["speaker"] = json!(name);
            row["text"] = json!(body);
        }
    }
    out.push(row);
    Ok(())
}

fn split(raw: &str, source: &str, parse: bool) -> Api<Vec<Value>> {
    let mut rows = Vec::new();
    for line in raw
        .split(['\r', '\n'])
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        if !parse || len(line) <= SOFT {
            add(&mut rows, line, source, parse)?;
            continue;
        }
        // Work in UTF-16 as the panel does. Keep interior spaces and
        // original punctuation, never cut inside a Unicode code point.
        let mut start = 0;
        let mut boundary = 0;
        let mut units = 0;
        for (i, c) in line.char_indices() {
            units += c.len_utf16();
            if units > SOFT && boundary > start {
                add(&mut rows, line[start..boundary].trim(), source, true)?;
                start = boundary;
                units = len(&line[start..=i + c.len_utf8() - 1]);
            }
            if matches!(c, '。' | '！' | '？' | '.' | '!' | '?' | ';' | '；') {
                boundary = i + c.len_utf8();
            }
        }
        let tail = line[start..].trim();
        if !tail.is_empty() {
            add(&mut rows, tail, source, true)?;
        }
    }
    Ok(rows)
}

fn merge(lines: &[Value]) -> Vec<Value> {
    let mut rows: Vec<Value> = vec![];
    for line in lines {
        if let Some(last) = rows.last_mut()
            && let (Some(before), Some(now), Some(end)) = (
                last["t1"].as_f64(),
                line["t0"].as_f64(),
                line["t1"].as_f64(),
            )
            && (0.0..1.5).contains(&(now - before))
            && end > now
            && last["speaker"] == line["speaker"]
            && let (Some(a), Some(b)) = (last["text"].as_str(), line["text"].as_str())
            && len(a) + len(b) < SOFT
        {
            last["text"] = json!(format!("{} {}", a.trim_end(), b.trim_start()));
            last["t1"] = line["t1"].clone();
            // A merged edit is not the original segment with its old ID.
            let obj = last.as_object_mut().unwrap();
            obj.remove("segment_id");
            last["source"] = json!("user_edit");
        } else {
            rows.push(line.clone());
        }
    }
    rows
}

fn normalize(s: &str) -> String {
    s.lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect::<Vec<_>>()
        .join("\n")
}

fn append(s: &Meeting, m: &Value) -> Api<(Vec<Value>, Option<Value>)> {
    only(m, &["text", "source", "segment_id", "speaker"])?;
    let body = text(&m["text"], MAX)?.trim();
    let source = m
        .get("source")
        .map_or(Some("user_edit"), Value::as_str)
        .filter(|s| matches!(*s, "user_edit" | "stt" | "asr_refiner"))
        .ok_or(BAD)?;
    let mut row = json!({"text":body,"source":source});
    rename(&mut row, &label(&m["speaker"])?);
    if source == "stt" || m.get("segment_id").is_some() {
        let id = m["segment_id"]
            .as_str()
            .filter(|s| {
                (8..=128).contains(&s.len())
                    && s.as_bytes()[0].is_ascii_alphanumeric()
                    && s.bytes()
                        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
            })
            .ok_or(BAD)?;
        row["segment_id"] = json!(id);
        if let Some(existing) = s
            .notes
            .original
            .iter()
            .chain(s.lines())
            .chain(s.capture.iter().flat_map(|c| &c.lines))
            .find(|v| v["segment_id"] == id)
        {
            if *existing != row {
                return Err(STALE);
            }
            // A lost acknowledgement may be retried with a fresh request
            // id. Never re-append a segment that has since been edited.
            return Ok((s.lines().to_vec(), None));
        }
    }
    let mut lines = s.lines().to_vec();
    lines.push(row.clone());
    Ok((lines, (source == "stt").then_some(row)))
}
fn transform(s: &Meeting, m: &Value, kind: &str) -> Api<(Vec<Value>, Option<Value>)> {
    let rows = match kind {
        IMPORT => {
            only(m, &["text", "title", "thread_id", "privacy_ack_v1"])?;
            if m["privacy_ack_v1"] != true {
                return Err("need_privacy_ack");
            }
            if let Some(v) = m.get("title") {
                text(v, 255)?;
            }
            if let Some(v) = m.get("thread_id") {
                text(v, 200)?;
            }
            split(text(&m["text"], MAX)?, "paste", true)?
        }
        APPEND => return append(s, m),
        SET => {
            only(m, &["text", "source", "silence_cut", "expected_revision"])?;
            if m["source"] != "user_edit" || m.get("silence_cut").is_some_and(|v| !v.is_boolean()) {
                return Err("unsupported");
            }
            if m.get("expected_revision")
                .is_some_and(|v| v != &s.notes.minutes["revision"])
            {
                return Err(STALE);
            }
            let raw = text(&m["text"], MAX)?;
            if normalize(raw) == normalize(&s.plaintext()) && m["silence_cut"] != true {
                s.lines().to_vec()
            } else {
                split(raw, "user_edit", m["silence_cut"] == true)?
            }
        }
        CUT | BULK => {
            only(
                m,
                if kind == CUT {
                    &["text"]
                } else {
                    &["text", "speaker"]
                },
            )?;
            let raw = m
                .get("text")
                .map(|v| clean(v.as_str().ok_or(BAD)?, MAX))
                .transpose()?
                .unwrap_or("");
            let edited = !raw.trim().is_empty() && normalize(raw) != normalize(&s.plaintext());
            let mut lines = if edited {
                split(raw, "user_edit", true)?
            } else if kind == CUT {
                if s.lines().iter().any(|line| line.get("t0").is_some()) {
                    merge(s.lines())
                } else {
                    split(&s.plaintext(), "user_edit", true)?
                }
            } else {
                s.lines().to_vec()
            };
            if kind == BULK {
                let speaker = label(m.get("speaker").ok_or(BAD)?)?;
                for line in &mut lines {
                    rename(line, &speaker);
                }
            }
            lines
        }
        ASSIGN => {
            only(m, &["assignments"])?;
            let assignments = m["assignments"]
                .as_array()
                .filter(|v| (1..=500).contains(&v.len()))
                .ok_or(BAD)?;
            let mut lines = s.lines().to_vec();
            let mut seen = BTreeSet::new();
            for a in assignments {
                if a.as_object().is_none_or(|o| o.len() != 2) {
                    return Err(BAD);
                }
                let i = a["index"]
                    .as_u64()
                    .and_then(|n| usize::try_from(n).ok())
                    .ok_or(BAD)?;
                if !seen.insert(i) {
                    return Err(BAD);
                }
                rename(
                    lines.get_mut(i).ok_or(BAD)?,
                    &label(a.get("speaker").ok_or(BAD)?)?,
                );
            }
            lines
        }
        _ => return Err(BAD),
    };
    Ok((rows, None))
}

pub(super) struct Edit {
    lines: Vec<Value>,
    original: Option<Value>,
    kind: String,
    revision: Revision,
    groups: Option<(usize, bool, &'static str)>,
}
fn receipt(s: &Meeting, kind: &str) -> Value {
    let mut reply = s.updated();
    if kind == IMPORT {
        reply["type"] = json!("meeting.imported");
        reply["kind"] = json!("text");
    }
    if matches!(kind, CUT | BULK) {
        reply["cut"] = json!(true);
    }
    reply
}

impl Edit {
    pub(super) fn grouped(
        dir: &Path,
        lines: Vec<Value>,
        k: usize,
        auto: bool,
        method: &'static str,
    ) -> Api<Outcome> {
        let revision = Revision::stage(dir, &lines).map_err(|_| SAVE)?;
        Ok(Outcome::Transcript(Edit {
            lines,
            original: None,
            kind: grouping::ACTION.into(),
            revision,
            groups: Some((k, auto, method)),
        }))
    }
    pub(super) fn save(self, s: &mut Meeting, db: &Store) -> Api<Value> {
        if s.recording() {
            return Err(BUSY);
        }
        let file = self.revision.publish(db, s.source()).map_err(|_| SAVE)?;
        s.notes.archive = Some(file);
        if let Some(original) = self.original {
            s.notes.original.push(original);
        }
        s.notes.edited = Some(self.lines);
        s.notes.changed();
        s.notes.translated.clear();
        let mut reply = receipt(s, &self.kind);
        if let Some((k, auto, method)) = self.groups {
            reply["type"] = json!("meeting.diarized");
            reply["diarize"] = json!({"method":method,"k":k,"auto":auto,"experimental":true,"at":chrono::Utc::now().to_rfc3339()});
            reply["meeting"]["diarize"] = reply["diarize"].clone();
            reply["cut"] = json!(true);
        }
        Ok(reply)
    }
}

impl Assistant {
    pub(super) fn edit(
        &mut self,
        s: &mut Meeting,
        m: &Value,
        kind: &str,
        db: &Store,
    ) -> Api<Option<Value>> {
        let request = text(&m["id"], 200)?;
        if request == s.id || s.notes.edits.len() >= 4096 || !s.notes.edits.insert(request.into()) {
            return Err(STALE);
        }
        let (lines, original) = transform(s, m, kind)?;
        if lines.is_empty() {
            return Err("empty_transcript");
        }
        if lines == s.lines() {
            return Ok(Some(receipt(s, kind)));
        }
        let count = |r: &Value| {
            len(r["text"].as_str().unwrap_or("")) + len(r["speaker"].as_str().unwrap_or("")) + 2
        };
        if lines.len() > ROWS
            || lines.iter().map(count).sum::<usize>() > MAX
            || s.notes.original.len() + usize::from(original.is_some()) > ROWS
            || s.notes
                .original
                .iter()
                .chain(&original)
                .map(count)
                .sum::<usize>()
                > MAX
        {
            return Err("too_long");
        }
        let kind = kind.to_owned();
        self.launch_local(LANE, &s.id, m, db, move |dir, _| {
            let revision = Revision::stage(dir, &lines).map_err(|_| SAVE)?;
            Ok(Outcome::Transcript(Edit {
                lines,
                original,
                kind,
                revision,
                groups: None,
            }))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn draft() -> Meeting {
        Meeting {
            retained: false,
            notes: Notes::default(),
            id: "this-session".into(),
            title: "temporary".into(),
            started: chrono::Utc::now().to_rfc3339(),
            ended: None,
            capture: None,
        }
    }

    #[test]
    fn explicit_prefixes_keep_unicode_and_cannot_turn_clocks_or_notes_into_people() {
        let rows=split("甲：明天\r\n\r\n 12:30 回来\nTODO: 收尾\n备注：保留\nhttps://example.invalid\n哦：明白","paste",true).unwrap();
        assert_eq!(rows.len(), 6);
        assert_eq!(rows[0]["speaker"], "甲");
        assert!(rows[1..].iter().all(|r| r.get("speaker").is_none()));
        let line = format!("{}。{}", "图".repeat(274), "💡".repeat(60));
        let items = split(&line, "paste", true).unwrap();
        assert_eq!(items.len(), 2);
        assert_eq!(
            items
                .iter()
                .map(|v| v["text"].as_str().unwrap())
                .collect::<String>(),
            line
        );
        assert!(split(&"a\n".repeat(ROWS + 1), "paste", true).is_err());
    }

    #[test]
    fn merging_keeps_real_times_and_never_crosses_speaker_change_or_1500ms_pause() {
        let turn = |speaker: &str, start: f64, end: f64| json!({"speaker":speaker,"text":"hello","t0":start,"t1":end,"segment_id":"original"});
        let rows = [
            turn("甲", 0., 1.),
            turn("甲", 1.5, 2.),
            turn("甲", 3.5, 4.),
            turn("乙", 4., 5.),
            json!({"speaker":"乙","text":"untimed"}),
        ];
        let result = merge(&rows);
        assert_eq!(result.len(), 4);
        assert_eq!(result[0]["t0"], 0.);
        assert_eq!(result[0]["t1"], 2.);
        assert_eq!(result[0]["text"], "hello hello");
        assert!(result[0].get("segment_id").is_none());
        assert_eq!(result[1..], rows[2..]);
    }

    #[test]
    fn edits_need_the_exact_owner_revision_and_cannot_commit_after_cancellation() {
        let root = crate::store::private_test_dir();
        let db = Store::open(root.path()).unwrap();
        let mut meeting = draft();
        let mut a = Assistant::default();
        let mut message = json!({"v":1,"type":IMPORT,"id":"unique","meeting_id":"other","text":"a","privacy_ack_v1":true});
        assert_eq!(
            a.route(&mut meeting, 7, &message, IMPORT, &db, true),
            Err(DENY)
        );
        message["meeting_id"] = json!(meeting.id);
        assert_eq!(
            a.route(&mut meeting, 7, &message, IMPORT, &db, false),
            Err(DENY)
        );
        assert!(
            a.route(&mut meeting, 7, &message, IMPORT, &db, true)
                .unwrap()
                .is_none()
        );
        assert_eq!(
            a.route(&mut meeting, 7, &message, IMPORT, &db, true),
            Err(BUSY)
        );
        a.revoke();
        let end = Instant::now() + Duration::from_secs(5);
        let response = loop {
            if let Some((id, result)) = a.poll(Some(&mut meeting), Some(&db)) {
                assert_eq!(id, "unique");
                break result;
            }
            assert!(Instant::now() < end);
            std::thread::sleep(Duration::from_millis(1));
        };
        assert_eq!(response["code"], "aborted");
        assert!(db.jobs(true, 8).unwrap().is_empty());
        assert_eq!(
            std::fs::read_dir(db.meeting_dir().unwrap())
                .unwrap()
                .count(),
            0
        );
        assert_eq!(
            a.route(&mut meeting, 7, &message, IMPORT, &db, true),
            Err(STALE)
        );
        assert!(meeting.lines().is_empty());
        let old = json!({"type":SET,"id":"old","meeting_id":meeting.id,"text":"old","source":"user_edit","expected_revision":"missing","v":1});
        assert_eq!(a.route(&mut meeting, 7, &old, SET, &db, true), Err(STALE));
        assert!(a.pending.is_empty());
    }

    #[test]
    fn malformed_text_and_ambiguous_speaker_changes_cannot_clobber_an_open_draft() {
        let mut meeting = draft();
        meeting.notes.edited = Some(split("甲：abc", "paste", true).unwrap());
        for (kind, fields) in [
            (IMPORT, json!({"text":"missing acknowledgement"})),
            (
                IMPORT,
                json!({"text":"text","privacy_ack_v1":true,"path":"outside"}),
            ),
            (
                APPEND,
                json!({"text":"extra","source":"stt","segment_id":"x"}),
            ),
            (BULK, json!({"speaker":"a:b"})),
            (
                ASSIGN,
                json!({"assignments":[{"speaker":"甲","index":0},{"speaker":"乙","index":0}]}),
            ),
            (ASSIGN, json!({"assignments":[{"speaker":"甲","index":1}]})),
            (
                SET,
                json!({"source":"user_edit","text":"literal\u{202e}display"}),
            ),
            (SET, json!({"source":"user_edit","text":"x".repeat(MAX+1)})),
        ] {
            assert!(transform(&meeting, &fields, kind).is_err());
        }
        assert_eq!(meeting.plaintext(), "甲: abc");
    }
}
