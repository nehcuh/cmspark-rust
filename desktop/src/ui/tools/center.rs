//! Catalog, local discovery and installed resources share a single detail view.
//! Switching tabs or leaving Resources revokes the pending snapshot.
use super::*;
use crate::{
    execution::profile::{self, Profile, Target},
    hub::{self, Entry, Hub, Kind, Tab},
};
use std::sync::atomic::{AtomicBool, Ordering};
use uuid::Uuid;

impl Workspace {
    pub(super) fn open_hub(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if self.page != Page::Resources || self.local.is_none() || self.studio.quitting {
            return;
        }
        if self.studio.tools.hub.is_some() {
            return;
        }
        if !self.studio.tools.plugin_idle()
            || self.studio.runtime.busy(Service::Tools)
            || self.held_agent().is_some()
        {
            self.notice = "请先结束当前工具操作或关闭连接编辑器。".into();
            cx.notify();
            return;
        }
        self.studio.cancel_approvals();
        self.notice.clear();
        let query = cx.new(|cx| InputState::new(w, cx).placeholder("搜索名称、功能或来源"));
        let sub = cx.subscribe(&query, |s, _, e, cx| {
            if matches!(e, InputEvent::Change) {
                if let Some(h) = s.studio.tools.hub.as_mut() {
                    h.revision = Uuid::new_v4();
                }
                cx.notify();
            }
        });
        self.studio.tools.hub = Some(Hub::new(query, sub));
        cx.notify()
    }

    fn switch_hub(&mut self, tab: Tab, w: &mut Window, cx: &mut Context<Self>) {
        let Some(h) = &mut self.studio.tools.hub else {
            return;
        };
        h.stop();
        h.review = None;
        h.tab = tab;
        h.filter = None;
        h.message.clear();
        h.query.update(cx, |i, cx| i.set_value("", w, cx));
        if tab == Tab::Local && h.found.is_none() {
            self.fetch_hub(cx)
        }
        cx.notify();
    }

    fn fetch_hub(&mut self, cx: &mut Context<Self>) {
        let Some(h) = &mut self.studio.tools.hub else {
            return;
        };
        let tab = h.tab;
        if self.page != Page::Resources
            || self.studio.quitting
            || h.review.is_some()
            || tab == Tab::Installed
            || h.pending.is_some()
        {
            return;
        }
        h.stop();
        let flag = Arc::new(AtomicBool::new(false));
        h.pending = Some(flag.clone());
        h.message.clear();
        let cancel = flag.clone();
        let work = cx.background_spawn(async move { hub::fetch(tab, &cancel) });
        cx.spawn(async move |this, cx| {
            let response = work.await;
            let _ = this.update(cx, |s, cx| {
                let Some(h) = &mut s.studio.tools.hub else {
                    return;
                };
                if flag.load(Ordering::Acquire)
                    || !h.pending.as_ref().is_some_and(|p| Arc::ptr_eq(p, &flag))
                    || h.tab != tab
                {
                    return;
                }
                h.pending = None;
                h.revision = Uuid::new_v4();
                match response {
                    Ok(list) if tab == Tab::Local => {
                        h.message = format!("发现 {} 项。只读查看，尚未导入。", list.len());
                        h.found = Some(list);
                    }
                    Ok(list) => {
                        h.message = format!("已更新 {} 项推荐。", list.len());
                        h.featured = list;
                    }
                    Err(e) => h.message = e,
                }
                cx.notify()
            });
        })
        .detach();
        cx.notify();
    }

    fn hub_action(
        &mut self,
        item: &Entry,
        revision: Uuid,
        detail: bool,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(h) = self.studio.tools.hub.as_ref() else {
            return;
        };
        if self.page != Page::Resources
            || self.studio.quitting
            || self.studio.migration.busy()
            || h.revision != revision
            || h.pending.is_some()
            || detail != h.review.is_some()
            || h.review.as_deref().is_some_and(|shown| shown != item)
        {
            return;
        }
        let result = self.commit_hub(item, detail, w, cx);
        if let Some(h) = &mut self.studio.tools.hub {
            h.revision = Uuid::new_v4();
            match result {
                Err(e) => h.message = e,
                Ok(status) => h.message = status,
            }
        }
        cx.notify()
    }

    fn commit_hub(
        &mut self,
        item: &Entry,
        detail: bool,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<String> {
        let db = self.local.as_ref().ok_or("工作区不可用。")?;
        let saved = hub::installed(db)?;
        if !matches!(item.kind, Kind::SavedMcp(_) | Kind::SavedSkill) && item.conflicts(&saved) {
            return Err("同名项目或相同服务已存在，未覆盖原配置。".into());
        }
        let h = self.studio.tools.hub.as_mut().ok_or("页面已关闭。")?;
        match &item.kind {
            Kind::Skill(_) | Kind::Mcp(Target::Program { .. }, _) if !detail => {
                h.program_review = if let Kind::Mcp(target, _) = &item.kind {
                    let (summary, binding) = target.review()?;
                    Some((summary, binding.ok_or("未能确认本机程序，请重新选择。")?))
                } else {
                    None
                };
                h.review = Some(Arc::new(item.clone()));
                Ok(String::new())
            }
            Kind::Skill(body) => {
                hub::save_skill(db, body)?;
                self.host.broadcast(db.panel_list(true)?);
                h.review = None;
                Ok(format!("已保存 {}，可在「已安装」中查看。", item.name))
            }
            Kind::SavedSkill => {
                let current = db.approved_skill(&item.name)?;
                let body = current["content"].as_str().ok_or("读取技能失败。")?;
                if !detail {
                    let mut preview = item.clone();
                    preview.description = body.to_owned();
                    h.review = Some(Arc::new(preview));
                    return Ok(String::new());
                }
                if body != item.description {
                    return Err("技能已变化，请返回并重新查看。".into());
                }
                if self.busy() || self.archived || self.unread_draft {
                    return Err("请先打开可编辑的对话。".into());
                }
                let draft = self.input.read(cx).value();
                let next = format!(
                    "{}{}参考技能「{}」\n{}",
                    draft,
                    if draft.is_empty() { "" } else { "\n\n" },
                    item.name,
                    body
                );
                if next.len() > 32 * 1024 {
                    return Err("内容过长，请缩短草稿后再试。".into());
                }
                self.page(Page::Chat, w, cx);
                self.set_input(next, w, cx);
                self.draft_later(cx);
                Ok(String::new())
            }
            Kind::SavedMcp(entry) => {
                if !saved
                    .iter()
                    .any(|row| matches!(&row.kind,Kind::SavedMcp(p) if p==entry))
                {
                    return Err("连接已变化，请重新选择。".into());
                }
                self.load_profiles();
                self.studio.tools.show = true;
                self.studio.tools.select(Some(entry.clone()), w, cx);
                Ok(String::new())
            }
            Kind::Mcp(target, false) => {
                let p = Profile::new(&item.name, target.clone(), false, "", "")?;
                p.check_review(h.program_review.as_ref().map(|(_, id)| id.as_str()))?;
                profile::change(db, &p, false)?;
                h.review = None;
                h.program_review = None;
                self.load_profiles();
                Ok(format!(
                    "已添加 {}。连接保存在本机，运行前仍需批准。",
                    item.name
                ))
            }
            Kind::Mcp(target, true) => {
                let Target::HttpsOrLoopback { url } = target else {
                    return Err("请从程序与工具页面手动配置。".into());
                };
                target.review()?;
                if !url.starts_with("https://") {
                    return Err("凭据仅可用于 HTTPS 服务。".into());
                }
                self.load_profiles();
                let tools = &mut self.studio.tools;
                tools.select(None, w, cx);
                tools.show = true;
                tools.mode = Mode::List;
                tools.http = true;
                tools
                    .endpoint
                    .update(cx, |i, cx| i.set_value(url.clone(), w, cx));
                self.edit_profile(w, cx);
                self.hub_profile_name(&item.name, w, cx);
                Ok(String::new())
            }
            Kind::Restricted(_) => {
                self.load_profiles();
                let tools = &mut self.studio.tools;
                tools.select(None, w, cx);
                tools.show = true;
                tools.mode = Mode::List;
                tools.http = false;
                tools.program = None;
                tools.directory = None;
                tools.arguments.update(cx, |i, cx| i.set_value("", w, cx));
                self.notice = "请自行选择 MCP 程序与工作目录。未导入原有参数或密钥。".into();
                Ok(String::new())
            }
        }
    }

    pub(in crate::ui) fn hub_view(&self, cx: &Context<Self>) -> Div {
        let Some(h) = self.studio.tools.hub.as_ref() else {
            return div();
        };
        let mut view = v_flex()
            .gap_3()
            .w_full()
            .child(
                h_flex().flex_wrap().gap_1().children(
                    [
                        (Tab::Discover, "发现"),
                        (Tab::Local, "本机已有"),
                        (Tab::Installed, "已安装"),
                    ]
                    .into_iter()
                    .enumerate()
                    .map(|(i, (tab, text))| {
                        Button::new(("hub-tab", i))
                            .small()
                            .label(text)
                            .when_else(h.tab == tab, |b| b.primary(), |b| b.ghost())
                            .on_click(cx.listener(move |s, _, w, cx| s.switch_hub(tab, w, cx)))
                    }),
                ),
            )
            .when(!h.message.is_empty(), |v| {
                v.child(muted(h.message.clone(), cx))
            });
        let rev = h.revision;
        if let Some(entry) = h.review.clone() {
            let (body, warning, action) = match &entry.kind {
                Kind::SavedSkill => (
                    entry.description.clone(),
                    "加入对话草稿后可编辑，点击发送前不会提交给模型。",
                    "加入草稿",
                ),
                Kind::Skill(text) => (
                    text.clone(),
                    "仅保存下方文本。配对面板可以查看和选用，不自动激活或执行脚本。",
                    "安装技能",
                ),
                Kind::Mcp(_, _) => {
                    let Some((summary, _)) = &h.program_review else {
                        return view.child(muted("程序或路径已变化，请重新扫描。", cx));
                    };
                    (
                        summary.clone(),
                        "只保存本机连接。不会启动程序或导入环境变量。",
                        "保存连接",
                    )
                }
                _ => return view,
            };
            return view.child(
                studio::box_view(cx)
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(entry.name.clone()),
                    )
                    .child(muted(warning, cx))
                    .child(
                        div()
                            .id("hub-preview")
                            .max_h(px(260.))
                            .overflow_y_scroll()
                            .text_sm()
                            .child(body),
                    )
                    .child(
                        h_flex()
                            .gap_2()
                            .child(Button::new("hub-back").small().label("返回").on_click(
                                cx.listener(|s, _, _, cx| {
                                    if let Some(h) = &mut s.studio.tools.hub {
                                        h.review = None;
                                        h.stop();
                                        h.message.clear()
                                    }
                                    cx.notify();
                                }),
                            ))
                            .child(
                                Button::new("hub-install")
                                    .small()
                                    .primary()
                                    .label(action)
                                    .on_click(cx.listener(move |s, _, w, cx| {
                                        s.hub_action(&entry, rev, true, w, cx)
                                    })),
                            ),
                    ),
            );
        }
        let saved = match self
            .local
            .as_ref()
            .ok_or_else(|| "工作区不可用。".to_owned())
            .and_then(hub::installed)
        {
            Ok(v) => v,
            Err(_) => return view.child(muted("无法读取已安装的内容。", cx)),
        };
        let (title, sub, rows) = match h.tab {
            Tab::Discover => (
                "推荐工具与技能",
                "推荐随应用提供，点更新才访问 GitHub。添加连接不会运行程序或访问 MCP 服务。",
                &h.featured,
            ),
            Tab::Local => (
                "从其他助手复用",
                "只读检查 Claude Code、Codex 等个人目录。过大的配置、脚本和敏感内容可能被跳过。不会复制密钥或修改原文件。",
                h.found.as_ref().unwrap_or(&h.featured),
            ),
            Tab::Installed => (
                "我的工具与技能",
                "工具连接由你批准后运行。技能可先查看正文，再加入对话草稿。",
                &saved,
            ),
        };
        let loading = h.pending.is_some();
        view = view
            .child(
                h_flex()
                    .gap_2()
                    .justify_between()
                    .flex_wrap()
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_size(px(18.))
                            .child(title),
                    )
                    .when(h.tab != Tab::Installed, |row| {
                        row.child(
                            Button::new("hub-refresh")
                                .small()
                                .disabled(loading)
                                .label(if loading {
                                    "读取中…"
                                } else if h.tab == Tab::Local {
                                    "重新发现"
                                } else {
                                    "更新目录"
                                })
                                .on_click(cx.listener(|s, _, _, cx| s.fetch_hub(cx))),
                        )
                    }),
            )
            .child(muted(sub, cx))
            .child(Input::new(&h.query).aria_label("搜索工具与技能"))
            .child(
                h_flex().gap_1().children(
                    [(None, "全部"), (Some(false), "MCP"), (Some(true), "Skill")]
                        .into_iter()
                        .enumerate()
                        .map(|(idx, (filter, title))| {
                            Button::new(("hub-filter", idx))
                                .small()
                                .label(title)
                                .when_else(filter == h.filter, |b| b.primary(), |b| b.ghost())
                                .on_click(cx.listener(move |s, _, _, cx| {
                                    if let Some(h) = &mut s.studio.tools.hub {
                                        h.filter = filter;
                                        h.revision = Uuid::new_v4();
                                        cx.notify();
                                    }
                                }))
                        }),
                ),
            );
        if h.tab == Tab::Local && h.found.is_none() {
            return view;
        }
        let query = h.query.read(cx).value().trim().to_lowercase();
        let mut count = 0;
        for (i, entry) in rows.iter().enumerate() {
            if h.filter.is_some_and(|f| f != entry.is_skill())
                || ![
                    entry.name.as_str(),
                    entry.description.as_str(),
                    entry.source,
                ]
                .iter()
                .any(|v| v.to_lowercase().contains(&query))
            {
                continue;
            }
            count += 1;
            let added = h.tab != Tab::Installed && entry.conflicts(&saved);
            let action = if added {
                "已存在"
            } else {
                match &entry.kind {
                    Kind::Skill(_) => "查看并安装",
                    Kind::Mcp(_, true) => "填写密钥",
                    Kind::Mcp(Target::Program { .. }, _) => "核对程序",
                    Kind::Mcp(_, _) => "添加连接",
                    Kind::SavedMcp(_) => "管理",
                    Kind::SavedSkill => "查看",
                    Kind::Restricted(_) => "手动配置",
                }
            };
            let item = entry.clone();
            view = view.child(
                studio::box_view(cx)
                    .gap_2()
                    .child(
                        h_flex()
                            .gap_2()
                            .child(badge(
                                if entry.is_skill() {
                                    "book-open"
                                } else {
                                    "plug"
                                },
                                if entry.is_skill() { 0x725ac4 } else { 0x208477 },
                                cx,
                            ))
                            .child(
                                v_flex()
                                    .flex_1()
                                    .min_w_0()
                                    .child(
                                        div()
                                            .truncate()
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .child(entry.name.clone()),
                                    )
                                    .child(muted(
                                        format!(
                                            "{} · {}",
                                            if entry.is_skill() { "Skill" } else { "MCP" },
                                            entry.source
                                        ),
                                        cx,
                                    )),
                            )
                            .child(
                                Button::new(("hub-action", i))
                                    .small()
                                    .label(action)
                                    .disabled(loading || added)
                                    .on_click(cx.listener(move |s, _, w, cx| {
                                        s.hub_action(&item, rev, false, w, cx)
                                    })),
                            ),
                    )
                    .when(!entry.description.is_empty(), |card| {
                        card.child(muted(entry.description.clone(), cx))
                    })
                    .when_some(
                        match &entry.kind {
                            Kind::Mcp(Target::HttpsOrLoopback { url }, _) => Some(url),
                            _ => None,
                        },
                        |card, url| card.child(div().text_xs().child(url.clone())),
                    ),
            );
        }
        view.when(count == 0, |v| v.child(muted("这里还没有匹配的项目。", cx)))
    }
}

#[cfg(test)]
mod tests {
    use crate::{
        Page,
        execution::profile,
        hub::{self, Kind, Tab},
        tests::fixture,
    };
    use gpui_kit::{AppContext, TestAppContext, test::TestWindowExt};

    #[gpui_kit::test]
    fn leaving_center_revokes_pending_read_and_unlocks_both_resources_tabs(
        cx: &mut TestAppContext,
    ) {
        use std::sync::{
            Arc,
            atomic::{AtomicBool, Ordering},
        };
        let (win, app) = fixture(cx, false);
        cx.update_window(win, |_, w, cx| {
            app.update(cx, |s, cx| s.page(Page::Resources, w, cx));
            for i in [0usize, 1] {
                w.render_frame(cx);
                w.click("capability-center", cx);
                let pending = Arc::new(AtomicBool::new(false));
                app.update(cx, |s, cx| {
                    s.studio.tools.hub.as_mut().unwrap().pending = Some(pending.clone());
                    cx.notify();
                });
                w.render_frame(cx);
                w.click(("resource-section", i), cx);
                w.render_frame(cx);
                let t = &app.read(cx).studio.tools;
                assert!(t.hub.is_none() && pending.load(Ordering::Acquire));
                assert_eq!(t.show, i == 1);
                assert!(w.try_find(("hub-tab", 0usize)).is_none());
            }
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn program_review_is_pinned_until_explicit_confirmation(cx: &mut TestAppContext) {
        use std::{fs, sync::Arc};
        let tmp = crate::execution::fixture_project();
        let root = tmp.path().canonicalize().unwrap();
        let exe = root.join(format!("demo-mcp{}", std::env::consts::EXE_SUFFIX));
        let create = |bytes: &[u8]| {
            fs::write(&exe, bytes).unwrap();
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                fs::set_permissions(&exe, fs::Permissions::from_mode(0o700)).unwrap();
            }
        };
        create(b"inert fixture");
        let item = Arc::new(hub::Entry {
            source: "Codex",
            name: "demo".into(),
            description: "".into(),
            kind: Kind::Mcp(
                profile::Target::Program {
                    agent: false,
                    program: exe.clone(),
                    root: root.clone(),
                    args: "[]".into(),
                },
                false,
            ),
        });
        let (win, app) = fixture(cx, false);
        cx.update_window(win, |_, w, cx| {
            app.update(cx, |s, cx| {
                s.page(Page::Resources, w, cx);
                s.open_hub(w, cx);
                s.studio.tools.hub.as_mut().unwrap().featured = vec![item];
                cx.notify();
            });
            w.render_frame(cx);
            w.click(("hub-action", 0usize), cx);
            w.render_frame(cx);
            let old = app
                .read(cx)
                .studio
                .tools
                .hub
                .as_ref()
                .unwrap()
                .program_review
                .clone()
                .unwrap();
            fs::rename(&exe, root.join("original")).unwrap();
            create(b"different file after review");
            w.render_frame(cx);
            assert_eq!(
                old,
                app.read(cx)
                    .studio
                    .tools
                    .hub
                    .as_ref()
                    .unwrap()
                    .program_review
                    .clone()
                    .unwrap()
            );
            w.click("hub-install", cx);
            w.render_frame(cx);
            assert!(
                profile::list(app.read(cx).local.as_ref().unwrap())
                    .unwrap()
                    .is_empty()
            );
            assert!(
                !app.read(cx)
                    .studio
                    .tools
                    .hub
                    .as_ref()
                    .unwrap()
                    .message
                    .is_empty()
            );
            w.click("hub-back", cx);
            w.render_frame(cx);
            w.click(("hub-action", 0usize), cx);
            w.render_frame(cx);
            w.click("hub-install", cx);
            let s = app.read(cx);
            let rows = profile::list(s.local.as_ref().unwrap()).unwrap();
            assert_eq!(rows.len(), 1);
            assert!(!rows[0].shared && !rows[0].authenticated());
            assert!(s.studio.tools.pending.is_none());
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn recommended_connections_are_private_and_never_auto_run(cx: &mut TestAppContext) {
        let (win, app) = fixture(cx, false);
        cx.update_window(win, |_, w, cx| {
            app.update(cx, |s, cx| s.page(Page::Resources, w, cx));
            w.render_frame(cx);
            w.click("capability-center", cx);
            w.render_frame(cx);
            let h = app.read(cx).studio.tools.hub.as_ref().unwrap();
            assert!(h.pending.is_none() && h.found.is_none());
            let index = h
                .featured
                .iter()
                .position(|entry| matches!(entry.kind, Kind::Mcp(_, false)))
                .unwrap();
            let old = h.featured[index].clone();
            let rev = h.revision;
            assert!(w.find(("hub-action", index)).visible());
            w.click(("hub-action", index), cx);
            w.render_frame(cx);
            let s = app.read(cx);
            let db = s.local.as_ref().unwrap();
            let rows = profile::list(db).unwrap();
            assert_eq!(rows.len(), 1);
            assert!(!rows[0].shared && !rows[0].authenticated() && rows[0].http());
            assert!(s.studio.tools.pending.is_none());
            assert!(w.find(("hub-action", index)).disabled().unwrap());
            app.update(cx, |s, cx| {
                s.hub_action(&old, rev, false, w, cx);
                assert_eq!(profile::list(s.local.as_ref().unwrap()).unwrap().len(), 1);
            });
            w.click(("hub-tab", 2usize), cx);
            w.render_frame(cx);
            assert!(w.find(("hub-action", 0usize)).visible());
            w.click(("hub-action", 0usize), cx);
            assert!(app.read(cx).studio.tools.hub.is_none());
            assert!(app.read(cx).studio.tools.pending.is_none());
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn skill_install_requires_the_displayed_review_and_preserves_a_draft(cx: &mut TestAppContext) {
        let (win, app) = fixture(cx, false);
        cx.update_window(win, |_, w, cx| {
            app.update(cx, |s, cx| {
                s.set_input("草稿正文".into(), w, cx);
                s.page(Page::Resources, w, cx);
                s.open_hub(w, cx);
                let h = s.studio.tools.hub.as_ref().unwrap();
                let entry = h.featured.iter().find(|e| e.is_skill()).unwrap().clone();
                let old = h.revision;
                s.hub_action(&entry, old, true, w, cx);
                s.hub_action(&entry, old, false, w, cx);
                assert!(
                    hub::installed(s.local.as_ref().unwrap())
                        .unwrap()
                        .is_empty()
                );
                assert!(s.studio.tools.hub.as_ref().unwrap().review.is_some());
                s.hub_action(&entry, old, true, w, cx);
                assert!(
                    hub::installed(s.local.as_ref().unwrap())
                        .unwrap()
                        .is_empty()
                );
                let rev = s.studio.tools.hub.as_ref().unwrap().revision;
                s.hub_action(&entry, rev, true, w, cx);
                let installed = hub::installed(s.local.as_ref().unwrap()).unwrap();
                assert_eq!(
                    installed.len(),
                    1,
                    "{}",
                    s.studio.tools.hub.as_ref().unwrap().message
                );
                assert_eq!(installed[0].name, entry.name);
                assert_eq!(s.input.read(cx).value().as_ref(), "草稿正文");
                s.switch_hub(Tab::Installed, w, cx);
                let rev = s.studio.tools.hub.as_ref().unwrap().revision;
                s.hub_action(&installed[0], rev, false, w, cx);
                let h = s.studio.tools.hub.as_ref().unwrap();
                let text = h.review.clone().unwrap();
                s.hub_action(&text, h.revision, true, w, cx);
                assert!(s.page == Page::Chat && s.studio.tools.hub.is_none());
                assert!(s.input.read(cx).value().starts_with("草稿正文\n\n参考技能"));
                assert_eq!(s.count(), 0);
            });
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn protected_server_opens_a_blank_secret_editor_without_writing(cx: &mut TestAppContext) {
        let (win, app) = fixture(cx, false);
        cx.update_window(win, |_, w, cx| {
            app.update(cx, |s, cx| {
                s.page(Page::Resources, w, cx);
                s.open_hub(w, cx);
                let h = s.studio.tools.hub.as_ref().unwrap();
                let item = h
                    .featured
                    .iter()
                    .find(|item| matches!(&item.kind, Kind::Mcp(_, true)))
                    .unwrap()
                    .clone();
                s.hub_action(&item, h.revision, false, w, cx);
                assert!(s.studio.tools.hub.is_none());
                assert!(profile::list(s.local.as_ref().unwrap()).unwrap().is_empty());
            });
            w.render_frame(cx);
            w.click("profile-save", cx);
            assert!(app.read(cx).notice.contains("凭据"));
            assert!(
                profile::list(app.read(cx).local.as_ref().unwrap())
                    .unwrap()
                    .is_empty()
            );
        })
        .unwrap();
    }
}
