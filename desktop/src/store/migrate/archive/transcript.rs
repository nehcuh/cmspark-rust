//! Validate the archive one message at a time. A turn may span any number of
//! chunks, and identity checks (including duplicate IDs) cover the entire file.
use super::*;
use serde::de::{DeserializeSeed, Error, IgnoredAny, MapAccess, SeqAccess, Visitor};
use std::fmt;

const MAX_PER_DIALOG: usize = 16_384;
pub(in crate::store::migrate) const MAX_BATCH: usize = 131_072;
const CHECK_EVERY: usize = 128;

#[derive(Deserialize)]
struct Message {
    id: String,
    thread_id: String,
    role: String,
    content: String,
    created_at: String,
    truncated: Option<bool>,
    incomplete_tools: Option<bool>,
    attachments: Option<Vec<serde::de::IgnoredAny>>,
    files: Option<Vec<serde::de::IgnoredAny>>,
}

pub(super) struct Projection {
    pub turns: Vec<Turn>,
    pub visible: usize,
    pub fingerprint: Option<String>,
}

struct Reader<'a> {
    thread: &'a str,
    counts: &'a mut Counts,
    remaining: &'a mut usize,
    stop: &'a AtomicBool,
    turns: Vec<Turn>,
    visible: usize,
    limit: bool,
    last: String,
    ids: HashSet<String>,
}

impl Reader<'_> {
    fn push(&mut self, message: Message) -> Result<()> {
        if self.ids.len().is_multiple_of(CHECK_EVERY) {
            check(self.stop)?;
        }
        if self.ids.len() == MAX_PER_DIALOG || *self.remaining == 0 {
            self.limit = true;
            return Err(LIMIT.into());
        }
        *self.remaining -= 1;
        if !valid_id(&message.id, 128) || message.thread_id != self.thread {
            return Err(INVALID.into());
        }
        self.last.clone_from(&message.id);
        if !self.ids.insert(message.id) {
            return Err(INVALID.into());
        }
        let counts = &mut self.counts;
        let turns = &mut self.turns;
        let at = date(&message.created_at)?;
        if matches!(message.role.as_str(), "tool" | "system") {
            counts.skip("排除工具或系统消息");
            return Ok(());
        }
        if !matches!(message.role.as_str(), "user" | "assistant") {
            return Err(INVALID.into());
        }
        let missing = message.attachments.is_some_and(|v| !v.is_empty())
            || message.files.is_some_and(|v| !v.is_empty());
        if message.content.trim().is_empty() && !missing {
            counts.skip("空白消息未迁入");
            return Ok(());
        }
        let masked = counts.masked;
        let text = if message.content.trim().is_empty() {
            "〔旧版附件未迁移〕".to_owned()
        } else {
            clean(message.content, counts)
        };
        self.visible += 1;
        if message.role == "user" {
            turns.push(Turn {
                stamp: dialog::Stamp::new(at, missing),
                user: text,
                answer: String::new(),
                state: if counts.masked > masked {
                    "旧版内容已隐藏"
                } else {
                    "旧版未保存回复"
                },
            });
        } else {
            // Store::begin requires complete pairs. Consecutive assistant rows
            // around tool calls stay in their original order in one answer.
            if turns.is_empty() {
                turns.push(Turn {
                    stamp: dialog::Stamp::new(at, missing),
                    user: "〔原版缺少对应提问〕".into(),
                    answer: String::new(),
                    state: "旧版记录不完整",
                });
            }
            let turn = turns.last_mut().ok_or(INVALID)?;
            turn.stamp.answered = at;
            turn.stamp.missing |= missing;
            if !turn.answer.is_empty() {
                turn.answer.push_str("\n\n");
            }
            turn.answer.push_str(&text);
            if message.truncated == Some(true)
                || message.incomplete_tools == Some(true)
                || counts.masked > masked
            {
                turn.state = "旧版记录不完整";
            } else if turn.state == "旧版未保存回复" {
                turn.state = "";
            }
        }

        Ok(())
    }
}

impl<'de> DeserializeSeed<'de> for &mut Reader<'_> {
    type Value = ();
    fn deserialize<D: serde::Deserializer<'de>>(self, d: D) -> std::result::Result<(), D::Error> {
        d.deserialize_seq(self)
    }
}

impl<'de> Visitor<'de> for &mut Reader<'_> {
    type Value = ();
    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("an archive with one messages array")
    }
    fn visit_map<A: MapAccess<'de>>(self, mut input: A) -> std::result::Result<(), A::Error> {
        let mut found = false;
        while let Some(key) = input.next_key::<String>()? {
            if key == "messages" {
                if found {
                    return Err(A::Error::duplicate_field("messages"));
                }
                found = true;
                input.next_value_seed(&mut *self)?;
            } else {
                input.next_value::<IgnoredAny>()?;
            }
        }
        if !found {
            return Err(A::Error::missing_field("messages"));
        }
        Ok(())
    }
    fn visit_seq<A: SeqAccess<'de>>(self, mut input: A) -> std::result::Result<(), A::Error> {
        while let Some(message) = input.next_element::<Message>()? {
            self.push(message).map_err(A::Error::custom)?;
        }
        Ok(())
    }
}

pub(super) fn read(
    input: &[u8],
    thread: &str,
    counts: &mut Counts,
    remaining: &mut usize,
    stop: &AtomicBool,
) -> Result<Projection> {
    let mut reader = Reader {
        thread,
        counts,
        remaining,
        stop,
        turns: vec![],
        visible: 0,
        limit: false,
        last: String::new(),
        ids: HashSet::new(),
    };
    let mut source = serde_json::Deserializer::from_slice(input);
    let result =
        serde::Deserializer::deserialize_map(&mut source, &mut reader).and_then(|()| source.end());
    check(stop)?;
    result.map_err(|_| if reader.limit { LIMIT } else { INVALID })?;
    // A digest cannot describe a projection with omitted rows, concealed
    // answers, missing attachments or a different number of user turns.
    let fingerprint = (reader.ids.len() == reader.visible
        && reader.turns.len() * 2 == reader.visible
        && reader
            .turns
            .iter()
            .all(|t| t.state.is_empty() && !t.stamp.missing))
    .then(|| format!("{}:{}", reader.visible, reader.last));
    Ok(Projection {
        turns: reader.turns,
        visible: reader.visible,
        fingerprint,
    })
}
