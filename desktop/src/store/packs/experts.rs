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
        self.propose_experts_internal(task, requested, None)
            .map(|(v, _)| v)
    }

    /// Filter and authorize candidate experts against `receiver` BEFORE ranking
    /// or returning any expert `name`/`description` rationale, and return the
    /// complete provenance union of every returned expert (P0-03).
    pub(crate) fn propose_experts_for_receiver(
        &self,
        task: &str,
        requested: &[Value],
        receiver: Option<&crate::store::taints::Receiver>,
    ) -> Result<(Value, crate::store::taints::TaintSet)> {
        let recv = receiver.ok_or("未绑定模型接收方，已阻止返回专家信息。")?;
        self.propose_experts_internal(task, requested, Some(recv))
    }

    fn propose_experts_internal(
        &self,
        task: &str,
        requested: &[Value],
        receiver: Option<&crate::store::taints::Receiver>,
    ) -> Result<(Value, crate::store::taints::TaintSet)> {
        let mut pool = self.packs()?;
        pool.retain(eligible);
        let mut authorized_pool = Vec::with_capacity(pool.len());
        let mut unauthorized_ids = HashSet::new();
        for p in pool {
            let taints = Self::pack_manifest_taints(&p);
            let allowed = match receiver {
                Some(recv) => self.check_receiver_disclosure(recv, &taints, false).is_ok(),
                None => true,
            };
            if allowed {
                authorized_pool.push((p, taints));
            } else if let Some(id) = p["id"].as_str() {
                unauthorized_ids.insert(id.to_owned());
            }
        }
        let count = authorized_pool.len();
        let mut experts = Vec::new();
        let mut invented = Vec::new();
        let mut returned_taints = crate::store::taints::TaintSet::public();
        if requested.is_empty() {
            let keys = words(task);
            let mut ranked = Vec::new();
            for (p, taints) in &authorized_pool {
                let blob = ["id", "name", "description", "suitable_for"]
                    .iter()
                    .filter_map(|k| p[*k].as_str())
                    .collect::<Vec<_>>()
                    .join(" ");
                let score = keys.intersection(&words(&blob)).count();
                if score == 0 {
                    continue;
                }
                ranked.push((
                    std::cmp::Reverse(score),
                    p["id"].as_str().ok_or(BAD)?,
                    p,
                    taints,
                ));
            }
            ranked.sort_by_key(|t| (t.0, t.1));
            for (_, _, p, taints) in ranked.into_iter().take(4) {
                returned_taints.union_with(taints);
                experts
                    .push(json!({"pack_id":p["id"],"name":p["name"],"rationale":p["description"]}));
            }
        } else {
            let mut seen = HashSet::new();
            for raw in requested {
                let id = raw.as_str().ok_or(BAD)?.trim();
                if id.is_empty() || !seen.insert(id) {
                    continue;
                }
                if unauthorized_ids.contains(id) {
                    return Err(
                        "当前模型接收方尚未授权所选专家来源数据的外发类别，已阻止返回专家信息。"
                            .into(),
                    );
                }
                if let Some((p, taints)) = authorized_pool.iter().find(|(p, _)| p["id"] == id) {
                    if experts.len() < 4 {
                        returned_taints.union_with(taints);
                        experts.push(
                            json!({"pack_id":id,"name":p["name"],"rationale":p["description"]}),
                        );
                    }
                } else {
                    invented.push(id);
                }
            }
        }
        Ok((
            json!({"experts":experts,"eligible_count":count,"filtered_invented":invented}),
            returned_taints,
        ))
    }
}

impl Store {
    // Only match names explicitly available to the panel. The resulting
    // selection stays in the editor until the user saves or applies it.
    pub(super) fn suggest_pack(&self, m: &Value) -> Result<Value> {
        let mode = m["mode"].as_str().unwrap_or("recommend");
        let name = editor::text(&m["name"], 100, false)?;
        let brief = editor::text(&m["brief"], 1000, false)?;
        let prompt = editor::text(&m["system_prompt_append"], 16000, mode == "optimize")?;
        if !matches!(mode, "recommend" | "optimize" | "generate")
            || (name.is_empty() && brief.is_empty() && prompt.is_empty())
        {
            return Err(BAD.into());
        }
        let task = if !brief.is_empty() {
            brief
        } else if !name.is_empty() {
            name
        } else {
            prompt
        };
        let generated = match mode {
            "generate" => format!(
                "任务目标\n{task}\n\n先确认已提供的资料和交付要求。缺失的事实请向用户核对。\n给出结论、依据和可执行的下一步，列明尚未核实的内容。"
            ),
            "optimize" => format!(
                "工作要求\n{prompt}\n\n验收时请逐条核对要求，引用已有资料。无法验证的部分单独说明，不推测操作结果。"
            ),
            _ => String::new(),
        };
        if generated.encode_utf16().count() > 16000 {
            return Err(BAD.into());
        }
        let tokens = words(&format!("{name} {brief} {prompt}"));
        let mut skills = vec![];
        let mut profiles = vec![];
        if mode != "optimize" {
            if let Some(items) = self.panel_list(true)?["skills"].as_array() {
                for item in items {
                    let Some(id) = item["name"].as_str() else {
                        continue;
                    };
                    let label = format!(
                        "{} {}",
                        id,
                        item["description"].as_str().unwrap_or_default()
                    );
                    if skills.len() < 6
                        && !tokens.is_disjoint(&words(&label))
                        && self.check_pack_document(true, id).is_ok()
                    {
                        skills.push(id.to_owned());
                    }
                }
            }
            for p in crate::execution::profile::list(self)? {
                if p.shared
                    && p.mode().mcp()
                    && !p.http()
                    && !p.disabled
                    && !tokens.is_disjoint(&words(&p.name))
                    && profiles.len() < 4
                {
                    profiles.push(p.name);
                }
            }
        }
        Ok(
            json!({"type":"pack.suggest_config","suggestion":{"mode":mode,"source":"heuristic",
            "rationale_zh":"按已填写的任务和本机可选资源整理，请核对后保存。","skill_ids":skills,
            "mcp_server_ids":profiles,"system_prompt_append":generated}}),
        )
    }
}
