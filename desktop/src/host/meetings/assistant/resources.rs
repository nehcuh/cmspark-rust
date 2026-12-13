//! Files are bytes supplied by the user, never a path. Catalog ids are
//! per-grant handles to documents already available to this paired panel.
use super::*;
use crate::host::uploads::Uploads;

impl Assistant {
    pub(super) fn materials(
        &mut self,
        s: &mut Meeting,
        peer: u64,
        m: &Value,
        db: &Store,
    ) -> Api<Option<Value>> {
        if m["type"] == "meeting.import_reference" {
            only(m, &["file"])?;
            return self.file(s, peer, m, None, db);
        }
        match m["action"].as_str() {
            Some("catalog") => {
                only(m, &["action"])?;
                let mut rows = vec![];
                self.catalog.clear();
                for (kind, list) in [("skill", "skills"), ("knowledge", "docs")] {
                    let response = db
                        .host_resources(&json!({"type":format!("{kind}.list")}))
                        .map_err(|_| BAD)?
                        .response;
                    for doc in response[list].as_array().ok_or(BAD)? {
                        if rows.len() >= 1024 {
                            return Err("too_long");
                        }
                        let name = text(&doc["title"], 255)?;
                        let id = text(&doc["id"], 256)?;
                        let handle = uid();
                        self.catalog
                            .insert(handle.clone(), (kind.into(), name.into(), id.into()));
                        rows.push(json!({"id":handle,"kind":kind,"name":name}));
                    }
                }
                Ok(Some(
                    json!({"type":"meeting.material.result","v":1,"catalog":rows}),
                ))
            }
            Some("remove") => {
                only(m, &["action", "key"])?;
                let key = text(&m["key"], 64)?;
                let i = s
                    .notes
                    .selected
                    .iter()
                    .position(|item| item["key"] == key)
                    .ok_or(BAD)?;
                s.notes.selected.remove(i);
                s.notes.changed();
                Ok(Some(s.notes.materials()))
            }
            Some("add") => {
                only(m, &["action", "kind", "file", "doc_id"])?;
                let kind = m["kind"]
                    .as_str()
                    .filter(|k| matches!(*k, "skill" | "knowledge"))
                    .ok_or(BAD)?;
                if m.get("file").is_some() {
                    if m.get("doc_id").is_some() {
                        return Err(BAD);
                    }
                    return self.file(s, peer, m, Some(kind.to_owned()), db);
                }
                let (_, name, id) = self
                    .catalog
                    .get(text(&m["doc_id"], 64)?)
                    .filter(|(k, _, _)| k == kind)
                    .ok_or(BAD)?;
                let read = if kind == "skill" {
                    json!({"type":"skill.export","skill_name":id})
                } else {
                    json!({"type":"knowledge.export","id":id,"user_gesture":true})
                };
                let response = db.host_resources(&read).map_err(|_| BAD)?.response;
                let (_, body) =
                    crate::markdown::split(text(&response["content"], 140_000)?).ok_or(BAD)?;
                s.notes.add(kind, name, body).map(Some)
            }
            _ => Err(BAD),
        }
    }

    fn file(
        &mut self,
        s: &Meeting,
        peer: u64,
        m: &Value,
        kind: Option<String>,
        db: &Store,
    ) -> Api<Option<Value>> {
        let file = &m["file"];
        if file.as_object().is_none_or(|v| {
            v.keys()
                .any(|k| !matches!(k.as_str(), "name" | "content" | "type"))
        }) {
            return Err(BAD);
        }
        let name = text(&file["name"], 255)?.to_owned();
        if !name.rsplit_once('.').is_some_and(|(_, ext)| {
            matches!(ext.to_ascii_lowercase().as_str(), "txt" | "md" | "docx")
        }) {
            return Err("unsupported");
        }
        let content = file["content"]
            .as_str()
            .filter(|v| !v.is_empty() && v.len() <= (7usize * 1024 * 1024).div_ceil(3) * 4)
            .ok_or("too_long")?;
        let mut request = json!({"type":"file.upload","thread_id":s.id,"files":[{"name":name,"content":content,"type":"application/octet-stream"}]});
        let work = Uploads::default()
            .prepare(peer, &mut request)
            .map_err(|_| BAD)?
            .ok_or(BAD)?;
        self.launch(MATERIAL,&s.id,m,db,move|_,_,stop|{
            let parsed=work.parse(&stop).map_err(|_|BAD)?;
            if !parsed.images.is_empty()||parsed.names!=[name.clone()]{return Err(BAD)}
            let data:Value=serde_json::from_str(&parsed.text).map_err(|_|BAD)?;
            let body=text(&data["text"],100_000)?.to_owned();
            if let Some(kind)=kind{Ok(Outcome::Add(kind,name,body))}
            else{Ok(Outcome::Reply(json!({"type":"meeting.reference_imported","v":1,"reference":{"name":name,"text":body}})))}
        })
    }

    pub(super) fn knowledge(&mut self, s: &Meeting, m: &Value, db: &Store) -> Api<Option<Value>> {
        only(m, &["consent_token"])?;
        let raw = s.plaintext();
        if raw.is_empty() {
            return Err("empty_transcript");
        }
        let md = s.notes.minutes["raw_md"]
            .as_str()
            .filter(|_| s.notes.minutes["stale"] == false)
            .ok_or("minutes_required")?;
        let body = format!("# 会议纪要\n\n{md}\n\n## 转写\n\n{raw}");
        if body.len() > 512 * 1024 {
            return Err("too_long");
        }
        clean(&body, 512 * 1024)?;
        let title = format!("会议 · {}", s.title.chars().take(150).collect::<String>());
        let scope = hash(&json!([s.id, body, s.notes.minutes["revision"], title]).to_string());
        if m["type"] == "meeting.prepare_knowledge_export" {
            let token = self.prepare(EXPORT, scope, 120)?;
            return Ok(Some(
                json!({"type":"meeting.knowledge_export_prepared","meeting_id":s.id,"v":1,"consent_token":token,
                "material":{"transcript_chars":len(&raw),"minutes_chars":len(md),"visual_frames":0,"enters_knowledge":true,
                "knowledge_use":"本机知识库将保留纪要和当前转写。以后选作对话材料时，内容可能发给所选模型。相同内容不会重复导入。"}}),
            ));
        }
        self.verify(EXPORT, &m["consent_token"], &scope, true)
            .map_err(|_| "minutes_consent_changed")?;
        let receipt=db.host_resources(&json!({"type":"knowledge.import","content":body,"title":title,"user_gesture":true})).map_err(|_|SAVE)?.response;
        let doc = receipt
            .get("imported")
            .or_else(|| receipt.get("duplicate_of"))
            .ok_or(SAVE)?;
        Ok(Some(
            json!({"type":"meeting.knowledge_exported","meeting_id":s.id,"v":1,
            "doc_id":doc["id"],"doc_name":doc["title"],"doc_version":hash(&body),"exported_at":chrono::Utc::now().to_rfc3339(),
            "duplicate":receipt.get("duplicate_of").is_some()}),
        ))
    }
}
