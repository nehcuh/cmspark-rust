//! Catalog, local discovery and installed resources share a single detail view.
//! Switching tabs or leaving Resources revokes the pending snapshot.
use super::*;
use crate::{
    execution::profile::{self, Profile, Target},
    hub::{self, Entry, Hub, Kind, Tab},
};
use std::sync::atomic::Ordering;
use uuid::Uuid;
mod market;

fn subtitle(entry: &Entry) -> String {
    let note = match &entry.kind {
        Kind::Mcp(Target::HttpsOrLoopback { .. }, false) => "免密钥",
        Kind::Mcp(Target::HttpsOrLoopback { .. }, true) => "需要密钥",
        Kind::Mcp(Target::Program { .. }, _) => "本机程序",
        Kind::SavedMcp(p) => {
            let service = if p.http() {
                "HTTP 服务"
            } else {
                "本机程序"
            };
            let auth = if p.authenticated() {
                "系统凭据"
            } else {
                "免密钥"
            };
            return format!("{service} · {auth}");
        }
        _ => return entry.source.to_owned(),
    };
    format!("{} · {note}", entry.source)
}

impl Entry {
    pub(crate) fn preview_skill(&self, db: &Store) -> Result<String> {
        if !matches!(self.kind, Kind::SavedSkill) {
            return Err("请先选择已安装的技能。".into());
        }
        db.approved_skill(&self.name)?["content"]
            .as_str()
            .map(str::to_owned)
            .ok_or_else(|| "读取技能失败。".into())
    }

    /// Both editors append only the exact text explicitly reviewed.
    pub(crate) fn append_skill(&self, db: &Store, shown: &str, draft: &str) -> Result<String> {
        if self.preview_skill(db)? != shown {
            return Err("技能已变化，请返回并重新查看。".into());
        }
        let separator = if draft.is_empty() { "" } else { "\n\n" };
        let next = format!("{draft}{separator}参考技能「{}」\n{shown}", self.name);
        if next.len() > 32 * 1024 {
            return Err("内容过长，请缩短草稿后再试。".into());
        }
        Ok(next)
    }
}

impl Workspace {
    pub(super) fn open_hub(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if self.studio.tools.hub.is_none() {
            self.open_hub_kind(false, w, cx);
        }
    }

    pub(crate) fn open_hub_kind(&mut self, skill: bool, w: &mut Window, cx: &mut Context<Self>) {
        if self.page != Page::Resources || self.local.is_none() || self.studio.quitting {
            return;
        }
        if self
            .studio
            .tools
            .hub
            .as_ref()
            .is_some_and(|h| h.skill == skill)
        {
            return;
        }
        if !self.can_switch_tool_mode() {
            self.notice = "请先结束当前工具操作或关闭连接编辑器。".into();
            cx.notify();
            return;
        }
        self.studio.cancel_approvals();
        self.notice.clear();
        let query = cx.new(|cx| {
            InputState::new(w, cx).placeholder(if skill {
                "搜索技能名称、用途或来源"
            } else {
                "筛选本页 MCP，按名称、用途或来源"
            })
        });
        let sub = cx.subscribe(&query, |s, _, e, cx| {
            if matches!(e, InputEvent::Change) {
                if let Some(h) = s.studio.tools.hub.as_mut() {
                    h.revision = Uuid::new_v4();
                }
                cx.notify();
            }
        });
        let market = self.new_market(skill, w, cx);
        self.studio.tools.hub = Some(Hub::new(query, sub, skill, market));
        cx.notify()
    }

    fn switch_hub(&mut self, tab: Tab, w: &mut Window, cx: &mut Context<Self>) {
        let Some(h) = &mut self.studio.tools.hub else {
            return;
        };
        h.stop();
        h.tab = tab;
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
            || matches!(tab, Tab::Installed | Tab::Market)
            || h.pending.is_some()
        {
            return;
        }
        let skill = h.skill;
        let flag = h.begin_read();
        let cancel = flag.clone();
        let work = cx.background_spawn(async move { hub::fetch(tab, skill, &cancel) });
        cx.spawn(async move |this, cx| {
            let response = work.await;
            let _ = this.update(cx, |s, cx| {
                let Some(h) = &mut s.studio.tools.hub else {
                    return;
                };
                if h.tab != tab || !h.finish_read(&flag) {
                    return;
                }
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

    fn hub_manual(&mut self, revision: Uuid, w: &mut Window, cx: &mut Context<Self>) {
        if !self.can_switch_tool_mode() {
            return;
        }
        let Some(h) = self.studio.tools.hub.as_mut() else {
            return;
        };
        if h.review.is_some() || h.pending.is_some() || h.revision != revision {
            return;
        }
        if !h.skill {
            self.open_tool_mode(Mode::List, w, cx);
            return;
        }
        let flag = h.begin_read();
        h.message = "请选择纯文本 SKILL.md，最大 32 KiB。确认前不会保存。".into();
        let pick = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("预览 SKILL.md".into()),
        });
        cx.spawn(async move |this, cx| {
            let selected = pick.await;
            if flag.load(Ordering::Acquire) {
                return;
            }
            let result = match selected {
                Ok(Ok(Some(paths))) if paths.len() == 1 => {
                    cx.background_executor()
                        .spawn(async move { hub::selected_skill(&paths[0]).map(Some) })
                        .await
                }
                Ok(Ok(None)) => Ok(None),
                _ => Err("未能读取所选文件。".to_owned()),
            };
            let _ = this.update(cx, |s, cx| {
                let Some(h) = &mut s.studio.tools.hub else {
                    return;
                };
                if !h.skill || !h.finish_read(&flag) {
                    return;
                }
                h.message.clear();
                match result {
                    Ok(Some(item)) => h.review = Some(Arc::new(item)),
                    Ok(None) => {}
                    Err(reason) => h.message = reason,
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
        if !self.can_switch_tool_mode()
            || h.revision != revision
            || h.skill != item.is_skill()
            || h.pending.is_some()
            || (h.tab == Tab::Market && !detail)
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
        let saved = hub::installed(db, item.is_skill())?;
        if !matches!(item.kind, Kind::SavedMcp(_) | Kind::SavedSkill) && item.conflicts(&saved) {
            return Err("同名项目或相同服务已存在，未覆盖原配置。".into());
        }
        let h = self.studio.tools.hub.as_mut().ok_or("页面已关闭。")?;
        match &item.kind {
            Kind::Mcp(Target::Program { agent: true, .. }, _) => {
                Err("请在 ACP 智能体中配置。".into())
            }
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
                if !detail {
                    let mut preview = item.clone();
                    preview.description = item.preview_skill(db)?;
                    h.review = Some(Arc::new(preview));
                    return Ok(String::new());
                }
                if self.busy() || self.archived || self.unread_draft {
                    return Err("请先打开可编辑的对话。".into());
                }
                let next =
                    item.append_skill(db, &item.description, &self.input.read(cx).value())?;
                let skill_taints = db.document_taints(true, &item.name)?;
                self.page(Page::Chat, w, cx);
                self.set_input(next, w, cx);
                self.mark_draft_taints(&skill_taints);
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
                    "已添加 {}。在「已安装」中使用，运行前仍需批准。",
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
                self.open_tool_mode(Mode::List, w, cx);
                if self.studio.tools.hub.is_none() {
                    self.notice = "请手动填写服务地址或选择本机程序。未导入原有参数或密钥。".into();
                }
                Ok(String::new())
            }
        }
    }

    pub(in crate::ui) fn hub_view(&self, cx: &Context<Self>) -> Div {
        let Some(h) = self.studio.tools.hub.as_ref() else {
            return div();
        };
        let rev = h.revision;
        let loading = h.pending.is_some();
        let mut view = v_flex()
            .gap_3()
            .w_full()
            .child(
                h_flex()
                    .w_full()
                    .justify_between()
                    .items_center()
                    .flex_wrap()
                    .gap_2()
                    .when_else(
                        self.studio.tool_settings,
                        |row| {
                            row.child(
                                h_flex()
                                    .gap_2()
                                    .child(
                                        icon(if h.skill { "book-open" } else { "plug" })
                                            .text_color(cx.theme().primary),
                                    )
                                    .child(
                                        div()
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_size(px(17.))
                                            .child(if h.skill {
                                                "管理技能"
                                            } else {
                                                "管理 MCP 连接"
                                            }),
                                    ),
                            )
                        },
                        |row| {
                            row.child(
                                h_flex().flex_wrap().gap_1().children(
                                    [
                                        (false, "MCP 连接", "plug"),
                                        (true, "Skill 技能", "book-open"),
                                    ]
                                    .into_iter()
                                    .enumerate()
                                    .map(
                                        |(i, (skill, title, glyph))| {
                                            Button::new(("hub-kind", i))
                                                .label(title)
                                                .icon(icon(glyph))
                                                .when_else(
                                                    h.skill == skill,
                                                    |b| b.primary(),
                                                    |b| b.ghost(),
                                                )
                                                .on_click(cx.listener(move |s, _, w, cx| {
                                                    s.open_hub_kind(skill, w, cx)
                                                }))
                                        },
                                    ),
                                ),
                            )
                        },
                    )
                    .when(h.review.is_none(), |row| {
                        row.child(
                            Button::new("hub-manual")
                                .small()
                                .icon(icon("plus"))
                                .label(if h.skill {
                                    "导入 SKILL.md"
                                } else {
                                    "手动添加 MCP"
                                })
                                .disabled(loading)
                                .on_click(cx.listener(move |s, _, w, cx| s.hub_manual(rev, w, cx))),
                        )
                    }),
            )
            .child(
                h_flex().flex_wrap().gap_1().children(
                    [
                        (Tab::Discover, "推荐"),
                        (Tab::Local, "本机已有"),
                        (Tab::Installed, "已安装"),
                        (Tab::Market, "在线商店"),
                    ]
                    .into_iter()
                    .enumerate()
                    .map(|(i, (tab, text))| {
                        Button::new(("hub-tab", i))
                            .small()
                            .label(text)
                            .when(h.tab != tab, |b| b.ghost())
                            .on_click(cx.listener(move |s, _, w, cx| s.switch_hub(tab, w, cx)))
                    }),
                ),
            )
            .when(!h.message.is_empty(), |v| {
                v.child(muted(h.message.clone(), cx))
            });
        if let Some(entry) = h.review.clone() {
            let (body, warning, action) = match &entry.kind {
                Kind::SavedSkill => (
                    entry.description.clone(),
                    "加入草稿后可编辑，发送前不会提交给模型。删除可前往 Chrome 侧栏的「技能」菜单。",
                    "加入草稿",
                ),
                Kind::Skill(text) => (
                    text.clone(),
                    "仅保存下方文本。配对面板可以查看和选用，不自动激活或执行脚本。",
                    "安装技能",
                ),
                Kind::Mcp(Target::HttpsOrLoopback { url }, false) if h.tab == Tab::Market => (
                    format!("服务地址\n{url}\n\n{}", entry.description),
                    "第三方服务未经验证。请核对域名和发布者，只保存本机匿名连接。使用前仍需批准，服务可能另需认证。",
                    "确认添加",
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
                            .child(format!("{} · {}", entry.name, entry.source)),
                    )
                    .when_some(h.market.origin.as_ref(), |card, text| {
                        card.child(muted(text.clone(), cx))
                    })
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
                                    .on_click(cx.listener(move |s, e: &ClickEvent, w, cx| {
                                        if e.click_count() == 1 {
                                            s.hub_action(&entry, rev, true, w, cx)
                                        }
                                    })),
                            ),
                    ),
            );
        }
        let saved = match self
            .local
            .as_ref()
            .ok_or_else(|| "工作区不可用。".to_owned())
            .and_then(|db| hub::installed(db, h.skill))
        {
            Ok(v) => v,
            Err(_) => return view.child(muted("无法读取已安装的内容。", cx)),
        };
        if h.tab == Tab::Market {
            return view.child(self.market_view(h, &saved, cx));
        }
        let sub = match (h.skill, h.tab) {
            (_, Tab::Market) => unreachable!(),
            (true, Tab::Discover) => {
                "技能是可复用的文字步骤。先看全文，再安装。仅更新目录时访问 GitHub。"
            }
            (false, Tab::Discover) => {
                "免密钥的服务可直接添加。仅更新目录时访问 GitHub。使用连接需单独批准。"
            }
            (true, Tab::Local) => {
                "只读查找 Claude Code、Codex 和 Agents 的个人技能。仅复用纯文本 SKILL.md。"
            }
            (false, Tab::Local) => {
                "只读查找 Claude Code、Codex 和 Cursor 的个人配置。不复制密钥，不启动程序。"
            }
            (true, Tab::Installed) => "查看完整步骤，按需加入对话草稿。也可在生成会议纪要时选择。",
            (false, Tab::Installed) => {
                "选择连接后，可查询目录、调用工具、读取资源和获取提示词，或删除连接。"
            }
        };
        let rows = match h.tab {
            Tab::Market => unreachable!(),
            Tab::Discover => h.featured.as_slice(),
            Tab::Local => h.found.as_deref().unwrap_or_default(),
            Tab::Installed => saved.as_slice(),
        };
        view = view.child(muted(sub, cx)).child(
            h_flex()
                .gap_2()
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .child(Input::new(&h.query).aria_label(if h.skill {
                            "搜索技能"
                        } else {
                            "搜索 MCP"
                        })),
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
        );
        if h.tab == Tab::Local && h.found.is_none() {
            return view;
        }
        let query = h.query.read(cx).value().trim().to_lowercase();
        let mut count = 0;
        for (i, entry) in rows.iter().enumerate() {
            if h.skill != entry.is_skill()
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
                    Kind::Mcp(_, _) => "一键添加",
                    Kind::SavedMcp(_) => "使用与管理",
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
                                    .child(muted(subtitle(entry), cx)),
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
        view.when(count == 0 && !loading, |v| {
            if !h.skill && !query.is_empty() {
                return v.child(
                    studio::box_view(cx)
                        .child(muted(
                            "本页没有匹配项。可将关键词带到在线商店，点搜索后再联网。",
                            cx,
                        ))
                        .child(
                            Button::new("hub-find-online")
                                .small()
                                .label("转到在线商店")
                                .on_click(cx.listener(move |s, _, w, cx| {
                                    let Some(h) = &s.studio.tools.hub else { return };
                                    if h.skill
                                        || h.tab == Tab::Market
                                        || h.revision != rev
                                        || h.pending.is_some()
                                        || h.review.is_some()
                                    {
                                        return;
                                    }
                                    let term = h.query.read(cx).value().to_string();
                                    let field = h.market.query.clone();
                                    s.switch_hub(Tab::Market, w, cx);
                                    field.update(cx, |i, cx| {
                                        i.set_value(term, w, cx);
                                        i.focus(w, cx);
                                    });
                                })),
                        ),
                );
            }
            let text = match (h.tab, h.skill) {
                _ if !query.is_empty() => "没有匹配项，试试其他关键词。",
                (Tab::Local, true) => "未找到可复用技能。可手动导入 SKILL.md，或前往「推荐」挑选。",
                (Tab::Local, false) => {
                    "未找到可复用的 MCP 服务。可手动添加连接，或前往「推荐」挑选。"
                }
                (Tab::Installed, true) => "还没有安装技能。可从「推荐」或「本机已有」预览并安装。",
                (Tab::Installed, false) => {
                    "还没有添加 MCP 连接。可从「推荐」一键添加，或复用本机配置。"
                }
                (Tab::Market, _) => unreachable!(),
                (Tab::Discover, _) => "暂时没有可用推荐。可更新目录或从「本机已有」添加。",
            };
            v.child(studio::box_view(cx).child(muted(text, cx)))
        })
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
    fn narrow_hub_keeps_the_selected_kind_and_revokes_old_actions(cx: &mut TestAppContext) {
        use gpui_kit::px;
        let (win, app) = fixture(cx, true);
        cx.update_window(win, |_, w, cx| {
            app.update(cx, |s, cx| {
                s.page(Page::Resources, w, cx);
                s.open_hub_kind(true, w, cx);
                let h = s.studio.tools.hub.as_mut().unwrap();
                assert!(
                    h.skill && !h.featured.is_empty() && h.featured.iter().all(|e| e.is_skill())
                );
                // Empty discovery results must never fall back to bundled recommendations.
                h.found = Some(vec![]);
            });
            w.render_frame(cx);
            for i in [0usize, 1] {
                let b = w.find(("hub-kind", i)).bounds();
                assert!(
                    b.left() >= px(0.) && b.right() <= px(440.) && b.bottom() <= px(460.),
                    "{b:?}"
                );
            }
            let manual = w.find("hub-manual");
            assert!(manual.visible() && manual.bounds().right() <= px(440.));
            w.click(("hub-tab", 1usize), cx);
            w.render_frame(cx);
            assert!(w.try_find(("hub-action", 0usize)).is_none());
            w.click(("hub-tab", 2usize), cx);
            w.render_frame(cx);
            let (skill, previous) = app.update(cx, |s, cx| {
                let h = s.studio.tools.hub.as_ref().unwrap();
                assert!(h.skill && h.tab == Tab::Installed);
                s.switch_hub(Tab::Discover, w, cx);
                let h = s.studio.tools.hub.as_ref().unwrap();
                let skill = h.featured[0].clone();
                s.hub_action(&skill, h.revision, false, w, cx);
                let h = s.studio.tools.hub.as_ref().unwrap();
                assert!(h.review.is_some());
                (skill, h.revision)
            });
            w.render_frame(cx);
            w.click(("hub-kind", 0usize), cx);
            w.render_frame(cx);
            app.update(cx, |s, cx| {
                let h = s.studio.tools.hub.as_ref().unwrap();
                let new = h.revision;
                assert!(!h.skill && h.review.is_none() && h.tab == Tab::Discover);
                assert!(!h.featured.is_empty() && h.featured.iter().all(|e| !e.is_skill()));
                s.hub_action(&skill, previous, true, w, cx);
                s.hub_action(&skill, new, false, w, cx);
                assert!(s.studio.tools.hub.as_ref().unwrap().review.is_none());
                assert!(
                    hub::installed(s.local.as_ref().unwrap(), true)
                        .unwrap()
                        .is_empty()
                );
            });
            w.render_frame(cx);
            w.click("hub-manual", cx);
            let t = &app.read(cx).studio.tools;
            assert!(t.show && t.hub.is_none() && t.pending.is_none());
            assert!(t.profiles.selected.is_none());
            assert_eq!(t.mode, crate::execution::Mode::List);
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn manual_skill_selection_is_cancelable_and_installs_only_the_preview(cx: &mut TestAppContext) {
        use std::fs;
        let dir = crate::store::private_test_dir();
        let path = dir.path().canonicalize().unwrap().join("SKILL.md");
        let body = "---\nname: review-one\ndescription: 方案比较\n---\n仅供核对的原文";
        fs::write(&path, body).unwrap();
        let (win, app) = fixture(cx, false);
        for leave in [true, false] {
            cx.update_window(win, |_, w, cx| {
                app.update(cx, |s, cx| {
                    s.page(Page::Resources, w, cx);
                    s.open_hub_kind(true, w, cx);
                });
                w.render_frame(cx);
                w.click("hub-manual", cx);
                if leave {
                    app.update(cx, |s, cx| {
                        s.open_hub_kind(false, w, cx);
                        s.open_hub_kind(true, w, cx);
                    });
                }
            })
            .unwrap();
            cx.run_until_parked();
            assert!(cx.did_prompt_for_paths());
            cx.simulate_path_prompt_response(|opts| {
                assert!(opts.files && !opts.directories && !opts.multiple);
                Some(vec![path.clone()])
            });
            cx.run_until_parked();
            cx.update_window(win, |_, w, cx| {
                w.render_frame(cx);
                let s = app.read(cx);
                let h = s.studio.tools.hub.as_ref().unwrap();
                assert!(
                    h.pending.is_none() && h.review.is_some() != leave,
                    "{}",
                    h.message
                );
                assert!(
                    hub::installed(s.local.as_ref().unwrap(), true)
                        .unwrap()
                        .is_empty()
                );
                if leave {
                    return;
                }
                assert!(w.find("hub-install").visible());
                fs::write(&path, body.replace("原文", "替换内容")).unwrap();
                w.click("hub-install", cx);
                let db = app.read(cx).local.as_ref().unwrap();
                assert_eq!(
                    db.approved_skill("review-one").unwrap()["content"],
                    "仅供核对的原文"
                );
                assert!(hub::installed(db, false).unwrap().is_empty());
                assert_eq!(app.read(cx).count(), 0);
            })
            .unwrap();
        }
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
            let db = s.local.as_ref().unwrap();
            let agent = profile::Profile::new(
                "demo-agent",
                profile::Target::Program {
                    agent: true,
                    program: exe.clone(),
                    root: root.clone(),
                    args: "[]".into(),
                },
                false,
                "",
                "",
            )
            .unwrap();
            profile::change(db, &agent, false).unwrap();
            assert_eq!(profile::list(db).unwrap().len(), 2);
            let shown = hub::installed(db, false).unwrap();
            assert_eq!(shown.len(), 1);
            assert_eq!(shown[0].name, "demo");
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
            let tools = &app.read(cx).studio.tools;
            assert!(tools.hub.is_none() && tools.pending.is_none() && tools.show);
            assert_eq!(tools.mode, crate::execution::Mode::List);
            assert!(tools.profiles.selected.as_ref() == Some(&rows[0]));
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
                s.open_hub_kind(true, w, cx);
                let h = s.studio.tools.hub.as_ref().unwrap();
                let entry = h.featured.iter().find(|e| e.is_skill()).unwrap().clone();
                let old = h.revision;
                s.hub_action(&entry, old, true, w, cx);
                s.hub_action(&entry, old, false, w, cx);
                assert!(
                    hub::installed(s.local.as_ref().unwrap(), true)
                        .unwrap()
                        .is_empty()
                );
                assert!(s.studio.tools.hub.as_ref().unwrap().review.is_some());
                s.hub_action(&entry, old, true, w, cx);
                assert!(
                    hub::installed(s.local.as_ref().unwrap(), true)
                        .unwrap()
                        .is_empty()
                );
                let rev = s.studio.tools.hub.as_ref().unwrap().revision;
                s.hub_action(&entry, rev, true, w, cx);
                let installed = hub::installed(s.local.as_ref().unwrap(), true).unwrap();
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
