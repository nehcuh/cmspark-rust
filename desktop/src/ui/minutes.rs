//! The template can be shared. A meeting's notes and supporting documents
//! must be explicitly attached to that transcript before any model call.
use super::*;
use crate::{
    runtime::{MinutesContext, MinutesSource, Model},
    store::{
        host_resources::MinutesEntry,
        jobs::{Job, Service},
    },
};
use serde_json::json;
use std::collections::HashSet;
use std::path::Path;
use uuid::Uuid;
#[cfg(test)]
mod tests;
mod view;

#[derive(Default)]
pub(crate) struct Setup {
    editor: Option<Editor>,
    prepared: Option<MinutesContext>,
    configured: HashSet<u64>,
    pub(super) drafts: std::collections::HashMap<u64, (u64, usize, usize)>,
    custom: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Tab {
    Template,
    Reference,
    Knowledge,
    Skill,
}
impl Tab {
    fn kind(self) -> &'static str {
        match self {
            Self::Skill => "skill",
            Self::Knowledge => "knowledge",
            _ => "",
        }
    }
    fn label(self) -> &'static str {
        match self {
            Self::Template => "纪要模板",
            Self::Reference => "参考笔记",
            Self::Skill => "技能",
            Self::Knowledge => "知识库",
        }
    }
}

struct Editor {
    id: Option<u64>,
    saved_template: String,
    tab: Tab,
    template: Entity<TextareaState>,
    reference: Entity<TextareaState>,
    selected: Vec<Value>,
    catalog: Vec<MinutesEntry>,
    query: Entity<InputState>,
    _search: Subscription,
    preview: Option<usize>,
    loading: Option<Uuid>,
    error: String,
    reset: bool,
    applied: bool,
}
impl Setup {
    pub(crate) fn refresh(&mut self, db: &Store, jobs: &[Job]) -> Result<()> {
        self.configured = db.minutes_configured(jobs)?;
        self.drafts = db.minutes_progress()?;
        self.custom = db.minutes_default().is_ok_and(|v| !v.template.is_empty());
        if let Some(id) = self.editor.as_ref().and_then(|e| e.id)
            && !db.job(id)?.saved()
        {
            self.editor = None;
        }
        Ok(())
    }
    pub(crate) fn preparing(&self) -> bool {
        self.editor.as_ref().is_some_and(|e| e.id.is_none())
    }
    pub(crate) fn editing(&self) -> bool {
        self.editor.is_some()
    }
    pub(crate) fn cancel_import(&mut self) {
        if let Some(e) = self.editor.as_mut() {
            e.loading = None;
        }
    }
    pub(super) fn has_snapshot(&self, id: u64) -> bool {
        self.configured.contains(&id)
    }
}

impl Editor {
    fn new(
        id: Option<u64>,
        value: MinutesContext,
        w: &mut Window,
        cx: &mut Context<Workspace>,
    ) -> Self {
        let query = cx.new(|cx| InputState::new(w, cx).placeholder("搜索本机资料"));
        let search = cx.subscribe(&query, |_, _, event, cx| {
            if matches!(event, InputEvent::Change) {
                cx.notify()
            }
        });
        let template = cx.new(|cx| {
            TextareaState::new(w, cx)
                .auto_grow(4, 9)
                .placeholder("留空使用默认格式，或每行输入一个 Markdown 标题，例如 ## 决议")
        });
        let reference = cx.new(|cx| {
            TextareaState::new(w, cx)
                .auto_grow(4, 9)
                .placeholder("输入议程、术语、人名或会前笔记")
        });
        template.update(cx, |v, cx| v.set_value(value.template.clone(), w, cx));
        reference.update(cx, |v, cx| v.set_value(value.reference.clone(), w, cx));
        Self {
            id,
            saved_template: value.template.clone(),
            tab: Tab::Template,
            template,
            reference,
            query,
            _search: search,
            selected: value.selected.clone(),
            catalog: vec![],
            preview: None,
            loading: None,
            error: String::new(),
            reset: false,
            applied: false,
        }
    }

    fn snapshot(&self, cx: &App) -> MinutesContext {
        MinutesContext {
            template: self.template.read(cx).value().trim().into(),
            reference: self.reference.read(cx).value().trim().into(),
            selected: self.selected.clone(),
        }
    }

    fn add(&mut self, item: Value) -> Result<()> {
        if self.selected.contains(&item) {
            return Err("这份资料已经添加。".into());
        }
        let mut test = MinutesContext {
            selected: self.selected.clone(),
            ..Default::default()
        };
        test.selected.push(item.clone());
        test.validate()?;
        self.preview = Some(self.selected.len());
        self.selected.push(item);
        Ok(())
    }
}

fn has_material(v: &MinutesContext) -> bool {
    !v.reference.is_empty() || !v.selected.is_empty()
}

pub(crate) fn disclosure(id: u64, src: &MinutesSource) -> String {
    let v = &src.context;
    let total = src.count;
    let checked = src.checked();
    let mut details = vec![if checked == total {
        format!("转写 #{id} 共 {total} 段。合并草稿不再请求模型。")
    } else if checked > 0 {
        let next = checked + 1;
        let range = if next == total {
            format!("第 {total} 段")
        } else {
            format!("第 {next} 至 {total} 段")
        };
        format!(
            "转写 #{id} 已核验 {checked}/{total} 段。只补缺失段将发送{range}的署名和原文，未完成段此前可能已发送。"
        )
    } else {
        format!("转写 #{id} 将分 {total} 段发送，包含署名和原文。")
    }];
    if src.stale_draft() {
        details.push("转写、资料、接收方或草稿已变化。确认后将替换旧草稿，从第一段开始。".into());
    }
    if checked > 0 {
        details.push(format!(
            "「重新发送全部」会替换草稿并重发全部 {total} 段，可能重复计费。"
        ));
    }
    if !v.template.is_empty() {
        details.push(format!("自定义模板 {} 字", v.template.chars().count()));
    }
    if !v.reference.is_empty() {
        details.push(format!("参考笔记 {} 字", v.reference.chars().count()));
    }
    for tab in [Tab::Knowledge, Tab::Skill] {
        let selected = v
            .selected
            .iter()
            .filter(|v| v["kind"] == tab.kind())
            .map(|v| {
                format!(
                    "{}（{} 字）",
                    v["name"].as_str().unwrap_or_default(),
                    v["text"].as_str().unwrap_or_default().chars().count()
                )
            })
            .collect::<Vec<_>>();
        if !selected.is_empty() {
            details.push(format!("{} · {}", tab.label(), selected.join("、")));
        }
    }
    if has_material(v) || !v.template.is_empty() {
        details.push("每次发送都会附带以上资料。".into());
    }
    if total > 1 {
        details.push(
            "在本机保存已核验的分段草稿，中断后可继续。全部核验通过后再合并，不改动原转写。".into(),
        );
    }
    details.join("\n")
}

impl Workspace {
    pub(crate) fn minutes_material_allowed(
        &self,
        value: &MinutesContext,
        model: Option<&Model>,
    ) -> bool {
        let active = self.active_endpoint().ok();
        let contains_key = |s: &str| {
            model.is_some_and(|m| m.endpoint.mentions_credential(s))
                || active.as_ref().is_some_and(|e| e.mentions_credential(s))
                || (!self.secret.is_empty() && s.contains(self.secret.as_str()))
        };
        !contains_key(&value.template)
            && !contains_key(&value.reference)
            && !value.selected.iter().any(|item| {
                ["name", "text"]
                    .iter()
                    .any(|k| item[*k].as_str().is_some_and(contains_key))
            })
    }
    pub(crate) fn minutes_context_current(
        &self,
        id: u64,
        value: &MinutesContext,
        model: &Model,
    ) -> bool {
        !self.studio.minutes_setup.editing()
            && self.minutes_material_allowed(value, Some(model))
            && self.local.as_ref().is_some_and(|db| {
                db.minutes_context(id)
                    .is_ok_and(|current| &current == value)
            })
    }
    fn can_change_minutes(&self) -> bool {
        self.page == Page::Meetings
            && !self.studio.quitting
            && !self.studio.migration.busy()
            && !self.studio.model_pending()
            && self.local.is_some()
    }
    pub(super) fn edit_minutes(&mut self, id: Option<u64>, w: &mut Window, cx: &mut Context<Self>) {
        if !self.can_change_minutes() || self.studio.minutes_setup.editing() {
            return;
        }
        let Some(db) = &self.local else { return };
        let state = &mut self.studio.minutes_setup;
        let current = match id {
            Some(id) => db.minutes_context(id),
            None => db.minutes_default().map(|mut value| {
                if let Some(prepared) = &state.prepared {
                    value.reference.clone_from(&prepared.reference);
                    value.selected.clone_from(&prepared.selected);
                }
                value
            }),
        };
        let (value, error) = match current {
            Ok(v) => (v, String::new()),
            Err(_) => (
                MinutesContext::default(),
                "上次的纪要资料无法读取。重新保存会替换原设置。".to_owned(),
            ),
        };
        let mut editor = Editor::new(id, value, w, cx);
        editor.error = error;
        state.editor = Some(editor);
        if id.is_none() {
            self.studio.meeting_scroll.set_offset(Default::default());
        }
        self.notice.clear();
        cx.notify()
    }

    fn minutes_tab(&mut self, tab: Tab, w: &mut Window, cx: &mut Context<Self>) {
        if !self.can_change_minutes() {
            return;
        }
        let Some(e) = &mut self.studio.minutes_setup.editor else {
            return;
        };
        if e.loading.is_some() {
            return;
        }
        e.tab = tab;
        e.preview = None;
        e.error.clear();
        e.reset = false;
        if !tab.kind().is_empty() {
            e.query.update(cx, |v, cx| v.set_value("", w, cx));
            e.catalog.clear();
            if let Some(db) = &self.local {
                match db.minutes_catalog() {
                    Ok(items) => e.catalog = items,
                    Err(err) => e.error = err,
                }
            }
        }
        cx.notify();
    }

    fn add_minutes_entry(&mut self, entry: &MinutesEntry, cx: &mut Context<Self>) {
        if !self.can_change_minutes() {
            return;
        }
        let (Some(e), Some(db)) = (&mut self.studio.minutes_setup.editor, &self.local) else {
            return;
        };
        if e.tab.kind() != entry.kind || !e.catalog.contains(entry) || e.loading.is_some() {
            return;
        }
        e.error = db
            .minutes_material_with_taints(entry)
            .and_then(|(item, _)| e.add(item))
            .err()
            .unwrap_or_default();
        cx.notify();
    }

    fn minutes_file(&mut self, cx: &mut Context<Self>) {
        if !self.can_change_minutes() {
            return;
        }
        let Some(e) = &mut self.studio.minutes_setup.editor else {
            return;
        };
        if e.loading.is_some() {
            return;
        }
        let Some(db) = self
            .local
            .as_ref()
            .and_then(|db| db.directory().ok())
            .map(Path::to_owned)
        else {
            e.error = "无法核对本机数据目录。".into();
            cx.notify();
            return;
        };
        let selection = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some(format!("添加{}文件", e.tab.label()).into()),
        });
        let ticket = Uuid::new_v4();
        e.loading = Some(ticket);
        e.error.clear();
        let view = self.studio.meeting_context;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = match selection.await {
                Ok(Ok(Some(mut files))) if files.len() == 1 => {
                    let path = files.remove(0);
                    let valid = this
                        .read_with(cx, |s, _| {
                            s.studio.meeting_context == view
                                && s.studio
                                    .minutes_setup
                                    .editor
                                    .as_ref()
                                    .is_some_and(|e| e.loading == Some(ticket))
                        })
                        .unwrap_or(false);
                    if !valid {
                        return;
                    }
                    cx.background_executor()
                        .spawn(async move {
                            let name = path
                                .file_name()
                                .and_then(|v| v.to_str())
                                .ok_or("文件名不可用。")?
                                .to_owned();
                            let text = crate::host::read_minutes_file(&path, &db)?;
                            Ok(Some(json!({"name":name,"text":text})))
                        })
                        .await
                }
                Ok(Ok(_)) => Ok(None),
                _ => Err("无法读取所选文件。".to_string()),
            };
            let _ = this.update(cx, |s, cx| {
                let active = s.studio.meeting_context == view && s.can_change_minutes();
                let Some(e) = &mut s.studio.minutes_setup.editor else {
                    return;
                };
                if e.loading != Some(ticket) {
                    return;
                }
                e.loading = None;
                if active {
                    e.error = match result {
                        Ok(Some(mut item)) => {
                            item["kind"] = json!(e.tab.kind());
                            e.add(item).err().unwrap_or_default()
                        }
                        Ok(None) => String::new(),
                        Err(err) => err,
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn apply_prepared(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if !self.can_change_minutes() {
            return;
        }
        let setup = &mut self.studio.minutes_setup;
        let (Some(e), Some(p)) = (&mut setup.editor, &setup.prepared) else {
            return;
        };
        if e.id.is_none() || e.loading.is_some() || e.applied {
            return;
        }
        let mut next = e.snapshot(cx);
        if !p.reference.is_empty() && next.reference != p.reference {
            if !next.reference.is_empty() {
                next.reference.push_str("\n\n");
            }
            next.reference.push_str(&p.reference);
        }
        for item in &p.selected {
            if !next.selected.contains(item) {
                next.selected.push(item.clone());
            }
        }
        if let Err(err) = next.validate() {
            e.error = err;
        } else {
            e.applied = true;
            e.selected = next.selected.clone();
            e.reference
                .update(cx, |v, cx| v.set_value(next.reference.clone(), w, cx));
            e.preview = None;
            e.error.clear();
            e.reset = false;
            let tab = if !next.reference.is_empty() {
                Tab::Reference
            } else if next.selected.iter().any(|v| v["kind"] == "knowledge") {
                Tab::Knowledge
            } else {
                Tab::Skill
            };
            self.minutes_tab(tab, w, cx);
        }
        cx.notify();
    }

    // Each button commits exactly one scope. Leave the editor open when
    // the other scope has uncommitted edits, including an explicit removal.
    fn save_preparation(&mut self, temporary: bool, cx: &mut Context<Self>) {
        if !self.can_change_minutes() {
            return;
        }
        let Some(e) = self.studio.minutes_setup.editor.as_ref() else {
            return;
        };
        if e.id.is_some() || e.loading.is_some() {
            return;
        }
        let mut value = e.snapshot(cx);
        let template_changed = value.template != e.saved_template;
        let template = std::mem::take(&mut value.template);
        let materials = has_material(&value).then_some(value);
        let materials_changed = materials != self.studio.minutes_setup.prepared;
        let scope = if temporary {
            materials.clone().unwrap_or_default()
        } else {
            MinutesContext {
                template,
                ..Default::default()
            }
        };
        let allowed = self.minutes_material_allowed(&scope, None);
        let state = &mut self.studio.minutes_setup;
        let (Some(editor), Some(db)) = (&mut state.editor, &self.local) else {
            return;
        };
        let saved = if !allowed {
            Err("纪要资料含有连接凭证，请先移除。未保存。".to_string())
        } else {
            scope.validate().and_then(|_| {
                if temporary {
                    Ok(())
                } else {
                    db.set_minutes_template(&scope.template)
                }
            })
        };
        if let Err(error) = saved {
            editor.error = error;
            cx.notify();
            return;
        }
        let (summary, remaining) = if temporary {
            state.prepared = materials;
            (
                if state.prepared.is_some() {
                    "会前资料临时保留到退出，尚未带入会议。"
                } else {
                    "没有待带入的临时资料。"
                },
                template_changed.then_some("模板尚未保存。"),
            )
        } else {
            state.custom = !scope.template.is_empty();
            editor.saved_template = scope.template;
            (
                "已保存通用模板。",
                materials_changed.then_some("笔记和附件的更改尚未保留。"),
            )
        };
        if let Some(hint) = remaining {
            editor.error = format!("{summary}{hint}");
        } else {
            self.notice = summary.into();
            state.editor = None;
        }
        cx.notify();
    }

    fn save_minutes_setup(
        &mut self,
        reset: bool,
        generate: bool,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.can_change_minutes() {
            return;
        }
        let Some(editor) = self.studio.minutes_setup.editor.as_ref() else {
            return;
        };
        let Some(id) = editor.id else { return };
        if editor.loading.is_some() {
            return;
        }
        let value = editor.snapshot(cx);
        let allowed = reset || self.minutes_material_allowed(&value, None);
        let state = &mut self.studio.minutes_setup;
        let (Some(e), Some(db)) = (&mut state.editor, &self.local) else {
            return;
        };
        if !allowed {
            e.error = "纪要资料含有连接凭证，请先移除。未保存。".into();
            cx.notify();
            return;
        }
        if reset && !e.reset {
            e.reset = true;
            cx.notify();
            return;
        }
        let applied = e.applied;
        let saved = if reset {
            db.save_minutes_context(id, None)
        } else {
            value
                .validate()
                .and_then(|_| db.save_minutes_context(id, Some(&value)))
        };
        if let Err(err) = saved {
            e.error = err;
            cx.notify();
            return;
        }
        state.editor = None;
        if reset {
            state.configured.remove(&id);
        } else {
            state.configured.insert(id);
            if applied {
                state.prepared = None;
            }
        }
        self.notice = format!("已更新转写 #{id} 的纪要设置。");
        cx.notify();
        if generate && !self.studio.runtime.busy(Service::Meeting) && !self.host.meetings.busy() {
            self.ask_model(Some(id), w, cx);
        }
    }
}
