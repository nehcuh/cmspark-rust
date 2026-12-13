//! User-initiated local model profiles. Only the model settings UI owns
//! this list. Neither Chrome nor startup can select or unlock a stored key.
use super::{App, AppContext, Context, Page, Result, Window, Workspace, vault::Vault};
use crate::inference::{Provider, validate_endpoint};
use gpui_kit::{PromptButton, PromptLevel};
use std::{
    path::Path,
    sync::Mutex,
    time::{Duration, Instant},
};
use zeroize::{Zeroize, Zeroizing};

const IO: &str = "无法解锁模型连接。请检查系统密钥库和工作区权限。";
const INVALID: &str = "连接信息无效。请核对协议、地址、模型名称和密钥。";
const CHANGED: &str = "连接已变化，请重新载入。";
const MAX: usize = 24;

#[derive(Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Label {
    id: String,
    protocol: String,
    base: String,
    model: String,
}
impl Label {
    fn protocol(p: Provider) -> &'static str {
        match p {
            Provider::Local => "local",
            Provider::OpenAi => "openai",
            Provider::Responses => "responses",
            Provider::Anthropic => "anthropic",
            Provider::Gemini => "gemini",
        }
    }
    fn provider(&self) -> Result<Provider> {
        Provider::ALL
            .into_iter()
            .find(|p| Self::protocol(*p) == self.protocol)
            .ok_or_else(|| INVALID.into())
    }
    pub(crate) fn summary(&self) -> String {
        format!(
            "{} · {}\n{}",
            self.provider().map(Provider::label).unwrap_or("未知协议"),
            self.model,
            self.base
        )
    }
    fn same(&self, b: &Self) -> bool {
        self.protocol == b.protocol && self.base == b.base && self.model == b.model
    }
}
#[derive(serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Record {
    label: Label,
    secret: String,
}
impl Drop for Record {
    fn drop(&mut self) {
        self.secret.zeroize();
    }
}
impl Record {
    fn valid(&self) -> Result<()> {
        let l = &self.label;
        let p = l.provider()?;
        if l.model.is_empty()
            || l.model.len() > 512
            || l.model.trim() != l.model
            || l.model.contains(char::is_control)
            || l.base.len() > 2048
            || l.base.trim() != l.base
            || uuid::Uuid::parse_str(&l.id).is_err()
            || self.secret.is_empty()
            || self.secret.len() > 4096
            || !self.secret.bytes().all(|c| c.is_ascii_graphic())
            || self.secret == "***"
            || l.model.contains(&self.secret)
            || l.base.contains(&self.secret)
        {
            return Err(INVALID.into());
        }
        validate_endpoint(p, &l.base)?;
        Ok(())
    }
}
enum Task {
    List,
    Save(Record),
    Fill(Label),
    Forget(Label),
}
struct Projection {
    labels: Vec<Label>,
    fill: Option<Record>,
}
fn execute(dir: &Path, task: Task) -> Result<Projection> {
    let mut records: Vec<Record> = Vault::Models.read(dir).map_err(|_| IO)?;
    if records.len() > MAX {
        return Err(INVALID.into());
    }
    for (i, record) in records.iter().enumerate() {
        record.valid()?;
        if records[..i]
            .iter()
            .any(|v| v.label.id == record.label.id || v.label.same(&record.label))
        {
            return Err(INVALID.into());
        }
    }
    let mut fill = None;
    let write = match task {
        Task::List => false,
        Task::Save(record) => {
            record.valid()?;
            if let Some(i) = records.iter().position(|r| r.label.same(&record.label)) {
                records[i] = record;
            } else {
                if records.len() == MAX {
                    return Err("已保存 24 个模型连接，请先移除不再使用的连接。".into());
                }
                records.push(record);
            }
            true
        }
        Task::Forget(label) => {
            let i = records
                .iter()
                .position(|r| r.label == label)
                .ok_or(CHANGED)?;
            records.remove(i);
            true
        }
        Task::Fill(label) => {
            let i = records
                .iter()
                .position(|r| r.label == label)
                .ok_or(CHANGED)?;
            let secret = std::mem::take(&mut records[i].secret);
            fill = Some(Record { label, secret });
            false
        }
    };
    if write {
        Vault::Models
            .persist(dir, &records, &Mutex::new(true))
            .map_err(|_| IO)?;
    }
    Ok(Projection {
        labels: records.iter().map(|r| r.label.clone()).collect(),
        fill,
    })
}

#[derive(Default)]
pub(crate) struct Book {
    pub(crate) busy: bool,
    pub(crate) loaded: bool,
    pub(crate) labels: Vec<Label>,
}
impl Workspace {
    fn model_record(&self, cx: &App) -> Record {
        Record {
            label: Label {
                id: uuid::Uuid::new_v4().to_string(),
                protocol: Label::protocol(self.connection_state.provider).to_owned(),
                base: self.base.read(cx).value().to_string(),
                model: self.model.read(cx).value().trim().to_owned(),
            },
            secret: self.key.read(cx).value().to_string(),
        }
    }
    pub(crate) fn model_book_list(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if self.host.book.loaded {
            self.host.book.labels.clear();
            self.host.book.loaded = false;
            cx.notify();
        } else {
            self.model_book(Task::List, w, cx);
        }
    }
    pub(crate) fn model_book_fill(&mut self, label: Label, w: &mut Window, cx: &mut Context<Self>) {
        self.model_book(Task::Fill(label), w, cx);
    }
    pub(crate) fn model_book_change(
        &mut self,
        remove: Option<Label>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.host.book.busy {
            return;
        }
        let task = if let Some(label) = remove {
            Task::Forget(label)
        } else {
            let record = self.model_record(cx);
            if let Err(e) = record.valid() {
                self.connection = e;
                cx.notify();
                return;
            }
            Task::Save(record)
        };
        let (summary, action, detail) = match &task {
            Task::Save(r) => (
                r.label.summary(),
                "加密保存",
                "将密钥与上面的完整连接一起加密保存在本机。同一连接已有的密钥会被替换。重新使用远程服务时仍要确认。",
            ),
            Task::Forget(l) => (
                l.summary(),
                "删除本机副本",
                "仅删除本机保存的密钥。已启用的连接继续有效，服务商的令牌需另外撤销。",
            ),
            _ => return,
        };
        self.host.book.busy = true;
        let asked = Instant::now();
        let answer = w.prompt(
            PromptLevel::Warning,
            &summary,
            Some(detail),
            &[PromptButton::cancel("取消"), PromptButton::new(action)],
            cx,
        );
        cx.spawn_in(w, async move |this, cx| {
            let yes = answer.await == Ok(1);
            let _ = crate::update_origin(&this, cx, |s, w, cx| {
                s.host.book.busy = false;
                if yes && s.page == Page::Settings && asked.elapsed() < Duration::from_secs(60) {
                    if let Task::Save(ref r) = task {
                        let now = s.model_record(cx);
                        if !r.label.same(&now.label) || now.secret != r.secret {
                            s.connection = CHANGED.into();
                            cx.notify();
                            return;
                        }
                    }
                    s.model_book(task, w, cx);
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }
    fn model_book(&mut self, task: Task, w: &mut Window, cx: &mut Context<Self>) {
        if self.host.book.busy || self.studio.quitting || self.studio.migration.busy() {
            return;
        }
        let Some(dir) = self
            .local
            .as_ref()
            .and_then(|db| db.directory().ok())
            .map(Path::to_owned)
        else {
            self.connection = IO.into();
            cx.notify();
            return;
        };
        let before = self.model_record(cx);
        self.host.book.busy = true;
        self.connection.clear();
        let job = cx.background_spawn(async move { execute(&dir, task) });
        cx.spawn_in(w, async move |this, cx| {
            let result = job.await;
            let _ = crate::update_origin(&this, cx, |s, w, cx| {
                s.host.book.busy = false;
                cx.notify();
                if s.studio.quitting || s.page != Page::Settings {
                    return;
                }
                let mut projection = match result {
                    Ok(v) => v,
                    Err(e) => {
                        s.connection = e;
                        return;
                    }
                };
                s.host.book.labels = projection.labels;
                s.host.book.loaded = true;
                if let Some(mut r) = projection.fill.take() {
                    let now = s.model_record(cx);
                    if now.secret != before.secret
                        || !now.label.same(&before.label)
                        || s.studio.migration.busy()
                    {
                        s.connection = CHANGED.into();
                        return;
                    }
                    let Ok(provider) = r.label.provider() else {
                        s.connection = INVALID.into();
                        return;
                    };
                    // Never restore an active endpoint, approval or cached usage.
                    s.invalidate_approval(cx);
                    s.select_provider(provider, w, cx);
                    s.base
                        .update(cx, |i, cx| i.set_value(r.label.base.clone(), w, cx));
                    s.address_changed(w, cx);
                    s.model
                        .update(cx, |i, cx| i.set_value(r.label.model.clone(), w, cx));
                    let key = Zeroizing::new(std::mem::take(&mut r.secret));
                    s.key
                        .update(cx, |i, cx| i.set_value(key.to_string(), w, cx));
                    s.connection = "已填入，核对后再启用。".into();
                } else {
                    s.connection = format!("本机保存了 {} 个连接。", s.host.book.labels.len());
                }
            });
        })
        .detach();
        cx.notify();
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    fn example(key: &str) -> Record {
        Record {
            label: Label {
                id: uuid::Uuid::new_v4().to_string(),
                protocol: "openai".into(),
                base: "https://example.org/v1".into(),
                model: "synthetic".into(),
            },
            secret: key.into(),
        }
    }
    #[gpui_kit::test]
    fn loading_a_profile_fills_the_editor_without_reactivating_network(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        use gpui_kit::test::TestWindowExt;
        let dir = crate::store::private_test_dir();
        let (win, app) = crate::tests::fixture(cx, false);
        let stored = execute(dir.path(), Task::Save(example("synthetic-private-3"))).unwrap();
        cx.update_window(win, |_, w, cx| {
            app.update(cx, |s, cx| {
                s.local = Some(crate::Store::open(dir.path()).unwrap());
                s.page(Page::Settings, w, cx);
            });
            w.render_frame(cx);
            w.click("model-book", cx);
        })
        .unwrap();
        cx.run_until_parked();
        cx.update_window(win, |_, w, cx| {
            w.render_frame(cx);
            assert_eq!(app.read(cx).host.book.labels.len(), 1);
            assert!(app.read(cx).host.book.labels[0] == stored.labels[0]);
            w.click(("model-fill", 0usize), cx);
        })
        .unwrap();
        cx.run_until_parked();
        cx.update_window(win, |_, w, cx| {
            w.render_frame(cx);
            let s = app.read(cx);
            assert!(s.key.read(cx).value().as_str() == "synthetic-private-3");
            assert_eq!(s.base.read(cx).value().as_str(), "https://example.org/v1");
            assert_eq!(s.connection_state.provider, Provider::OpenAi);
            assert!(!s.approved(cx) && s.connection_state.remote.is_none() && s.chosen.is_empty());
            assert_eq!(w.find("models").disabled(), Some(true));
            assert!(!s.host_remote());
            app.update(cx, |s, cx| {
                s.base
                    .update(cx, |v, cx| v.set_value("https://other.example/v1", w, cx));
                s.address_changed(w, cx);
                assert!(s.key.read(cx).value().is_empty());
            });
        })
        .unwrap();
    }
    #[test]
    fn replacement_invalidates_old_choices_and_secrets_never_enter_labels() {
        let root = crate::store::private_test_dir();
        let dir = root.path();
        let first = execute(dir, Task::Save(example("synthetic-private-1"))).unwrap();
        let label = first.labels[0].clone();
        let text = serde_json::to_string(&first.labels).unwrap();
        assert!(!text.contains("synthetic-private"));
        let raw = std::fs::read(dir.join("models-v1")).unwrap();
        assert!(!raw.windows(17).any(|w| w == b"synthetic-private"));
        let second = execute(dir, Task::Save(example("synthetic-private-2"))).unwrap();
        assert_eq!(second.labels.len(), 1);
        assert!(execute(dir, Task::Fill(label.clone())).is_err());
        assert!(execute(dir, Task::Forget(label)).is_err());
        let label = second.labels[0].clone();
        let picked = execute(dir, Task::Fill(label.clone()))
            .unwrap()
            .fill
            .unwrap();
        assert!(picked.secret == "synthetic-private-2");
        assert!(execute(dir, Task::Forget(label)).unwrap().labels.is_empty());
        assert!(execute(dir, Task::List).unwrap().labels.is_empty());
    }
    #[test]
    fn invalid_endpoint_and_cross_domain_ciphertext_cannot_be_opened() {
        let root = crate::store::private_test_dir();
        let dir = root.path();
        let mut bad = example("some-key");
        bad.label.base = "http://example.org".into();
        assert!(execute(dir, Task::Save(bad)).is_err());
        execute(dir, Task::Save(example("some-key"))).unwrap();
        Vault::Variables
            .persist(
                dir,
                &serde_json::json!({"vars":{},"updated_at":null}),
                &Mutex::new(true),
            )
            .unwrap();
        let mut swap = std::fs::read(dir.join("models-v1")).unwrap();
        std::fs::write(dir.join("environment-v1"), &swap).unwrap();
        let invalid: std::result::Result<Vec<Record>, _> = Vault::Variables.read(dir);
        assert!(invalid.is_err());
        swap[13] ^= 1;
        std::fs::write(dir.join("models-v1"), &swap).unwrap();
        assert!(execute(dir, Task::List).is_err());
    }
}
