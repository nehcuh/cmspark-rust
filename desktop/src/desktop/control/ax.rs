//! AX handles never leave their owning inference worker. Only the descriptions
//! of labelled, enabled controls leave this module. Never read AXValue, traverse
//! a web/document/text area, use screen coordinates, or synthesize keystrokes.
use super::{Candidate, Identity, displayable};
use crate::Result;
use objc2_application_services::{AXError, AXIsProcessTrusted, AXUIElement};
use objc2_core_foundation::{CFArray, CFBoolean, CFRetained, CFString, CFType};
use serde_json::{Value, json};
use std::{
    collections::VecDeque,
    ptr::NonNull,
    time::{Duration, Instant, SystemTime},
};
use uuid::Uuid;

const CHANGED: &str = "主窗口或控件已变化，请重新读取控件。";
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
fn main_window(pid: i32) -> Result<Node> {
    if !accessibility_enabled() {
        return Err(ACCESS.into());
    }
    // SAFETY: AppKit resolved the selected app and verified its kernel PID.
    let app = unsafe { AXUIElement::new_application(pid) };
    if !owned(&app, pid) {
        return Err(CHANGED.into());
    }
    element(&app, "AXMainWindow")
        .filter(|w| {
            owned(w, pid)
                && string(w, "AXRole").as_deref() == Some("AXWindow")
                && string(w, "AXSubrole").as_deref() == Some("AXStandardWindow")
        })
        .ok_or_else(|| UNSUPPORTED.into())
}

#[derive(Clone, PartialEq, Eq, Debug)]
struct Label {
    role: String,
    title: String,
}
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
fn label(node: &AXUIElement, window: &AXUIElement, role: &str) -> Option<Label> {
    if !allowed_role(role)
        || !attr(node, "AXEnabled")?
            .downcast::<CFBoolean>()
            .ok()?
            .as_bool()
        || &*element(node, "AXWindow")? != window
    {
        return None;
    }
    let title = string(node, "AXTitle").or_else(|| string(node, "AXDescription"))?;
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
pub(crate) struct Controls(Option<Snapshot<Node>>);

impl Controls {
    pub(crate) fn description(&self, id: &str) -> Result<(Identity, String)> {
        let snap = self.0.as_ref().ok_or(CHANGED)?;
        let item = snap.resolve(id)?;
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
        self.0 = None;
        owner.verify(app)?;
        let window = main_window(owner.pid)?;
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
            } else if let Some(label) = label(&node, &window, &role) {
                choices.push(Control {
                    id: Uuid::new_v4().simple().to_string()[..12].to_owned(),
                    label,
                    node,
                });
            }
        }
        owner.verify(app)?;
        if !alive() || main_window(owner.pid)? != window {
            return Err(CHANGED.into());
        }
        if choices.is_empty() {
            return Err(
                "未找到带名称且可用的按钮、复选框或单选框。应用可能未提供辅助功能控件。".into(),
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
        self.0 = Some(Snapshot {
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
    pub(crate) fn press(
        &mut self,
        app: &Candidate,
        owner: Identity,
        id: &str,
        alive: &impl Fn() -> bool,
    ) -> Result<Value> {
        // Consume the entire snapshot before any attempt, including failure.
        let snapshot = self.0.take().ok_or(CHANGED)?;
        let item = snapshot.resolve(id)?;
        if snapshot.owner != owner || !alive() {
            return Err(CHANGED.into());
        }
        owner.verify(app)?;
        let window = main_window(owner.pid)?;
        let node = &item.node;
        if snapshot.window != window || !owned(node, owner.pid) {
            return Err(CHANGED.into());
        }
        let current = string(node, "AXRole").and_then(|role| label(node, &window, &role));
        owner.verify(app)?;
        snapshot.verify_target(id, owner, &window, current.as_ref())?;
        if !alive() {
            return Err(CHANGED.into());
        }
        // SAFETY: a retained AX object is invoked once with a fixed action.
        // An AX timeout may still have dispatched. Never try a second time.
        if unsafe { node.perform_action(&CFString::from_str("AXPress")) } != AXError::Success {
            return Err("未核实按下结果，操作可能已发生。请先检查目标应用，不要重复提交。".into());
        }
        Ok(json!({"success":true,"status":"AXPress accepted","business_result_verified":false}))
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
        assert!(main_window(2).is_err_and(|e| e == ACCESS));
    }
}
