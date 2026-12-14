//! Opt-in advisory proposal. The native tool surface has no shell_exec
//! authority. Keep the expected values as unobserved, never a tool receipt.
use super::{TaskLoop, Value};
use serde::{Deserialize, Serialize};

#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(deny_unknown_fields)]
pub(super) struct Summary {
    exit: Option<i16>,
    net: Option<bool>,
    writes_prefix_count: Option<usize>,
    hwnd_stable: Option<bool>,
}

impl Summary {
    pub(super) fn restore(value: &Value) -> Option<Self> {
        let item: Self = serde_json::from_value(value.clone()).ok()?;
        if item.exit.is_some_and(|n| !(-1..=255).contains(&n))
            || item
                .writes_prefix_count
                .is_some_and(|n| !(1..=8).contains(&n))
            || (item.exit.is_none()
                && item.net.is_none()
                && item.writes_prefix_count.is_none()
                && item.hwnd_stable.is_none())
        {
            return None;
        }
        Some(item)
    }
}

impl TaskLoop {
    pub(crate) fn propose_contract(&mut self, args: &Value) -> Result<(), String> {
        if !self.active() {
            return Err("loop_off".into());
        }
        let state = self.loop_state.as_mut().ok_or("loop_off")?;
        if state.contract.is_some() {
            return Err("ALREADY_REGISTERED".into());
        }
        if args["tool"] != "shell_exec" {
            return Err("UNSUPPORTED_TOOL".into());
        }
        let fields = args.as_object().ok_or("INVALID_CONTRACT")?;
        if fields
            .keys()
            .any(|k| !matches!(k.as_str(), "tool" | "args_digest" | "expect"))
            || args.get("args_digest").is_some_and(|v| {
                !v.as_str().is_some_and(|s| {
                    s.len() <= 128
                        && s.bytes()
                            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b':' | b'_' | b'-'))
                })
            })
        {
            return Err("INVALID_CONTRACT".into());
        }
        let expect = args["expect"].as_object().ok_or("EMPTY_EXPECT")?;
        let mut summary = serde_json::Map::new();
        for (key, value) in expect {
            if key == "writes_prefix" {
                let paths = value
                    .as_array()
                    .filter(|v| (1..=8).contains(&v.len()))
                    .ok_or("INVALID_EXPECT")?;
                if !paths.iter().all(|v| {
                    v.as_str().is_some_and(|s| {
                        !s.trim().is_empty()
                            && !s.contains(char::is_control)
                            && s.encode_utf16().count() <= 512
                    })
                }) {
                    return Err("INVALID_EXPECT".into());
                }
                // Neither paths nor model-authored digests enter the
                // durable checklist or the assistant's control reply.
                summary.insert("writes_prefix_count".into(), paths.len().into());
            } else if matches!(key.as_str(), "net" | "hwnd_stable" | "exit") && !value.is_null() {
                summary.insert(key.clone(), value.clone());
            } else {
                return Err("INVALID_EXPECT".into());
            }
        }
        state.contract = Some(Summary::restore(&Value::Object(summary)).ok_or("INVALID_EXPECT")?);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn suggestions_never_become_proof_or_executable_input() {
        let mut task = TaskLoop::default();
        let good = json!({"tool":"shell_exec","expect":{"exit":0,"net":false,"writes_prefix":["private-path"]},"args_digest":"private-id"});
        assert!(task.propose_contract(&good).is_err());
        task.arm("suggestion_card", false, 100).unwrap();
        for bad in [
            json!({"tool":"click","expect":{"net":false}}),
            json!({"tool":"shell_exec","expect":{"exit":300}}),
            json!({"tool":"shell_exec","expect":{"net":"false"}}),
            json!({"tool":"shell_exec","expect":{}}),
            json!({"tool":"shell_exec","expect":{"http_status":200}}),
            json!({"tool":"shell_exec","expect":{"writes_prefix":[""]}}),
            json!({"tool":"shell_exec","expect":{"net":false},"command":"ignored"}),
        ] {
            assert!(task.propose_contract(&bad).is_err());
        }
        task.propose_contract(&good).unwrap();
        assert!(task.propose_contract(&good).is_err());
        assert_eq!(task.finish(true, 0, false, 150), None);
        assert_eq!(task.status("sample")["status"], "stopped_no_checklist");
        let snapshot = task.snapshot();
        assert!(!snapshot.to_string().contains("private-"));
        let mut read = TaskLoop::from_row(&snapshot).unwrap();
        assert_eq!(
            read.snapshot()["loop_state"]["contract"]["writes_prefix_count"],
            1
        );
        read.arm("suggestion_card", false, 500).unwrap();
        assert!(read.snapshot()["loop_state"]["contract"].is_null());
    }
}
