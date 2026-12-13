//! Match only installed, enabled experts. A delegated text worker gets
//! the reviewed instructions, never the parent’s grants or private selections.
use super::*;
use std::collections::HashSet;

fn eligible(p: &Value) -> bool {
    p["kind"] == "expert"
        && selected(p).is_ok()
        && ["skill_refs", "knowledge_refs", "mcp_servers"]
            .iter()
            .all(|k| p[*k].as_array().is_none_or(Vec::is_empty))
}
fn words(text: &str) -> HashSet<String> {
    let mut out = HashSet::new();
    for word in text.split(|c: char| !c.is_alphanumeric()) {
        let chars: Vec<char> = word.chars().collect();
        if chars.len() >= 2 {
            out.insert(word.to_lowercase());
            for pair in chars
                .windows(2)
                .filter(|w| w.iter().all(|c| ('\u{3400}'..='\u{9fff}').contains(c)))
            {
                out.insert(pair.iter().collect());
            }
        }
    }
    out
}
impl Store {
    pub(crate) fn reviewed_expert(&self, id: &str) -> Result<Value> {
        let pack = self.pack(id)?;
        if !eligible(&pack) {
            return Err("此专家已停用或依赖独立文字任务不可用的资料。".into());
        }
        let name = pack["name"].as_str().ok_or(BAD)?;
        if name.chars().any(char::is_control) {
            return Err(BAD.into());
        }
        Ok(json!({"id":id,"name":name,"instructions":prefix(&pack)?}))
    }
    pub(crate) fn propose_experts(&self, task: &str, requested: &[Value]) -> Result<Value> {
        let mut pool = self.packs()?;
        pool.retain(eligible);
        let count = pool.len();
        let mut experts = Vec::new();
        let mut invented = Vec::new();
        if requested.is_empty() {
            let keys = words(task);
            let mut ranked = Vec::new();
            for p in &pool {
                let blob = ["id", "name", "description", "suitable_for"]
                    .iter()
                    .filter_map(|k| p[*k].as_str())
                    .collect::<Vec<_>>()
                    .join(" ");
                let score = keys.intersection(&words(&blob)).count();
                ranked.push((std::cmp::Reverse(score), p["id"].as_str().ok_or(BAD)?, p));
            }
            ranked.sort_by_key(|t| (t.0, t.1));
            for (_, _, p) in ranked.into_iter().take(4) {
                experts
                    .push(json!({"pack_id":p["id"],"name":p["name"],"rationale":p["description"]}));
            }
        } else {
            let mut seen = HashSet::new();
            for raw in requested {
                let id = raw.as_str().ok_or(BAD)?.trim();
                if !seen.insert(id) {
                    continue;
                }
                if let Some(p) = pool.iter().find(|p| p["id"] == id) {
                    if experts.len() < 4 {
                        experts.push(
                            json!({"pack_id":id,"name":p["name"],"rationale":p["description"]}),
                        );
                    }
                } else {
                    invented.push(id);
                }
            }
        }
        Ok(json!({"experts":experts,"eligible_count":count,"filtered_invented":invented}))
    }
}
