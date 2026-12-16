//! The same write-once and observe-only state machine drives AX and fixtures.
//! Keep comparison material on the worker. Neither pre-existing field contents
//! nor titles of unrelated controls are returned to the model.

use crate::Result;
use serde_json::{Value, json};
use std::time::Duration;

pub(super) const CHANGED: &str = "主窗口或控件已变化，请重新读取控件。";

#[derive(Clone, PartialEq, Eq, Debug, PartialOrd, Ord)]
pub(super) struct Label {
    pub(super) role: String,
    pub(super) title: String,
}

pub(super) const UNCERTAIN: &str =
    "请求可能已执行，但未核实预期变化。已停止，请在原窗口检查，不要重复提交。";
pub(super) const INTERVAL: Duration = Duration::from_millis(90);
const PROBES: usize = 6;

#[derive(Debug, PartialEq, Eq)]
pub(super) enum State {
    Search { empty: bool, equal: bool },
    Toggle(bool),
    Marker(bool),
    Controls(Vec<Label>),
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum Evidence {
    Input,
    Toggle(bool),
    Marker,
    Changed,
    Accepted,
}

impl Evidence {
    pub(super) fn report(&self) -> Value {
        let (kind, receipt) = match self {
            Self::Input => ("search_text", "已在原搜索框核对输入，未发送按键"),
            Self::Toggle(true) => ("selected", "已核对原控件变为选中"),
            Self::Toggle(false) => ("cleared", "已核对原控件取消选中"),
            Self::Marker => ("expected_label", "已在原窗口找到预期的新标记"),
            Self::Accepted => (
                "press_accepted",
                "系统接受了点按，未观察到稳定的控件变化，请检查窗口",
            ),
            Self::Changed => (
                "controls_changed",
                "原窗口的可用控件有变化，业务结果仍需核实",
            ),
        };
        json!({"success":true, "observed":kind, "receipt":receipt,
            "business_result_verified":false, "controls_expired":true,
            "needs_user_check":matches!(self, Self::Accepted|Self::Changed)})
    }
}

fn difference(before: &State, after: &State) -> Option<Evidence> {
    match (before, after) {
        (State::Search { empty: true, .. }, State::Search { equal: true, .. }) => {
            Some(Evidence::Input)
        }
        (State::Toggle(a), State::Toggle(b)) if a != b => Some(Evidence::Toggle(*b)),
        (State::Marker(false), State::Marker(true)) => Some(Evidence::Marker),
        (State::Controls(a), State::Controls(b)) if a != b => Some(Evidence::Changed),
        _ => None,
    }
}

pub(super) fn verify_once(
    alive: impl Fn() -> bool,
    mut observe: impl FnMut() -> Result<State>,
    dispatch: impl FnOnce() -> Result<()>,
    mut wait: impl FnMut(),
) -> Result<Evidence> {
    if !alive() {
        return Err(CHANGED.into());
    }
    let before = observe()?;
    match before {
        State::Search { empty: false, .. } => {
            return Err("搜索框已有内容，未覆盖。请先手动清空。".into());
        }
        State::Marker(true) => return Err("预期标记已存在，无法确认新变化。未执行点按。".into()),
        _ => {}
    }
    if !alive() {
        return Err(CHANGED.into());
    }
    dispatch()?;
    // Ignore single-frame changes such as a button being briefly disabled.
    // A second matching observation supersedes the transient frame.
    let mut previous = None;
    for _ in 0..PROBES {
        if !alive() {
            break;
        }
        wait();
        if !alive() {
            break;
        }
        let after = observe().map_err(|_| UNCERTAIN)?;
        if previous.as_ref() == Some(&after)
            && let Some(evidence) = difference(&before, &after)
            && alive()
        {
            return Ok(evidence);
        }
        previous = Some(after);
    }
    // A generic AXButton may produce an effect outside the control tree.
    // Only an accepted dispatch with repeated, live, unchanged observations
    // qualifies. A timeout, cancellation or failed explicit check cannot.
    if matches!(before, State::Controls(_)) && previous.as_ref() == Some(&before) && alive() {
        return Ok(Evidence::Accepted);
    }
    Err(UNCERTAIN.into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    #[test]
    fn synthetic_search_fill_then_click_receives_delayed_marker_without_replaying() {
        struct Window {
            search: Cell<&'static str>,
            picked: Cell<bool>,
            frames: Cell<usize>,
        }
        let app = Window {
            search: Cell::new(""),
            picked: Cell::new(false),
            frames: Cell::new(0),
        };
        let input = verify_once(
            || true,
            || {
                Ok(State::Search {
                    empty: app.search.get().is_empty(),
                    equal: app.search.get() == "会议",
                })
            },
            || {
                app.search.set("会议");
                Ok(())
            },
            || {},
        )
        .unwrap();
        assert_eq!(input, Evidence::Input);
        assert!(!input.report().to_string().contains("会议"));
        let receipt = verify_once(
            || true,
            || Ok(State::Marker(app.picked.get() && app.frames.get() >= 3)),
            || {
                assert_eq!(app.search.get(), "会议");
                assert!(!app.picked.replace(true));
                Ok(())
            },
            || app.frames.set(app.frames.get() + 1),
        )
        .unwrap();
        assert_eq!(receipt, Evidence::Marker);
        assert_eq!(app.frames.get(), 4);
        assert_eq!(receipt.report()["business_result_verified"], false);
    }

    #[test]
    fn unchanged_copy_button_is_a_manual_check_not_a_failure_or_business_success() {
        let pressed = Cell::new(0);
        let observe = || {
            Ok(State::Controls(vec![Label {
                role: "AXButton".into(),
                title: "复制".into(),
            }]))
        };
        let success = verify_once(
            || true,
            observe,
            || {
                pressed.set(pressed.get() + 1);
                Ok(())
            },
            || {},
        )
        .unwrap();
        assert_eq!(pressed.get(), 1);
        assert_eq!(success, Evidence::Accepted);
        assert_eq!(success.report()["needs_user_check"], true);
        assert_eq!(success.report()["business_result_verified"], false);
        assert!(verify_once(|| true, observe, || Err(UNCERTAIN.into()), || {}).is_err());
        assert!(verify_once(|| true, || Ok(State::Marker(false)), || Ok(()), || {}).is_err());
    }
    #[test]
    fn transient_results_do_not_unlock_follow_up_operations() {
        let frame = Cell::new(0);
        let result = verify_once(
            || true,
            || Ok(State::Marker(frame.get() == 1)),
            || Ok(()),
            || frame.set(frame.get() + 1),
        );
        assert_eq!(result, Err(UNCERTAIN.into()));
        assert_eq!(frame.get(), PROBES);
    }

    #[test]
    fn stop_and_uncertain_results_cannot_repeat_or_reclassify_a_write() {
        for case in [
            "cancel",
            "no_change",
            "stale",
            "error",
            "taken_over",
            "populated",
            "already_visible",
        ] {
            let count = Cell::new(0);
            let result = verify_once(
                || case != "cancel" && !(case == "taken_over" && count.get() != 0),
                || match case {
                    "stale" if count.get() != 0 => Err("window changed".into()),
                    "populated" => Ok(State::Search {
                        empty: false,
                        equal: false,
                    }),
                    _ => Ok(State::Marker(case == "already_visible")),
                },
                || {
                    count.set(count.get() + 1);
                    if case == "error" {
                        Err(UNCERTAIN.into())
                    } else {
                        Ok(())
                    }
                },
                || {},
            );
            assert!(result.is_err(), "{case}");
            assert_eq!(
                count.get(),
                usize::from(!matches!(case, "cancel" | "populated" | "already_visible"))
            );
        }
    }

    #[test]
    fn state_changes_are_never_promoted_to_business_success() {
        let before = State::Controls(vec![]);
        let after = State::Controls(vec![Label {
            role: "AXButton".into(),
            title: "下一步".into(),
        }]);
        assert_eq!(difference(&before, &after), Some(Evidence::Changed));
        assert_eq!(difference(&after, &after), None);
        assert_eq!(
            difference(&State::Toggle(false), &State::Toggle(true)),
            Some(Evidence::Toggle(true))
        );
        assert_eq!(
            difference(&State::Toggle(false), &State::Marker(true)),
            None
        );
    }
}
