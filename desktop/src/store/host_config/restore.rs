//! Only reviewed passive preferences. The archive never sets a grant, provider,
//! background model use, vision, API key, or application/file-system access.
use super::{
    AUX_EFFORT, CHAT_EFFORT, Connection, Store, Value, data::Data, json, parse_effort, valid_font,
    valid_shortcut,
};
use rusqlite::params;
pub(crate) const QUICK_IDLE: &str = "quick_resume_idle_minutes";
pub(crate) const IDLE_OPTIONS: [(i64, &str); 5] = [
    (0, "新建"),
    (5, "5 分"),
    (10, "10 分"),
    (30, "30 分"),
    (-1, "继续"),
];
fn interval(n: i64) -> bool {
    IDLE_OPTIONS.iter().any(|(v, _)| *v == n)
}
impl Store {
    pub(crate) fn quick_idle(&self) -> i64 {
        self.get(QUICK_IDLE)
            .ok()
            .flatten()
            .and_then(|s| s.parse().ok())
            .filter(|v| interval(*v))
            .unwrap_or(10)
    }
    pub(crate) fn set_quick_idle(&self, n: i64) -> bool {
        interval(n) && self.set(QUICK_IDLE, &n.to_string()).is_ok()
    }
}

#[derive(Default, PartialEq, Eq)]
pub(crate) struct Preferences {
    rows: Vec<(&'static str, String, String)>,
    // The tray has a separate choice because restoring its default can
    // put a new window on the desktop at next launch.
    pub(crate) mini_visible: Option<bool>,
}

fn missing(db: &Connection, key: &str) -> rusqlite::Result<bool> {
    db.query_row(
        "SELECT NOT EXISTS (SELECT 1 FROM preferences WHERE k=?)",
        [key],
        |row| row.get(0),
    )
}
impl Preferences {
    pub fn summary(&self) -> String {
        self.rows
            .iter()
            .map(|(_, _, desc)| desc.as_str())
            .collect::<Vec<_>>()
            .join(" · ")
    }
    pub fn available(&self) -> bool {
        !self.rows.is_empty()
    }
    pub(crate) fn offer_mini(&mut self, db: &Connection, visible: bool) -> rusqlite::Result<()> {
        self.mini_visible = missing(db, "mini_visible")?.then_some(visible);
        Ok(())
    }
    pub(crate) fn select(&mut self, preferences: bool, mini: bool) {
        if !preferences {
            self.rows.clear();
        }
        if !mini {
            self.mini_visible = None;
        }
    }
    pub fn read(
        db: &Connection,
        summoner: &Value,
        upload: &Value,
        digest: &Value,
        [output, chat, auxiliary]: [&Value; 3],
    ) -> rusqlite::Result<Self> {
        let mut rows = vec![];
        let empty = |key: &str| missing(db, key);
        // A legacy shortcut can only populate a suggestion. The registration
        // itself always requires a separate native user choice.
        #[cfg(target_os = "macos")]
        {
            use crate::menu::hotkey::{HINT, PREF, known};
            if let Some(key) = summoner["hotkey"].as_str().and_then(known)
                && empty(PREF)?
                && empty(HINT)?
            {
                rows.push((
                    HINT,
                    key.combo.to_owned(),
                    format!("快速对话快捷键建议 {}（未启用）", key.label),
                ));
            }
        }
        if let Some(minutes) = summoner["resume_idle_minutes"]
            .as_i64()
            .filter(|n| interval(*n))
            && empty(QUICK_IDLE)?
        {
            let label = match minutes {
                0 => "快速对话每次新建".to_owned(),
                -1 => "快速对话始终继续".to_owned(),
                n => format!("快速对话闲置 {n} 分钟后新建"),
            };
            rows.push((QUICK_IDLE, minutes.to_string(), label));
        }
        if let Some(font) = summoner["conversation_font_size"]
            .as_str()
            .filter(|v| valid_font(v))
            && empty("conversation_font_size")?
        {
            let label = match font {
                "small" => "小号",
                "large" => "大号",
                _ => "标准",
            };
            rows.push((
                "conversation_font_size",
                font.to_owned(),
                format!("{label}文字"),
            ));
        }
        if let Some(key) = summoner["send_shortcut"]
            .as_str()
            .filter(|v| valid_shortcut(v))
            && empty("send_shortcut")?
        {
            let native = match key {
                "Enter" => "Enter",
                _ if cfg!(target_os = "macos") => "Cmd+Enter",
                _ => "Ctrl+Enter",
            };
            rows.push(("send_shortcut", native.to_owned(), format!("{native} 发送")));
        }
        if let Some(n) = output
            .as_u64()
            .filter(|&n| n <= crate::inference::CHAT_OUTPUT_LIMIT_MAX)
            && empty("chat_output_limit")?
        {
            let label = if n == 0 {
                "自动输出上限".to_owned()
            } else {
                format!("输出上限 {n} Token")
            };
            rows.push(("chat_output_limit", n.to_string(), label));
        }
        // Check each setting independently with the same allowlist as config.set.
        // Source provider, authentication, wire parameters and tools are ignored.
        for (key, value, label) in [
            (CHAT_EFFORT, chat, "对话思考强度"),
            (AUX_EFFORT, auxiliary, "普通任务思考强度"),
        ] {
            if let Some(raw) = value.as_str()
                && parse_effort(key, value).is_ok()
                && empty(key)?
            {
                rows.push((key, raw.to_owned(), format!("{label} {raw}")));
            }
        }
        if empty("host_data")? {
            let mut data = Data::default();
            let mut details = vec![];
            for (group, source, key, label) in [
                ("file_upload", upload, "max_file_size", "附件字节上限"),
                ("file_upload", upload, "max_file_tokens", "附件 Token 上限"),
                ("thread_digest", digest, "on_idle_hours", "空闲小时数"),
                ("thread_digest", digest, "max_per_day", "每日摘要上限"),
            ] {
                if let Some(n) = source[key].as_u64() {
                    let patch = json!({(group):{(key):n}});
                    if data.patch(patch.as_object().expect("object"), true).is_ok() {
                        details.push(format!("{label} {n}"));
                    }
                }
            }
            if !details.is_empty() {
                rows.push(("host_data", json!(data).to_string(), details.join(" · ")));
            }
        }
        Ok(Self {
            rows,
            mini_visible: None,
        })
    }
    pub fn insert(&self, tx: &Connection) -> rusqlite::Result<()> {
        if let Some(visible) = self.mini_visible {
            tx.execute(
                "INSERT INTO preferences(k,v) VALUES ('mini_visible',?)",
                [if visible { "1" } else { "0" }],
            )?;
        }
        for (key, value, _) in &self.rows {
            tx.execute(
                "INSERT INTO preferences(k,v) VALUES (?,?)",
                params![key, value],
            )?;
        }
        Ok(())
    }
}
impl Store {
    // The archive writes through its own SQLite connection. TEMP triggers on
    // the UI connection do not observe it. Invalidate open drafts on success.
    pub(crate) fn imported_config(&self) -> crate::Result<Value> {
        self.db
            .execute("UPDATE temp.host_revision SET seq=seq+1", [])
            .map_err(super::super::db_error)?;
        let config = self.host_config(&json!({"type":"config.get"})).response;
        if config["type"] != "config.updated" {
            return Err("请重启后核对导入的设置。".into());
        }
        Ok(config["config"].clone())
    }
}
