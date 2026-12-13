use super::*;

#[derive(Default)]
pub(in crate::host::meetings) struct Notes {
    pub(super) draft: String,
    pub(super) selected: Vec<Value>,
    pub(super) minutes: Value,
    pub(super) reference: String,
    pub(super) name: String,
    pub(super) translated: Vec<Value>,
    pub(super) history: Option<(String, Vec<Value>)>,
    edited: Option<Vec<Value>>,
    archive: Option<Arc<Archive>>,
}
impl Notes {
    pub(in crate::host::meetings) fn decorate(&self, v: &mut Value) {
        if let Some(lines) = &self.edited {
            v["transcript"] = json!(lines);
        }
        v["reference_notes"] = json!(self.reference);
        v["reference_name"] = json!(self.name);
        if !self.minutes.is_null() {
            v["minutes"] = self.minutes.clone();
        }
    }
    pub(super) fn labels(&self) -> Vec<Value> {
        self.selected.iter().map(|s|json!({"name":s["name"],"kind":s["kind"],"key":s["key"],"chars":len(s["text"].as_str().unwrap_or_default())})).collect()
    }
    pub(super) fn materials(&self) -> Value {
        json!({"type":"meeting.material.result","v":1,"selected":self.labels(),"stale":self.minutes["stale"]==true})
    }
    pub(super) fn changed(&mut self) {
        self.history = None;
        if !self.minutes.is_null() {
            self.minutes["stale"] = json!(true);
        }
    }
    pub(super) fn add(&mut self, kind: &str, name: &str, body: &str) -> Api<Value> {
        clean(name, 255)?;
        let body = clean(body.trim(), 100_000)?;
        if name.trim().is_empty() || name.contains(char::is_control) || body.is_empty() {
            return Err(BAD);
        }
        let key = hash(&json!([kind, name, body]).to_string());
        if !self.selected.iter().any(|v| v["key"] == key) {
            if self.selected.len() >= 16
                || self
                    .selected
                    .iter()
                    .map(|s| {
                        len(s["text"].as_str().unwrap_or_default())
                            + len(s["name"].as_str().unwrap_or_default())
                            + 3
                    })
                    .sum::<usize>()
                    + len(body)
                    + len(name)
                    + 3
                    > 100_000
            {
                return Err("too_long");
            }
            self.selected
                .push(json!({"key":key,"kind":kind,"name":name,"text":body}));
            self.changed();
        }
        Ok(self.materials())
    }
}
impl Meeting {
    pub(super) fn lines(&self) -> &[Value] {
        self.notes
            .edited
            .as_deref()
            .unwrap_or_else(|| self.capture.as_ref().map_or(&[], |c| c.lines.as_slice()))
    }
    pub(super) fn plaintext(&self) -> String {
        self.lines()
            .iter()
            .map(|v| {
                let s = v["text"].as_str().unwrap_or("");
                v["speaker"]
                    .as_str()
                    .map_or_else(|| s.to_owned(), |name| format!("{name}: {s}"))
            })
            .collect::<Vec<_>>()
            .join("\n")
            .trim()
            .to_owned()
    }
    pub(in crate::host::meetings) fn source(&self) -> Option<&Archive> {
        self.notes
            .archive
            .as_deref()
            .or_else(|| self.capture.as_ref().and_then(|c| c.archive.as_deref()))
    }
    pub(super) fn recording(&self) -> bool {
        self.capture.as_ref().is_some_and(|c| !c.done())
    }
    pub(super) fn updated(&self) -> Value {
        json!({"type":"meeting.updated","v":1,"meeting":self.snapshot()})
    }
    pub(super) fn segments(&self) -> Vec<Value> {
        self.lines().iter().enumerate().map(|(i,row)|{
            let content=row["text"].as_str().unwrap_or("");
            let mut v=json!({"id":row["segment_id"].as_str().map_or_else(||format!("line:{i}"),String::from),"version":hash(content),"text":content});
            for key in ["speaker","t0"] {if let Some(a)=row.get(key){v[key]=a.clone();}}
            v
        }).collect()
    }
}

pub(super) enum Outcome {
    Visual(Vec<Value>, Vec<Value>),
    Reply(Value),
    Add(String, String, String),
    Reference(String, String, Arc<Archive>),
    Transcript(Vec<Value>, Arc<Archive>),
    Minutes {
        minutes: Value,
        file: Arc<Archive>,
        manual: bool,
    },
    Translation(Value, Arc<Archive>),
    Answer(Value, Vec<Value>),
    Live(Value),
}

pub(super) fn stage(dir: &Path, kind: Kind, body: &str) -> Api<Arc<Archive>> {
    Writer::stage(dir, kind, body).map_err(|_| SAVE)
}
impl Assistant {
    pub(super) fn accept(&mut self, s: &mut Meeting, db: &Store, result: Outcome) -> Api<Value> {
        match result {
            Outcome::Visual(rows, failed) => self.review.apply(s, rows, failed),
            Outcome::Reply(reply) => Ok(reply),
            Outcome::Add(kind, name, body) => {
                if s.recording() {
                    return Err(BUSY);
                }
                s.notes.add(&kind, &name, &body)
            }
            Outcome::Reference(name, body, file) => {
                if s.recording() {
                    return Err(BUSY);
                }
                file.publish(db, Kind::Transcribe, s.source(), "Chrome 扩展 · 参考笔记")
                    .map_err(|_| SAVE)?;
                s.notes.changed();
                s.notes.name = name;
                s.notes.reference = body;
                Ok(s.updated())
            }
            Outcome::Transcript(lines, file) => {
                if s.recording() {
                    return Err(BUSY);
                }
                file.publish(
                    db,
                    Kind::Transcribe,
                    s.source(),
                    "Chrome 扩展 · 已保存校订稿",
                )
                .map_err(|_| SAVE)?;
                s.notes.archive = Some(file);
                s.notes.edited = Some(lines);
                s.notes.changed();
                s.notes.translated.clear();
                Ok(s.updated())
            }
            Outcome::Minutes {
                minutes,
                file,
                manual,
            } => {
                if s.recording() {
                    return Err(BUSY);
                }
                file.publish(
                    db,
                    Kind::Minutes,
                    s.source(),
                    if manual {
                        "Chrome 扩展 · 手工校订纪要"
                    } else {
                        "Chrome 扩展 · 本机模型纪要"
                    },
                )
                .map_err(|_| SAVE)?;
                s.notes.minutes = minutes;
                s.notes.history = None;
                if manual {
                    Ok(s.updated())
                } else {
                    Ok(
                        json!({"type":"meeting.minutes_result","v":1,"meeting":s.snapshot(),"minutes":s.notes.minutes}),
                    )
                }
            }
            Outcome::Translation(entry, file) => {
                if !s
                    .segments()
                    .iter()
                    .any(|row| row["id"] == entry["id"] && row["version"] == entry["version"])
                {
                    return Err("stale");
                }
                let same = |v: &Value| v["id"] == entry["id"] && v["language"] == entry["language"];
                let bytes = s
                    .notes
                    .translated
                    .iter()
                    .filter(|v| !same(v))
                    .map(|v| v["text"].as_str().map_or(0, str::len))
                    .sum::<usize>();
                if bytes + entry["text"].as_str().map_or(0, str::len) > 1024 * 1024 {
                    return Err("too_long");
                }
                file.publish(
                    db,
                    Kind::Translation,
                    s.source(),
                    "Chrome 扩展 · 本机分段译文",
                )
                .map_err(|_| SAVE)?;
                s.notes.translated.retain(|v| !same(v));
                s.notes.translated.push(entry.clone());
                Ok(json!({"type":"meeting.translation.result","v":1,"entry":entry}))
            }
            Outcome::Answer(mut reply, history) => {
                let id = uid();
                reply["context_id"] = json!(id);
                s.notes.history = Some((id, history));
                Ok(reply)
            }
            Outcome::Live(reply) => {
                let t = self.tickets.get_mut(LIVE).ok_or(STALE)?;
                if !s.recording() || t.until <= Instant::now() {
                    return Err(STALE);
                }
                t.cursor = reply["cursor"].as_u64().ok_or(FAILED)? as usize;
                s.notes.draft = reply["draft"].as_str().unwrap_or_default().to_owned();
                Ok(reply)
            }
        }
    }
}
