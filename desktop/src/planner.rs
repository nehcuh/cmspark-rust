use std::collections::HashSet;

const MAX_STEPS: usize = 12;
const MAX_GOAL_CHARS: usize = 4096;
const MAX_STEP_CHARS: usize = 512;
const MAX_EVIDENCE_CHARS: usize = 8192;
const MAX_PROPOSAL_BYTES: usize = 128 * 1024;

pub const SYSTEM: &str = r#"根据用户给定的目标生成一份可逐项核验的执行清单。
只输出一个严格 JSON 对象，格式为 {"steps":["步骤一","步骤二"]}，不要输出 Markdown、代码围栏、解释或任何其他字段。
步骤最多 12 项，每项必须非空、互不重复、边界清晰，并能由后续真实执行结果判断是否完成。
这里只规划清单，不生成或执行命令、工具调用及任意动作。不得声称任何步骤已经执行或完成，也不要输出 evidence、done、finished 或 action 字段。
目标信息不足时，只规划能够明确核验的步骤，不编造事实。"#;

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Plan {
    goal: String,
    steps: Vec<Step>,
    finished: bool,
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Step {
    text: String,
    evidence: Option<String>,
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Proposal {
    steps: Vec<String>,
}

impl Plan {
    pub fn new(goal: &str, proposal: &str) -> Result<Plan, String> {
        let goal = goal.trim();
        validate_goal(goal)?;
        if proposal.len() > MAX_PROPOSAL_BYTES {
            return Err("模型返回的计划过长，未采用任何步骤".into());
        }
        let proposal: Proposal = serde_json::from_str(proposal).map_err(|_| {
            "模型未返回严格的计划 JSON。只接受 {\"steps\":[\"...\"]}，未采用任何步骤".to_owned()
        })?;
        if proposal.steps.is_empty() {
            return Err("计划至少需要一个步骤".into());
        }
        if proposal.steps.len() > MAX_STEPS {
            return Err(format!("计划最多允许 {MAX_STEPS} 个步骤"));
        }

        let mut seen = HashSet::new();
        let mut steps = Vec::with_capacity(proposal.steps.len());
        for (index, raw) in proposal.steps.iter().enumerate() {
            let text = raw.trim();
            validate_step(index, text)?;
            if seen.insert(text.to_owned()) {
                steps.push(Step {
                    text: text.to_owned(),
                    evidence: None,
                });
            }
        }
        let plan = Plan {
            goal: goal.to_owned(),
            steps,
            finished: false,
        };
        plan.validate()?;
        Ok(plan)
    }

    pub fn goal(&self) -> &str {
        &self.goal
    }

    pub fn steps(&self) -> Vec<(String, Option<String>)> {
        self.steps
            .iter()
            .map(|step| (step.text.clone(), step.evidence.clone()))
            .collect()
    }

    pub fn record(&mut self, index: usize, evidence: &str) -> Result<(), String> {
        self.validate()?;
        self.check_index(index)?;
        if self.finished {
            return Err("计划已结束。如需补证或更正，请先显式重开对应步骤".into());
        }
        let evidence = evidence.trim();
        validate_evidence(index, evidence)?;
        if self.steps[index].evidence.is_some() {
            return Err(format!(
                "第 {} 步已有证据。为避免覆盖，请先显式重开该步骤",
                index + 1
            ));
        }
        self.steps[index].evidence = Some(evidence.to_owned());
        Ok(())
    }

    pub fn reopen(&mut self, index: usize) -> Result<(), String> {
        self.validate()?;
        self.check_index(index)?;
        if self.steps[index].evidence.is_none() {
            return Err(format!("第 {} 步尚未记录证据，无需重开", index + 1));
        }
        self.steps[index].evidence = None;
        self.finished = false;
        Ok(())
    }

    pub fn finish(&mut self) -> Result<(), String> {
        self.validate()?;
        if self.finished {
            return Err("计划已结束，不能重复完成".into());
        }
        if let Some(index) = self.steps.iter().position(|step| step.evidence.is_none()) {
            return Err(format!(
                "第 {} 步尚无证据，不能完成计划。请先记录真实执行结果",
                index + 1
            ));
        }
        self.finished = true;
        Ok(())
    }

    pub fn finished(&self) -> bool {
        self.finished && self.validate().is_ok()
    }

    pub fn validate(&self) -> Result<(), String> {
        validate_goal(&self.goal)?;
        if self.goal != self.goal.trim() {
            return Err("持久化计划无效：目标含有首尾空白".into());
        }
        if self.steps.is_empty() {
            return Err("持久化计划无效：至少需要一个步骤".into());
        }
        if self.steps.len() > MAX_STEPS {
            return Err(format!("持久化计划无效：步骤数量超过 {MAX_STEPS} 项"));
        }

        let mut seen = HashSet::new();
        for (index, step) in self.steps.iter().enumerate() {
            validate_step(index, &step.text).map_err(|error| format!("持久化计划无效：{error}"))?;
            if step.text != step.text.trim() {
                return Err(format!("持久化计划无效：第 {} 步含有首尾空白", index + 1));
            }
            if !seen.insert(step.text.as_str()) {
                return Err(format!(
                    "持久化计划无效：第 {} 步与前面的步骤重复",
                    index + 1
                ));
            }
            if let Some(evidence) = &step.evidence {
                validate_evidence(index, evidence)
                    .map_err(|error| format!("持久化计划无效：{error}"))?;
                if evidence != evidence.trim() {
                    return Err(format!(
                        "持久化计划无效：第 {} 步的证据含有首尾空白",
                        index + 1
                    ));
                }
            }
        }
        if self.finished
            && let Some(index) = self.steps.iter().position(|step| step.evidence.is_none())
        {
            return Err(format!(
                "持久化计划无效：已标记结束，但第 {} 步没有证据",
                index + 1
            ));
        }
        Ok(())
    }

    fn check_index(&self, index: usize) -> Result<(), String> {
        if index >= self.steps.len() {
            return Err(format!(
                "步骤索引 {index} 越界。共 {} 个步骤，索引从 0 开始",
                self.steps.len()
            ));
        }
        Ok(())
    }
}

fn validate_goal(goal: &str) -> Result<(), String> {
    if goal.trim().is_empty() {
        return Err("用户目标不能为空".into());
    }
    if goal.chars().count() > MAX_GOAL_CHARS {
        return Err(format!("用户目标不能超过 {MAX_GOAL_CHARS} 个字符"));
    }
    Ok(())
}

fn validate_step(index: usize, step: &str) -> Result<(), String> {
    if step.trim().is_empty() {
        return Err(format!("第 {} 个步骤不能为空", index + 1));
    }
    if step.chars().count() > MAX_STEP_CHARS {
        return Err(format!(
            "第 {} 个步骤不能超过 {MAX_STEP_CHARS} 个字符",
            index + 1
        ));
    }
    Ok(())
}

fn validate_evidence(index: usize, evidence: &str) -> Result<(), String> {
    if evidence.trim().is_empty() {
        return Err(format!("第 {} 步的证据不能为空", index + 1));
    }
    if evidence.chars().count() > MAX_EVIDENCE_CHARS {
        return Err(format!(
            "第 {} 步的证据不能超过 {MAX_EVIDENCE_CHARS} 个字符",
            index + 1
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    fn two_step_plan() -> Plan {
        Plan::new(
            "整理项目目录中的会议记录并核对结果",
            r#"{"steps":["读取用户选定目录中的会议记录","核对整理结果与原文一致"]}"#,
        )
        .unwrap()
    }

    #[test]
    fn parses_a_real_goal_trims_and_deduplicates_steps() {
        let plan = Plan::new(
            "  汇总本次会议的决定和待办  ",
            r#"{"steps":[
                "  读取已保存的会议转写  ",
                "读取已保存的会议转写",
                "逐项核对决定和待办的原文依据"
            ]}"#,
        )
        .unwrap();

        assert_eq!(plan.goal(), "汇总本次会议的决定和待办");
        assert_eq!(
            plan.steps(),
            vec![
                ("读取已保存的会议转写".to_owned(), None),
                ("逐项核对决定和待办的原文依据".to_owned(), None),
            ]
        );
        assert!(!plan.finished());
        assert!(SYSTEM.contains("{\"steps\""));
        assert!(SYSTEM.contains("不得声称任何步骤已经执行或完成"));
    }

    #[test]
    fn accepts_twelve_steps_and_rejects_thirteen() {
        let steps = (0..MAX_STEPS)
            .map(|index| format!("核验第 {} 项结果", index + 1))
            .collect::<Vec<_>>();
        let plan = Plan::new("完成十二项核验", &json!({"steps": steps}).to_string()).unwrap();
        assert_eq!(plan.steps().len(), MAX_STEPS);

        let steps = (0..=MAX_STEPS)
            .map(|index| format!("步骤 {}", index + 1))
            .collect::<Vec<_>>();
        let error = Plan::new("步骤过多", &json!({"steps": steps}).to_string()).unwrap_err();
        assert!(error.contains("最多允许 12"));
    }

    #[test]
    fn rejects_non_strict_json_empty_items_and_arbitrary_actions() {
        let invalid = [
            "",
            "not json",
            "```json\n{\"steps\":[\"读取原文\"]}\n```",
            "[]",
            "{}",
            "{\"steps\":[]}",
            "{\"steps\":[\"\"]}",
            r#"{"steps":["  \n\t"]}"#,
            "{\"steps\":\"读取原文\"}",
            "{\"steps\":[1]}",
            "{\"steps\":[\"读取原文\"],\"action\":\"shell_exec\"}",
            "{\"steps\":[\"读取原文\"],\"done\":true}",
            "{\"steps\":[\"读取原文\"]} trailing",
            "{\"steps\":[\"一\"],\"steps\":[\"二\"]}",
        ];
        for proposal in invalid {
            assert!(
                Plan::new("核验真实结果", proposal).is_err(),
                "应拒绝提案：{proposal}"
            );
        }
    }

    #[test]
    fn enforces_goal_step_and_proposal_length_boundaries() {
        let valid = r#"{"steps":["读取原文"]}"#;
        for goal in ["", "  \n\t"] {
            let error = Plan::new(goal, valid).unwrap_err();
            assert!(error.contains("目标不能为空"));
        }

        let goal = "目".repeat(MAX_GOAL_CHARS);
        assert!(Plan::new(&goal, valid).is_ok());
        let error = Plan::new(&format!("{goal}超"), valid).unwrap_err();
        assert!(error.contains("4096"));

        let step = "步".repeat(MAX_STEP_CHARS);
        assert!(Plan::new("长度边界", &json!({"steps":[step]}).to_string()).is_ok());
        let step = "步".repeat(MAX_STEP_CHARS + 1);
        let error = Plan::new("长度越界", &json!({"steps":[step]}).to_string()).unwrap_err();
        assert!(error.contains("512"));

        let error = Plan::new("提案越界", &" ".repeat(MAX_PROPOSAL_BYTES + 1)).unwrap_err();
        assert!(error.contains("计划过长"));
    }

    #[test]
    fn real_task_finishes_only_after_every_step_has_evidence() {
        let mut plan = two_step_plan();
        let error = plan.finish().unwrap_err();
        assert!(error.contains("第 1 步尚无证据"));
        assert!(!plan.finished());

        plan.record(0, "  目录快照返回 3 份会议记录，文件清单已保存。 \n")
            .unwrap();
        assert_eq!(
            plan.steps()[0].1.as_deref(),
            Some("目录快照返回 3 份会议记录，文件清单已保存。")
        );
        let error = plan.finish().unwrap_err();
        assert!(error.contains("第 2 步尚无证据"));
        assert!(!plan.finished());

        plan.record(
            1,
            "逐项对照完成：3 份记录中的决定均附原文行号，未发现无依据条目。",
        )
        .unwrap();
        plan.finish().unwrap();
        assert!(plan.finished());
        assert!(plan.steps().iter().all(|(_, evidence)| evidence.is_some()));

        let error = plan.finish().unwrap_err();
        assert!(error.contains("已结束"));
        let error = plan.record(0, "伪造的新结果").unwrap_err();
        assert!(error.contains("已结束"));
        assert!(error.contains("重开"));
        let error = plan.record(usize::MAX, "越界结果").unwrap_err();
        assert!(error.contains("越界"));
        assert!(!error.contains("已结束"));
    }

    #[test]
    fn evidence_cannot_be_empty_oversized_or_silently_overwritten() {
        let mut plan = two_step_plan();
        for evidence in ["", "  \n\t"] {
            let error = plan.record(0, evidence).unwrap_err();
            assert!(error.contains("证据不能为空"));
            assert_eq!(plan.steps()[0].1, None);
        }

        let evidence = "证".repeat(MAX_EVIDENCE_CHARS + 1);
        let error = plan.record(0, &evidence).unwrap_err();
        assert!(error.contains("8192"));
        assert_eq!(plan.steps()[0].1, None);

        let evidence = "证".repeat(MAX_EVIDENCE_CHARS);
        plan.record(0, &evidence).unwrap();
        let error = plan.record(0, "另一条结果").unwrap_err();
        assert!(error.contains("已有证据"));
        assert!(error.contains("避免覆盖"));
        assert_eq!(plan.steps()[0].1, Some(evidence));
    }

    #[test]
    fn out_of_bounds_and_pending_reopen_have_distinct_errors() {
        let mut plan = two_step_plan();
        for index in [2, usize::MAX] {
            let error = plan.record(index, "结果").unwrap_err();
            assert!(error.contains("越界"));
            assert!(error.contains("索引从 0 开始"));
            let error = plan.reopen(index).unwrap_err();
            assert!(error.contains("越界"));
        }
        let error = plan.reopen(0).unwrap_err();
        assert!(error.contains("尚未记录证据"));
        assert!(error.contains("无需重开"));
    }

    #[test]
    fn explicit_reopen_clears_old_evidence_and_allows_refinishing() {
        let mut plan = two_step_plan();
        plan.record(0, "读取到两份记录").unwrap();
        plan.record(1, "两份记录均已核对").unwrap();
        plan.finish().unwrap();

        plan.reopen(0).unwrap();
        assert!(!plan.finished());
        assert_eq!(plan.steps()[0].1, None);
        assert_eq!(plan.steps()[1].1.as_deref(), Some("两份记录均已核对"));
        let error = plan.finish().unwrap_err();
        assert!(error.contains("第 1 步尚无证据"));

        plan.record(0, "重新读取后确认实际为三份记录").unwrap();
        plan.finish().unwrap();
        assert!(plan.finished());
        assert_eq!(
            plan.steps()[0].1.as_deref(),
            Some("重新读取后确认实际为三份记录")
        );
    }

    #[test]
    fn persisted_round_trip_requires_and_passes_full_validation() {
        let mut plan = two_step_plan();
        plan.record(0, "读取结果已保存").unwrap();
        plan.record(1, "核对结果已保存").unwrap();
        plan.finish().unwrap();

        let encoded = serde_json::to_string(&plan).unwrap();
        let restored: Plan = serde_json::from_str(&encoded).unwrap();
        restored.validate().unwrap();
        assert!(restored.finished());
        assert_eq!(restored.goal(), plan.goal());
        assert_eq!(restored.steps(), plan.steps());
    }

    #[test]
    fn forged_finished_state_is_rejected_and_not_reported_as_finished() {
        let plan = two_step_plan();
        let mut saved = serde_json::to_value(plan).unwrap();
        saved["finished"] = Value::Bool(true);
        let restored: Plan = serde_json::from_value(saved).unwrap();

        let error = restored.validate().unwrap_err();
        assert!(error.contains("已标记结束"));
        assert!(error.contains("第 1 步没有证据"));
        assert!(!restored.finished());
    }

    #[test]
    fn persisted_empty_evidence_duplicates_and_excess_steps_are_rejected() {
        let mut plan = two_step_plan();
        plan.record(0, "真实结果").unwrap();

        let mut empty = serde_json::to_value(&plan).unwrap();
        empty["steps"][0]["evidence"] = Value::String("  ".into());
        let restored: Plan = serde_json::from_value(empty).unwrap();
        assert!(restored.validate().unwrap_err().contains("证据不能为空"));
        assert!(!restored.finished());

        let mut duplicate = serde_json::to_value(&plan).unwrap();
        let first = duplicate["steps"][0].clone();
        duplicate["steps"][1] = first;
        let restored: Plan = serde_json::from_value(duplicate).unwrap();
        assert!(restored.validate().unwrap_err().contains("重复"));

        let steps = (0..=MAX_STEPS)
            .map(|index| json!({"text":format!("步骤 {index}"),"evidence":null}))
            .collect::<Vec<_>>();
        let restored: Plan =
            serde_json::from_value(json!({"goal":"核验","steps":steps,"finished":false})).unwrap();
        assert!(restored.validate().unwrap_err().contains("超过 12"));
    }

    #[test]
    fn persisted_noncanonical_text_and_unknown_fields_are_rejected() {
        let plan = two_step_plan();
        let mut whitespace = serde_json::to_value(&plan).unwrap();
        whitespace["goal"] = Value::String(" 目标 ".into());
        whitespace["steps"][0]["text"] = Value::String(" 读取原文 ".into());
        let restored: Plan = serde_json::from_value(whitespace).unwrap();
        assert!(restored.validate().is_err());

        let mut unknown = serde_json::to_value(plan).unwrap();
        unknown["action"] = Value::String("delete_everything".into());
        assert!(serde_json::from_value::<Plan>(unknown).is_err());
    }

    #[test]
    fn invalid_persisted_state_cannot_be_mutated_into_a_valid_completion() {
        let plan = two_step_plan();
        let mut saved = serde_json::to_value(plan).unwrap();
        saved["finished"] = Value::Bool(true);
        let mut restored: Plan = serde_json::from_value(saved).unwrap();

        assert!(
            restored
                .record(0, "补写证据")
                .unwrap_err()
                .contains("持久化计划无效")
        );
        assert!(restored.reopen(0).unwrap_err().contains("持久化计划无效"));
        assert!(restored.finish().unwrap_err().contains("持久化计划无效"));
        assert!(!restored.finished());
    }
}
