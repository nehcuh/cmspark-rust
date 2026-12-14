//! Side-panel checklist. A model cannot assert receipts, change a user's policy or renew a stopped loop.
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

const MAX_ITEMS: usize = 8;
const MAX_TEXT_LEN: usize = 120;
const MAX_RUNS: u32 = 20;
const WALL_CLOCK_MS: i64 = 30 * 60 * 1000;
const MAX_WALL_CLOCK_MS: i64 = 60 * 60 * 1000;
const MAX_SAFE_INTEGER: i64 = 9_007_199_254_740_991;
pub(crate) const PROPOSE_TOOL: &str = "run_progress_propose";
pub(crate) const BLOCK_TOOL: &str = "loop_declare_blocked";
pub(crate) const CONTRACT_TOOL: &str = "execution_contract_propose";
mod contract;

pub(crate) fn is_control(name: &str) -> bool {
    matches!(name, PROPOSE_TOOL | BLOCK_TOOL | CONTRACT_TOOL)
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
pub(crate) struct TaskLoop {
    run_progress: RunProgress,
    run_progress_cleared: bool,
    loop_state: Option<LoopState>,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
struct RunProgress {
    items: Vec<RunProgressItem>,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
struct RunProgressItem {
    id: String,
    text: String,
    done: bool,
    source: ItemSource,
    #[serde(skip_serializing_if = "Option::is_none")]
    tool: Option<String>,
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
enum ItemSource {
    Seed,
    ModelDraft,
    User,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
struct LoopState {
    status: LoopStatus,
    armed_by: ArmSource,
    armed_at: String,
    started_at_ms: i64,
    wall_clock_ms: i64,
    runs_used: u32,
    tokens_used: i64,
    run_tokens: Vec<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    budget_stop: Option<BudgetStop>,
    #[serde(skip_serializing_if = "Option::is_none")]
    propose_requested: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    unattended: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    grant_expires_at_ms: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pause_reason: Option<PauseReason>,
    #[serde(skip_serializing_if = "Option::is_none")]
    blocked: Option<Blocker>,
    #[serde(skip_serializing_if = "Option::is_none")]
    contract: Option<contract::Summary>,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
struct Blocker {
    item_id: String,
    reason: String,
}

impl Blocker {
    fn read(value: &Value, items: &[RunProgressItem]) -> Option<Self> {
        let fields = value.as_object()?;
        if fields
            .keys()
            .any(|k| !matches!(k.as_str(), "item_id" | "reason"))
        {
            return None;
        }
        let id = value["item_id"].as_str()?;
        if !items
            .iter()
            .any(|item| item.source != ItemSource::ModelDraft && !item.done && item.id == id)
        {
            return None;
        }
        let reason = match value.get("reason") {
            None => "需要你补充信息或核对结果。".to_owned(),
            Some(raw) => {
                let s = raw.as_str()?;
                // Check the entire string before normalizing and truncating. Never
                // persist an untrusted tool result, cookie, or partial credential.
                if s.len() > 2048
                    || crate::library::policy::sensitive(&s.to_lowercase())
                    || super::host_search::redact(s).1 > 0
                {
                    "原因含敏感内容或过长，已隐藏。".to_owned()
                } else {
                    let clean = scrub_text(Some(raw));
                    if clean.is_empty() {
                        return None;
                    }
                    clean
                }
            }
        };
        Some(Self {
            item_id: id.to_owned(),
            reason,
        })
    }
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
enum LoopStatus {
    Active,
    Completed,
    Paused,
    StoppedBudget,
    StoppedUser,
    HaltSecurity,
    StoppedNoChecklist,
}

impl LoopStatus {
    fn as_str(self) -> &'static str {
        match self {
            Self::Active => "active",
            Self::Completed => "completed",
            Self::Paused => "paused",
            Self::StoppedBudget => "stopped_budget",
            Self::StoppedUser => "stopped_user",
            Self::HaltSecurity => "halt_security",
            Self::StoppedNoChecklist => "stopped_no_checklist",
        }
    }
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
enum ArmSource {
    PlanApproval,
    ExplicitCommand,
    SuggestionCard,
    UnattendedArm,
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
enum BudgetStop {
    Runs,
    WallClock,
    Tokens,
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
enum PauseReason {
    GrantTtl,
    DenyStorm,
    ClosingToolCalls,
    DeclaredBlocked,
    NoProgress,
}

impl TaskLoop {
    pub(crate) fn from_row(row: &Value) -> Result<Self, String> {
        let object = row
            .as_object()
            .ok_or_else(|| "row must be an object".to_string())?;
        let (run_progress, run_progress_cleared) = match object.get("run_progress") {
            None => (RunProgress::default(), false),
            Some(Value::Null) => (RunProgress::default(), true),
            Some(raw) => (sanitize_run_progress(raw), false),
        };
        let loop_state = match object.get("loop_state") {
            None | Some(Value::Null) => None,
            Some(raw) => Some(sanitize_loop_state(raw, &run_progress.items)?),
        };
        Ok(Self {
            run_progress,
            run_progress_cleared,
            loop_state,
        })
    }

    pub(crate) fn snapshot(&self) -> Value {
        json!({
            "run_progress": if self.run_progress_cleared {
                Value::Null
            } else {
                json!(self.run_progress)
            },
            "loop_state": self.loop_state,
        })
    }

    pub(crate) fn arm(&mut self, source: &str, resume: bool, now_ms: i64) -> Result<(), String> {
        let armed_by = parse_arm_source(source)?;
        if armed_by == ArmSource::UnattendedArm {
            return Err("unattended loops are not supported".to_string());
        }
        if !(0..=MAX_SAFE_INTEGER).contains(&now_ms) {
            return Err("invalid now_ms".to_string());
        }
        if self
            .loop_state
            .as_ref()
            .is_some_and(|s| s.blocked.is_some())
            && !resume
        {
            return Err("loop_resume_required".to_string());
        }
        if resume && self.unticked_items().is_empty() {
            return Err("no_pending_steps".to_string());
        }
        let propose_requested = (resume
            && self
                .loop_state
                .as_ref()
                .and_then(|state| state.propose_requested)
                == Some(true))
        .then_some(true);
        self.loop_state = Some(LoopState {
            status: LoopStatus::Active,
            armed_by,
            armed_at: iso_timestamp(now_ms),
            started_at_ms: now_ms,
            wall_clock_ms: WALL_CLOCK_MS,
            runs_used: 0,
            tokens_used: 0,
            run_tokens: Vec::new(),
            budget_stop: None,
            propose_requested,
            unattended: None,
            grant_expires_at_ms: None,
            pause_reason: None,
            blocked: None,
            contract: None,
        });
        Ok(())
    }

    pub(crate) fn stop(&mut self) -> bool {
        let Some(state) = self.loop_state.as_mut() else {
            return false;
        };
        if state.status != LoopStatus::Active {
            return false;
        }
        state.status = LoopStatus::StoppedUser;
        true
    }

    pub(crate) fn active(&self) -> bool {
        self.loop_state
            .as_ref()
            .is_some_and(|state| state.status == LoopStatus::Active)
    }

    pub(crate) fn toggle(&mut self, item: &str) -> Result<(), String> {
        if self.run_progress_cleared || item.is_empty() {
            return Ok(());
        }
        if let Some(row) = self
            .run_progress
            .items
            .iter_mut()
            .find(|row| row.id == item && row.source != ItemSource::ModelDraft)
        {
            row.done = !row.done;
            if row.done
                && let Some(state) = self.loop_state.as_mut()
                && state.blocked.as_ref().is_some_and(|b| b.item_id == row.id)
            {
                state.blocked = None;
                state.pause_reason = None;
            }
        }
        Ok(())
    }

    pub(crate) fn propose(&mut self, args: &Value) -> Result<(), String> {
        if self.run_progress_cleared {
            return Err("CLEARED".to_string());
        }
        let mapped = map_propose_items(args.get("items"));
        if mapped.is_empty() {
            return Err("EMPTY_ITEMS".to_string());
        }
        let has_undone = self
            .run_progress
            .items
            .iter()
            .any(|item| item.source != ItemSource::ModelDraft && !item.done);
        if has_undone {
            return Err("ALREADY_HAS_STEPS".to_string());
        }
        self.run_progress = RunProgress { items: mapped };
        Ok(())
    }

    pub(crate) fn declare_blocked(&mut self, args: &Value) -> Result<(), String> {
        if !self.active() {
            return Err("loop_off".to_string());
        }
        let blocked = Blocker::read(args, &self.run_progress.items).ok_or("invalid_blocker")?;
        let state = self.loop_state.as_mut().ok_or("loop_off")?;
        state.status = LoopStatus::Paused;
        state.pause_reason = Some(PauseReason::DeclaredBlocked);
        state.blocked = Some(blocked);
        Ok(())
    }

    pub(crate) fn receipt(&mut self, tool: &str, _args: &Value, data: &Value) -> bool {
        if self.run_progress_cleared
            || tool.is_empty()
            || is_control(tool)
            || !self.active()
            || data.get("success").and_then(Value::as_bool) != Some(true)
        {
            return false;
        }
        let Some(item) = self.run_progress.items.iter_mut().find(|item| {
            !item.done
                && item.source != ItemSource::ModelDraft
                && item.tool.as_deref() == Some(tool)
        }) else {
            return false;
        };
        item.done = true;
        true
    }

    pub(crate) fn status(&self, public: &str) -> Value {
        let Some(state) = self.loop_state.as_ref() else {
            return Value::Null;
        };
        let items = self.evidence_items();
        let done = items.iter().filter(|item| item.done).count();
        let total = items.len();
        let (phase, label, detail) = status_view(state, &items);
        json!({
            "type": "task_loop.status",
            "thread_id": public,
            "phase": phase,
            "label": label,
            "detail": detail,
            "done": done,
            "total": total,
            "tier": "default",
            "status": state.status.as_str(),
        })
    }

    pub(crate) fn charge(&mut self, input: u64) {
        if let Some(state) = self.loop_state.as_mut() {
            let count = input.min(MAX_SAFE_INTEGER as u64) as i64;
            if count > 0 {
                state.tokens_used = state
                    .tokens_used
                    .saturating_add(count)
                    .min(MAX_SAFE_INTEGER);
                state.run_tokens.push(count);
            }
        }
    }
    pub(crate) fn window(&self) -> Result<std::ops::RangeInclusive<i64>, String> {
        let state = self.loop_state.as_ref().ok_or("loop_off")?;
        Ok(state.started_at_ms..=state.started_at_ms.saturating_add(state.wall_clock_ms))
    }
    pub(crate) fn permits(&self, now: i64) -> bool {
        self.active()
            && self.loop_state.as_ref().is_some_and(|s| {
                s.unattended != Some(true)
                    && now >= s.started_at_ms
                    && budget_exceeded(s, now).is_none()
            })
    }
    pub(crate) fn kickoff(&self) -> Option<String> {
        let state = self.loop_state.as_ref()?;
        if state.status != LoopStatus::Active || state.unattended == Some(true) {
            return None;
        }
        let unticked = self.unticked_items();
        (!unticked.is_empty()).then(|| continuation_steer(&unticked))
    }

    pub(crate) fn finish(
        &mut self,
        success: bool,
        tool_calls: u32,
        progress_made: bool,
        now_ms: i64,
    ) -> Option<String> {
        let mut state = self.loop_state.clone()?;
        if state.status != LoopStatus::Active {
            return None;
        }
        if now_ms < state.started_at_ms || state.unattended == Some(true) || !success {
            pause(&mut state);
            self.loop_state = Some(state);
            return None;
        }
        if let Some(dimension) = budget_exceeded(&state, now_ms) {
            state.status = LoopStatus::StoppedBudget;
            state.budget_stop = Some(dimension);
            self.loop_state = Some(state);
            return None;
        }
        let items = self.evidence_items();
        if items.is_empty() {
            if self.run_progress_cleared {
                pause(&mut state);
            } else {
                state.status = LoopStatus::StoppedNoChecklist;
            }
            self.loop_state = Some(state);
            return None;
        }
        if tool_calls == 0 || !progress_made {
            pause(&mut state);
            state.pause_reason = Some(PauseReason::NoProgress);
            self.loop_state = Some(state);
            return None;
        }
        let unticked: Vec<_> = items.into_iter().filter(|item| !item.done).collect();
        if unticked.is_empty() {
            state.status = LoopStatus::Completed;
            self.loop_state = Some(state);
            return None;
        }
        state.runs_used += 1;
        self.loop_state = Some(state);
        Some(continuation_steer(&unticked))
    }

    fn evidence_items(&self) -> Vec<RunProgressItem> {
        self.run_progress
            .items
            .iter()
            .filter(|item| item.source != ItemSource::ModelDraft)
            .cloned()
            .collect()
    }

    fn unticked_items(&self) -> Vec<RunProgressItem> {
        self.evidence_items()
            .into_iter()
            .filter(|item| !item.done)
            .collect()
    }
}

fn pause(state: &mut LoopState) {
    state.status = LoopStatus::Paused;
    state.pause_reason = None;
}

fn parse_arm_source(raw: &str) -> Result<ArmSource, String> {
    match raw {
        "plan_approval" => Ok(ArmSource::PlanApproval),
        "explicit_command" => Ok(ArmSource::ExplicitCommand),
        "suggestion_card" => Ok(ArmSource::SuggestionCard),
        "unattended_arm" => Ok(ArmSource::UnattendedArm),
        _ => Err("invalid arm source".to_string()),
    }
}

fn parse_status(raw: &str) -> Option<LoopStatus> {
    Some(match raw {
        "active" => LoopStatus::Active,
        "completed" => LoopStatus::Completed,
        "paused" => LoopStatus::Paused,
        "stopped_budget" => LoopStatus::StoppedBudget,
        "stopped_user" => LoopStatus::StoppedUser,
        "halt_security" => LoopStatus::HaltSecurity,
        "stopped_no_checklist" => LoopStatus::StoppedNoChecklist,
        _ => return None,
    })
}

fn number(raw: Option<&Value>, min: i64, max: i64) -> Option<i64> {
    let value = match raw? {
        Value::Number(number) => number.as_f64()?,
        Value::String(string) => string.parse::<f64>().ok()?,
        _ => return None,
    };
    (value.is_finite() && value >= min as f64 && value <= max as f64).then_some(value as i64)
}

fn sanitize_loop_state(raw: &Value, items: &[RunProgressItem]) -> Result<LoopState, String> {
    let object = raw
        .as_object()
        .ok_or_else(|| "invalid loop_state".to_string())?;
    let status = object
        .get("status")
        .and_then(Value::as_str)
        .and_then(parse_status)
        .ok_or_else(|| "invalid loop_state.status".to_string())?;
    let armed_by = object
        .get("armed_by")
        .and_then(Value::as_str)
        .map(parse_arm_source)
        .transpose()?
        .ok_or_else(|| "invalid loop_state.armed_by".to_string())?;
    let started_at_ms = number(object.get("started_at_ms"), 0, MAX_SAFE_INTEGER)
        .ok_or_else(|| "invalid loop_state.started_at_ms".to_string())?;
    let wall_clock_ms = number(object.get("wall_clock_ms"), 1, MAX_WALL_CLOCK_MS)
        .ok_or_else(|| "invalid loop_state.wall_clock_ms".to_string())?;
    let runs_used = number(object.get("runs_used"), 0, MAX_RUNS as i64)
        .ok_or_else(|| "invalid loop_state.runs_used".to_string())? as u32;
    let tokens_used = number(object.get("tokens_used"), 0, MAX_SAFE_INTEGER)
        .ok_or_else(|| "invalid loop_state.tokens_used".to_string())?;
    let run_tokens = object
        .get("run_tokens")
        .and_then(Value::as_array)
        .map(|rows| {
            rows.iter()
                .filter_map(|row| number(Some(row), 0, MAX_SAFE_INTEGER))
                .rev()
                .take(50)
                .collect::<Vec<_>>()
                .into_iter()
                .rev()
                .collect()
        })
        .unwrap_or_default();
    let budget_stop = match object.get("budget_stop").and_then(Value::as_str) {
        Some("runs") => Some(BudgetStop::Runs),
        Some("wall_clock") => Some(BudgetStop::WallClock),
        Some("tokens") => Some(BudgetStop::Tokens),
        _ => None,
    };
    let pause_reason = match object.get("pause_reason").and_then(Value::as_str) {
        Some("grant_ttl") => Some(PauseReason::GrantTtl),
        Some("deny_storm") => Some(PauseReason::DenyStorm),
        Some("closing_tool_calls") => Some(PauseReason::ClosingToolCalls),
        Some("declared_blocked") if status == LoopStatus::Paused => {
            Some(PauseReason::DeclaredBlocked)
        }
        Some("no_progress") => Some(PauseReason::NoProgress),
        _ => None,
    };
    let blocked = if pause_reason == Some(PauseReason::DeclaredBlocked) {
        Some(Blocker::read(&raw["blocked"], items).ok_or("invalid_blocker")?)
    } else {
        None
    };
    Ok(LoopState {
        status,
        armed_by,
        armed_at: object
            .get("armed_at")
            .and_then(Value::as_str)
            .unwrap_or("")
            .chars()
            .take(64)
            .collect(),
        started_at_ms,
        wall_clock_ms,
        runs_used,
        tokens_used,
        run_tokens,
        budget_stop,
        propose_requested: (object.get("propose_requested").and_then(Value::as_bool) == Some(true))
            .then_some(true),
        unattended: (object.get("unattended").and_then(Value::as_bool) == Some(true))
            .then_some(true),
        grant_expires_at_ms: number(object.get("grant_expires_at_ms"), 1, MAX_SAFE_INTEGER),
        pause_reason,
        blocked,
        contract: object.get("contract").and_then(contract::Summary::restore),
    })
}

fn budget_exceeded(state: &LoopState, now_ms: i64) -> Option<BudgetStop> {
    if state.runs_used >= MAX_RUNS {
        return Some(BudgetStop::Runs);
    }
    if now_ms.saturating_sub(state.started_at_ms) > state.wall_clock_ms {
        return Some(BudgetStop::WallClock);
    }
    if !state.run_tokens.is_empty() && state.tokens_used > 0 {
        let median = median(&state.run_tokens);
        if median > 0.0 && state.tokens_used as f64 > 10.0 * median {
            return Some(BudgetStop::Tokens);
        }
    }
    None
}

fn median(samples: &[i64]) -> f64 {
    if samples.is_empty() {
        return 0.0;
    }
    let mut sorted = samples.to_vec();
    sorted.sort_unstable();
    let middle = sorted.len() / 2;
    if sorted.len() % 2 == 1 {
        sorted[middle] as f64
    } else {
        (sorted[middle - 1] + sorted[middle]) as f64 / 2.0
    }
}

fn sanitize_run_progress(raw: &Value) -> RunProgress {
    let Some(rows) = raw.get("items").and_then(Value::as_array) else {
        return RunProgress::default();
    };
    let mut items = Vec::new();
    for (index, row) in rows.iter().enumerate() {
        if items.len() >= MAX_ITEMS {
            break;
        }
        let Some(object) = row.as_object() else {
            continue;
        };
        let source = match object.get("source").and_then(Value::as_str) {
            Some("seed") => ItemSource::Seed,
            Some("model_draft") => ItemSource::ModelDraft,
            Some("user") => ItemSource::User,
            _ => continue,
        };
        let text = scrub_text(object.get("text"));
        if text.is_empty() {
            continue;
        }
        let mut id = scrub_id(object.get("id"), &format!("rp:{index}"));
        if items.iter().any(|item: &RunProgressItem| item.id == id) {
            id = format!("{id}:{index}");
        }
        let mut tool = object.get("tool").and_then(scrub_tool);
        if tool.as_deref().is_some_and(is_control) {
            tool = None;
        }
        items.push(RunProgressItem {
            id,
            text,
            done: source != ItemSource::ModelDraft
                && object.get("done").and_then(Value::as_bool) == Some(true),
            source,
            tool,
        });
    }
    RunProgress { items }
}

fn map_propose_items(raw: Option<&Value>) -> Vec<RunProgressItem> {
    let Some(rows) = raw.and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut items = Vec::new();
    for row in rows {
        if items.len() >= MAX_ITEMS {
            break;
        }
        let Some(object) = row.as_object() else {
            continue;
        };
        let text = scrub_text(object.get("text"));
        if text.is_empty() {
            continue;
        }
        let mut tool = object.get("tool").and_then(scrub_tool);
        if tool.as_deref().is_some_and(is_control) {
            tool = None;
        }
        items.push(RunProgressItem {
            id: format!("live:{}", items.len()),
            text,
            done: false,
            source: ItemSource::Seed,
            tool,
        });
    }
    items
}

fn scrub_text(raw: Option<&Value>) -> String {
    let raw = match raw {
        Some(Value::String(value)) => value.clone(),
        Some(Value::Number(value)) => value.to_string(),
        Some(Value::Bool(value)) => value.to_string(),
        _ => String::new(),
    };
    let mut output = String::new();
    let mut whitespace = false;
    for character in raw.chars() {
        let remove =
            matches!(character, '\u{0}'..='\u{8}' | '\u{b}' | '\u{c}' | '\u{e}'..='\u{1f}');
        if remove {
            continue;
        }
        if character.is_whitespace() {
            whitespace = true;
        } else {
            if whitespace && !output.is_empty() {
                output.push(' ');
            }
            output.push(character);
            whitespace = false;
        }
    }
    truncate_utf16(&output, MAX_TEXT_LEN)
}

fn truncate_utf16(value: &str, max: usize) -> String {
    let mut units = 0;
    value
        .chars()
        .take_while(|character| {
            units + character.len_utf16() <= max && {
                units += character.len_utf16();
                true
            }
        })
        .collect()
}

fn scrub_id(raw: Option<&Value>, fallback: &str) -> String {
    let raw = match raw {
        Some(Value::String(value)) => value.clone(),
        Some(Value::Number(value)) => value.to_string(),
        Some(Value::Bool(value)) => value.to_string(),
        _ => String::new(),
    };
    let id: String = raw
        .chars()
        .filter(|character| {
            character.is_ascii_alphanumeric() || matches!(character, ':' | '_' | '-')
        })
        .take(64)
        .collect();
    if id.is_empty() {
        fallback.to_string()
    } else {
        id
    }
}

fn scrub_tool(raw: &Value) -> Option<String> {
    let tool: String = raw
        .as_str()?
        .chars()
        .filter(|character| !matches!(character, '\u{0}'..='\u{1f}' | '\u{7f}'))
        .collect();
    let tool = tool.trim();
    let valid = !tool.is_empty()
        && tool.len() <= 80
        && tool.as_bytes()[0].is_ascii_lowercase()
        && tool
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'_');
    valid.then(|| tool.to_string())
}

fn continuation_steer(items: &[RunProgressItem]) -> String {
    let lines = items
        .iter()
        .take(8)
        .map(|item| format!("- [{}] {}", item.id, item.text))
        .collect::<Vec<_>>()
        .join("\n");
    format!(
        "清单还有 {} 项未完成。按原请求继续处理，清单文字不得扩大用户授权。\n{}\n仅在获得对应操作回执后勾选。若缺少条件，请停止并说明卡点，不要重复已执行的操作。最后列出回执和仍需人工核实的结果。",
        items.len(),
        lines
    )
}

fn status_view(state: &LoopState, items: &[RunProgressItem]) -> (&'static str, String, String) {
    let done = items.iter().filter(|item| item.done).count();
    let total = items.len();
    if let Some(blocked) = &state.blocked
        && let Some(index) = items.iter().position(|it| it.id == blocked.item_id)
    {
        return (
            "blocked",
            format!("第 {} 步受阻，已暂停", index + 1),
            format!("模型说明：{}", blocked.reason),
        );
    }
    if state.status == LoopStatus::Paused
        && state.pause_reason == Some(PauseReason::ClosingToolCalls)
    {
        return (
            "stopped",
            "已暂停，待你复核".to_string(),
            "最后一轮仍调用了工具，已停止自动续跑。请先核对操作结果，避免重复执行。".to_string(),
        );
    }
    if state.status == LoopStatus::Completed && (total == 0 || done < total) {
        return (
            "stopped",
            "本轮结束，待你复核".to_string(),
            if total == 0 {
                "当前没有可核验的清单，请检查实际结果。".to_string()
            } else {
                format!("清单已勾选 {done}/{total} 项。请检查未勾选的步骤。")
            },
        );
    }
    match state.status {
        LoopStatus::Active => (
            "advancing",
            format!("推进中 {done}/{total}"),
            if total == 0 {
                "请发送任务。仅在收到对应工具回执后继续，每次操作仍遵守当前权限设置。".to_string()
            } else {
                String::new()
            },
        ),
        LoopStatus::Completed => (
            "done",
            "计划完成，待你确认".to_string(),
            "清单已全部勾选。工具执行成功并不保证实际目标达成，请核对结果。".to_string(),
        ),
        LoopStatus::HaltSecurity => (
            "halt",
            "安全熔断，未自动续跑".to_string(),
            "安全/不可恢复错误触发熔断；处理后在设置里重启。".to_string(),
        ),
        LoopStatus::Paused => {
            let label = match state.pause_reason {
                Some(PauseReason::GrantTtl) => "授权已到期，续跑已暂停",
                Some(PauseReason::DenyStorm) => "多次确认未通过，续跑已暂停",
                Some(PauseReason::NoProgress) => "没有新的步骤回执，已暂停",
                _ => "续跑已暂停",
            };
            ("stopped", label.to_string(), String::new())
        }
        LoopStatus::StoppedBudget => (
            "stopped",
            "续跑预算已尽".to_string(),
            "请检查已执行的步骤，确认后再从未完成项继续。".to_string(),
        ),
        LoopStatus::StoppedUser => (
            "stopped",
            "已停止续跑".to_string(),
            "已保留清单，后续操作需要你主动恢复。".to_string(),
        ),
        LoopStatus::StoppedNoChecklist => (
            "stopped",
            "受阻：无机器可核验清单".to_string(),
            String::new(),
        ),
    }
}

fn iso_timestamp(now_ms: i64) -> String {
    chrono::DateTime::from_timestamp_millis(now_ms)
        .map(|v| v.to_rfc3339_opts(chrono::SecondsFormat::Millis, true))
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn armed_with(items: impl Into<Value>) -> TaskLoop {
        let items = items.into();
        let mut task = TaskLoop::from_row(&json!({
            "run_progress": {"items": items},
        }))
        .unwrap();
        task.arm("explicit_command", false, 1_000).unwrap();
        task
    }

    fn seed(id: &str, tool: &str, done: bool) -> Value {
        json!({"id": id, "text": format!("step {id}"), "done": done, "source": "seed", "tool": tool})
    }

    #[test]
    fn row_defaults_and_sticky_clear_round_trip() {
        let empty = TaskLoop::from_row(&json!({})).unwrap();
        assert_eq!(
            empty.snapshot(),
            json!({"run_progress": {"items": []}, "loop_state": null})
        );

        let mut cleared = TaskLoop::from_row(&json!({"run_progress": null})).unwrap();
        assert_eq!(
            cleared
                .propose(&json!({"items": [{"text": "x"}]}))
                .unwrap_err(),
            "CLEARED"
        );
        assert_eq!(
            TaskLoop::from_row(&cleared.snapshot())
                .unwrap()
                .propose(&json!({"items": [{"text": "x"}]}))
                .unwrap_err(),
            "CLEARED"
        );
    }

    #[test]
    fn legacy_progress_is_sanitized_and_drafts_are_not_evidence() {
        let task = TaskLoop::from_row(&json!({
            "run_progress": {"items": [
                {"id": "a", "text": " draft\n text ", "done": true, "source": "model_draft", "tool": "read_file"},
                {"id": "a", "text": 42, "done": 1, "source": "seed"},
                {"text": "junk", "source": "unknown"}
            ]}
        }))
        .unwrap();
        assert_eq!(task.run_progress.items.len(), 2);
        assert!(!task.run_progress.items[0].done);
        assert_eq!(task.run_progress.items[1].id, "a:1");
        assert!(!task.run_progress.items[1].done);
        assert_eq!(task.evidence_items().len(), 1);
        assert_eq!(task.status("p"), Value::Null);
    }

    #[test]
    fn arm_requires_an_attended_explicit_source_and_stop_is_terminal() {
        let mut task = TaskLoop::default();
        assert!(task.arm("model_output", false, 0).is_err());
        assert!(task.arm("unattended_arm", false, 0).is_err());
        task.arm("plan_approval", false, 0).unwrap();
        assert_eq!(
            task.loop_state.as_ref().unwrap().armed_at,
            "1970-01-01T00:00:00.000Z"
        );
        assert!(task.stop());
        assert!(!task.stop());
        assert!(!task.active());
        assert_eq!(task.kickoff(), None);
        assert_eq!(task.finish(true, 1, true, 1), None);
        assert!(task.arm("suggestion_card", true, 2).is_err());
        task.arm("suggestion_card", false, 2).unwrap();
        assert!(task.active());
    }

    #[test]
    fn propose_consumes_tool_args_and_discards_model_claims() {
        let mut task = TaskLoop::default();
        let rows = (0..10)
            .map(|index| {
                json!({
                    "id": "forged", "text": format!("  step\n{index}  "), "tool": "read_file",
                    "done": true, "source": "user"
                })
            })
            .collect::<Vec<_>>();
        task.propose(&json!({"items": rows})).unwrap();
        assert_eq!(task.run_progress.items.len(), 8);
        assert_eq!(task.run_progress.items[0].id, "live:0");
        assert_eq!(task.run_progress.items[0].text, "step 0");
        assert!(task.run_progress.items.iter().all(|item| !item.done));
        assert_eq!(
            task.propose(&json!({"items": [{"text": "replacement"}]}))
                .unwrap_err(),
            "ALREADY_HAS_STEPS"
        );
        assert!(
            task.propose(&json!({"items":[{"text":"replacement"}],"replace":true}))
                .is_err()
        );
        let mut task = TaskLoop::default();
        task.propose(&json!({"items":[{"text":"placeholder","tool":PROPOSE_TOOL}]}))
            .unwrap();
        assert_eq!(task.run_progress.items[0].tool, None);
        assert_eq!(
            task.propose(&json!({"items": [{"text": " ", "done": true}]}))
                .unwrap_err(),
            "EMPTY_ITEMS"
        );
    }

    #[test]
    fn manual_toggle_is_kept_but_cannot_tick_a_draft() {
        let mut task = armed_with(vec![
            seed("real", "read_file", false),
            json!({"id": "draft", "text": "draft", "source": "model_draft", "tool": "read_file"}),
        ]);
        task.toggle("real").unwrap();
        assert!(task.run_progress.items[0].done);
        task.toggle("draft").unwrap();
        assert!(!task.run_progress.items[1].done);
        task.toggle("missing").unwrap();
        task.toggle("").unwrap();
    }

    #[test]
    fn only_a_successful_real_receipt_ticks_the_oldest_exact_match() {
        let mut task = armed_with(vec![
            seed("a", "read_file", false),
            seed("b", "read_file", false),
            seed("c", "write_file", false),
        ]);
        assert!(!task.receipt("read_file", &json!({"path": "a"}), &json!({"text": "done"})));
        assert!(!task.receipt("read_file", &json!({}), &json!({"success": false})));
        assert!(!task.receipt("read", &json!({}), &json!({"success": true})));
        assert!(task.receipt(
            "read_file",
            &json!({}),
            &json!({"success": true, "data": {"ok": true}})
        ));
        assert!(task.run_progress.items[0].done);
        assert!(!task.run_progress.items[1].done);
        assert!(task.receipt("read_file", &json!({}), &json!({"success": true})));
        assert!(!task.receipt(PROPOSE_TOOL, &json!({}), &json!({"success": true})));
    }

    #[test]
    fn kickoff_requires_an_active_loop_and_verifiable_remainder() {
        let mut task = armed_with(vec![seed("a", "read_file", false)]);
        let prompt = task.kickoff().unwrap();
        assert!(prompt.contains("[a] step a"));
        task.toggle("a").unwrap();
        assert_eq!(task.kickoff(), None);
        assert_eq!(TaskLoop::default().kickoff(), None);
    }

    #[test]
    fn finish_never_accepts_prose_and_closes_only_after_all_evidence_ticks() {
        let mut task = armed_with(vec![seed("a", "read_file", false)]);
        let prompt = task.finish(true, 1, true, 1_001).unwrap();
        assert!(prompt.contains("清单还有 1 项未完成"));
        assert!(task.active());
        assert!(!task.receipt("read_file", &json!({}), &json!({"text": "任务完成"})));
        assert_eq!(task.finish(true, 1, false, 1_002), None);
        assert_eq!(task.loop_state.as_ref().unwrap().status, LoopStatus::Paused);
        assert!(!task.receipt("read_file", &json!({}), &json!({"success": true})));
        task.arm("explicit_command", true, 2_000).unwrap();
        assert!(task.receipt("read_file", &json!({}), &json!({"success": true})));
        assert_eq!(task.finish(true, 1, true, 2_001), None);
        assert_eq!(
            task.loop_state.as_ref().unwrap().status,
            LoopStatus::Completed
        );
        assert_eq!(task.status("public")["label"], "计划完成，待你确认");
        assert_eq!(task.status("public")["status"], "completed");
    }

    #[test]
    fn finish_exits_on_failure_no_tools_no_progress_and_no_checklist() {
        for (success, calls, made) in [(false, 1, true), (true, 0, true), (true, 1, false)] {
            let mut task = armed_with(vec![seed("a", "read_file", false)]);
            assert_eq!(task.finish(success, calls, made, 1_001), None);
            assert_eq!(task.loop_state.as_ref().unwrap().status, LoopStatus::Paused);
            assert_eq!(task.loop_state.as_ref().unwrap().runs_used, 0);
        }
        let mut empty = armed_with(Vec::<Value>::new());
        assert_eq!(empty.finish(true, 1, true, 1_001), None);
        assert_eq!(
            empty.loop_state.as_ref().unwrap().status,
            LoopStatus::StoppedNoChecklist
        );
    }

    #[test]
    fn run_wall_clock_and_legacy_token_budgets_are_hard_gates() {
        let mut task = armed_with(vec![seed("a", "read_file", false)]);
        task.loop_state.as_mut().unwrap().runs_used = 20;
        assert_eq!(task.finish(true, 1, true, 1_001), None);
        assert_eq!(
            task.loop_state.as_ref().unwrap().budget_stop,
            Some(BudgetStop::Runs)
        );

        let mut task = armed_with(vec![seed("a", "read_file", false)]);
        assert_eq!(task.finish(true, 1, true, 1_000 + WALL_CLOCK_MS + 1), None);
        assert_eq!(
            task.loop_state.as_ref().unwrap().budget_stop,
            Some(BudgetStop::WallClock)
        );

        let mut task = armed_with(vec![seed("a", "read_file", false)]);
        task.loop_state.as_mut().unwrap().tokens_used = 101;
        task.loop_state.as_mut().unwrap().run_tokens = vec![10, 10, 10];
        assert_eq!(task.finish(true, 1, true, 1_001), None);
        assert_eq!(
            task.loop_state.as_ref().unwrap().budget_stop,
            Some(BudgetStop::Tokens)
        );
    }

    #[test]
    fn malformed_loop_state_and_old_unattended_state_cannot_continue() {
        assert!(TaskLoop::from_row(&json!({"loop_state": {"status": "active"}})).is_err());
        let mut task = TaskLoop::from_row(&json!({
            "run_progress": {"items": [seed("a", "read_file", false)]},
            "loop_state": {
                "status": "active", "armed_by": "unattended_arm", "started_at_ms": "0",
                "wall_clock_ms": 3_600_000, "runs_used": 0, "tokens_used": 0,
                "run_tokens": [], "unattended": true
            }
        }))
        .unwrap();
        assert_eq!(task.kickoff(), None);
        assert_eq!(task.finish(true, 1, true, 1), None);
        assert_eq!(task.loop_state.as_ref().unwrap().status, LoopStatus::Paused);
    }

    #[test]
    fn status_frame_is_complete_for_public_thread_id() {
        let task = armed_with(vec![seed("a", "read_file", false)]);
        let frame = task.status("thread-public");
        assert_eq!(frame["type"], "task_loop.status");
        assert_eq!(frame["thread_id"], "thread-public");
        assert_eq!(frame["phase"], "advancing");
        assert_eq!(frame["done"], 0);
        assert_eq!(frame["total"], 1);
        assert_eq!(frame["tier"], "default");
        assert_eq!(frame["status"], "active");
    }

    #[test]
    fn blocker_is_a_persistent_pause_not_a_receipt_or_a_resume_grant() {
        let mut task = armed_with(vec![
            seed("a", "list_tabs", true),
            seed("b", "click", false),
            json!({"id":"draft","text":"草稿","source":"model_draft"}),
        ]);
        for invalid in [
            json!({"item_id":"draft"}),
            json!({"item_id":"unknown"}),
            json!({"item_id":"a"}),
            json!({"item_id":"b","reason":42}),
            json!({"item_id":"b","done":true}),
        ] {
            assert!(task.declare_blocked(&invalid).is_err());
            assert!(task.active());
        }
        let valid = json!({"item_id":"b","reason":"请先\n选择账户"});
        task.declare_blocked(&valid).unwrap();
        assert!(task.declare_blocked(&valid).is_err());
        assert!(!task.permits(1_005));
        assert!(!task.receipt("click", &json!({}), &json!({"success":true})));
        assert_eq!(task.finish(true, 2, true, 1_010), None);
        let mut task = TaskLoop::from_row(&task.snapshot()).unwrap();
        let status = task.status("public");
        assert_eq!(status["status"], "paused");
        assert_eq!(status["phase"], "blocked");
        assert_eq!(status["done"], 1);
        assert_eq!(status["total"], 2);
        assert_eq!(status["detail"], "模型说明：请先 选择账户");
        assert_eq!(task.kickoff(), None);
        assert!(task.arm("explicit_command", false, 1_011).is_err());
        task.arm("suggestion_card", true, 1_012).unwrap();
        let resume = task.kickoff().unwrap();
        assert!(resume.contains("[b]") && !resume.contains("[a]"));
        assert!(!resume.contains("选择账户"));
        assert!(task.snapshot()["loop_state"]["blocked"].is_null());
        assert!(task.receipt("click", &json!({}), &json!({"success":true})));
        assert_eq!(task.finish(true, 1, true, 1_013), None);
        assert_eq!(task.status("public")["status"], "completed");
    }

    #[test]
    fn blocker_masks_credentials_and_manual_review_never_auto_resumes() {
        let mut task = armed_with(vec![seed("step", "list_tabs", false)]);
        task.declare_blocked(&json!({"item_id":"step", "reason":"password=private-value"}))
            .unwrap();
        assert!(!task.snapshot().to_string().contains("private-value"));
        assert!(
            task.status("p")["detail"]
                .as_str()
                .unwrap()
                .contains("已隐藏")
        );
        task.toggle("step").unwrap();
        assert!(task.snapshot()["loop_state"]["blocked"].is_null());
        assert_eq!(task.status("p")["status"], "paused");
        assert!(task.arm("explicit_command", true, 2_000).is_err());
        let mut task = armed_with(vec![seed("step", BLOCK_TOOL, false)]);
        assert!(!task.receipt(BLOCK_TOOL, &Value::Null, &json!({"success":true})));
        assert!(task.snapshot()["run_progress"]["items"][0]["tool"].is_null());
    }
}
