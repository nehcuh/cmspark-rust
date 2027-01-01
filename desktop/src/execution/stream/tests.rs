use super::*;
use crate::protocol::{self, Transport};
use serde_json::json;

// Exercise the production incremental decoder and protocol together, with
// both coalesced updates and split JSON lines, on Windows and Unix alike.
struct Chunks<'a> {
    input: std::slice::Chunks<'a, u8>,
    output: Output,
}

impl Transport for Chunks<'_> {
    fn send(&mut self, _: &Value) -> Result<()> {
        Ok(())
    }

    fn receive(&mut self) -> Result<Value> {
        let mut scanned = 0;
        loop {
            if let Some(frame) = self.output.frame(&mut scanned)? {
                return Ok(frame);
            }
            self.output
                .append(self.input.next().ok_or("unexpected EOF")?)?;
        }
    }
}

fn prompt() -> Operation {
    Operation::AcpPrompt {
        cwd: "/synthetic".into(),
        prompt: "test".into(),
    }
}

fn update(kind: &str, text: &str) -> String {
    let body = json!({
        "jsonrpc": "2.0", "method": "session/update",
        "params": {"sessionId": "s", "update": {
            "sessionUpdate": kind, "content": {"type": "text", "text": text}
        }}
    });
    format!("{body}\n")
}

fn run(updates: &str) -> Result<String> {
    let stream = format!(
        r#"{{"jsonrpc":"2.0","id":1,"result":{{"protocolVersion":1}}}}
{{"jsonrpc":"2.0","id":2,"result":{{"sessionId":"s"}}}}
{updates}{{"jsonrpc":"2.0","id":3,"result":{{"stopReason":"end_turn"}}}}
"#
    );
    let mut wire = Chunks {
        input: stream.as_bytes().chunks(4001),
        output: Output::default(),
    };
    let op = prompt();
    wire.output.begin(&op);
    protocol::run(op, &mut wire)
}

#[test]
fn long_acp_progress_leaves_only_the_short_public_answer() {
    let mut updates = update("agent_thought_chunk", "private").repeat(12_000);
    assert!(updates.len() > LIMIT);
    updates.push_str(&update("agent_message_chunk", "核对"));
    updates.push_str(&update("agent_message_chunk", "完成"));
    assert_eq!(run(&updates).unwrap(), "核对完成");
}

#[test]
fn answer_and_frame_count_have_separate_limits() {
    let mut updates = update("agent_message_chunk", &"a".repeat(LIMIT / 2)).repeat(2);
    assert_eq!(run(&updates).unwrap().len(), LIMIT);
    updates.push_str(&update("agent_message_chunk", "b"));
    assert!(run(&updates).unwrap_err().contains("回答正文"));
    let flood = "{\"jsonrpc\":\"2.0\",\"method\":\"notifications/progress\"}\n".repeat(65_536);
    assert!(run(&flood).unwrap_err().contains("协议消息超过"));
}

#[test]
fn line_limit_is_enforced_before_parsing_with_or_without_a_delimiter() {
    for tail in [b"x".as_slice(), b"x\n"] {
        let mut output = Output::default();
        output.begin(&prompt());
        let mut scanned = 0;
        output.append(&vec![b' '; LIMIT - 1]).unwrap();
        assert_eq!(output.frame(&mut scanned).unwrap(), None);
        output.append(tail).unwrap();
        assert!(output.frame(&mut scanned).unwrap_err().contains("单条"));
    }
    let mut output = Output::default();
    output.begin(&prompt());
    output.append(&vec![b' '; LIMIT - 3]).unwrap();
    output.append(b"{}\n42\n").unwrap();
    assert_eq!(output.frame(&mut 0).unwrap(), Some(json!({})));
    assert_eq!(output.frame(&mut 0).unwrap(), Some(json!(42)));
}

#[test]
fn wire_budget_resets_per_turn_and_only_acp_gets_the_larger_allowance() {
    for op in [None, Some(Operation::McpList), Some(prompt())] {
        let mut output = Output::default();
        if let Some(op) = &op {
            output.begin(op);
        }
        let acp = matches!(op, Some(Operation::AcpPrompt { .. }));
        let cap = if acp { ACP_WIRE } else { LIMIT };
        let chunk = [b' '; 8192];
        for _ in 0..cap / chunk.len() {
            output.append(&chunk).unwrap();
            output.buffer.clear();
        }
        let error = output.append(b"x").unwrap_err();
        assert!(error.contains(if acp { "累计" } else { "1 MiB" }));
        assert!(output.buffer.is_empty());
        output.begin(&prompt());
        output.append(b"{}\n").unwrap();
    }
}
