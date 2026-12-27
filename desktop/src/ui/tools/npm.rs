//! Local npm setup is an editor, never a package runner. Registry metadata
//! labels the form but cannot supply a program, script, cwd or arguments.
use super::*;
use crate::execution::inspect_agent_path;
use std::path::Path;
use uuid::Uuid;

#[cfg(test)]
mod tests;

pub(super) struct Setup {
    pub(super) name: String,
    pub(super) filesystem: bool,
    revision: Uuid,
    nodes: Option<Vec<PathBuf>>,
    script: Option<PathBuf>,
    extra: Entity<TextareaState>,
    read_only: bool,
    pub(super) advanced: bool,
}

// Windows nvm exposes a directory link instead of a real executable path.
// Offer only the fixed-disk target, never the link or a cmd wrapper.
#[cfg(windows)]
fn node_root(dir: &Path) -> Option<PathBuf> {
    use crate::library::directory::Root;
    if !dir.file_name()?.eq_ignore_ascii_case("nodejs") {
        return None;
    }
    let _guard = Root::open(dir.parent()?).ok()?;
    std::fs::read_link(dir).ok()
}

fn nodes(roots: &[PathBuf]) -> Vec<PathBuf> {
    let mut found = Vec::new();
    for dir in roots {
        #[cfg(windows)]
        let actual = node_root(dir);
        #[cfg(windows)]
        let dir = actual.as_deref().unwrap_or(dir);
        let path = dir.join(format!("node{}", std::env::consts::EXE_SUFFIX));
        if let Some(node) = inspect_agent_path(&path)
            && !found.contains(&node)
        {
            found.push(node);
            if found.len() == 4 {
                break;
            }
        }
    }
    found
}

fn script_name(path: &Path) -> Result<&str> {
    let name = path.to_str().ok_or("入口脚本的路径需要使用 UTF-8。")?;
    if !path.is_absolute()
        || name.chars().any(char::is_control)
        || !path.extension().is_some_and(|ext| {
            ["js", "cjs", "mjs"]
                .iter()
                .any(|s| ext.eq_ignore_ascii_case(s))
        })
    {
        return Err("请选择入口文件（.js、.cjs 或 .mjs）。其他启动方式可用高级 JSON。".into());
    }
    Ok(name)
}

impl Setup {
    pub(super) fn select_script(&mut self, path: PathBuf) -> Result<()> {
        script_name(&path)?;
        self.script = Some(path);
        Ok(())
    }

    fn json(&self, cx: &App, draft: bool) -> Result<String> {
        let extra = self.extra.read(cx).value();
        if self.script.is_none() && draft && extra.is_empty() {
            return Ok(String::from("[]"));
        }
        let path = self
            .script
            .as_deref()
            .ok_or("请选择已安装 npm 包的入口脚本。")?;
        let mut args = vec![script_name(path)?];
        if self.read_only {
            args.push("--read-only");
        }
        args.extend(extra.lines().filter(|s| !s.is_empty()));
        if !draft && self.filesystem && !args[1..].iter().any(|s| Path::new(s).is_absolute()) {
            return Err("请为文件服务添加允许访问的目录。工作目录不会自动加入。".into());
        }
        serde_json::to_string(&args).map_err(|_| "无法生成启动参数。".into())
    }

    fn switch(
        &mut self,
        raw: &Entity<TextareaState>,
        w: &mut Window,
        cx: &mut Context<Workspace>,
    ) -> Result<()> {
        if self.advanced {
            let json = raw.read(cx).value();
            let values: Vec<String> = serde_json::from_str(&json)
                .map_err(|_| "请输入 JSON 字符串数组。修改内容已保留。")?;
            let (script, mut extra) = match values.split_first() {
                None => (None, &[][..]),
                Some((first, others)) => {
                    script_name(Path::new(first))?;
                    (Some(PathBuf::from(first)), others)
                }
            };
            let read_only = self.filesystem && extra.first().is_some_and(|s| s == "--read-only");
            if read_only {
                extra = &extra[1..];
            }
            if extra
                .iter()
                .any(|s| s.is_empty() || s.contains(['\n', '\r']))
            {
                return Err("空参数和多行参数请继续用高级 JSON 编辑，已保留原文。".into());
            }
            self.script = script;
            self.read_only = read_only || (self.filesystem && self.script.is_none());
            self.extra
                .update(cx, |input, cx| input.set_value(extra.join("\n"), w, cx));
        } else {
            let json = self.json(cx, true)?;
            raw.update(cx, |input, cx| input.set_value(json, w, cx));
        }
        self.advanced = !self.advanced;
        Ok(())
    }
}

impl Tools {
    // Connection saves and run previews must see exactly the same arguments.
    pub(super) fn launch_arguments(&self, cx: &App) -> Result<String> {
        if let Some(form) = self.npm.as_ref().filter(|form| !form.advanced) {
            form.json(cx, false)
        } else {
            Ok(self.arguments.read(cx).value().to_string())
        }
    }
}

impl Workspace {
    pub(super) fn begin_npm(
        &mut self,
        name: String,
        filesystem: bool,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let revision = Uuid::new_v4();
        self.studio.tools.npm = Some(Setup {
            name,
            filesystem,
            revision,
            nodes: None,
            script: None,
            read_only: filesystem,
            advanced: false,
            extra: cx.new(|cx| {
                TextareaState::new(w, cx)
                    .auto_grow(1, 4)
                    .placeholder("每行一个参数，路径含空格也无需加引号")
            }),
        });
        let work = cx.background_spawn(async {
            let path = std::env::var_os("PATH").unwrap_or_default();
            nodes(&agents::locations(
                std::env::split_paths(&path),
                std::env::home_dir().as_deref(),
            ))
        });
        cx.spawn(async move |this, cx| {
            let found = work.await;
            let _ = this.update(cx, |s, cx| {
                if let Some(setup) = &mut s.studio.tools.npm
                    && setup.revision == revision
                {
                    setup.nodes = Some(found);
                    cx.notify();
                }
            });
        })
        .detach();
        cx.notify();
    }

    fn current_npm(&self, revision: Uuid) -> bool {
        self.can_choose_tool_path()
            && self.studio.tools.mode.mcp()
            && self
                .studio
                .tools
                .npm
                .as_ref()
                .is_some_and(|form| form.revision == revision)
    }

    pub(super) fn npm_programs(&self, form: &Setup, cx: &Context<Self>) -> Div {
        let revision = form.revision;
        let mut view = v_flex().gap_1()
            .child(div().font_weight(FontWeight::SEMIBOLD).child(form.name.clone()))
            .child(muted(if form.filesystem {
                "需 Node.js 24 或更高版本。入口通常为 dist/index.js，请核对已安装版本及允许访问的目录。"
            } else {
                "请按包说明核对 Node.js 版本及入口脚本。仅按文件名查找，未验证版本，不安装或启动程序。"
            },cx));
        match &form.nodes {
            None => return view.child(muted("正在本机查找 Node.js…", cx)),
            Some(nodes) if nodes.is_empty() => return view.child(muted(
                "常用目录中未找到可用的 Node.js。可手动选择本机程序，或自行安装后重新打开配置。",
                cx,
            )),
            Some(nodes) => {
                for (index, node) in nodes.iter().enumerate() {
                    let selected = self.studio.tools.program.as_ref() == Some(node);
                    let value = node.display().to_string();
                    view = view.child(
                        h_flex()
                            .gap_2()
                            .child(
                                Button::new(("npm-node", index))
                                    .small()
                                    .label(if selected {
                                        "已选用 Node"
                                    } else {
                                        "使用此 Node"
                                    })
                                    .tooltip(value.clone())
                                    .disabled(selected)
                                    .on_click(cx.listener(move |s, _, _, cx| {
                                        if !s.current_npm(revision) {
                                            return;
                                        }
                                        let tools = &mut s.studio.tools;
                                        if let Some(selected) = tools
                                            .npm
                                            .as_ref()
                                            .and_then(|f| f.nodes.as_ref())
                                            .and_then(|v| v.get(index))
                                        {
                                            tools.program = Some(selected.clone());
                                            tools.picker = None;
                                            s.notice.clear();
                                            cx.notify();
                                        }
                                    })),
                            )
                            .child(muted(value, cx).flex_1().min_w_0().truncate()),
                    );
                }
            }
        }
        view
    }

    pub(super) fn npm_parameters(
        &self,
        form: &Setup,
        cx: &Context<Self>,
        choice: impl Fn(ToolPath, &'static str, &Option<PathBuf>) -> Div,
    ) -> Div {
        let revision = form.revision;
        let t = &self.studio.tools;
        let mut view = v_flex().gap_2().child(
            h_flex()
                .justify_between()
                .flex_wrap()
                .child("启动参数")
                .child(
                    Button::new("npm-advanced")
                        .small()
                        .label(if form.advanced {
                            "返回参数表单"
                        } else {
                            "高级 JSON"
                        })
                        .on_click(cx.listener(move |s, _, w, cx| {
                            if !s.current_npm(revision) {
                                return;
                            }
                            let t = &mut s.studio.tools;
                            t.picker = None;
                            if let Some(f) = &mut t.npm {
                                s.notice = f.switch(&t.arguments, w, cx).err().unwrap_or_default();
                                cx.notify();
                            }
                        })),
                ),
        );
        if form.advanced {
            return view
                .child(muted(
                    "完整 JSON 字符串数组，需包含入口脚本及全部参数。",
                    cx,
                ))
                .child(Textarea::new(&t.arguments).aria_label("启动参数"));
        }
        view = view.child(choice(ToolPath::Script, "选择入口脚本", &form.script));
        if form.filesystem {
            view = view.child(
                h_flex()
                    .gap_1()
                    .flex_wrap()
                    .child(
                        Button::new("npm-read-only")
                            .small()
                            .when(form.read_only, |b| b.primary())
                            .label(if form.read_only {
                                "已添加 --read-only"
                            } else {
                                "添加 --read-only"
                            })
                            .on_click(cx.listener(move |s, _, _, cx| {
                                if s.current_npm(revision)
                                    && let Some(f) = &mut s.studio.tools.npm
                                    && !f.advanced
                                {
                                    f.read_only = !f.read_only;
                                    cx.notify();
                                }
                            })),
                    )
                    .child(muted("仅为服务启动参数，请核对实际权限。", cx)),
            );
        }
        view.child(
            h_flex()
                .gap_2()
                .flex_wrap()
                .child(if form.filesystem {
                    "允许访问的目录"
                } else {
                    "附加参数（可选）"
                })
                .child(
                    Button::new("npm-add-directory")
                        .small()
                        .label("添加工作目录作为参数")
                        .disabled(t.directory.is_none())
                        .on_click(cx.listener(move |s, _, w, cx| {
                            if !s.current_npm(revision) {
                                return;
                            }
                            let t = &s.studio.tools;
                            if let (Some(f), Some(path)) =
                                (&t.npm, t.directory.as_ref().and_then(|p| p.to_str()))
                                && !f.advanced
                                && !path.chars().any(char::is_control)
                            {
                                f.extra.update(cx, |input, cx| {
                                    let mut args = input.value().to_string();
                                    if !args.is_empty() && !args.ends_with('\n') {
                                        args.push('\n');
                                    }
                                    args.push_str(path);
                                    input.set_value(args, w, cx);
                                });
                                s.notice.clear();
                                cx.notify();
                            }
                        })),
                ),
        )
        .child(Textarea::new(&form.extra).aria_label("附加参数"))
    }
}
