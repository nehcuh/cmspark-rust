//! Only an explicit visit to the desktop picker or settings loads profiles.
//! Neither Chrome nor startup can select or unlock a stored key.
use super::{App, AppContext, Context, Page, Panel, Result, Window, Workspace, vault::Vault};
use crate::inference::{Provider, validate_endpoint};
use gpui_kit::{PromptButton, PromptLevel};
use std::{
    path::Path,
    sync::{Arc, Mutex},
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
    fn provider(&self) -> Result<Provider> {
        Provider::from_protocol(&self.protocol).ok_or_else(|| INVALID.into())
    }
    pub(crate) fn title(&self) -> String {
        format!(
            "{} · {}",
            self.provider().map(Provider::label).unwrap_or("未知协议"),
            self.model,
        )
    }
    pub(crate) fn address(&self) -> &str {
        &self.base
    }
    pub(crate) fn summary(&self) -> String {
        format!("{}\n{}", self.title(), self.base)
    }
    pub(crate) fn matches(&self, query: &str) -> bool {
        query.is_empty() || self.summary().to_lowercase().contains(query)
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
                records.remove(i);
            } else if records.len() == MAX {
                return Err("已保存 24 个模型连接，请先移除不再使用的连接。".into());
            }
            records.push(record);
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
    pub(crate) picker_message: String,
    session: Arc<()>,
    recent: Vec<String>,
}
impl Book {
    /// Keep actual usage in memory only. Within ties, newest saves come first.
    pub(crate) fn recent_labels(&self) -> Vec<&Label> {
        let mut labels = self.labels.iter().rev().collect::<Vec<_>>();
        labels.sort_by_key(|label| {
            self.recent
                .iter()
                .position(|id| id == &label.id)
                .unwrap_or(MAX)
        });
        labels
    }
}

#[derive(Clone)]
pub(crate) struct PickerVisit {
    session: Arc<()>,
    generation: Arc<()>,
}
impl Workspace {
    pub(crate) fn picker_visit(&self) -> PickerVisit {
        PickerVisit {
            session: self.host.book.session.clone(),
            generation: self.connection_state.generation.clone(),
        }
    }
    fn same_picker(&self, visit: &PickerVisit) -> bool {
        self.page == Page::Chat
            && self.panel == Panel::Models
            && self.can_pick_model()
            && Arc::ptr_eq(&visit.session, &self.host.book.session)
            && Arc::ptr_eq(&visit.generation, &self.connection_state.generation)
    }
    fn can_activate_saved(&self, visit: &PickerVisit) -> bool {
        self.same_picker(visit) && self.connection_state.request.is_none()
    }
    pub(crate) fn load_picker_connections(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        self.host.book.session = Arc::new(());
        self.host.book.picker_message.clear();
        if !self.host.book.busy && self.local.as_ref().is_some_and(|db| db.directory().is_ok()) {
            self.read_book(Task::List, Some(self.picker_visit()), w, cx);
        }
    }
    pub(crate) fn choose_stored_connection(
        &mut self,
        label: Label,
        visit: PickerVisit,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.host.book.busy
            || !self.can_activate_saved(&visit)
            || !self.host.book.labels.contains(&label)
        {
            return;
        }
        let local = label.provider() == Ok(Provider::Local);
        let action = if local {
            "本次使用"
        } else {
            "本次允许联网并使用"
        };
        let detail = format!(
            "{}\n\n发送时，此服务会收到密钥、消息与相关历史。不会自动发送草稿或更改启动时的默认连接。\n切换会停止使用模型的任务并暂停预约。原连接的数据授权不会转给新连接。",
            label.summary()
        );
        self.host.book.busy = true;
        let asked = Instant::now();
        let answer = w.prompt(
            PromptLevel::Warning,
            "本次运行使用此连接？",
            Some(&detail),
            &[PromptButton::cancel("取消"), PromptButton::new(action)],
            cx,
        );
        cx.spawn_in(w, async move |this, cx| {
            let yes = answer.await == Ok(1);
            let _ = crate::update_origin(&this, cx, |s, w, cx| {
                s.host.book.busy = false;
                cx.notify();
                if !yes || !s.can_activate_saved(&visit) {
                    return;
                }
                if asked.elapsed() >= Duration::from_secs(60) {
                    s.host.book.picker_message = "确认已过期，请重新选择连接。".into();
                    return;
                }
                // Resolve the exact label again *after* confirmation. Replacing
                // even just its key creates a new id, invalidating this choice.
                s.read_book(Task::Fill(label), Some(visit), w, cx);
            });
        })
        .detach();
        cx.notify();
    }
    fn model_record(&self, cx: &App) -> Record {
        Record {
            label: Label {
                id: uuid::Uuid::new_v4().to_string(),
                protocol: self.form_provider().protocol().to_owned(),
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
        if remove.is_none() && !self.check_destination(w, cx) {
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
        let editor = self.connection_state.edit_generation.clone();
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
                if yes
                    && s.page == Page::Settings
                    && asked.elapsed() < Duration::from_secs(60)
                    && std::sync::Arc::ptr_eq(&editor, &s.connection_state.edit_generation)
                {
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
        self.read_book(task, None, w, cx)
    }
    fn read_book(
        &mut self,
        task: Task,
        picker: Option<PickerVisit>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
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
        let editor = self.connection_state.edit_generation.clone();
        // A cold start reads the current catalog and stored labels in parallel.
        // Labels may arrive first. Only activation requires both to be idle.
        let list_only = matches!(task, Task::List);
        self.host.book.busy = true;
        if picker.is_some() {
            self.host.book.picker_message.clear();
        } else {
            self.connection.clear();
        }
        let job = cx.background_spawn(async move { execute(&dir, task) });
        cx.spawn_in(w, async move |this, cx| {
            let result = job.await;
            let _ = crate::update_origin(&this, cx, |s, w, cx| {
                s.host.book.busy = false;
                cx.notify();
                if s.studio.quitting
                    || match &picker {
                        Some(visit) if list_only => !s.same_picker(visit),
                        Some(visit) => !s.can_activate_saved(visit),
                        None => s.page != Page::Settings,
                    }
                    || !std::sync::Arc::ptr_eq(&editor, &s.connection_state.edit_generation)
                {
                    return;
                }
                let mut projection = match result {
                    Ok(v) => v,
                    Err(e) => {
                        if picker.is_some() {
                            s.host.book.labels.clear();
                            s.host.book.loaded = false;
                            s.host.book.picker_message = e;
                        } else {
                            s.connection = e;
                        }
                        return;
                    }
                };
                s.host.book.labels = projection.labels;
                if picker.is_none() {
                    s.host.book.loaded = true;
                }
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
                    s.invalidate_connection_draft(cx);
                    s.select_provider(provider, w, cx);
                    s.base
                        .update(cx, |i, cx| i.set_value(r.label.base.clone(), w, cx));
                    s.address_changed(w, cx);
                    s.model
                        .update(cx, |i, cx| i.set_value(r.label.model.clone(), w, cx));
                    let key = Zeroizing::new(std::mem::take(&mut r.secret));
                    s.key
                        .update(cx, |i, cx| i.set_value(key.to_string(), w, cx));
                    s.check_key_change(cx);
                    if picker.is_some() {
                        if s.activate_stored_connection(w, cx) {
                            let book = &mut s.host.book;
                            book.recent.retain(|id| id != &r.label.id);
                            book.recent.insert(0, r.label.id.clone());
                            book.recent.truncate(MAX);
                        }
                    } else {
                        s.connection = "已填入，核对后再启用。".into();
                    }
                } else if picker.is_none() {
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
    fn picker_requires_one_confirmation_and_drops_previous_receiver_grants(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        use crate::store::taints::DataCategory::LocalFilesDisclosure;
        use gpui_kit::{px, test::TestWindowExt};

        let dir = crate::store::private_test_dir();
        execute(dir.path(), Task::Save(example("test-profile-secret"))).unwrap();
        let db = crate::Store::open(dir.path()).unwrap();
        let (win, app) = crate::tests::fixture_with_store(cx, db, true);
        let (original, old) = cx
            .update_window(win, |_, w, cx| {
                let before = app.update(cx, |s, cx| {
                    assert!(s.host.book.labels.is_empty() && s.chosen.is_empty());
                    s.model.update(cx, |m, cx| m.set_value("before", w, cx));
                    s.settings(true, w, cx);
                    let old = s.current_receiver().unwrap();
                    s.local
                        .as_ref()
                        .unwrap()
                        .grant_receiver_category(&old, LocalFilesDisclosure)
                        .unwrap();
                    (s.active_endpoint().unwrap(), old)
                });
                w.render_frame(cx);
                w.click("composer", cx);
                w.input("核对后再发", cx);
                w.click("choose", cx);
                before
            })
            .unwrap();
        cx.run_until_parked();
        for answer in ["取消", "本次允许联网并使用"] {
            cx.update_window(win, |_, w, cx| {
                w.render_frame(cx);
                let row = w.find(("picker-saved", 0usize));
                let bounds = row.bounds();
                assert!(
                    row.visible() && bounds.bottom() <= px(460.) && bounds.right() <= px(440.),
                    "{bounds:?}"
                );
                let s = app.read(cx);
                assert!(!original.is_revoked() && s.chosen == "before");
                assert!(s.key.read(cx).value().is_empty() && !s.approved(cx));
                assert!(
                    s.local
                        .as_ref()
                        .unwrap()
                        .receiver_grants(&old)
                        .unwrap()
                        .categories
                        .contains(&LocalFilesDisclosure)
                );
                w.click(("picker-saved", 0usize), cx);
            })
            .unwrap();
            cx.run_until_parked();
            let (_, detail) = cx.pending_prompt().unwrap();
            assert!(detail.contains("https://example.org/v1") && detail.contains("synthetic"));
            assert!(!detail.contains("test-profile-secret"));
            cx.simulate_prompt_answer(answer);
            cx.run_until_parked();
            assert!(!cx.has_pending_prompt());
        }
        cx.update(|cx| {
            let s = app.read(cx);
            assert!(original.is_revoked() && s.approved(cx));
            assert_eq!(s.connection_state.provider, Provider::OpenAi);
            assert_eq!(s.endpoint, "https://example.org/v1");
            assert_eq!(s.chosen, "synthetic");
            assert!(s.panel == Panel::None && s.page == Page::Chat);
            assert!(
                s.active_endpoint()
                    .unwrap()
                    .mentions_credential("test-profile-secret")
            );
            assert!(!s.host_remote());
            assert_eq!(s.input.read(cx).value().as_ref(), "核对后再发");
            assert_eq!(s.count(), 0);
            let db = s.local.as_ref().unwrap();
            assert_eq!(db.get("model").unwrap().as_deref(), Some("before"));
            assert!(db.receiver_grants(&old).unwrap().categories.is_empty());
            assert!(
                db.receiver_grants(&s.current_receiver().unwrap())
                    .unwrap()
                    .categories
                    .is_empty()
            );
        });
    }

    #[gpui_kit::test]
    fn picker_enter_on_saved_address_reviews_the_receiver_even_if_catalog_arrives_last(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        use gpui_kit::test::TestWindowExt;
        let dir = crate::store::private_test_dir();
        execute(dir.path(), Task::Save(example("saved-test-key"))).unwrap();
        let db = crate::Store::open(dir.path()).unwrap();
        let (win, app) = crate::tests::fixture_with_store(cx, db, false);
        cx.update_window(win, |_, w, cx| {
            app.update(cx, |s, cx| {
                s.model.update(cx, |m, cx| m.set_value("before", w, cx));
                s.settings(true, w, cx);
            });
            w.render_frame(cx);
            w.click("composer", cx);
            w.input("待发问题", cx);
            w.click("choose", cx);
            // Simulate a slower automatic local catalog read. The saved
            // connection should still be shown, but not usable until idle.
            app.update(cx, |s, _| s.connection_state.request = Some(Arc::default()));
        })
        .unwrap();
        cx.run_until_parked();
        cx.update_window(win, |_, w, cx| {
            w.render_frame(cx);
            assert_eq!(w.find(("picker-saved", 0usize)).disabled(), Some(true));
            app.update(cx, |s, cx| {
                s.connection_state.cancel_list();
                cx.notify();
            });
            w.render_frame(cx);
            w.click("model-filter", cx);
            w.input("example.org", cx);
            w.render_frame(cx);
            assert_eq!(w.find("picker-apply").label(), Some("核对连接"));
            w.press("enter", cx);
        })
        .unwrap();
        cx.run_until_parked();
        let (_, detail) = cx.pending_prompt().unwrap();
        assert!(detail.contains("https://example.org/v1") && detail.contains("synthetic"));
        assert!(!detail.contains("saved-test-key"));
        cx.simulate_prompt_answer("取消");
        cx.run_until_parked();
        cx.update_window(win, |_, w, cx| {
            w.render_frame(cx);
            let s = app.read(cx);
            assert!(s.panel == Panel::Models && s.chosen == "before");
            assert_eq!(s.input.read(cx).value().as_ref(), "待发问题");
            assert!(!s.approved(cx));
            w.click("picker-apply", cx);
        })
        .unwrap();
        cx.run_until_parked();
        cx.simulate_prompt_answer("本次允许联网并使用");
        cx.run_until_parked();
        cx.update(|cx| {
            let s = app.read(cx);
            assert!(s.approved(cx) && s.panel == Panel::None);
            assert_eq!(s.chosen, "synthetic");
            assert_eq!(s.endpoint, "https://example.org/v1");
            assert_eq!(
                s.local.as_ref().unwrap().get("model").unwrap().as_deref(),
                Some("before")
            );
            assert_eq!(s.input.read(cx).value().as_ref(), "待发问题");
            assert_eq!(s.count(), 0);
        });
    }

    #[gpui_kit::test]
    fn picker_duplicate_model_across_services_needs_an_explicit_choice(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        use gpui_kit::test::TestWindowExt;
        let (win, app) = crate::tests::fixture(cx, false);
        cx.update_window(win, |_, w, cx| {
            app.update(cx, |s, cx| {
                s.model.update(cx, |m, cx| m.set_value("before", w, cx));
                s.settings(true, w, cx);
                s.models = vec!["synthetic".into()];
                s.host.book.labels = vec![example("unused-test-key").label.clone()];
            });
            w.render_frame(cx);
            w.click("choose", cx);
            w.render_frame(cx);
            w.click("model-filter", cx);
            w.input("synthetic", cx);
            w.render_frame(cx);
            assert_eq!(w.find("picker-apply").disabled(), Some(true));
            w.press("enter", cx);
        })
        .unwrap();
        cx.run_until_parked();
        assert!(!cx.has_pending_prompt());
        cx.update_window(win, |_, w, cx| {
            let s = app.read(cx);
            assert!(s.panel == Panel::Models && s.chosen == "before");
            // A manual ID remains available on this service even when
            // another saved service offers that ID and the catalog is empty.
            app.update(cx, |s, cx| {
                s.models.clear();
                cx.notify();
            });
            w.render_frame(cx);
            w.click("picker-manual", cx);
            let s = app.read(cx);
            assert!(s.panel == Panel::None && s.chosen == "synthetic");
            assert_eq!(s.active_endpoint().unwrap().provider(), Provider::Local);
            assert!(!s.approved(cx));
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn picker_rejects_reopened_chooser_and_replaced_key(cx: &mut gpui_kit::TestAppContext) {
        use gpui_kit::test::TestWindowExt;
        let dir = crate::store::private_test_dir();
        execute(dir.path(), Task::Save(example("synthetic-old"))).unwrap();
        let db = crate::Store::open(dir.path()).unwrap();
        let (win, app) = crate::tests::fixture_with_store(cx, db, false);
        cx.update_window(win, |_, w, cx| {
            w.render_frame(cx);
            w.click("choose", cx);
        })
        .unwrap();
        cx.run_until_parked();
        for reopen in [true, false] {
            cx.update_window(win, |_, w, cx| {
                w.render_frame(cx);
                w.click(("picker-saved", 0usize), cx);
                if reopen {
                    w.click("model-picker-close", cx);
                    w.render_frame(cx);
                    w.click("choose", cx);
                } else {
                    execute(dir.path(), Task::Save(example("synthetic-new"))).unwrap();
                }
            })
            .unwrap();
            cx.run_until_parked();
            cx.simulate_prompt_answer("本次允许联网并使用");
            cx.run_until_parked();
            cx.update(|cx| {
                let s = app.read(cx);
                assert!(s.panel == Panel::Models && !s.host.book.busy);
                assert!(
                    s.chosen.is_empty() && s.key.read(cx).value().is_empty() && !s.approved(cx)
                );
                if !reopen {
                    assert_eq!(s.host.book.picker_message, CHANGED);
                    assert!(s.host.book.labels.is_empty());
                }
            });
        }
    }

    #[gpui_kit::test]
    fn picker_local_choice_keeps_startup_default_and_prioritizes_recent_use(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        use gpui_kit::test::TestWindowExt;
        let dir = crate::store::private_test_dir();
        let mut local = example("synthetic-local");
        local.label.protocol = "local".into();
        local.label.model = "saved-local".into();
        local.label.base = "http://127.0.0.1:9999/v1".into();
        execute(dir.path(), Task::Save(local)).unwrap();
        execute(dir.path(), Task::Save(example("synthetic-remote"))).unwrap();
        let db = crate::Store::open(dir.path()).unwrap();
        let (win, app) = crate::tests::fixture_with_store(cx, db, false);
        cx.update_window(win, |_, w, cx| {
            app.update(cx, |s, cx| {
                s.model.update(cx, |m, cx| m.set_value("before", w, cx));
                s.settings(true, w, cx);
                s.models = vec!["startup-only".into()];
            });
            w.render_frame(cx);
            w.click("composer", cx);
            w.input("换型号后再发", cx);
            w.click("choose", cx);
        })
        .unwrap();
        cx.run_until_parked();
        cx.update_window(win, |_, w, cx| {
            assert_eq!(app.read(cx).host.book.recent_labels()[0].model, "synthetic");
            w.render_frame(cx);
            w.click("model-filter", cx);
            w.input("9999", cx);
            w.render_frame(cx);
            w.click(("picker-saved", 1usize), cx);
        })
        .unwrap();
        cx.run_until_parked();
        cx.simulate_prompt_answer("本次使用");
        cx.run_until_parked();
        cx.update(|cx| {
            let s = app.read(cx);
            assert_eq!(s.chosen, "saved-local");
            assert_eq!(s.host.book.recent_labels()[0].model, "saved-local");
            assert_eq!(
                s.local.as_ref().unwrap().get("model").unwrap().as_deref(),
                Some("before")
            );
            assert!(!s.approved(cx));
            assert_eq!(s.input.read(cx).value().as_ref(), "换型号后再发");
            assert!(!s.models.iter().any(|m| m == "startup-only"));
        });
        // Choosing a different model on the temporary connection must not
        // promote that address or model to the next launch's defaults.
        cx.update_window(win, |_, w, cx| {
            w.render_frame(cx);
            w.click("choose", cx);
        })
        .unwrap();
        cx.run_until_parked();
        cx.update_window(win, |_, w, cx| {
            w.render_frame(cx);
            assert!(w.try_find(("chat-pick-model", 0usize)).is_none());
            w.click("model-filter", cx);
            w.input("saved-local-fast", cx);
            w.render_frame(cx);
            w.click("picker-apply", cx);
        })
        .unwrap();
        cx.executor().advance_clock(Duration::from_millis(500));
        cx.run_until_parked();
        cx.update(|cx| {
            let s = app.read(cx);
            assert!(s.panel == Panel::None && s.page == Page::Chat);
            assert_eq!(s.chosen, "saved-local-fast");
            assert_eq!(s.model.read(cx).value().as_ref(), "saved-local-fast");
            let live = s.active_endpoint().unwrap();
            assert_eq!(live.base(), "http://127.0.0.1:9999/v1");
            assert!(live.mentions_credential("synthetic-local"));
            assert_eq!(s.input.read(cx).value().as_ref(), "换型号后再发");
            assert_eq!(s.count(), 0);
            let db = s.local.as_ref().unwrap();
            assert_eq!(db.draft().unwrap(), "换型号后再发");
            assert_eq!(
                db.get("base").unwrap().as_deref(),
                Some(crate::DEFAULT_BASE)
            );
            assert_eq!(db.get("model").unwrap().as_deref(), Some("before"));
        });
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
                s.model
                    .update(cx, |i, cx| i.set_value("current-model", w, cx));
                s.settings(true, w, cx);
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
            assert_eq!(s.form_provider(), Provider::OpenAi);
            assert!(!s.form_approved(cx) && s.connection_state.remote.is_none());
            assert_eq!(s.chosen, "current-model");
            assert_eq!(s.active_endpoint().unwrap().provider(), Provider::Local);
            assert_eq!(w.find("models").disabled(), Some(true));
            assert!(!s.host_remote());
            app.update(cx, |s, cx| {
                s.base
                    .update(cx, |v, cx| v.set_value("https://other.example/v1", w, cx));
                s.address_changed(w, cx);
                assert!(s.key.read(cx).value().is_empty());
                s.page(Page::Chat, w, cx);
                assert_eq!(s.model.read(cx).value().as_str(), "current-model");
                assert_eq!(s.form_provider(), Provider::Local);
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
        let swap = std::fs::read(dir.join("models-v1")).unwrap();
        std::fs::write(dir.join("environment-v1"), &swap).unwrap();
        let invalid: std::result::Result<Vec<Record>, _> = Vault::Variables.read(dir);
        assert!(invalid.is_err());
        Vault::Models.corrupt_record(dir, 13);
        assert!(execute(dir, Task::List).is_err());
    }
}
