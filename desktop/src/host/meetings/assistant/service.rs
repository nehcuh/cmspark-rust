use super::*;
impl Assistant {
    pub(super) fn route(
        &mut self,
        s: &mut Meeting,
        peer: u64,
        m: &Value,
        kind: &str,
        db: &Store,
        local_edits: bool,
    ) -> Api<Option<Value>> {
        if m["v"] != 1
            || !m["id"].as_str().is_some_and(|id| {
                !id.trim().is_empty() && id.len() <= 200 && !id.contains(char::is_control)
            })
        {
            return Err(BAD);
        }
        let unbound = kind == "meeting.import_reference"
            || kind == "meeting.translation.cancel"
            || (matches!(
                kind,
                "meeting.translation.prepare" | "meeting.translation.run"
            ) && m.get("meeting_id").is_none());
        if !unbound && m["meeting_id"] != s.id {
            return Err(DENY);
        }
        if kind.starts_with("meeting.visual.") {
            return self.visual(s, m, db);
        }
        if kind == "meeting.translation.list" {
            only(m, &[])?;
            return Ok(Some(
                json!({"type":"meeting.translation.listed","v":1,"segments":s.segments(),"translations":s.notes.translated}),
            ));
        }
        if kind == MATERIAL && m["action"] == "list" {
            return Ok(Some(s.notes.materials()));
        }
        let local_write = local_edits
            && (transcript::handles(kind) || (kind == SET_REFERENCE && s.source().is_some()));
        if self.model.is_none() && !local_write {
            return Err(DENY);
        }
        if kind == "meeting.translation.cancel" || (kind == LIVE && m["action"] == "cancel") {
            let lane = if kind == LIVE { LIVE } else { TRANSLATE };
            self.cancel(lane, &m["token"]);
            return Ok(Some(
                json!({"type":if lane==LIVE{"meeting.live.result"}else{"meeting.translation.cancelled"},"v":1}),
            ));
        }
        let lane = if kind.starts_with(TRANSLATE) {
            TRANSLATE
        } else {
            kind
        };
        if self.pending.iter().any(|p| {
            p.lane == lane
                || !matches!(p.lane, LIVE | TRANSLATE)
                || !matches!(lane, LIVE | TRANSLATE)
        }) {
            return Err(BUSY);
        }
        match kind {
            "meeting.translation.prepare" | "meeting.translation.run" => self.translation(s, m, db),
            LIVE => self.live(s, m, db),
            _ if s.recording() => Err(BUSY),
            _ if transcript::handles(kind) => self.edit(s, m, kind, db),
            MATERIAL | "meeting.import_reference" => self.materials(s, peer, m, db),
            "meeting.prepare_knowledge_export" | EXPORT => self.knowledge(s, m, db),
            "meeting.prepare_minutes" | MINUTES => self.minutes(s, m, db),
            "meeting.prepare_assist" | EDIT => self.assist(s, m, db),
            "meeting.save_minutes" => {
                only(m, &["expected_revision", "markdown"])?;
                if s.notes.minutes.is_null()
                    || m["expected_revision"] != s.notes.minutes["revision"]
                {
                    return Err("minutes_consent_changed");
                }
                let raw = text(&m["markdown"], 128_000)?.to_owned();
                let mut minutes = s.notes.minutes.clone();
                if minutes["raw_md"] == raw {
                    return Ok(Some(s.updated()));
                }
                minutes["revision"] = json!(uid());
                minutes["edited_at"] = json!(chrono::Utc::now().to_rfc3339());
                minutes["raw_md"] = json!(raw);
                let preserved_taints = s.notes.minutes_taints.clone();
                self.launch("meeting.save_minutes", &s.id, m, db, move |_, dir, _| {
                    Ok(Outcome::Minutes {
                        file: stage(dir, Kind::Minutes, &raw)?,
                        minutes,
                        manual: true,
                        source_taints: preserved_taints,
                    })
                })
            }
            SET_REFERENCE => {
                only(
                    m,
                    &["reference_name", "reference_notes", "expected_revision"],
                )?;
                if m.get("expected_revision")
                    .is_some_and(|v| v != &s.notes.minutes["revision"])
                {
                    return Err(STALE);
                }
                let name = clean(m["reference_name"].as_str().ok_or(BAD)?, 255)?.to_owned();
                let body = clean(m["reference_notes"].as_str().ok_or(BAD)?, 100_000)?.to_owned();
                if name == s.notes.name && body == s.notes.reference {
                    if !body.trim().is_empty() {
                        s.notes
                            .reference_taints
                            .union_with(&s.notes.pending_import_taints);
                        let body_key = format!("body:{}", hash(body.trim()));
                        if let Some(imported) = s.notes.imported_reference_taints.get(&body_key) {
                            s.notes.reference_taints.union_with(imported);
                        }
                        if let Some(imported) = self.imported_references.get(&body_key) {
                            s.notes.reference_taints.union_with(imported);
                        }
                        if !s.id.is_empty()
                            && let Some(imported) =
                                self.imported_references.get(&format!("meeting:{}", s.id))
                        {
                            s.notes.reference_taints.union_with(imported);
                        }
                    }
                    return Ok(Some(s.updated()));
                }
                self.launch_local(transcript::LANE, &s.id, m, db, move |dir, _| {
                    let file = stage(
                        dir,
                        Kind::Transcribe,
                        &format!("参考笔记 · {name}\n\n{body}"),
                    )?;
                    Ok(Outcome::Reference(name, body, file))
                })
            }
            _ => Err("unsupported"),
        }
    }
}

fn numbered(s: &Meeting) -> Vec<Value> {
    s.lines()
        .iter()
        .enumerate()
        .map(|(i, row)| {
            let body = row["text"].as_str().unwrap_or_default();
            let t = row["speaker"]
                .as_str()
                .map_or_else(|| body.to_owned(), |name| format!("{name}: {body}"));
            json!({"line":i+1,"text":t})
        })
        .collect()
}
pub(super) fn scope(s: &Meeting) -> String {
    hash(&json!([s.id, s.notes.selected, s.notes.reference, s.notes.name]).to_string())
}

impl Assistant {
    fn target(&self, lane: &str) -> Api<Value> {
        let model = self.lane_model(lane).ok_or(DENY)?;
        Ok(
            json!({"model_name":model.name,"base_url":model.endpoint.base(),"profile_name":"桌面本机模型"}),
        )
    }
    fn translation(&mut self, s: &Meeting, m: &Value, db: &Store) -> Api<Option<Value>> {
        let language = text(&m["language"], 32)?.to_owned();
        if !crate::runtime::LANGUAGES.contains(&language.as_str()) {
            return Err(BAD);
        }
        let meeting = m.get("meeting_id").is_some();
        if meeting == m.get("text").is_some() {
            return Err(BAD);
        }
        if !meeting {
            text(&m["text"], 16_000)?;
        }
        let scope = hash(&json!([s.id, language, meeting, m["text"]]).to_string());
        if m["type"] == "meeting.translation.prepare" {
            only(m, &["language", "text"])?;
            let token = self.prepare(TRANSLATE, scope, 300)?;
            let model = self.lane_model(TRANSLATE).ok_or(DENY)?;
            return Ok(Some(
                json!({"type":"meeting.translation.prepared","v":1,"token":token,"model":model.name,"endpoint":model.endpoint.base()}),
            ));
        }
        only(m, &["language", "text", "token", "segment_id", "version"])?;
        self.verify(TRANSLATE, &m["token"], &scope, !meeting)?;
        let (source, row) = if meeting {
            let row = s
                .segments()
                .into_iter()
                .find(|row| row["id"] == m["segment_id"] && row["version"] == m["version"])
                .ok_or("stale")?;
            let chosen = self.lane_model(TRANSLATE).ok_or(DENY)?;
            if let Some(entry) = s.notes.translated.iter().find(|t| {
                t["id"] == row["id"]
                    && t["version"] == row["version"]
                    && t["language"] == language
                    && t["model"] == chosen.name
                    && t["endpoint"] == chosen.endpoint.base()
            }) {
                return Ok(Some(
                    json!({"type":"meeting.translation.result","v":1,"entry":entry}),
                ));
            }
            (text(&row["text"], 16_000)?.to_owned(), Some(row))
        } else {
            if m.get("version").is_some() || m.get("segment_id").is_some() {
                return Err(BAD);
            }
            (text(&m["text"], 16_000)?.to_owned(), None)
        };
        self.launch(TRANSLATE, &s.id, m, db, move |model, dir, stop| {
            generation::translate(model, dir, stop, &language, &source, row)
        })
    }

    fn live(&mut self, s: &Meeting, m: &Value, db: &Store) -> Api<Option<Value>> {
        let scope = scope(s);
        if m["action"] == "prepare" {
            only(m, &["action"])?;
            if s.capture.is_some() || s.source().is_some() {
                return Err(BUSY);
            }
            let token = self.prepare(LIVE, scope.clone(), 10_800)?;
            let model = self.model.as_ref().ok_or(DENY)?;
            return Ok(Some(
                json!({"type":"meeting.live.result","v":1,"token":token,"epoch":1,"scope":scope,
                "model":model.name,"endpoint":model.endpoint.base(),"selected":s.notes.labels(),"reference_chars":len(&s.notes.reference)}),
            ));
        }
        only(m, &["action", "token", "run"])?;
        if !s.recording()
            || m["action"] != "run"
            || !m["run"]
                .as_str()
                .is_some_and(|v| Uuid::parse_str(v).is_ok())
        {
            return Err(BAD);
        }
        let cursor = self.verify(LIVE, &m["token"], &scope, false)?;
        let count = s.lines().len();
        if count <= cursor {
            return Err("stale");
        }
        let run = m["run"].as_str().ok_or(BAD)?;
        let ticket = self.tickets.get_mut(LIVE).ok_or(STALE)?;
        if ticket.runs.len() >= 2048 || !ticket.runs.insert(Uuid::parse_str(run).map_err(|_| BAD)?)
        {
            return Err(STALE);
        }
        let mut rows = numbered(s);
        // The existing panel replaces its draft and appends only new
        // corrected lines. Keep a bounded set of previous verified points.
        rows.drain(..cursor);
        for (i, row) in rows.iter_mut().enumerate() {
            row["line"] = json!(i + 1)
        }
        let selected_taints = s.notes.selected_taints();
        let mut extra = selected_taints;
        extra.remove(crate::store::taints::TaintClass::PrivateLocal);
        if !extra.is_public() {
            let chosen = self.model.as_ref().ok_or(DENY)?;
            let receiver =
                crate::store::taints::Receiver::from_endpoint(&chosen.endpoint, &chosen.name);
            db.check_receiver_disclosure(&receiver, &extra, false)
                .map_err(|_| DISCLOSURE_DENY)?;
        }
        let request = json!({"transcript":rows,"reference":s.notes.reference,"selected":s.notes.selected_for_model()});
        let prior = s.notes.draft.clone();
        let (preview, writer) = live::channel(run, cursor, &prior);
        self.launch(LIVE,&s.id,m,db,move|model,_,stop|{
            let (body,corrected)=generation::summarize(model,request,stop,Some(writer))?;
            let draft=format!("{prior}{body}");
            if draft.len()>128*1024{return Err("too_long")}
            Ok(Outcome::Live(json!({"type":"meeting.live.result","v":1,"draft":draft,"corrected":corrected,"cursor":count})))
        })?;
        self.pending.last_mut().ok_or(FAILED)?.preview = Some(preview);
        Ok(None)
    }

    fn minutes(&mut self, s: &Meeting, m: &Value, db: &Store) -> Api<Option<Value>> {
        only(
            m,
            &[
                "text",
                "reference_notes",
                "reference_name",
                "template_md",
                "include_visual",
                "expected_revision",
                "consent_token",
                "selected_confirmed",
                "visual_frames_confirmed",
            ],
        )?;
        let include = m
            .get("include_visual")
            .map(|v| v.as_bool().ok_or(BAD))
            .transpose()?
            .unwrap_or(true);
        let evidence: &[Value] = if include { &self.review.evidence } else { &[] };
        let raw = s.plaintext();
        if raw.is_empty() || s.source().is_none() {
            return Err("empty_transcript");
        }
        if m["expected_revision"] != s.notes.minutes["revision"]
            || m["text"] != raw
            || m["reference_notes"] != s.notes.reference
            || m["reference_name"] != s.notes.name
        {
            return Err("minutes_consent_changed");
        }
        let template = m
            .get("template_md")
            .map(|v| {
                clean(
                    v.as_str().ok_or(BAD)?,
                    crate::runtime::MINUTES_TEMPLATE_LIMIT,
                )
            })
            .transpose()?
            .unwrap_or("")
            .trim();
        let request = json!({"transcript":numbered(s),"template":template,"reference":s.notes.reference,"selected":s.notes.selected_for_model(),
            "include_visual":include,"visual":evidence});
        clean(&request.to_string(), 240_000)?;
        let fingerprint =
            hash(&json!([scope(s), request, s.notes.minutes["revision"]]).to_string());
        let has_visual = !evidence.is_empty();
        if m["type"] == "meeting.prepare_minutes" {
            let token = self.prepare(MINUTES, fingerprint, 120)?;
            let mut reply = json!({"type":"meeting.minutes_prepared","v":1,"consent_token":token,"target":self.target(MINUTES)?,
            "material":{"transcript_chars":len(&raw),"reference_name":s.notes.name,"reference_chars":len(&s.notes.reference),
                "template_chars":len(template),"selected":s.notes.labels()}});
            if let Some(frames) = request["visual"].as_array().filter(|v| !v.is_empty()) {
                reply["material"]["visual_frames"] = json!(frames.len());
                reply["material"]["visual_chars"] = json!(len(&request["visual"].to_string()));
                reply["material"]["visual_sources"] = json!(vision::sources(frames));
            }
            let mut preview_required = s.notes.selected_taints();
            if has_visual {
                preview_required.insert(crate::store::taints::TaintClass::VisualFrames);
            }
            preview_required.remove(crate::store::taints::TaintClass::PrivateLocal);
            if (!preview_required.is_public() || has_visual)
                && let Some(chosen) = self.lane_model(MINUTES)
            {
                let receiver =
                    crate::store::taints::Receiver::from_endpoint(&chosen.endpoint, &chosen.name);
                if let Ok(missing) =
                    db.missing_receiver_categories(&receiver, &preview_required, has_visual)
                    && !missing.is_empty()
                {
                    reply["disclosure_required"] = json!(true);
                    reply["missing_disclosure_categories"] =
                        json!(missing.into_iter().map(|c| c.label()).collect::<Vec<_>>());
                }
            }
            return Ok(Some(reply));
        }
        if !s.notes.selected.is_empty() && m["selected_confirmed"] != s.notes.selected.len()
            || (has_visual || m.get("visual_frames_confirmed").is_some())
                && m["visual_frames_confirmed"] != evidence.len()
        {
            return Err("minutes_consent_changed");
        }
        self.verify(MINUTES, &m["consent_token"], &fingerprint, true)
            .map_err(|_| "minutes_consent_changed")?;
        let mut minutes_taints = s.notes.selected_taints();
        if has_visual {
            minutes_taints.insert(crate::store::taints::TaintClass::VisualFrames);
        }
        let mut required = minutes_taints.clone();
        required.remove(crate::store::taints::TaintClass::PrivateLocal);
        if !required.is_public() || has_visual {
            let chosen = self.lane_model(MINUTES).ok_or(DENY)?;
            let receiver =
                crate::store::taints::Receiver::from_endpoint(&chosen.endpoint, &chosen.name);
            db.check_receiver_disclosure(&receiver, &required, has_visual)
                .map_err(|_| DISCLOSURE_DENY)?;
        }
        self.launch(MINUTES, &s.id, m, db, move |model, dir, stop| {
            generation::minutes(model, dir, stop, request, raw, minutes_taints)
        })
    }

    fn assist(&mut self, s: &Meeting, m: &Value, db: &Store) -> Api<Option<Value>> {
        only(m, &["mode", "prompt", "context_id", "consent_token"])?;
        let md = s.notes.minutes["raw_md"].as_str().unwrap_or_default();
        let prompt = text(&m["prompt"], 2000)?;
        if !matches!(m["mode"].as_str(), Some("ask" | "edit")) {
            return Err(BAD);
        }
        if md.is_empty() && (m["mode"] == "edit" || s.lines().is_empty()) {
            return Err("minutes_required");
        }
        let history = if let Some(key) = m.get("context_id") {
            s.notes
                .history
                .as_ref()
                .filter(|(id, _)| id == key)
                .map(|(_, v)| v.clone())
                .ok_or("assist_context_expired")?
        } else {
            vec![]
        };
        let input = json!({"mode":m["mode"],"prompt":prompt,"history":history,"minutes":md,"transcript":numbered(s)});
        clean(&input.to_string(), 240_000)?;
        let revision = s.notes.minutes["revision"].clone();
        let fingerprint = hash(&json!([s.id, revision, m["context_id"], input]).to_string());
        if m["type"] == "meeting.prepare_assist" {
            let token = self.prepare(EDIT, fingerprint, 120)?;
            return Ok(Some(
                json!({"type":"meeting.assist_prepared","v":1,"meeting_id":s.id,"consent_token":token,"target":self.target(EDIT)?,
                "material":{"minutes_chars":len(md),"transcript_chars":len(&s.plaintext()),"prompt_chars":len(prompt),"history_turns":history.len()}}),
            ));
        }
        self.verify(EDIT, &m["consent_token"], &fingerprint, true)?;
        let mut extra = s.notes.selected_taints();
        if !md.is_empty() {
            extra.union_with(&s.notes.minutes_taints);
        }
        extra.remove(crate::store::taints::TaintClass::PrivateLocal);
        if !extra.is_public() {
            let chosen = self.lane_model(EDIT).ok_or(DENY)?;
            let receiver =
                crate::store::taints::Receiver::from_endpoint(&chosen.endpoint, &chosen.name);
            db.check_receiver_disclosure(&receiver, &extra, false)
                .map_err(|_| DISCLOSURE_DENY)?;
        }
        let owner = s.id.clone();
        let original = s
            .capture
            .as_ref()
            .map(|c| c.lines.clone())
            .unwrap_or_default();
        self.launch(EDIT, &s.id, m, db, move |model, _, stop| {
            generation::assist(model, stop, input, owner, original, revision)
        })
    }
}
