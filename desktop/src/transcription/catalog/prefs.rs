//! Final-only dictation edits. Never applied to meeting evidence, raw
//! recognition intermediates or to any already saved transcript.
use super::*;
pub(super) const KEY: &str = "native.whisper.prefs.1";
use serde_json::{Value, json};

#[derive(Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields, default)]
pub(crate) struct Prefs {
    pub(crate) prewarm: bool,
    fillers: bool,
    lowercase: bool,
    strip: bool,
}
impl Prefs {
    pub(crate) fn apply(self, text: String) -> (String, bool) {
        if !(self.fillers || self.lowercase || self.strip) || text.trim().is_empty() {
            return (text, false);
        }
        let mut result = text.clone();
        if self.fillers {
            for f in ["嗯", "啊", "呃", "那个", "就是"] {
                result = result.replace(f, " ");
            }
            let input = std::mem::take(&mut result);
            let mut word = String::new();
            let flush = |word: &mut String, out: &mut String| {
                if matches!(
                    word.to_ascii_lowercase().as_str(),
                    "um" | "uh" | "er" | "ah"
                ) {
                    out.push(' ')
                } else {
                    out.push_str(word)
                }
                word.clear();
            };
            for c in input.chars() {
                if c.is_ascii_alphanumeric() || c == '_' {
                    word.push(c)
                } else {
                    flush(&mut word, &mut result);
                    result.push(c)
                }
            }
            flush(&mut word, &mut result);
            result = result.split_whitespace().collect::<Vec<_>>().join(" ");
        }
        if self.lowercase {
            result = result.to_lowercase()
        }
        if self.strip {
            result = result
                .trim_end_matches(|c: char| c.is_whitespace() || ".!?。！？,，;；:：".contains(c))
                .trim()
                .to_owned();
        }
        let changed = result != text;
        (result, changed)
    }
    pub(crate) fn status(self, result: &mut Value) {
        result["postprocessFillers"] = json!(self.fillers);
        result["postprocessLowercase"] = json!(self.lowercase);
        result["postprocessStripPunct"] = json!(self.strip);
        result["autoFallbackToBrowser"] = json!(false);
        result["modelPrewarm"] = json!(self.prewarm);
        result["modelDownloadEndpoint"] = json!("");
    }
}
impl Catalog {
    pub(crate) fn prefs(&self) -> Prefs {
        self.prefs
    }
    pub(crate) fn save_prefs(&mut self, db: &Store, m: &Value) -> Result<()> {
        let err = "请只选择支持的听写整理选项。独立版不切换到云端或自定义下载源。";
        let mut next = self.prefs;
        let mut set = false;
        for (k, v) in m.as_object().ok_or(err)? {
            match k.as_str() {
                "source" | "type" | "id" | "v" => continue,
                "expected_active" | "user_gesture" if m.get("modelPrewarm").is_some() => continue,
                "postprocessFillers" => next.fillers = v.as_bool().ok_or(err)?,
                "postprocessLowercase" => next.lowercase = v.as_bool().ok_or(err)?,
                "postprocessStripPunct" => next.strip = v.as_bool().ok_or(err)?,
                "modelPrewarm" => next.prewarm = v.as_bool().ok_or(err)?,
                "autoFallbackToBrowser" if v == false => {}
                "modelDownloadEndpoint" if v == "" => {}
                _ => return Err(err.into()),
            }
            set = true;
        }
        if !set {
            return Err(err.into());
        }
        db.set(KEY, &serde_json::to_string(&next).map_err(|_| err)?)?;
        self.prefs = next;
        Ok(())
    }
}

#[test]
fn final_only_switches_roundtrip_and_reject_partial_or_outbound_changes() {
    let raw = " 啊 UM Summer,  就是 Test！？".to_owned();
    assert_eq!(Prefs::default().apply(raw.clone()), (raw.clone(), false));
    let mut catalog = Catalog::default();
    let db = Store::memory();
    catalog.save_prefs(&db,&json!({"postprocessFillers":true,"postprocessLowercase":true,"postprocessStripPunct":true})).unwrap();
    for patch in [
        json!({"postprocessFillers":false,"autoFallbackToBrowser":true}),
        json!({"postprocessLowercase":"false"}),
        json!({"modelDownloadEndpoint":"http://unverified.invalid"}),
        json!({}),
    ] {
        assert!(catalog.save_prefs(&db, &patch).is_err())
    }
    let mut fresh = Catalog::default();
    assert!(!catalog.prefs().prewarm);
    catalog
        .save_prefs(&db, &json!({"modelPrewarm":true}))
        .unwrap();
    assert!(!fresh.restore(&db).unwrap());
    assert!(fresh.prefs().prewarm);
    assert_eq!(fresh.prefs().apply(raw), ("summer, test".into(), true));
}
