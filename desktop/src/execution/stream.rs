//! Per-invocation stdout limits. ACP's JSON envelopes and progress updates
//! can outweigh the public answer many times over. Bound the whole stream
//! without accumulating it, and bound each JSON line before deserializing.
use super::{LIMIT, Operation, Result, Value};

const ACP_WIRE: usize = 32 * 1024 * 1024;

#[derive(Default)]
pub(super) struct Output {
    pub(super) buffer: Vec<u8>,
    received: usize,
    acp: bool,
}

impl Output {
    pub(super) fn begin(&mut self, op: &Operation) {
        // The resident loop drains idle frames and rejects a partial line
        // before invoking another turn. Never discard unconsumed bytes here.
        self.received = 0;
        self.acp = matches!(op, Operation::AcpPrompt { .. });
    }

    pub(super) fn append(&mut self, bytes: &[u8]) -> Result<bool> {
        self.received += bytes.len();
        if self.acp {
            if self.received > ACP_WIRE {
                return Err("ACP 本轮协议数据累计超过 32 MiB，已停止。".into());
            }
        } else if self.received > LIMIT {
            return Err("程序输出超过 1 MiB，已停止。".into());
        }
        self.buffer.extend_from_slice(bytes);
        Ok(true)
    }

    pub(super) fn frame(&mut self, scanned: &mut usize) -> Result<Option<Value>> {
        let end = self.buffer[*scanned..]
            .iter()
            .position(|&byte| byte == b'\n')
            .map(|i| *scanned + i);
        // Include the newline. A read can also contain part of the next
        // frame, so the length of the whole buffer is not the frame size.
        if self.acp && end.unwrap_or(self.buffer.len()) >= LIMIT {
            return Err("ACP 单条协议消息超过 1 MiB，已停止。".into());
        }
        let Some(end) = end else {
            *scanned = self.buffer.len();
            return Ok(None);
        };
        let frame =
            serde_json::from_slice(&self.buffer[..end]).map_err(|_| super::recovery::BAD_LINE)?;
        self.buffer.drain(..=end);
        *scanned = 0;
        Ok(Some(frame))
    }
}

#[cfg(test)]
mod tests;
