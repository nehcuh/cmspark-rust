//! Panel preferences can narrow attachment budgets and select idle candidates.
//! They never authorize an endpoint, a digest call, or a separate vision model.
use super::{INVALID, RESTRICTED, REVISION, Result, STORAGE, Store, Value, object};
use serde::{Deserialize, Serialize};

const KEY: &str = "host_data";
const MIB: usize = 1024 * 1024;
pub(crate) const MAX_DOC: usize = 10 * MIB;
#[derive(Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct UploadLimits {
    pub max_file_size: usize,
    pub max_file_tokens: usize,
    enable_vision_analysis: bool,
}
#[derive(Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Digest {
    enabled: bool,
    on_idle_hours: u16,
    max_per_day: u8,
}
#[derive(Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Data {
    pub file_upload: UploadLimits,
    pub thread_digest: Digest,
}

impl Default for UploadLimits {
    fn default() -> Self {
        Self {
            max_file_size: MAX_DOC,
            max_file_tokens: 50_000,
            enable_vision_analysis: false,
        }
    }
}
impl Default for Data {
    fn default() -> Self {
        Self {
            file_upload: UploadLimits::default(),
            thread_digest: Digest {
                enabled: false,
                on_idle_hours: 24,
                max_per_day: 20,
            },
        }
    }
}

impl Data {
    fn validate(self) -> Result<Self> {
        let upload = self.file_upload;
        if upload.enable_vision_analysis {
            return Err(RESTRICTED);
        }
        if !(MIB..=MAX_DOC).contains(&upload.max_file_size)
            || !upload.max_file_size.is_multiple_of(MIB)
            || !(1_000..=200_000).contains(&upload.max_file_tokens)
            || self.thread_digest.on_idle_hours > 720
            || self.thread_digest.max_per_day > 100
        {
            return Err("请检查文档大小、Token 上限和会话要点设置。");
        }
        Ok(self)
    }
    pub fn read(store: &Store) -> Result<Self> {
        let Some(raw) = store.get(KEY).map_err(|_| STORAGE)? else {
            return Ok(Self::default());
        };
        if raw.len() > 1024 {
            return Err(STORAGE);
        }
        serde_json::from_str::<Self>(&raw)
            .map_err(|_| STORAGE)?
            .validate()
            .map_err(|_| STORAGE)
    }
    pub fn save(self, store: &Store) -> Result<()> {
        store
            .set(KEY, &serde_json::to_string(&self).map_err(|_| STORAGE)?)
            .map_err(|_| STORAGE)
    }

    // The legacy panel sends flat keys for a draft. An already-nested patch
    // must be unambiguous and observe the same allowlist and revision.
    pub fn patch(
        &mut self,
        fields: &serde_json::Map<String, Value>,
        versioned: bool,
    ) -> Result<()> {
        let mut next = serde_json::to_value(*self).map_err(|_| STORAGE)?;
        for (group, prefix) in [
            ("file_upload", "file_upload_"),
            ("thread_digest", "thread_digest_"),
        ] {
            let nested = fields.get(group);
            let mut flat = fields
                .iter()
                .filter_map(|(k, v)| k.strip_prefix(prefix).map(|key| (key, v)))
                .peekable();
            if nested.is_none() && flat.peek().is_none() {
                continue;
            }
            if !versioned {
                return Err(REVISION);
            }
            if let Some(value) = nested {
                if flat.peek().is_some() {
                    return Err(INVALID);
                }
                for (key, value) in object(value)? {
                    *next[group].get_mut(key).ok_or(RESTRICTED)? = value.clone();
                }
            } else {
                for (key, value) in flat {
                    let key = match (group, key) {
                        ("file_upload", "max_size") => "max_file_size",
                        ("file_upload", "max_tokens") => "max_file_tokens",
                        ("file_upload", "vision") => "enable_vision_analysis",
                        ("thread_digest", k) => k,
                        _ => return Err(RESTRICTED),
                    };
                    *next[group].get_mut(key).ok_or(RESTRICTED)? = value.clone();
                }
            }
        }
        *self = serde_json::from_value::<Self>(next)
            .map_err(|_| INVALID)?
            .validate()?;
        Ok(())
    }
}

impl Store {
    pub(crate) fn upload_limits(&self) -> crate::Result<UploadLimits> {
        Data::read(self)
            .map(|data| data.file_upload)
            .map_err(str::to_owned)
    }
}
