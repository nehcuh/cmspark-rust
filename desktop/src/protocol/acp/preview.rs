//! A local projection of accepted public message chunks. Keep only offsets
//! into the protocol's answer, never a transcript of a second stream.
use super::{Observation, Value};
use crate::library::policy;

const DISPLAY_CHARS: usize = 240;
const OVERLAP: usize = 512;

#[derive(Default)]
pub(super) struct Preview {
    start: usize,
    consumed: usize,
    hidden: bool,
}

impl Preview {
    pub(super) fn break_message(&mut self) {
        self.start = self.consumed;
    }

    pub(super) fn message(&mut self, observer: &Observation<'_>, content: &Value, answer: &str) {
        let previous = std::mem::replace(&mut self.consumed, answer.len());
        if previous == self.consumed {
            return;
        }
        let audience = &content["annotations"]["audience"];
        if !audience.is_null()
            && !audience
                .as_array()
                .is_some_and(|a| a.iter().any(|v| v == "user"))
        {
            self.break_message();
            observer.activity.progress(None, None);
            return;
        }
        let key = observer.credential.filter(|s| !s.is_empty());
        // Inspect each new byte plus overlap, before cropping for display.
        // Once sensitive output appears, never resume in the middle of it.
        let overlap = key.map_or(OVERLAP, |k| OVERLAP.max(k.len()));
        let check = &answer[answer.floor_char_boundary(previous.saturating_sub(overlap))..];
        if self.hidden || key.is_some_and(|k| check.contains(k)) || unsafe_preview(check) {
            self.hidden = true;
            observer
                .activity
                .progress(Some("正在回复，预览已隐藏"), None);
            return;
        }
        // An echoed profile credential can span arbitrarily many frames. Do
        // not display even its leading fragment while the match is open.
        let withheld = key.map_or(0, |k| {
            let bytes = answer.as_bytes();
            (1..=bytes.len().min(k.len()))
                .rev()
                .find(|&n| bytes.ends_with(&k.as_bytes()[..n]))
                .unwrap_or_default()
        });
        let end = answer.len() - withheld;
        let mut text = answer.get(self.start..end).unwrap_or_default();
        // Hold an unfinished sk-, ghp_, pairing code etc. until the next
        // chunk can settle it. Reuse the application's credential patterns.
        let tail = &text[text.floor_char_boundary(text.len().saturating_sub(128))..];
        let mut probe = tail.to_lowercase();
        probe.push_str(&"a".repeat(64));
        if policy::sensitive(&probe) {
            text = "";
        }
        // Crop before whitespace normalization so a long answer or a run of
        // trailing whitespace never incurs a full rescan on every update.
        let cut = text
            .char_indices()
            .rev()
            .nth(DISPLAY_CHARS - 1)
            .map_or(0, |(i, _)| i);
        let tail = text[cut..].replace(['\n', '\r', '\t'], " ");
        let visible = tail.trim();
        let preview = (!visible.is_empty()).then(|| {
            if cut > 0 {
                format!("…{visible}")
            } else {
                visible.to_owned()
            }
        });
        observer.activity.progress(Some("正在回复"), preview);
    }
}

fn unsafe_preview(text: &str) -> bool {
    text.chars().any(|c| {
        (c.is_control() && !matches!(c, '\r' | '\n' | '\t'))
            || matches!(c, '\u{061c}' | '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2060}'..='\u{206f}' | '\u{feff}')
    }) || policy::sensitive(&text.to_lowercase())
}
