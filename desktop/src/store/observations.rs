//! Only sanitized, acknowledged results from a specific paired turn are
//! eligible. Retain neither browser capabilities nor full URLs.
use super::*;
use chrono::Utc;
use host_search::{redact, utf16_prefix};
use ring::digest::{SHA256, digest};
use uuid::Uuid;

const UNAVAILABLE: &str = "无法保存已确认的页面记录。请检查页面，勿自动重试。";
fn hash(text: &str) -> String {
    hex::encode(digest(&SHA256, text.as_bytes()).as_ref())
}
impl Store {
    pub(crate) fn note_page(
        &self,
        thread: &str,
        execution: &str,
        call: &str,
        tool: &str,
        data: &mut Value,
        unchanged: bool,
    ) -> Result<()> {
        let id = self.host_id(thread, false)?;
        let now = Utc::now().to_rfc3339();
        if tool == "close_tab" {
            let tab = data["tabId"].as_u64().ok_or(UNAVAILABLE)?;
            if data["closed"] != true {
                return Err(UNAVAILABLE.into());
            }
            self.db.execute("UPDATE browser_observations SET closed=? WHERE thread=? AND execution=? AND tab=? AND closed IS NULL",params![now,id,execution,tab]).map_err(db_error)?;
            return Ok(());
        }
        let origin = data["origin"]
            .as_str()
            .filter(|o| o.len() <= 300)
            .ok_or(UNAVAILABLE)?;
        let (tab, observation, body) = match tool {
            "get_page_text" => {
                let body = data["text"]
                    .as_str()
                    .filter(|s| s.len() <= 24 * 1024)
                    .ok_or(UNAVAILABLE)?;
                (
                    data["tab_id"].as_u64(),
                    Some(Uuid::new_v4().to_string()),
                    Some(redact(body).0),
                )
            }
            "create_tab" => (data["id"].as_u64(), None, None),
            _ => return Err(UNAVAILABLE.into()),
        };
        let tab = tab.ok_or(UNAVAILABLE)?;
        let digest = body.as_deref().map(hash);
        let tx = self.db.unchecked_transaction().map_err(db_error)?;
        tx.execute("INSERT INTO browser_observations(thread,execution,tab,origin,observed,call_id,observation,digest,body,truncated)
            VALUES(?,?,?,?,?,?,?,?,?,?)",params![id,execution,tab,origin,now,call,observation,digest,body,data["truncated"]!=false]).map_err(db_error)?;
        if let Some(key) = observation.as_deref() {
            // Legacy rows have no transform proof. A redaction on either side
            // makes a code diff ineligible even if a substring appears intact.
            if unchanged && body.as_deref() == data["text"].as_str() {
                tx.execute(
                    "INSERT INTO browser_unchanged(observation) VALUES(?)",
                    [key],
                )
                .map_err(db_error)?;
                super::host_threads::reviews::comparison::record(&tx, key, data)?;
            } else if data.get("approved_comparison").is_some() {
                return Err(UNAVAILABLE.into());
            }
            data["text"] = json!(body);
        }
        tx.execute("DELETE FROM browser_observations WHERE seq IN
            (SELECT seq FROM browser_observations WHERE thread=? ORDER BY seq DESC LIMIT -1 OFFSET 48)",[id]).map_err(db_error)?;
        tx.commit().map_err(db_error)?;
        if let Some(key) = observation {
            data["observation_id"] = json!(key);
        }
        Ok(())
    }

    pub(crate) fn browser_sources(&self, public: &str, selected: Option<&str>) -> Result<Value> {
        let id = self.host_id(public, false)?;
        let mut stmt=self.db.prepare("SELECT execution,tab,origin,observed,closed,call_id,observation,digest,body,truncated
            FROM browser_observations WHERE thread=? ORDER BY seq").map_err(db_error)?;
        let mut rows = stmt.query([id]).map_err(db_error)?;
        let mut sources = std::collections::BTreeMap::new();
        let mut result = None;
        while let Some(r) = rows.next().map_err(db_error)? {
            let execution: String = r.get(0).map_err(db_error)?;
            let tab: u64 = r.get(1).map_err(db_error)?;
            let origin: String = r.get(2).map_err(db_error)?;
            let observed: String = r.get(3).map_err(db_error)?;
            let closed: Option<String> = r.get(4).map_err(db_error)?;
            let key = format!("{execution}-{tab}");
            let source=sources.entry(key.clone()).or_insert_with(||json!({
                "id":key,"thread_id":public,"execution_id":execution,"tab_id":tab,"url":origin,"title":origin,
                "created_at":observed,"state":if closed.is_some(){"closed"}else{"retained"},
                "closed_at":closed,"observation_ids":[],"evidence":[]
            }));
            if closed.is_none() {
                source["reason"] = json!("no_close_receipt");
            }
            if let Some(observation) = r.get::<_, Option<String>>(6).map_err(db_error)? {
                let call: String = r.get(5).map_err(db_error)?;
                let digest: String = r.get(7).map_err(db_error)?;
                let body: String = r.get(8).map_err(db_error)?;
                if hash(&body) != digest {
                    return Err("BROWSER_SOURCE_STORE_UNAVAILABLE".into());
                }
                let mut entry = json!({"observation_id":observation,"tool_call_id":call,"digest":digest,
                    "observed_at":observed,"summary":utf16_prefix(&body,100),"truncated":r.get::<_,bool>(9).map_err(db_error)?});
                source["evidence"]
                    .as_array_mut()
                    .ok_or(UNAVAILABLE)?
                    .push(entry.clone());
                source["observation_ids"]
                    .as_array_mut()
                    .ok_or(UNAVAILABLE)?
                    .push(json!(observation));
                if selected == Some(&observation) {
                    entry["id"] = json!(observation);
                    entry["text"] = json!(body);
                    entry["complete_for_scope"] = json!(false);
                    result = Some((key, entry));
                }
            }
        }
        match (selected, result) {
            (None, _) => Ok(json!({"sources":sources.into_values().collect::<Vec<_>>()})),
            (Some(_), Some((key, observation))) => {
                Ok(json!({"source":sources[&key],"observation":observation}))
            }
            _ => Err("BROWSER_SOURCE_NOT_FOUND".into()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn retained_sources_are_scoped_readable_after_close_and_removed_on_hard_delete() {
        let dir = private_test_dir();
        let db = Store::open(dir.path()).unwrap();
        for id in ["a", "b"] {
            db.host_create(&json!({"id":id})).unwrap();
        }
        let mut page = json!({"origin":"https://example.test","tab_id":3,"text":"甲".repeat(250),"token":"unknown-marker"});
        db.note_page("a", "exec1", "call1", "get_page_text", &mut page, false)
            .unwrap();
        let observation = page["observation_id"].as_str().unwrap();
        assert!(db.browser_sources("b", Some(observation)).is_err());
        let mut close = json!({"closed":true,"tabId":3});
        db.note_page("a", "exec2", "close", "close_tab", &mut close, false)
            .unwrap();
        let list = db.browser_sources("a", None).unwrap();
        assert_eq!(list["sources"][0]["state"], "retained");
        assert!(!list.to_string().contains(&"甲".repeat(120)));
        assert!(!list.to_string().contains("unknown-marker"));
        db.note_page("a", "exec1", "close", "close_tab", &mut close, false)
            .unwrap();
        drop(db);
        let db = Store::open(dir.path()).unwrap();
        let read = db.browser_sources("a", Some(observation)).unwrap();
        assert_eq!(read["source"]["state"], "closed");
        assert_eq!(read["observation"]["text"], page["text"]);
        db.host_remove("a", "hard", false).unwrap();
        assert_eq!(
            db.db
                .query_row("SELECT count(*) FROM browser_observations", [], |r| r
                    .get::<_, u64>(0))
                .unwrap(),
            0
        );
    }
}
