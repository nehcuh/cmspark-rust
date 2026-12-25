use super::*;

#[derive(Default)]
pub(in crate::host::meetings) struct Notes {
    pub(super) draft: String,
    pub(super) selected: Vec<Value>,
    pub(super) minutes: Value,
    pub(super) minutes_taints: crate::store::taints::TaintSet,
    pub(super) reference: String,
    pub(super) reference_taints: crate::store::taints::TaintSet,
    pub(super) pending_import_taints: crate::store::taints::TaintSet,
    pub(super) imported_reference_taints:
        std::collections::BTreeMap<String, crate::store::taints::TaintSet>,
    pub(super) name: String,
    pub(super) translated: Vec<Value>,
    pub(super) history: Option<(String, Vec<Value>)>,
    pub(super) edits: std::collections::BTreeSet<String>,
    pub(super) original: Vec<Value>,
    pub(super) edited: Option<Vec<Value>>,
    pub(super) archive: Option<Arc<Archive>>,
}
impl Notes {
    pub(in crate::host::meetings) fn imported(&mut self, file: Arc<Archive>, row: Value) {
        self.archive = Some(file);
        self.original.push(row);
        self.edited = Some(self.original.clone());
    }
    pub(in crate::host::meetings) fn decorate(&self, v: &mut Value) {
        if let Some(lines) = &self.edited {
            v["transcript"] = json!(lines);
        }
        if !self.original.is_empty()
            && let Some(raw) = v["original_transcript"].as_array_mut()
        {
            raw.extend(self.original.iter().cloned());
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
    #[cfg(test)]
    pub(super) fn add(&mut self, kind: &str, name: &str, body: &str) -> Api<Value> {
        self.add_with_taints(kind, name, body, None)
    }
    pub(super) fn add_with_taints(
        &mut self,
        kind: &str,
        name: &str,
        body: &str,
        taints: Option<crate::store::taints::TaintSet>,
    ) -> Api<Value> {
        clean(name, 255)?;
        let body = clean(body.trim(), 100_000)?;
        if name.trim().is_empty() || name.contains(char::is_control) || body.is_empty() {
            return Err(BAD);
        }
        let key = hash(&json!([kind, name, body]).to_string());
        if let Some(existing) = self.selected.iter_mut().find(|v| v["key"] == key) {
            if let Some(incoming) = taints {
                let mut merged = existing
                    .get("source_taints")
                    .and_then(Value::as_i64)
                    .map(|m| crate::store::taints::TaintSet::from_db(Some(m)))
                    .unwrap_or_else(|| {
                        crate::store::taints::TaintSet::singleton(
                            crate::store::taints::TaintClass::PrivateLocal,
                        )
                    });
                merged.union_with(&incoming);
                existing["source_taints"] = json!(merged.to_mask());
            }
        } else {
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
            let mut item = json!({"key":key,"kind":kind,"name":name,"text":body});
            if let Some(t) = taints {
                item["source_taints"] = json!(t.to_mask());
            }
            self.selected.push(item);
            self.changed();
        }
        Ok(self.materials())
    }
    pub(super) fn selected_for_model(&self) -> Vec<Value> {
        self.selected
            .iter()
            .map(|entry| {
                json!({
                    "key": entry["key"],
                    "kind": entry["kind"],
                    "name": entry["name"],
                    "text": entry["text"],
                })
            })
            .collect()
    }
    pub(super) fn selected_taints(&self) -> crate::store::taints::TaintSet {
        let mut t = crate::store::taints::TaintSet::singleton(
            crate::store::taints::TaintClass::PrivateLocal,
        );
        for entry in &self.selected {
            if let Some(mask) = entry.get("source_taints").and_then(Value::as_i64) {
                t.union_with(&crate::store::taints::TaintSet::from_db(Some(mask)));
            }
        }
        if !self.reference.trim().is_empty() {
            t.union_with(&self.reference_taints);
        }
        t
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
    ImportedReference(String, String),
    Reference(String, String, Arc<Archive>),
    Transcript(transcript::Edit),
    Minutes {
        minutes: Value,
        file: Arc<Archive>,
        manual: bool,
        source_taints: crate::store::taints::TaintSet,
    },
    Translation(Value, Arc<Archive>),
    Answer(Value, Vec<Value>),
    Live(Value),
}

fn recover_material_taints(
    db: &Store,
    body: &str,
    conservative_unknown: bool,
) -> crate::store::taints::TaintSet {
    let mut recovered =
        crate::store::taints::TaintSet::singleton(crate::store::taints::TaintClass::PrivateLocal);
    let mut matched_known = false;
    if let Ok(Some(crafted)) = db.crafted_skill_taints_for_body(body) {
        recovered.union_with(&crafted);
        matched_known = true;
    }
    if let Ok(Some(doc_taints)) = db.panel_document_taints_for_body(body) {
        recovered.union_with(&doc_taints);
        matched_known = true;
    }
    if !matched_known && conservative_unknown {
        recovered.insert(crate::store::taints::TaintClass::UnknownLegacy);
    }
    recovered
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
                let recovered = recover_material_taints(db, &body, true);
                s.notes
                    .add_with_taints(&kind, &name, &body, Some(recovered))
            }
            Outcome::ImportedReference(name, body) => {
                let recovered = recover_material_taints(db, &body, true);
                let body_key = format!("body:{}", hash(body.trim()));
                s.notes.pending_import_taints.union_with(&recovered);
                s.notes
                    .imported_reference_taints
                    .entry(body_key.clone())
                    .or_insert_with(|| {
                        crate::store::taints::TaintSet::singleton(
                            crate::store::taints::TaintClass::PrivateLocal,
                        )
                    })
                    .union_with(&recovered);
                for key in [body_key, format!("meeting:{}", s.id)] {
                    if key == "meeting:" {
                        continue;
                    }
                    let entry = self.imported_references.entry(key).or_insert_with(|| {
                        crate::store::taints::TaintSet::singleton(
                            crate::store::taints::TaintClass::PrivateLocal,
                        )
                    });
                    entry.union_with(&recovered);
                }
                Ok(json!({
                    "type": "meeting.reference_imported",
                    "v": 1,
                    "reference": {"name": name, "text": body}
                }))
            }
            Outcome::Reference(name, body, file) => {
                if s.recording() {
                    return Err(BUSY);
                }
                let clearing = body.trim().is_empty();
                let mut ref_taints = if clearing {
                    crate::store::taints::TaintSet::singleton(
                        crate::store::taints::TaintClass::PrivateLocal,
                    )
                } else {
                    let mut recovered = recover_material_taints(db, &body, false);
                    // Preserve existing reference classification across non-empty edits
                    // and across assistant revoke/reapprove cycles (R10-P0-01).
                    recovered.union_with(&s.notes.reference_taints);
                    recovered.union_with(&s.notes.pending_import_taints);
                    let body_key = format!("body:{}", hash(body.trim()));
                    if let Some(imported) = s.notes.imported_reference_taints.get(&body_key) {
                        recovered.union_with(imported);
                    }
                    if let Some(imported) = self.imported_references.get(&body_key) {
                        recovered.union_with(imported);
                    }
                    if !s.id.is_empty()
                        && let Some(imported) =
                            self.imported_references.get(&format!("meeting:{}", s.id))
                    {
                        recovered.union_with(imported);
                    }
                    recovered
                };
                ref_taints.insert(crate::store::taints::TaintClass::PrivateLocal);
                file.publish_with_taints(
                    db,
                    Kind::Transcribe,
                    s.source(),
                    "Chrome 扩展 · 参考笔记",
                    &ref_taints,
                )
                .map_err(|_| SAVE)?;
                // Commit clearing mutations ONLY after archive publication succeeds (R11-P0-01).
                if clearing {
                    s.notes.pending_import_taints = crate::store::taints::TaintSet::public();
                    s.notes.imported_reference_taints.clear();
                    self.imported_references
                        .remove(&format!("meeting:{}", s.id));
                }
                s.notes.changed();
                s.notes.name = name;
                s.notes.reference = body;
                s.notes.reference_taints = ref_taints;
                Ok(s.updated())
            }
            Outcome::Transcript(edit) => edit.save(s, db),
            Outcome::Minutes {
                mut minutes,
                file,
                manual,
                source_taints,
            } => {
                if s.recording() {
                    return Err(BUSY);
                }
                let mut combined_taints = source_taints;
                if manual {
                    combined_taints.union_with(&s.notes.minutes_taints);
                }
                combined_taints.insert(crate::store::taints::TaintClass::PrivateLocal);
                file.publish_with_taints(
                    db,
                    Kind::Minutes,
                    s.source(),
                    if manual {
                        "Chrome 扩展 · 手工校订纪要"
                    } else {
                        "Chrome 扩展 · 本机模型纪要"
                    },
                    &combined_taints,
                )
                .map_err(|_| SAVE)?;
                minutes["source_taints"] = json!(combined_taints.to_mask());
                s.notes.minutes_taints = combined_taints;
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
