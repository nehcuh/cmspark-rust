//! A task window is pinned to one document. Element numbers and snapshot ids
//! are temporary. Resolve them against the verified observation, then keep only
//! the identity of a dispatched step. Never store field values or page text.
use serde_json::Value;
use std::collections::{HashMap, HashSet};

pub(in crate::host) const REPLAY: &str = "这一步已有操作回执，不要重复点击或填写。只核对页面结果并继续其余未执行的步骤。相同名称的控件无法区分时请用户接手。";

#[derive(Clone, PartialEq, Eq, Hash)]
pub(in crate::host) struct Step {
    tab: u64,
    tool: &'static str,
    role: String,
    label: String,
}

#[derive(Default)]
pub(in crate::host) struct WindowSteps {
    snapshot: Option<(u64, String)>,
    controls: HashMap<u64, (String, String)>,
    dispatched: HashSet<Step>,
}

impl WindowSteps {
    // This is additional protection. Validation of the snapshot lifetime,
    // connection, navigation key and actual operation still belongs to Chrome.
    pub(in crate::host) fn pending(
        &self,
        name: &str,
        args: &Value,
    ) -> Result<Option<Step>, &'static str> {
        let tool = match name {
            "click" => "click",
            "type" => "type",
            "select_option" => "select_option",
            _ => return Ok(None),
        };
        const STALE: &str =
            "控件已变化。请先获取原任务页的最新交互快照，核对进度，不要重复已执行的操作。";
        let (tab, id) = self.snapshot.as_ref().ok_or(STALE)?;
        if args["tabId"].as_u64() != Some(*tab) || args["snapshot_id"].as_str() != Some(id.as_str())
        {
            return Err(STALE);
        }
        let (role, label) = self
            .controls
            .get(&args["element_id"].as_u64().ok_or(STALE)?)
            .ok_or(STALE)?;
        let step = Step {
            tab: *tab,
            tool,
            role: role.clone(),
            label: label.clone(),
        };
        if self.dispatched.contains(&step) {
            return Err(REPLAY);
        }
        Ok(Some(step))
    }

    pub(in crate::host) fn observe(
        &mut self,
        name: &str,
        tab: u64,
        key: Option<Step>,
        value: &Value,
    ) {
        if value["success"] != true {
            return;
        }
        if let Some(step) = key {
            self.dispatched.insert(step);
            self.snapshot = None;
            self.controls.clear();
        } else if name == "get_interactive_snapshot" {
            self.controls.clear();
            let data = &value["data"];
            self.snapshot = data["snapshot_id"].as_str().map(|id| (tab, id.to_owned()));
            for row in data["rows"].as_array().into_iter().flatten() {
                if let (Some(id), Some(role), Some(label)) = (
                    row["id"].as_u64(),
                    row["role"].as_str(),
                    row["label"].as_str(),
                ) && row["ambiguous"] != true
                    && !label.trim().is_empty()
                {
                    self.controls.insert(
                        id,
                        (
                            role.to_owned(),
                            label
                                .split_whitespace()
                                .collect::<Vec<_>>()
                                .join(" ")
                                .to_lowercase(),
                        ),
                    );
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn receipt_survives_new_snapshot_order_and_rejects_stale_identity() {
        let mut steps = WindowSteps::default();
        let snapshot = |id: &str, a: &str, b: &str| {
            json!({"success":true,"data":{"snapshot_id":id,"rows":[
            {"id":1,"role":"button","label":a},{"id":2,"role":"button","label":b}] }})
        };
        let args = |id: &str, idx: u64| json!({"tabId":9,"snapshot_id":id,"element_id":idx});
        steps.observe(
            "get_interactive_snapshot",
            9,
            None,
            &snapshot("s1", "Apply now", "Other"),
        );
        let first = steps.pending("click", &args("s1", 1)).unwrap();
        steps.observe(
            "click",
            9,
            first,
            &json!({"success":true,"dispatched":true}),
        );
        steps.observe(
            "get_interactive_snapshot",
            9,
            None,
            &snapshot("s2", "Archive", "  APPLY  now "),
        );
        assert!(matches!(
            steps.pending("click", &args("s2", 2)),
            Err(REPLAY)
        ));
        assert!(steps.pending("click", &args("s1", 1)).is_err());
        assert!(steps.pending("click", &args("s2", 1)).unwrap().is_some());
        assert!(
            steps
                .pending("get_page_text", &json!({}))
                .unwrap()
                .is_none()
        );
        let mut other = WindowSteps::default();
        other.observe(
            "get_interactive_snapshot",
            9,
            None,
            &snapshot("s2", "Archive", "Apply now"),
        );
        assert!(other.pending("click", &args("s2", 2)).unwrap().is_some());
    }
}
