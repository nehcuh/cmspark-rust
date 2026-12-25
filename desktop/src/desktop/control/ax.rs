//! AX handles never leave their owning inference worker. Only the descriptions
//! of labelled, enabled controls leave this module. Compare AXValue locally
//! for approved search, toggle or explicit static-label checks only.
mod readback;
use super::{Candidate, Identity, displayable};
use crate::Result;
use objc2_application_services::{AXError, AXIsProcessTrusted, AXUIElement};
use objc2_core_foundation::{CFArray, CFBoolean, CFNumber, CFRetained, CFString, CFType};
use readback::{State, UNCERTAIN};
use serde_json::{Value, json};
use std::{
    collections::VecDeque,
    ptr::NonNull,
    time::{Duration, Instant, SystemTime},
};
use uuid::Uuid;

use readback::CHANGED;
const ACCESS: &str =
    "请在「系统设置 → 隐私与安全性 → 辅助功能」允许 CMspark Native，重新打开应用后再试。";
const UNSUPPORTED: &str = "没有可核实的主窗口。请确认应用有打开的普通窗口并支持辅助功能。";
const SNAPSHOT_TTL: Duration = Duration::from_secs(60);
type Node = CFRetained<AXUIElement>;

fn attr(node: &AXUIElement, key: &str) -> Option<CFRetained<CFType>> {
    let mut raw = std::ptr::null();
    // SAFETY: AX writes an owned reference to this pointer on success. The key
    // and node outlive the call. Check the CF type before interpreting a value.
    unsafe {
        if node.copy_attribute_value(&CFString::from_str(key), NonNull::from(&mut raw))
            != AXError::Success
        {
            return None;
        }
        Some(CFRetained::from_raw(NonNull::new(raw.cast_mut())?))
    }
}
fn element(node: &AXUIElement, key: &str) -> Option<Node> {
    attr(node, key)?.downcast::<AXUIElement>().ok()
}
fn string(node: &AXUIElement, key: &str) -> Option<String> {
    let s = attr(node, key)?.downcast::<CFString>().ok()?;
    if s.length() > 180 {
        return None;
    }
    let text = s.to_string();
    (displayable(&text, 90) && crate::store::host_search::redact(&text).1 == 0).then_some(text)
}

fn owned(node: &AXUIElement, pid: i32) -> bool {
    let mut found = 0;
    // SAFETY: AX receives a valid element, a positive per-element timeout and
    // a writable pointer to a pid_t for the duration of this synchronous call.
    unsafe {
        node.set_messaging_timeout(0.25) == AXError::Success
            && node.pid(NonNull::from(&mut found)) == AXError::Success
            && found == pid
    }
}

fn children(node: &AXUIElement, limit: usize) -> Vec<Node> {
    let mut raw = std::ptr::null();
    // SAFETY: the returned array is owned and AXChildren is a CF array of
    // elements. Retain and type-check each object before querying it.
    let list: CFRetained<CFArray<CFType>> = unsafe {
        if node.copy_attribute_values(
            &CFString::from_str("AXChildren"),
            0,
            limit as isize,
            NonNull::from(&mut raw),
        ) != AXError::Success
        {
            return vec![];
        }
        let Some(raw) = NonNull::new(raw.cast_mut()) else {
            return vec![];
        };
        CFRetained::cast_unchecked(CFRetained::from_raw(raw))
    };
    list.iter()
        .take(limit)
        .filter_map(|v| v.downcast::<AXUIElement>().ok())
        .collect()
}

pub(crate) fn accessibility_enabled() -> bool {
    // SAFETY: no arguments, no trust prompt or changes to the system.
    !cfg!(any(test, feature = "snapshot")) && unsafe { AXIsProcessTrusted() }
}
fn main_window(pid: i32, background: bool) -> Result<Node> {
    if !accessibility_enabled() {
        return Err(ACCESS.into());
    }
    // SAFETY: AppKit resolved the selected app and verified its kernel PID.
    let app = unsafe { AXUIElement::new_application(pid) };
    if !owned(&app, pid) {
        return Err(CHANGED.into());
    }
    if background
        && !attr(&app, "AXFrontmost")
            .and_then(|v| v.downcast::<CFBoolean>().ok())
            .is_some_and(|b| !b.as_bool())
    {
        return Err("所选应用已进入前台或无法核实其状态。已暂停后台操作。".into());
    }
    element(&app, "AXMainWindow")
        .filter(|w| {
            owned(w, pid)
                && string(w, "AXRole").as_deref() == Some("AXWindow")
                && string(w, "AXSubrole").as_deref() == Some("AXStandardWindow")
        })
        .ok_or_else(|| UNSUPPORTED.into())
}

use readback::Label;
fn allowed_role(role: &str) -> bool {
    matches!(role, "AXButton" | "AXCheckBox" | "AXRadioButton")
}
fn container(role: &str) -> bool {
    matches!(
        role,
        "AXWindow"
            | "AXToolbar"
            | "AXGroup"
            | "AXSplitGroup"
            | "AXScrollArea"
            | "AXTabGroup"
            | "AXRadioGroup"
            | "AXList"
    )
}
fn native_search(role: &str, subrole: Option<&str>) -> bool {
    role == "AXTextField" && subrole == Some("AXSearchField")
}
fn label(node: &AXUIElement, window: &AXUIElement, role: &str) -> Option<Label> {
    let search = role == "AXTextField" && native_search(role, string(node, "AXSubrole").as_deref());
    if !(allowed_role(role) || search)
        || !attr(node, "AXEnabled")?
            .downcast::<CFBoolean>()
            .ok()?
            .as_bool()
        || &*element(node, "AXWindow")? != window
    {
        return None;
    }
    let title = string(node, "AXTitle")
        .or_else(|| string(node, "AXDescription"))
        .or_else(|| {
            if search {
                string(node, "AXPlaceholderValue")
            } else {
                None
            }
        })?;
    let role = if search { "AXSearchField" } else { role };
    Some(Label {
        role: role.to_owned(),
        title,
    })
}

struct Control<T> {
    id: String,
    label: Label,
    node: T,
}
struct Snapshot<T> {
    window: T,
    owner: Identity,
    choices: Vec<Control<T>>,
    created: Instant,
    wall: SystemTime,
}
impl<T: PartialEq> Snapshot<T> {
    fn resolve(&self, id: &str) -> Result<&Control<T>> {
        let item = self
            .choices
            .iter()
            .find(|item| item.id == id)
            .ok_or(CHANGED)?;
        if self.created.elapsed() >= SNAPSHOT_TTL
            || !self.wall.elapsed().is_ok_and(|d| d < SNAPSHOT_TTL)
        {
            return Err(CHANGED.into());
        }
        if self
            .choices
            .iter()
            .filter(|c| c.label == item.label)
            .count()
            != 1
        {
            return Err("存在多个同名控件，无法唯一核对。请在应用内手动操作。".into());
        }
        Ok(item)
    }
    fn verify_target(
        &self,
        id: &str,
        owner: Identity,
        window: &T,
        current: Option<&Label>,
    ) -> Result<()> {
        let expected = self.resolve(id)?;
        if self.owner != owner || &self.window != window || current != Some(&expected.label) {
            return Err(CHANGED.into());
        }
        Ok(())
    }
}
#[derive(Default)]
pub(crate) struct Controls {
    snapshot: Option<Snapshot<Node>>,
    process: Option<Identity>,
    bound: Option<Node>,
    background: bool,
}

fn static_marker(marker: Option<&str>, mut read: impl FnMut(&str) -> Option<String>) -> bool {
    marker.is_some_and(|expected| {
        ["AXValue", "AXTitle", "AXDescription"]
            .into_iter()
            .any(|key| read(key).as_deref() == Some(expected))
    })
}

// Compare only marker labels for explicitly approved outcomes. A scan cannot
// supply static text, a field value or a different document to the model.
fn scan(
    app: &Candidate,
    owner: Identity,
    window: Node,
    background: bool,
    marker: Option<&str>,
    alive: &impl Fn() -> bool,
) -> Result<(Vec<Control<Node>>, bool)> {
    let mut matched = false;
    let mut queue = VecDeque::from([window.clone()]);
    let mut choices = vec![];
    let start = Instant::now();
    let mut remaining: usize = 256;
    while let Some(node) = queue.pop_front() {
        if !alive() {
            return Err(CHANGED.into());
        }
        if start.elapsed() > Duration::from_secs(5) || remaining == 0 || choices.len() >= 48 {
            break;
        }
        remaining -= 1;
        if !owned(&node, owner.pid) {
            continue;
        }
        let Some(role) = string(&node, "AXRole") else {
            continue;
        };
        if container(&role) {
            let limit = remaining.saturating_sub(queue.len()).min(64);
            if limit > 0 {
                queue.extend(children(&node, limit));
            }
        } else if role == "AXStaticText"
            && marker.is_some()
            && element(&node, "AXWindow").as_ref() == Some(&window)
        {
            // AppKit static labels normally carry text in AXValue. Compare
            // an approved literal locally and never export unrelated text.
            matched |= static_marker(marker, |attr| string(&node, attr));
        } else if let Some(label) = label(&node, &window, &role) {
            matched |= marker == Some(&label.title);
            choices.push(Control {
                id: Uuid::new_v4().simple().to_string()[..12].to_owned(),
                label,
                node,
            });
        }
    }
    owner.verify(app)?;
    if !alive() || main_window(owner.pid, background)? != window {
        return Err(CHANGED.into());
    }
    Ok((choices, matched))
}

pub(crate) enum Operation {
    Press(Option<String>),
    Fill(String),
}

fn check_label(node: &Node, window: &Node, label_before: &Label, owner: Identity) -> Result<()> {
    if !owned(node, owner.pid)
        || string(node, "AXRole")
            .and_then(|role| label(node, window, &role))
            .as_ref()
            != Some(label_before)
    {
        return Err(CHANGED.into());
    }
    Ok(())
}

fn search_value(node: &Node, text: &str) -> Result<State> {
    let key = CFString::from_str("AXValue");
    let mut writable = 0u8;
    // SAFETY: the pointer refers to a live, writable Boolean. Check the AX
    // status before interpreting it. Only an explicit AXSearchField reaches here.
    if unsafe { node.is_attribute_settable(&key, NonNull::from(&mut writable)) } != AXError::Success
        || writable != 1
    {
        return Err("搜索框不可写。".into());
    }
    let value = attr(node, "AXValue")
        .and_then(|v| v.downcast::<CFString>().ok())
        .ok_or("无法核实搜索框的内容，未输入。")?;
    Ok(State::Search {
        empty: value.length() == 0,
        equal: value == CFString::from_str(text),
    })
}

fn toggle_state(node: &Node) -> Result<State> {
    let value = attr(node, "AXValue").ok_or(CHANGED)?;
    if let Some(b) = value.downcast_ref::<CFBoolean>() {
        return Ok(State::Toggle(b.as_bool()));
    }
    match value.downcast::<CFNumber>().ok().and_then(|v| v.as_i32()) {
        Some(0) => Ok(State::Toggle(false)),
        Some(1) => Ok(State::Toggle(true)),
        _ => Err("控件状态无法核实。".into()),
    }
}

impl Controls {
    pub(crate) fn new(background: bool) -> Self {
        Self {
            background,
            ..Default::default()
        }
    }
    pub(crate) fn bound(&self) -> bool {
        self.process.is_some()
    }
    #[cfg(test)]
    pub(crate) fn with_test_button(id: &str, title: &str) -> Self {
        let owner = Identity {
            pid: std::process::id() as i32,
            started: (1, 0),
        };
        // SAFETY: constructs a local opaque AXUIElement handle without IPC;
        // preflight / `description` only inspects `id` and `Label` metadata.
        let node = unsafe { AXUIElement::new_application(owner.pid) };
        Self {
            snapshot: Some(Snapshot {
                window: node.clone(),
                owner,
                choices: vec![Control {
                    id: id.to_owned(),
                    label: Label {
                        role: "AXButton".to_owned(),
                        title: title.to_owned(),
                    },
                    node: node.clone(),
                }],
                created: Instant::now(),
                wall: SystemTime::now(),
            }),
            process: Some(owner),
            bound: Some(node),
            background: false,
        }
    }
    pub(crate) fn opened(&mut self, owner: Identity) {
        self.process = Some(owner);
    }
    fn check_process(&self, owner: Identity) -> Result<()> {
        if self.process.is_some_and(|first| first != owner) {
            return Err(CHANGED.into());
        }
        Ok(())
    }
    pub(crate) fn description(
        &self,
        id: &str,
        operation: &Operation,
    ) -> Result<(Identity, String)> {
        let snap = self.snapshot.as_ref().ok_or(CHANGED)?;
        let item = snap.resolve(id)?;
        if (item.label.role == "AXSearchField") != matches!(operation, Operation::Fill(_)) {
            return Err("输入只适用于有名称的原生搜索框。点按仅支持按钮、复选框或单选框。".into());
        }
        Ok((
            snap.owner,
            format!("{}  ·  「{}」", item.label.role, item.label.title),
        ))
    }
    pub(crate) fn inspect(
        &mut self,
        app: &Candidate,
        owner: Identity,
        alive: &impl Fn() -> bool,
    ) -> Result<Value> {
        self.snapshot = None;
        self.check_process(owner)?;
        owner.verify(app)?;
        let window = main_window(owner.pid, self.background)?;
        if self.bound.as_ref().is_some_and(|prior| prior != &window) {
            return Err(CHANGED.into());
        }
        let (choices, _) = scan(app, owner, window.clone(), self.background, None, alive)?;
        if choices.is_empty() {
            return Err(
                "未找到带名称且可用的按钮、复选框、单选框或原生搜索框。应用可能未提供辅助功能控件。".into(),
            );
        }
        let rows: Vec<_> = choices
            .iter()
            .filter(|c| {
                choices
                    .iter()
                    .filter(|other| other.label == c.label)
                    .count()
                    == 1
            })
            .map(|c| json!({"control":c.id,"role":c.label.role,"label":c.label.title}))
            .collect();
        if rows.is_empty() {
            return Err("没有能唯一核对的控件，请在应用内手动操作。".into());
        }
        self.process = Some(owner);
        self.bound = Some(window.clone());
        self.snapshot = Some(Snapshot {
            window,
            owner,
            choices,
            created: Instant::now(),
            wall: SystemTime::now(),
        });
        Ok(
            json!({"success":true,"controls":rows,"scope":"main_window_partial","expires_seconds":60}),
        )
    }
    pub(crate) fn operate(
        &mut self,
        app: &Candidate,
        owner: Identity,
        id: &str,
        operation: &Operation,
        alive: &impl Fn() -> bool,
    ) -> Result<Value> {
        // Consume tokens before the attempt, even on error or timeout.
        self.description(id, operation)?;
        let snap = self.snapshot.take().ok_or(CHANGED)?;
        let item = snap.resolve(id)?;
        let window = &snap.window;
        let node = &item.node;
        let guard = || -> Result<()> {
            if !alive() || snap.owner != owner {
                return Err(CHANGED.into());
            }
            owner.verify(app)?;
            if &main_window(owner.pid, self.background)? != window {
                return Err(CHANGED.into());
            }
            Ok(())
        };
        let marker = match operation {
            Operation::Press(marker) => marker.as_deref(),
            _ => None,
        };
        let observe = || -> Result<State> {
            guard()?;
            let result = match operation {
                Operation::Fill(text) => {
                    check_label(node, window, &item.label, owner)?;
                    search_value(node, text)?
                }
                Operation::Press(None)
                    if matches!(item.label.role.as_str(), "AXCheckBox" | "AXRadioButton") =>
                {
                    check_label(node, window, &item.label, owner)?;
                    toggle_state(node)?
                }
                Operation::Press(_) => {
                    let (list, found) =
                        scan(app, owner, window.clone(), self.background, marker, alive)?;
                    if marker.is_some() {
                        State::Marker(found)
                    } else {
                        let mut names = list.into_iter().map(|c| c.label).collect::<Vec<_>>();
                        names.sort();
                        State::Controls(names)
                    }
                }
            };
            guard()?;
            Ok(result)
        };
        let dispatch = || -> Result<()> {
            guard()?;
            if !owned(node, owner.pid) {
                return Err(CHANGED.into());
            }
            let current = string(node, "AXRole").and_then(|role| label(node, window, &role));
            snap.verify_target(id, owner, window, current.as_ref())?;
            if let Operation::Fill(text) = operation
                && !matches!(search_value(node, text)?, State::Search { empty: true, .. })
            {
                return Err("搜索框内容已变化，未输入。".into());
            }
            guard()?;
            // SAFETY: retained node and CF strings outlive this synchronous
            // call. No model-controlled attribute, PID, selector or key event.
            let code = unsafe {
                match operation {
                    Operation::Press(_) => node.perform_action(&CFString::from_str("AXPress")),
                    Operation::Fill(text) => node.set_attribute_value(
                        &CFString::from_str("AXValue"),
                        &CFString::from_str(text),
                    ),
                }
            };
            if code != AXError::Success {
                return Err(UNCERTAIN.into());
            }
            Ok(())
        };
        readback::verify_once(alive, observe, dispatch, || {
            std::thread::sleep(readback::INTERVAL)
        })
        .map(|e| e.report())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn controls_require_the_same_process_birth_window_label_and_fresh_token() {
        let owner = Identity {
            pid: 60,
            started: (3, 1),
        };
        let title = Label {
            role: "AXButton".into(),
            title: "7".into(),
        };
        let choice = |id: &str| Control {
            id: id.to_string(),
            node: 4,
            label: title.clone(),
        };
        let mut snap = Snapshot {
            owner,
            window: 1,
            choices: vec![choice("first")],
            created: Instant::now(),
            wall: SystemTime::now(),
        };
        assert!(snap.verify_target("first", owner, &1, Some(&title)).is_ok());
        assert!(
            snap.verify_target("forged", owner, &1, Some(&title))
                .is_err()
        );
        assert!(snap.verify_target("first", owner, &1, None).is_err());
        assert!(
            snap.verify_target("first", owner, &2, Some(&title))
                .is_err()
        );
        assert!(
            snap.verify_target(
                "first",
                Identity {
                    started: (3, 2),
                    ..owner
                },
                &1,
                Some(&title)
            )
            .is_err()
        );
        let changed = Label {
            title: "8".into(),
            ..title.clone()
        };
        assert!(
            snap.verify_target("first", owner, &1, Some(&changed))
                .is_err()
        );
        snap.choices.push(choice("same-label"));
        assert!(snap.resolve("first").is_err());
        snap.choices.pop();
        snap.wall = SystemTime::now() + Duration::from_secs(10);
        assert!(snap.resolve("first").is_err());
        snap.wall = SystemTime::now();
        snap.created -= SNAPSHOT_TTL;
        assert!(snap.resolve("first").is_err());
    }

    #[test]
    fn after_open_neither_a_new_instance_nor_a_second_open_is_eligible() {
        let mut state = Controls::new(false);
        let original = Identity {
            pid: 93,
            started: (1, 2),
        };
        assert!(!state.bound());
        state.opened(original);
        assert!(state.bound() && state.check_process(original).is_ok());
        assert!(
            state
                .check_process(Identity {
                    started: (3, 4),
                    ..original
                })
                .is_err()
        );
    }
    #[test]
    fn explicit_marker_reads_static_value_locally_but_never_probes_for_a_missing_marker() {
        assert!(!static_marker(None, |_| panic!("no approved outcome")));
        assert!(static_marker(Some("已保存"), |key| (key == "AXValue")
            .then(|| "已保存".to_owned())));
        assert!(!static_marker(Some("保存"), |key| (key == "AXValue")
            .then(|| "已保存".to_owned())));
        assert!(static_marker(Some("成功"), |key| (key == "AXTitle")
            .then(|| "成功".to_owned())));
    }
    #[test]
    fn controls_never_traverse_text_content_or_web_views() {
        for role in [
            "AXTextField",
            "AXTextArea",
            "AXStaticText",
            "AXWebArea",
            "AXSheet",
            "AXDocument",
            "AXSecureTextField",
            "AXLink",
            "AXMenuItem",
        ] {
            assert!(!allowed_role(role) && !container(role));
        }
        for role in ["AXButton", "AXCheckBox", "AXRadioButton"] {
            assert!(allowed_role(role) && !container(role));
        }
        assert!(container("AXToolbar"));
        assert!(native_search("AXTextField", Some("AXSearchField")));
        assert!(!native_search("AXTextField", None));
        assert!(!native_search("AXTextField", Some("AXSecureTextField")));
        assert!(!native_search("AXWebArea", Some("AXSearchField")));
        assert!(main_window(2, false).is_err_and(|e| e == ACCESS));
    }
}
