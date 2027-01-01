//! Projections mirror ThreadManager.readDesktopDialog and loadMeeting.
//! Only named fields deserialize. Tool payloads, API keys, references,
//! attachment metadata, prompts and workspace authority are never copied.
use super::{
    source::{Folder, Scan},
    *,
};
use crate::library::policy::sensitive;
use serde::Deserialize;
use std::collections::HashSet;
pub(super) mod transcript;
mod visual;

pub(super) fn date(iso: &str) -> Result<i64> {
    let parsed = chrono::DateTime::parse_from_rfc3339(iso).map_err(|_| INVALID)?;
    Ok(parsed.timestamp_millis())
}

fn valid_id(id: &str, max: usize) -> bool {
    !id.is_empty()
        && id.len() <= max
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
}

pub(super) fn clean(text: String, counts: &mut Counts) -> String {
    if text.contains('\0') || sensitive(&text.to_lowercase()) {
        counts.masked += 1;
        "〔原文含敏感信息，已隐藏〕".into()
    } else {
        text
    }
}

#[test]
fn import_hides_whole_product_credentials_and_counts_the_affected_fields() {
    let mut stats = Counts::default();
    let hex = "de".repeat(32);
    for code in [
        format!("cmspark-rust-v1.{hex}"),
        format!("cmspark-rust-v1.{hex}.31249"),
        format!("cmg_{hex}"),
    ] {
        assert_eq!(
            clean(format!("记录：{code}。"), &mut stats),
            "〔原文含敏感信息，已隐藏〕"
        );
    }
    assert_eq!(stats.masked, 3);
    assert_eq!(clean(hex.clone(), &mut stats), hex);
    assert_eq!(stats.masked, 3);
}

fn title(raw: String, counts: &mut Counts) -> String {
    let text = clean(raw, counts);
    let title: String = text
        .trim()
        .chars()
        .filter(|c| !c.is_control())
        .take(120)
        .collect();
    if title.is_empty() {
        "旧版记录".into()
    } else {
        title
    }
}

#[derive(Deserialize)]
struct Config {
    llm: Option<Local>,
    #[serde(default)]
    summoner: serde_json::Value,
    #[serde(default)]
    file_upload: serde_json::Value,
    #[serde(default)]
    thread_digest: serde_json::Value,
}
#[derive(Deserialize)]
struct Local {
    base_url: Option<String>,
    model_name: Option<String>,
    protocol: Option<String>,
    #[serde(default)]
    max_tokens: serde_json::Value,
    #[serde(default)]
    reasoning_effort: serde_json::Value,
    #[serde(default)]
    auxiliary_reasoning_effort: serde_json::Value,
}

pub(super) fn settings(scan: &mut Scan<'_>, dir: &Folder<'_>, db: &Connection) -> Result<()> {
    let cfg: Config = scan.json(dir, "config.json")?;
    scan.batch.counts.preferences = save::read(db, scan.stop, || {
        crate::store::host_config::restore::Preferences::read(
            db,
            &cfg.summoner,
            &cfg.file_upload,
            &cfg.thread_digest,
            cfg.llm.as_ref().map_or([&serde_json::Value::Null; 3], |l| {
                [
                    &l.max_tokens,
                    &l.reasoning_effort,
                    &l.auxiliary_reasoning_effort,
                ]
            }),
        )
    })?;
    if save::read(db, scan.stop, || save::can_import_connection(db))? {
        scan.batch.counts.connection = connection(cfg)?;
    }
    Ok(())
}
fn connection(cfg: Config) -> Result<Option<(String, String)>> {
    let Some(Local {
        base_url: Some(base),
        model_name: Some(model),
        protocol,
        ..
    }) = cfg.llm
    else {
        return Ok(None);
    };
    if protocol.as_deref().is_some_and(|p| p != "openai")
        || !(base.starts_with("http://127.0.0.1:") || base.starts_with("http://[::1]:"))
        || crate::inference::validate_base(&base).is_err()
        || model.trim().is_empty()
        || model.len() > 512
        || model.chars().any(char::is_control)
        || sensitive(&model.to_lowercase())
    {
        return Ok(None);
    }
    Ok(Some((base, model)))
}

#[derive(Deserialize)]
struct Index {
    threads: Vec<Header>,
}
#[derive(Deserialize)]
struct Header {
    id: String,
    alias: String,
    created_at: String,
    updated_at: String,
    last_message_at: Option<String>,
    archived_at: Option<String>,
    trashed_at: Option<String>,
    agent_role: Option<String>,
    execution_policy: Option<String>,
    tool_whitelist: Option<Vec<String>>,
    #[serde(default)]
    user_tags: serde_json::Value,
    #[serde(default)]
    topic_folder: serde_json::Value,
    #[serde(default)]
    digest: serde_json::Value,
}
pub(super) fn dialogs(
    scan: &mut Scan<'_>,
    dir: &Folder<'_>,
    db: &Connection,
    owner: Option<&str>,
) -> Result<()> {
    // Finder can leave this metadata file in an otherwise empty backup.
    // Do not follow/open it. An unindexed chat still fails closed.
    if !dir.has("index.json") && dir.names().all(|name| name == ".DS_Store") {
        return Ok(());
    }
    let index: Index = scan.json(dir, "index.json")?;
    let mut seen = HashSet::new();
    for (n, thread) in index.threads.into_iter().enumerate() {
        check(scan.stop)?;
        let scope = Scope::new(Kind::Dialog, &thread.id);
        let dependency = scan.only.is_some_and(|target| target.kind != Kind::Dialog);
        if let Some(target) = scan.only {
            let selected = match target.kind {
                Kind::Dialog => target == &scope,
                Kind::Meeting => owner == Some(thread.id.as_str()),
                Kind::Membership => *target == Scope::new(Kind::Membership, &thread.id),
                Kind::Project => false,
            };
            if !selected || (dependency && !scan.known.contains_key(&key("thread", &thread.id))) {
                continue;
            }
        }
        let mut mark = Mark::start(scope, n + 1, &scan.batch.counts);
        mark.set_title(&thread.alias, &thread.id);
        if thread.trashed_at.is_some() || thread.agent_role.as_deref() == Some("worker") {
            if !dependency {
                scan.batch.counts.skip(if thread.trashed_at.is_some() {
                    "对话在回收站，需在旧版还原后再试"
                } else {
                    "内部助手工作记录不单独迁入"
                });
                mark.finish(&mut scan.batch.counts, false);
            }
            continue;
        }
        if !valid_id(&thread.id, 64) || !seen.insert(thread.id.clone()) {
            return Err(INVALID.into());
        }
        let access = dialog::Access::new(
            date(&thread.created_at)?,
            date(&thread.updated_at)?,
            thread.execution_policy.as_deref(),
            thread.tool_whitelist,
        )?;
        let updated = date(
            thread
                .last_message_at
                .as_deref()
                .unwrap_or(&thread.updated_at),
        )?;
        let archived = thread
            .archived_at
            .as_deref()
            .map(date)
            .transpose()?
            .is_some();
        let input = scan.json_bytes(dir, &format!("{}.json", thread.id))?;
        let transcript::Projection {
            turns,
            visible,
            fingerprint,
        } = transcript::read(
            &input,
            &thread.id,
            &mut scan.batch.counts,
            &mut scan.remaining_messages,
            scan.stop,
        )?;
        if turns.is_empty() {
            scan.batch.counts.skip("没有可导入的用户或助手消息");
            if !dependency {
                mark.finish(&mut scan.batch.counts, false);
            }
            continue;
        }
        let data = Dialog {
            title: title(thread.alias, &mut scan.batch.counts),
            updated,
            archived,
            turns,
            access,
            previous: None,
            index: index::read(
                &thread.user_tags,
                &thread.topic_folder,
                &thread.digest,
                fingerprint.as_deref(),
                &mut scan.batch.counts,
            ),
        };
        let before = scan.batch.dialogs.len();
        if let Some(revision) = dialog::queue(scan, db, key("thread", &thread.id), data, visible)? {
            scan.batch.incarnations.insert(
                thread.id,
                ownership::Incarnation {
                    created_at: thread.created_at,
                    revision,
                },
            );
        }
        if !dependency {
            mark.finish(&mut scan.batch.counts, scan.batch.dialogs.len() > before);
        }
    }
    if scan.only.is_some_and(|s| s.kind != Kind::Dialog) {
        // Retain only verified identity evidence for the link, never a
        // repair or index update for an unselected conversation.
        scan.batch.dialogs.clear();
        scan.batch.counts = Counts::default();
    }
    Ok(())
}

#[derive(Deserialize)]
struct Meta {
    id: String,
    title: String,
    started_at: String,
    status: String,
    thread_id: Option<String>,
    thread_created_at: Option<String>,
}
#[derive(Deserialize)]
struct Segment {
    t0: Option<f64>,
    t1: Option<f64>,
    speaker: Option<String>,
    text: String,
}
#[derive(Deserialize)]
struct Notes {
    raw_md: String,
    stale: Option<bool>,
}

fn transcript(
    scan: &mut Scan<'_>,
    dir: &Folder<'_>,
    names: &[&str],
    labels: &mut Vec<(String, bool)>,
) -> Result<Option<String>> {
    let Some(name) = names.iter().copied().find(|f| dir.has(f)) else {
        return Ok(None);
    };
    // Even the legacy .jsonl suffix is read by loadMeeting as a JSON array.
    let lines: Vec<Segment> = scan.json(dir, name)?;
    let mut text = String::new();
    for (n, row) in lines.into_iter().enumerate() {
        if row.text.trim().is_empty() {
            continue;
        }
        let label =
            crate::store::review_labels::row_stamp(row.t0, row.t1, n).map_err(|_| INVALID)?;
        let mut speaker = row
            .speaker
            .unwrap_or_default()
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");
        let body = if speaker.is_empty() {
            row.text
        } else {
            format!("{speaker}：{}", row.text)
        };
        let masked = scan.batch.counts.masked;
        let body = clean(body, &mut scan.batch.counts);
        if masked != scan.batch.counts.masked {
            speaker.clear();
        }
        labels.push((speaker, false));
        text.push_str(&format!(
            "[{label}] {}\n",
            body.split_whitespace().collect::<Vec<_>>().join(" ")
        ));
        if text.len() > 2 * 1024 * 1024 {
            return Err(LIMIT.into());
        }
    }
    Ok((!text.is_empty()).then_some(text))
}

fn recording_extension(name: &str) -> Option<&str> {
    let (id, ext) = name.split_once('.')?;
    let uuid = uuid::Uuid::parse_str(id).ok()?;
    if uuid.get_version_num() != 4
        || uuid.get_variant() != uuid::Variant::RFC4122
        || !id.eq_ignore_ascii_case(&uuid.to_string())
    {
        return None;
    }
    match ext {
        "wav" | "mp4" | "webm" => Some(ext),
        "partial.webm" => Some("webm"),
        _ => None,
    }
}

fn meeting(scan: &mut Scan<'_>, dir: &Folder<'_>, id: &str, mark: &mut Mark) -> Result<()> {
    let meta: Meta = scan.json(dir, "meta.json")?;
    if meta.id != id {
        return Err(INVALID.into());
    }
    mark.set_title(&meta.title, id);
    if dir.has("minutes-edit.pending.json")
        || matches!(meta.status.as_str(), "recording" | "generating")
    {
        return Err("旧版会议仍在处理，请先在原版确认保存并退出后重试".into());
    }
    let started_ms = date(&meta.started_at)?;
    let thread_id = meta.thread_id.filter(|id| valid_id(id, 64));
    let owner = thread_id
        .as_ref()
        .and_then(|id| scan.batch.incarnations.get(id))
        .filter(|dialog| {
            date(&dialog.created_at).is_ok_and(|at| at <= started_ms)
                && meta
                    .thread_created_at
                    .as_ref()
                    .is_none_or(|at| at == &dialog.created_at)
        })
        .cloned();
    let thread = thread_id.map(|id| key("thread", &id));
    let started = started_ms / 1000;
    let origin = key("meeting", id);
    let mut labels = vec![];
    let latest = transcript(
        scan,
        dir,
        &["transcript.json", "transcript.jsonl"],
        &mut labels,
    )?;
    let mut original_labels = vec![];
    // loadMeeting falls back to STT turns still present in the editable
    // copy if the sidecar is absent. Never invent a missing earlier draft.
    let before = scan.batch.counts.masked;
    let original = transcript(
        scan,
        dir,
        &["original-transcript.json"],
        &mut original_labels,
    )?
    .filter(|raw| latest.as_ref() != Some(raw) || original_labels != labels)
    .map(|text| Original {
        text,
        labels: original_labels,
    });
    if original.is_none() {
        scan.batch.counts.masked = before;
    }
    let mut stale = false;
    let mut minutes = None;
    if dir.has("minutes.json") {
        let notes: Notes = scan.json(dir, "minutes.json")?;
        if !notes.raw_md.trim().is_empty() {
            if notes.raw_md.len() > 2 * 1024 * 1024 {
                return Err(LIMIT.into());
            }
            stale = notes.stale == Some(true);
            minutes = Some(clean(notes.raw_md, &mut scan.batch.counts));
        }
    }
    let mut recordings = vec![];
    if dir.has("recordings") {
        scan.sub(dir, "recordings", |scan, files| {
            for name in files.names() {
                if let Some(ext) = recording_extension(name) {
                    recordings.push(scan.recording(files, name, ext, &origin)?);
                } else {
                    scan.batch.counts.skip("已排除不支持的录制文件名或格式");
                }
            }
            Ok(())
        })?;
    }
    let visual = visual::read(scan, dir, id)?;
    if recordings.is_empty() && latest.is_none() && original.is_none() && minutes.is_none() {
        if let Some(evidence) = visual {
            let key = evidence.key(id);
            let data = Visual {
                attachment: evidence.body,
                title: title(meta.title, &mut scan.batch.counts),
                started,
                family: None,
                recovered: evidence.recovered,
            };
            if let Some(item) = scan.item(key, data)? {
                scan.batch.visuals.push(item);
                if evidence.recovered {
                    scan.batch.counts.recoverable_meetings += 1;
                    scan.batch.counts.recoverable_frames += evidence.count;
                } else {
                    scan.batch.counts.meetings += 1;
                    scan.batch.counts.visual_frames += evidence.count;
                }
            }
            return Ok(());
        }
        scan.batch
            .counts
            .skip("没有可迁入的转写、纪要、录制或画面记录");
        return Ok(());
    }
    let mut data = Meeting {
        title: title(meta.title, &mut scan.batch.counts),
        started,
        thread,
        owner,
        recordings,
        transcript: latest,
        labels,
        minutes,
        stale,
        original: None,
        supplement: None,
    };
    // Match the exact old projection before allowing a supplemental
    // import. A changed audio list, edited draft, title or minutes remains
    // a conflict. The original is its own immutable receipt on this path.
    let mut origin = origin;
    if original.is_some()
        && let Some(previous) = scan.known.get(&origin)
        && hash(&serde_json::to_vec(&data).map_err(|_| INVALID)?) == *previous
    {
        data.supplement = Some((origin, previous.clone(), data.recordings.len() == 1));
        origin = key("meeting-original", id);
        data.thread = None;
        data.owner = None;
        data.recordings.clear();
        data.transcript = None;
        data.labels.clear();
        data.minutes = None;
        data.stale = false;
    }
    data.original = original;
    let mut visual_added = None;
    if let Some(visual) = visual {
        let revision = hash(&serde_json::to_vec(&data).map_err(|_| INVALID)?);
        if scan
            .known
            .get(&origin)
            .is_none_or(|previous| *previous == revision)
        {
            let family = match &data.supplement {
                Some((source, receipt, _)) => (source.clone(), receipt.clone()),
                None => (origin.clone(), revision),
            };
            let key = visual.key(id);
            let evidence = Visual {
                attachment: visual.body,
                title: data.title.clone(),
                started,
                family: Some(family),
                recovered: visual.recovered,
            };
            if let Some(item) = scan.item(key, evidence)? {
                scan.batch.visuals.push(item);
                if visual.recovered {
                    scan.batch.counts.recoverable_frames += visual.count;
                } else {
                    scan.batch.counts.visual_frames += visual.count;
                }
                visual_added = Some(visual.recovered);
            }
        }
    }
    if let Some(item) = scan.item(origin, data)? {
        let counts = &mut scan.batch.counts;
        counts.meetings += 1;
        let originals = usize::from(item.data.original.is_some());
        counts.originals += originals;
        counts.transcripts += usize::from(item.data.transcript.is_some()) + originals;
        counts.minutes += usize::from(item.data.minutes.is_some());
        counts.recordings += item.data.recordings.len();
        counts.media_bytes += item
            .data
            .recordings
            .iter()
            .map(|r| r.size as u64)
            .sum::<u64>();
        scan.batch.meetings.push(item);
    } else if let Some(recovered) = visual_added {
        if recovered {
            scan.batch.counts.recoverable_meetings += 1;
        } else {
            scan.batch.counts.meetings += 1;
        }
    }
    Ok(())
}

fn meeting_names<'a>(dir: &'a Folder<'_>) -> impl Iterator<Item = &'a str> {
    dir.names()
        .filter(|id| id.len() >= 8 && valid_id(id, 64) && id.as_bytes()[0].is_ascii_alphanumeric())
}

pub(super) fn selected_owner(scan: &mut Scan<'_>, dir: &Folder<'_>) -> Result<Option<String>> {
    for id in meeting_names(dir) {
        if scan.only == Some(&Scope::new(Kind::Meeting, id)) {
            return scan.sub(dir, id, |scan, dir| {
                let meta: Meta = scan.json(dir, "meta.json")?;
                Ok(meta.thread_id.filter(|id| valid_id(id, 64)))
            });
        }
    }
    Ok(None)
}

pub(super) fn meetings(scan: &mut Scan<'_>, dir: &Folder<'_>) -> Result<()> {
    for (n, id) in meeting_names(dir).enumerate() {
        let scope = Scope::new(Kind::Meeting, id);
        if scan.only.is_some_and(|target| target != &scope) {
            continue;
        }
        let mut mark = Mark::start(scope, n + 1, &scan.batch.counts);
        let before = scan.batch.counts.meetings;
        scan.sub(dir, id, |scan, dir| meeting(scan, dir, id, &mut mark))?;
        let added = scan.batch.counts.meetings > before;
        mark.finish(&mut scan.batch.counts, added);
    }
    Ok(())
}
