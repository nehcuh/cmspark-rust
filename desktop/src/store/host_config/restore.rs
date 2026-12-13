//! Only reviewed passive preferences. The archive never sets a grant, provider,
//! background model use, vision, API key, or application/file-system access.
use super::{Connection, Store, Value, data::Data, json, valid_font, valid_shortcut};
use rusqlite::params;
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
        output: &Value,
    ) -> rusqlite::Result<Self> {
        let mut rows = vec![];
        let empty = |key: &str| missing(db, key);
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
