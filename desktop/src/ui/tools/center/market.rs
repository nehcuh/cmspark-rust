use super::*;
use crate::hub::market::{self as catalog, Market, Offer};

enum Reply {
    Results(Vec<Offer>),
    Preview(Arc<Entry>, String),
}

// The optional initial flag is a local preset for this exact release.
// Neither custom registries nor similarly named packages may enable it.
fn filesystem_preset(source: &str, identifier: &str, publisher: &str, version: &str) -> bool {
    source.trim().trim_end_matches('/') == catalog::REGISTRY
        && identifier == "@modelcontextprotocol/server-filesystem"
        && publisher == "io.github.modelcontextprotocol/server-filesystem"
        && version == "2.4.3"
}

impl Workspace {
    pub(super) fn new_market(&self, skill: bool, w: &mut Window, cx: &mut Context<Self>) -> Market {
        let value = self
            .local
            .as_ref()
            .map(|db| catalog::saved(db, skill))
            .unwrap_or_default();
        let edit_source = !skill && value != catalog::REGISTRY && value != catalog::MCP_SO;
        let source = cx.new(|cx| {
            InputState::new(w, cx)
                .default_value(value)
                .placeholder(if skill {
                    "skills.sh 或 GitHub 仓库，如 anthropics/skills"
                } else {
                    "Registry HTTPS 地址，以 /v0.1/servers 结尾"
                })
        });
        let query = cx.new(|cx| {
            InputState::new(w, cx).placeholder(if skill {
                "搜索技能，如 brand-guidelines"
            } else {
                "搜服务名、@组织/包名，或粘贴 HTTPS 端点"
            })
        });
        let changes = [&source, &query]
            .into_iter()
            .map(|field| {
                cx.subscribe(field, |s, input, event, cx| {
                    let Some(h) = s.studio.tools.hub.as_mut() else {
                        return;
                    };
                    if h.tab != Tab::Market
                        || h.review.is_some()
                        || (input != h.market.source && input != h.market.query)
                    {
                        return;
                    }
                    match event {
                        InputEvent::Change => {
                            h.stop();
                            h.market.offers.clear();
                            h.message.clear();
                            cx.notify();
                        }
                        InputEvent::PressEnter { .. } if input == h.market.query => {
                            let revision = h.revision;
                            s.market_load(revision, None, cx)
                        }
                        _ => (),
                    }
                })
            })
            .collect();
        Market {
            edit_source,
            source,
            query,
            _changes: changes,
            offers: vec![],
            origin: None,
        }
    }

    fn market_source(
        &mut self,
        revision: Uuid,
        preset: Option<&str>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(h) = self.studio.tools.hub.as_mut() else {
            return;
        };
        if h.tab != Tab::Market
            || h.revision != revision
            || h.review.is_some()
            || h.pending.is_some()
        {
            return;
        }
        if let Some(text) = preset {
            h.stop();
            h.market.edit_source = false;
            h.message.clear();
            h.market.offers.clear();
            h.market
                .source
                .update(cx, |i, cx| i.set_value(text.to_owned(), w, cx));
        } else if let Some(db) = self.local.as_ref() {
            let source = catalog::source(h.skill, &h.market.source.read(cx).value());
            h.message = match source.and_then(|text| db.set(catalog::key(h.skill), &text)) {
                Ok(()) => "已记住此来源。重新打开商店时会沿用。".into(),
                Err(e) => e,
            };
        }
        cx.notify()
    }

    fn market_load(&mut self, revision: Uuid, index: Option<usize>, cx: &mut Context<Self>) {
        if !self.can_switch_tool_mode() {
            return;
        }
        let Some(h) = self.studio.tools.hub.as_mut() else {
            return;
        };
        if h.tab != Tab::Market
            || h.revision != revision
            || h.pending.is_some()
            || h.review.is_some()
        {
            return;
        }
        let skill = h.skill;
        let source = h.market.source.read(cx).value().to_string();
        let term = h.market.query.read(cx).value().to_string();
        let offer = match index {
            Some(i) => {
                let Some(item) = h.market.offers.get(i) else {
                    return;
                };
                Some(item.clone())
            }
            None => None,
        };
        let flag = h.begin_read();
        let cancel = flag.clone();
        let work = cx.background_spawn(async move {
            match offer {
                Some(item) => item
                    .preview(&cancel)
                    .map(|(entry, origin)| Reply::Preview(Arc::new(entry), origin)),
                None => catalog::search(skill, &source, &term, &cancel).map(Reply::Results),
            }
        });
        cx.spawn(async move |this, cx| {
            let response = work.await;
            let _ = this.update(cx, |s, cx| {
                let Some(h) = s.studio.tools.hub.as_mut() else {
                    return;
                };
                if h.tab != Tab::Market || !h.finish_read(&flag) {
                    return;
                }
                match response {
                    Ok(Reply::Results(items)) => {
                        let npm = items
                            .iter()
                            .filter(|i| matches!(i, Offer::Npm { .. }))
                            .count();
                        h.message = match (skill, items.len()) {
                            (false, 0)
                                if catalog::scoped_package(
                                    h.market.query.read(cx).value().trim(),
                                )
                                .is_some() =>
                            {
                                "当前目录首批结果里没有这个 npm 包。请核对包名，或改用服务名搜索。"
                                    .into()
                            }
                            (false, 0) => {
                                "当前目录首批结果里没有兼容的远程服务或本机 npm 包。请换个关键词。"
                                    .into()
                            }
                            (false, n) if npm > 0 => format!(
                                "找到 {npm} 个本机 npm 包，{} 个远程服务。请先核对来源。",
                                n - npm
                            ),
                            (true, 0) => {
                                "没有找到可预览的技能，请更换关键词或 GitHub 仓库。".into()
                            }
                            (_, n) => {
                                format!("找到 {n} 项候选。请核对来源，目录收录不代表安全或可用。")
                            }
                        };
                        h.market.offers = items;
                    }
                    Ok(Reply::Preview(entry, origin)) if entry.is_skill() == skill => {
                        h.market.origin = Some(
                            if skill || catalog::is_endpoint(&h.market.query.read(cx).value()) {
                                origin
                            } else {
                                format!("{}\n{origin}", h.market.source.read(cx).value().trim())
                            },
                        );
                        h.review = Some(entry);
                    }
                    Ok(_) => h.message = "条目类型不匹配，未导入。".into(),
                    Err(e) => h.message = e,
                }
                cx.notify()
            });
        })
        .detach();
        cx.notify()
    }

    fn npm_action(
        &mut self,
        rev: Uuid,
        index: usize,
        docs: bool,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(h) = self.studio.tools.hub.as_ref() else {
            return;
        };
        if h.skill
            || h.tab != Tab::Market
            || h.revision != rev
            || h.pending.is_some()
            || h.review.is_some()
            || !self.can_switch_tool_mode()
        {
            return;
        }
        let Some(Offer::Npm {
            identifier,
            version,
            publisher,
            ..
        }) = h.market.offers.get(index)
        else {
            return;
        };
        if docs {
            cx.open_url(&format!("https://www.npmjs.com/package/{identifier}"));
            return;
        }
        let filesystem = filesystem_preset(
            &h.market.source.read(cx).value(),
            identifier,
            publisher,
            version,
        );
        let hint = format!("{identifier} · {version}");
        self.npm_form(rev, hint, filesystem, w, cx);
    }

    fn npm_form(
        &mut self,
        rev: Uuid,
        name: String,
        filesystem: bool,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(h) = &self.studio.tools.hub else {
            return;
        };
        if h.skill
            || h.tab != Tab::Market
            || h.revision != rev
            || h.pending.is_some()
            || h.review.is_some()
            || !self.can_switch_tool_mode()
        {
            return;
        }
        self.hub_manual(rev, w, cx);
        if self.tool_form_current()
            && self.studio.tools.mode == Mode::List
            && !self.studio.tools.http
        {
            self.begin_npm(name, filesystem, w, cx);
        }
    }

    pub(super) fn market_view(&self, h: &Hub, saved: &[Arc<Entry>], cx: &Context<Self>) -> Div {
        let rev = h.revision;
        let loading = h.pending.is_some();
        let skill = h.skill;
        let pasted = !skill && catalog::is_endpoint(&h.market.query.read(cx).value());
        let selected = catalog::source(skill, &h.market.source.read(cx).value()).ok();
        let web = !skill && selected.as_deref() == Some(catalog::MCP_SO);
        let exact = !skill
            && !web
            && catalog::scoped_package(h.market.query.read(cx).value().trim()).is_some();
        let default = catalog::default_source(skill);
        let presets = h_flex()
            .gap_2()
            .flex_wrap()
            .items_center()
            .child(
                div()
                    .text_sm()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child("来源"),
            )
            .child(
                Button::new("market-default")
                    .small()
                    .when_else(
                        selected.as_deref() == Some(default),
                        |b| b.primary(),
                        |b| b.ghost(),
                    )
                    .label(if skill { "skills.sh" } else { "MCP Registry" })
                    .disabled(loading)
                    .on_click(
                        cx.listener(move |s, _, w, cx| s.market_source(rev, Some(default), w, cx)),
                    ),
            )
            .child(
                Button::new(if skill {
                    "market-github"
                } else {
                    "market-mcp-so"
                })
                .small()
                .when_else(
                    web || selected.as_deref() == Some(catalog::EXAMPLE),
                    |b| b.primary(),
                    |b| b.ghost(),
                )
                .label(if skill {
                    "GitHub · Anthropic"
                } else {
                    "mcp.so 网页"
                })
                .disabled(loading)
                .on_click(cx.listener(move |s, _, w, cx| {
                    let preset = if skill {
                        catalog::EXAMPLE
                    } else {
                        catalog::MCP_SO
                    };
                    s.market_source(rev, Some(preset), w, cx)
                })),
            )
            .when(!skill, |row| {
                row.child(
                    Button::new("market-edit-source")
                        .small()
                        .ghost()
                        .label(if h.market.edit_source {
                            "收起来源设置"
                        } else {
                            "来源设置"
                        })
                        .on_click(cx.listener(move |s, _, _, cx| {
                            if let Some(h) = &mut s.studio.tools.hub
                                && h.revision == rev
                                && h.tab == Tab::Market
                                && h.review.is_none()
                            {
                                h.market.edit_source = !h.market.edit_source;
                                cx.notify();
                            }
                        })),
                )
            })
            .when(web, |row| {
                row.child(
                    Button::new("market-open")
                        .small()
                        .label("打开网页 ↗")
                        .on_click(
                            cx.listener(|_, _, _, cx| cx.open_url("https://mcp.so/remote-servers")),
                        ),
                )
            });
        let field = h_flex()
            .gap_2()
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(Input::new(&h.market.source).aria_label("目录来源")),
            )
            .child(
                Button::new("market-save")
                    .small()
                    .label("记住来源")
                    .disabled(loading)
                    .on_click(cx.listener(move |s, _, w, cx| s.market_source(rev, None, w, cx))),
            );
        let hint = if skill {
            "在 skills.sh 搜索，或填写 GitHub 公开仓库（作者/仓库）按路径查找。仅预览 GitHub 上的 SKILL.md。"
        } else if web {
            "打开 mcp.so 查找服务，复制 HTTPS 端点或仅含一项的 mcpServers 配置，粘贴到下方核对。"
        } else {
            "可使用自定义 HTTPS 目录，地址须以 /v0.1/servers 结尾。"
        };
        let sources = studio::box_view(cx)
            .gap_2()
            .child(presets)
            .when(skill || h.market.edit_source, |row| row.child(field))
            .when(skill || web || h.market.edit_source, |row| {
                row.child(muted(hint, cx))
            });
        let search = h_flex()
            .gap_2()
            .child(
                div()
                    .min_w_0()
                    .flex_1()
                    .child(Input::new(&h.market.query).aria_label("商店搜索")),
            )
            .when_else(
                loading,
                |row| {
                    row.child(
                        Button::new("market-cancel")
                            .small()
                            .label("取消读取")
                            .on_click(cx.listener(move |s, _, _, cx| {
                                if let Some(h) = s.studio.tools.hub.as_mut()
                                    && h.revision == rev
                                    && h.tab == Tab::Market
                                {
                                    h.stop();
                                    cx.notify()
                                }
                            })),
                    )
                },
                |row| {
                    row.child(
                        Button::new("market-search")
                            .primary()
                            .small()
                            .label(if pasted || web {
                                "核对端点"
                            } else if exact {
                                "搜包名"
                            } else {
                                "搜索"
                            })
                            .on_click(cx.listener(move |s, _, _, cx| s.market_load(rev, None, cx))),
                    )
                },
            );
        let disclosure = if pasted || web {
            "粘贴内容仅在本机核对。请勿包含密钥、请求头或命令。".to_owned()
        } else if skill && selected.as_deref() == Some(catalog::SKILLS) {
            "关键词发给 skills.sh。搜索不可用时可切换到 GitHub 仓库。".into()
        } else if skill {
            "仅向 GitHub 发送仓库名，在本机筛选路径。留空搜索框可浏览。".into()
        } else if let Some(source) = selected.as_deref() {
            let dest = if source == catalog::REGISTRY {
                "MCP Registry"
            } else {
                source
            };
            if exact {
                format!("向 {dest} 搜索包名部分，再在本机核对完整 npm 包名。")
            } else {
                format!("关键词发给 {dest}。搜索不会安装包或连接候选服务。")
            }
        } else {
            "请在来源设置中检查目录地址，或选择 MCP Registry。".into()
        };
        let mut view = v_flex()
            .gap_3()
            .w_full()
            .child(if skill {
                v_flex().gap_2().child(sources).child(search)
            } else {
                v_flex().gap_2().child(search).child(sources)
            })
            .child(muted(disclosure, cx))
            .when(
                !skill && !web && !pasted && h.market.offers.is_empty(),
                |view| {
                    view.child(
                        h_flex()
                            .gap_2()
                            .flex_wrap()
                            .child(
                                Button::new("market-local-npm")
                                    .small()
                                    .label("配置已安装的 npm 包")
                                    .disabled(loading)
                                    .on_click(cx.listener(move |s, _, w, cx| {
                                        s.npm_form(rev, "本机 npm 包".into(), false, w, cx)
                                    })),
                            )
                            .child(muted(
                                "需要 Node.js、入口脚本和工作目录。仅本机查找，不安装或启动程序。",
                                cx,
                            )),
                    )
                },
            );
        for (i, offer) in h.market.offers.iter().enumerate() {
            let (name, location, description) = offer.card();
            if let Offer::Npm { version, .. } = offer {
                let requirements = if filesystem_preset(
                    selected.as_deref().unwrap_or_default(),
                    name,
                    location,
                    version,
                ) {
                    "需 Node.js 24 或更高版本、入口脚本、工作目录和允许访问的目录。配置时不会安装或运行。"
                } else {
                    "需按包说明准备 Node.js、已安装的入口脚本和工作目录。配置时不会安装或运行。"
                };
                view = view.child(
                    studio::box_view(cx)
                        .gap_2()
                        .child(
                            div()
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(name.to_owned()),
                        )
                        .child(
                            div()
                                .text_sm()
                                .child(format!("本机程序 · npm {version} · stdio")),
                        )
                        .child(muted(format!("目录条目  {location}"), cx))
                        .when(!description.is_empty(), |card| {
                            card.child(muted(description.to_owned(), cx))
                        })
                        .child(
                            h_flex()
                                .gap_2()
                                .flex_wrap()
                                .child(
                                    Button::new(("market-npm", i))
                                        .small()
                                        .primary()
                                        .label("配置本机程序")
                                        .disabled(loading)
                                        .on_click(cx.listener(move |s, _, w, cx| {
                                            s.npm_action(rev, i, false, w, cx)
                                        })),
                                )
                                .child(
                                    Button::new(("market-npm-info", i))
                                        .small()
                                        .ghost()
                                        .label("npm 说明 ↗")
                                        .disabled(loading)
                                        .on_click(cx.listener(move |s, _, w, cx| {
                                            s.npm_action(rev, i, true, w, cx)
                                        })),
                                ),
                        )
                        .child(muted(requirements, cx)),
                );
                continue;
            }
            let exists = matches!(offer, Offer::Service {entry,..} if entry.conflicts(saved));
            view = view.child(
                studio::box_view(cx)
                    .gap_2()
                    .child(
                        h_flex()
                            .gap_2()
                            .items_center()
                            .child(badge(
                                if skill { "book-open" } else { "plug" },
                                if skill { 0x725ac4 } else { 0x208477 },
                                cx,
                            ))
                            .child(
                                div()
                                    .min_w_0()
                                    .flex_1()
                                    .truncate()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(name.to_owned()),
                            )
                            .child(
                                Button::new(("market-review", i))
                                    .small()
                                    .disabled(exists || loading)
                                    .label(if exists {
                                        "已存在"
                                    } else if skill {
                                        "预览技能"
                                    } else {
                                        "查看远程连接"
                                    })
                                    .on_click(cx.listener(move |s, _, _, cx| {
                                        s.market_load(rev, Some(i), cx)
                                    })),
                            ),
                    )
                    .child(div().text_sm().child(location.to_owned()))
                    .when(!description.is_empty(), |card| {
                        card.child(muted(description.to_owned(), cx))
                    }),
            );
        }
        view
    }
}

#[cfg(test)]
mod tests {
    use super::{Ordering, Page, Tab, catalog, profile};
    use crate::tests::fixture;
    use gpui_kit::{AppContext, TestAppContext, px, test::TestWindowExt};

    #[test]
    fn npm_filesystem_preset_is_not_driven_by_custom_registries_or_other_versions() {
        let package = "@modelcontextprotocol/server-filesystem";
        let publisher = "io.github.modelcontextprotocol/server-filesystem";
        for (source, identifier, owner, version) in [
            (
                "https://catalog.example.org/v0.1/servers",
                package,
                publisher,
                "2.4.3",
            ),
            (catalog::REGISTRY, package, publisher, "2.4.4"),
            (
                catalog::REGISTRY,
                "@another/server-filesystem",
                publisher,
                "2.4.3",
            ),
            (
                catalog::REGISTRY,
                package,
                "io.github.another/server-filesystem",
                "2.4.3",
            ),
        ] {
            assert!(!super::filesystem_preset(
                source, identifier, owner, version
            ));
        }
    }

    #[gpui_kit::test]
    #[ignore = "Uses the public MCP Registry via the production DNS and HTTPS path"]
    fn live_registry_finds_filesystem_by_keyword_and_scoped_name(cx: &mut TestAppContext) {
        let package = "@modelcontextprotocol/server-filesystem";
        let (win, app) = fixture(cx, false);
        for term in ["server-filesystem", package] {
            cx.update_window(win, |_, w, cx| {
                app.update(cx, |s, cx| {
                    s.page(Page::Resources, w, cx);
                    s.studio.tool_settings = true;
                    s.open_hub_kind(false, w, cx);
                    s.switch_hub(Tab::Market, w, cx);
                    let h = s.studio.tools.hub.as_ref().unwrap();
                    h.market.query.update(cx, |i, cx| {
                        i.set_value(term, w, cx);
                        i.focus(w, cx);
                    });
                });
                w.render_frame(cx);
                assert!(
                    app.read(cx)
                        .studio
                        .tools
                        .hub
                        .as_ref()
                        .unwrap()
                        .pending
                        .is_none()
                );
                if term == package {
                    w.press("enter", cx);
                } else {
                    w.click("market-search", cx);
                }
            })
            .unwrap();
            cx.run_until_parked();
            cx.update_window(win, |_, w, cx| {
                w.render_frame(cx);
                let h = app.read(cx).studio.tools.hub.as_ref().unwrap();
                let index = h
                    .market
                    .offers
                    .iter()
                    .position(|offer| {
                        let (name, publisher, _) = offer.card();
                        name == package
                            && publisher == "io.github.modelcontextprotocol/server-filesystem"
                    })
                    .unwrap_or_else(|| panic!("{term}: {}", h.message));
                if term == package {
                    assert_eq!(h.market.offers.len(), 1);
                    assert!(w.find(("market-npm", index)).visible());
                    w.click(("market-npm", index), cx);
                    let s = app.read(cx);
                    assert!(
                        s.studio
                            .tools
                            .npm
                            .as_ref()
                            .is_some_and(|v| v.name.contains(package))
                    );
                    assert!(s.studio.tools.pending.is_none());
                    assert!(profile::list(s.local.as_ref().unwrap()).unwrap().is_empty());
                }
            })
            .unwrap();
        }
    }

    #[gpui_kit::test]
    fn local_filter_handoff_preserves_package_and_stale_cards_cannot_configure(
        cx: &mut TestAppContext,
    ) {
        let (win, app) = fixture(cx, true);
        let id = "@modelcontextprotocol/server-filesystem";
        cx.simulate_window_resize(win, gpui_kit::size(px(440.), px(960.)));
        cx.run_until_parked();
        cx.update_window(win, |_, w, cx| {
            app.update(cx, |s, cx| {
                s.page(Page::Resources, w, cx);
                s.studio.tool_settings = true;
                s.open_hub_kind(false, w, cx);
                s.studio
                    .tools
                    .hub
                    .as_ref()
                    .unwrap()
                    .query
                    .update(cx, |i, cx| i.set_value(id, w, cx));
            });
            w.render_frame(cx);
            w.click("hub-find-online", cx);
            w.render_frame(cx);
            app.update(cx, |s, cx| {
                let h = s.studio.tools.hub.as_mut().unwrap();
                assert!(h.tab == Tab::Market && !h.market.edit_source && h.pending.is_none());
                assert_eq!(h.market.query.read(cx).value().as_ref(), id);
                let revoked = h.revision;
                h.stop();
                h.market.offers.push(catalog::Offer::Npm {
                    publisher: "io.github.modelcontextprotocol/server-filesystem".into(),
                    identifier: id.into(),
                    version: "2.4.3".into(),
                    description: "Files".into(),
                });
                s.npm_action(revoked, 0, false, w, cx);
                assert!(s.studio.tools.hub.is_some());
                cx.notify();
            });
            w.render_frame(cx);
            for button in ["market-npm", "market-npm-info"] {
                let el = w.find((button, 0usize));
                assert!(
                    el.visible() && el.bounds().right() <= px(440.),
                    "{button} {:?}",
                    el.bounds()
                );
            }
            w.click(("market-npm", 0usize), cx);
            let s = app.read(cx);
            let t = &s.studio.tools;
            assert!(t.hub.is_none() && !t.http && t.program.is_none() && t.directory.is_none());
            assert!(t.arguments.read(cx).value().is_empty());
            assert!(t.npm.as_ref().unwrap().filesystem);
            assert!(profile::list(s.local.as_ref().unwrap()).unwrap().is_empty());
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn marketplace_sources_are_independent_and_edits_revoke_pending_searches(
        cx: &mut TestAppContext,
    ) {
        let (win, app) = fixture(cx, true);
        let flag = cx
            .update_window(win, |_, w, cx| {
                app.update(cx, |s, cx| {
                    s.page(Page::Resources, w, cx);
                    s.open_hub_kind(true, w, cx);
                });
                w.render_frame(cx);
                w.click(("hub-tab", 3usize), cx);
                w.render_frame(cx);
                assert!(w.find("market-search").bounds().right() <= px(440.));
                assert!(w.find("market-save").bounds().right() <= px(440.));
                w.click("market-github", cx);
                w.render_frame(cx);
                w.click("market-save", cx);
                let db = app.read(cx).local.as_ref().unwrap();
                assert_eq!(catalog::saved(db, true), catalog::EXAMPLE);
                assert_eq!(catalog::saved(db, false), catalog::REGISTRY);
                app.update(cx, |s, cx| {
                    let h = s.studio.tools.hub.as_mut().unwrap();
                    let flag = h.begin_read();
                    h.market.source.update(cx, |input, cx| input.focus(w, cx));
                    flag
                })
            })
            .unwrap();
        cx.simulate_keystrokes(win, "x");
        cx.run_until_parked();
        cx.update_window(win, |_, w, cx| {
            w.render_frame(cx);
            assert!(flag.load(Ordering::Acquire));
            assert!(
                app.read(cx)
                    .studio
                    .tools
                    .hub
                    .as_ref()
                    .unwrap()
                    .pending
                    .is_none()
            );
            app.update(cx, |s, cx| {
                s.open_hub_kind(false, w, cx);
                s.open_hub_kind(true, w, cx);
            });
            let h = app.read(cx).studio.tools.hub.as_ref().unwrap();
            assert_eq!(h.market.source.read(cx).value().as_ref(), catalog::EXAMPLE);
            assert!(h.pending.is_none() && h.market.offers.is_empty());
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn marketplace_paste_needs_a_live_review_and_saves_only_a_private_connection(
        cx: &mut TestAppContext,
    ) {
        let (win, app) = fixture(cx, false);
        cx.update_window(win, |_, w, cx| {
            app.update(cx, |s, cx| {
                s.page(Page::Resources, w, cx);
                s.open_hub_kind(false, w, cx);
                s.switch_hub(Tab::Market, w, cx);
            });
            w.render_frame(cx);
            w.click("market-mcp-so", cx);
            w.render_frame(cx);
            assert!(w.find("market-open").visible());
            w.click("market-edit-source", cx);
            w.render_frame(cx);
            w.click("market-save", cx);
            assert_eq!(
                catalog::saved(app.read(cx).local.as_ref().unwrap(), false),
                catalog::MCP_SO
            );
            w.click("market-edit-source", cx);
            app.update(cx, |s, cx| {
                let h = s.studio.tools.hub.as_mut().unwrap();
                assert!(h.pending.is_none() && h.market.offers.is_empty());
                h.market.query.update(cx, |i, cx| {
                    i.set_value(
                        r#"{"mcpServers":{"Demo":{"url":"https://demo.example.org/mcp"}}}"#,
                        w,
                        cx,
                    )
                });
            });
            w.render_frame(cx);
            w.click("market-search", cx);
        })
        .unwrap();
        cx.run_until_parked();
        for leave in [true, false] {
            cx.update_window(win, |_, w, cx| {
                w.render_frame(cx);
                w.click(("market-review", 0usize), cx);
            })
            .unwrap();
            cx.run_until_parked();
            cx.update_window(win, |_, w, cx| {
                w.render_frame(cx);
                let s = app.read(cx);
                let h = s.studio.tools.hub.as_ref().unwrap();
                let entry = h.review.clone().unwrap();
                let rev = h.revision;
                assert!(w.find("hub-install").visible());
                assert!(profile::list(s.local.as_ref().unwrap()).unwrap().is_empty());
                if leave {
                    w.click("hub-back", cx);
                    app.update(cx, |s, cx| s.hub_action(&entry, rev, true, w, cx));
                    assert!(
                        profile::list(app.read(cx).local.as_ref().unwrap())
                            .unwrap()
                            .is_empty()
                    );
                    return;
                }
                w.click("hub-install", cx);
                w.render_frame(cx);
                let s = app.read(cx);
                let profiles = profile::list(s.local.as_ref().unwrap()).unwrap();
                assert_eq!(profiles.len(), 1);
                assert!(!profiles[0].shared && !profiles[0].authenticated());
                assert!(s.studio.tools.pending.is_none());
                assert_eq!(s.count(), 0);
                assert!(w.find(("market-review", 0usize)).disabled().unwrap());
            })
            .unwrap();
        }
    }
}
