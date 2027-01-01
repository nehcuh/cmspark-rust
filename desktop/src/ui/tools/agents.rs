//! Bounded metadata-only hints for the manual ACP form. There is no probe,
//! package runner, shell expansion, credential import or activation here.
use super::*;
use crate::execution::inspect_agent_path;
use std::path::{Component, Path};
use uuid::Uuid;

mod task;
pub(super) use task::{AgentForm, Owner};

#[cfg(test)]
mod tests;

struct Recipe {
    name: &'static str,
    program: &'static str,
    args: &'static [&'static str],
    // A bare CLI with a separate ACP adapter is informational only.
    cli: Option<&'static str>,
}

// https://agentclientprotocol.com/get-started/agents
// https://antigravity.google/docs/ide/extensions/acp/
const RECIPES: &[Recipe] = &[
    Recipe {
        name: "Codex",
        program: "codex-acp",
        args: &[],
        cli: Some("codex"),
    },
    Recipe {
        name: "Claude Code",
        program: "claude-agent-acp",
        args: &[],
        cli: Some("claude"),
    },
    Recipe {
        name: "Kimi Code",
        program: "kimi",
        args: &["acp"],
        cli: None,
    },
    Recipe {
        name: "Antigravity",
        program: "agy",
        args: &["acp"],
        cli: None,
    },
    Recipe {
        name: "OpenCode",
        program: "opencode",
        args: &["acp"],
        cli: None,
    },
    Recipe {
        name: "Gemini CLI",
        program: "gemini",
        args: &["--acp"],
        cli: None,
    },
    Recipe {
        name: "GitHub Copilot",
        program: "copilot",
        args: &["--acp", "--stdio"],
        cli: None,
    },
];

struct Candidate {
    recipe: &'static Recipe,
    program: PathBuf,
    resolved: PathBuf,
}

impl Candidate {
    fn arguments(&self) -> String {
        serde_json::to_string(self.recipe.args).expect("static ACP argument list")
    }
    fn invocation(&self) -> String {
        std::iter::once(self.recipe.program)
            .chain(self.recipe.args.iter().copied())
            .collect::<Vec<_>>()
            .join(" ")
    }
}

#[derive(Default)]
struct Findings {
    candidates: Vec<Candidate>,
    need_adapter: Vec<String>,
}

#[derive(Default)]
pub(super) struct Discovery {
    revision: Uuid,
    loading: bool,
    results: Option<Findings>,
}

// GUI launches often have a minimal PATH. Probe only known file names
// directly, never list packages or traverse a project's installation.
pub(super) fn locations(path: impl Iterator<Item = PathBuf>, home: Option<&Path>) -> Vec<PathBuf> {
    let mut locations = Vec::new();
    let mut add = |dir: PathBuf| {
        if !dir.is_absolute()
            || dir.parent().is_none()
            || dir.components().any(|p| p == Component::ParentDir)
            || locations.contains(&dir)
        {
            return;
        }
        #[cfg(windows)]
        if !matches!(dir.components().next(), Some(Component::Prefix(prefix)) if matches!(prefix.kind(),std::path::Prefix::Disk(_)|std::path::Prefix::VerbatimDisk(_)))
        {
            return;
        }
        #[cfg(unix)]
        if ["/net", "/Network", "/Volumes", "/proc", "/sys", "/dev"]
            .iter()
            .any(|root| dir.starts_with(root))
        {
            return;
        }
        locations.push(dir);
    };
    path.take(48).for_each(&mut add);
    #[cfg(unix)]
    for dir in [
        "/opt/homebrew/bin",
        "/usr/local/bin",
        "/usr/bin",
        "/snap/bin",
    ] {
        add(dir.into());
    }
    if let Some(home) = home {
        for part in [
            ".local/bin",
            ".cargo/bin",
            ".kimi-code/bin",
            ".opencode/bin",
            ".bun/bin",
            ".npm-global/bin",
            ".volta/bin",
        ] {
            add(home.join(part));
        }
        #[cfg(target_os = "macos")]
        add(home.join("Library/pnpm"));
        #[cfg(target_os = "linux")]
        add(home.join(".local/share/pnpm"));
        #[cfg(windows)]
        for part in [
            "AppData/Roaming/npm",
            "AppData/Local/pnpm",
            "AppData/Local/Volta/bin",
            "scoop/shims",
        ] {
            add(home.join(part));
        }
    }
    locations
}

fn scan(roots: &[PathBuf]) -> Findings {
    let find = |name: &str| {
        let name = format!("{name}{}", std::env::consts::EXE_SUFFIX);
        roots.iter().find_map(|dir| {
            let selected = dir.join(&name);
            inspect_agent_path(&selected).map(|target| (selected, target))
        })
    };
    let mut results = Findings::default();
    for recipe in RECIPES {
        if let Some((program, resolved)) = find(recipe.program) {
            results.candidates.push(Candidate {
                recipe,
                program,
                resolved,
            });
        } else if recipe.cli.is_some_and(|cli| find(cli).is_some()) {
            results
                .need_adapter
                .push(format!("{} 需 {}", recipe.name, recipe.program));
        }
    }
    results
}

impl Workspace {
    fn agent_form_open(&self) -> bool {
        let t = &self.studio.tools;
        self.can_choose_tool_path() && t.mode == Mode::Agent && t.conversation.is_none()
    }

    pub(in crate::ui) fn discover_agents(&mut self, cx: &mut Context<Self>) {
        if !self.agent_form_open() || self.studio.tools.agents.loading {
            return;
        }
        let revision = Uuid::new_v4();
        self.studio.tools.agents = Discovery {
            revision,
            loading: true,
            results: None,
        };
        let work = cx.background_spawn(async {
            let path = std::env::var_os("PATH").unwrap_or_default();
            let dirs = locations(
                std::env::split_paths(&path),
                std::env::home_dir().as_deref(),
            );
            scan(&dirs)
        });
        cx.spawn(async move |this, cx| {
            let found = work.await;
            let _ = this.update(cx, |s, cx| {
                let state = &mut s.studio.tools.agents;
                if state.revision == revision {
                    state.loading = false;
                    state.results = Some(found);
                    cx.notify();
                }
            });
        })
        .detach();
        cx.notify();
    }

    fn fill_agent(&mut self, revision: Uuid, index: usize, w: &mut Window, cx: &mut Context<Self>) {
        if !self.agent_form_open() {
            return;
        }
        let tools = &mut self.studio.tools;
        let discovery = &tools.agents;
        if discovery.loading || discovery.revision != revision {
            return;
        }
        let Some(candidate) = discovery
            .results
            .as_ref()
            .and_then(|r| r.candidates.get(index))
        else {
            return;
        };
        let program = candidate.program.clone();
        let args = candidate.arguments();
        // Keep the local ACP draft. Retire the prior connection, arguments,
        // directory and review even when both agents use the same folder.
        let setup = tools.setup.take();
        tools.select(None, w, cx);
        tools.setup = setup;
        if let Some(state) = &mut tools.setup {
            state.problem = None;
        }
        tools.program = Some(program);
        tools.arguments.update(cx, |v, cx| v.set_value(args, w, cx));
        self.notice.clear();
        cx.notify();
    }

    pub(in crate::ui) fn agent_choices(&self, cx: &Context<Self>) -> Div {
        let t = &self.studio.tools;
        let state = &t.agents;
        let revision = state.revision;
        let mut card = v_flex().gap_2().min_w_0().child(
            h_flex()
                .justify_between()
                .flex_wrap()
                .gap_1()
                .child(div().font_weight(FontWeight::SEMIBOLD).child("本机智能体"))
                .child(
                    Button::new("agents-refresh")
                        .small()
                        .ghost()
                        .icon(icon("refresh-cw"))
                        .label(if state.loading {
                            "查找中…"
                        } else {
                            "重新查找"
                        })
                        .disabled(state.loading)
                        .on_click(cx.listener(|s, _, _, cx| s.discover_agents(cx))),
                ),
        );
        if let Some(found) = &state.results {
            if found.candidates.is_empty() {
                card = card.child(muted("常用目录中未找到 ACP 候选，可在下方手动选择。", cx));
            } else {
                let mut list = v_flex()
                    .id("agent-candidates")
                    .max_h(px(184.))
                    .overflow_y_scroll()
                    .gap_1();
                for (i, item) in found.candidates.iter().enumerate() {
                    let selected = t.program.as_ref() == Some(&item.program)
                        && t.arguments.read(cx).value().as_str() == item.arguments();
                    let command = item.invocation();
                    let path = item.program.display().to_string();
                    let mut detail = format!("{command}\n{path}");
                    if item.program != item.resolved {
                        detail.push_str(&format!("\n实际文件  {}", item.resolved.display()));
                    }
                    list =
                        list.child(
                            h_flex()
                                .gap_2()
                                .flex_none()
                                .p_2()
                                .rounded(px(8.))
                                .bg(if selected {
                                    cx.theme().accent
                                } else {
                                    cx.theme().muted
                                })
                                .child(
                                    v_flex()
                                        .min_w_0()
                                        .flex_1()
                                        .gap_0p5()
                                        .child(
                                            div().truncate().text_size(px(13.)).child(format!(
                                                "{}  ·  {command}",
                                                item.recipe.name
                                            )),
                                        )
                                        .child(muted(path, cx).truncate().text_size(px(12.))),
                                )
                                .child(
                                    Button::new((
                                        "agent-fill",
                                        gpui_kit::hash(&(revision, i)) as usize,
                                    ))
                                    .small()
                                    .label(if selected { "已填入" } else { "填入" })
                                    .accessibility_label(format!("填入 {command}"))
                                    .tooltip(detail)
                                    .disabled(selected)
                                    .on_click(cx.listener(
                                        move |s, _, w, cx| s.fill_agent(revision, i, w, cx),
                                    )),
                                ),
                        );
                }
                card = card
                    .child(muted(
                        "仅按名称列出候选，尚未启动或验证。填入会保留任务文字，请重新核对程序和工作目录。",
                        cx,
                    ))
                    .child(list);
            }
            if !found.need_adapter.is_empty() {
                card = card.child(muted(
                    format!(
                        "以下命令行程序还需适配器 · {}",
                        found.need_adapter.join("，")
                    ),
                    cx,
                ));
            }
        }
        #[cfg(windows)]
        let card = card.child(muted(
            "仅支持本机固定磁盘的 .exe。批处理和链接不能直接运行。",
            cx,
        ));
        card.child(muted(
            "运行时会使用临时主目录。终端中的登录状态和自定义环境变量不会自动带入。",
            cx,
        ))
    }
}
