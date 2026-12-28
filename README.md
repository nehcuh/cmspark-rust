# CMspark Native

用一只常驻桌面的小猫进入对话、会议记录和截图。桌面应用由 Rust 和 GPUI Kit 实现，独立管理模型连接、本地历史与后台任务。

[下载发行包](https://github.com/nehcuh/cmspark-rust/releases/latest) · [使用指南](desktop/README.md) · [可选 Chrome 扩展](chrome-extension/README.md)

主窗口和 Mini 小猫的[快速对话](desktop/README.md#快速对话的历史和输入)都提供可选的[自动联网](desktop/README.md#让模型自行查证公开资料)。开启后，支持工具调用的模型可以根据问题直接回答，或搜索并阅读公开网页，列出实际读取的来源。需要操作已登录的网页时，请使用配对的 Chrome 扩展。

## 选择安装包

| 系统 | 下载文件 |
| --- | --- |
| macOS · Apple Silicon | `CMspark-Native-v<版本>-arm64.zip` |
| Windows · x64 安装向导 | `CMspark-Native-v<版本>-windows-x64-Setup.exe` |
| Windows · x64 便携版 | `CMspark-Native-v<版本>-windows-x64.zip` |
| Linux · x64 | `CMspark-Native-v<版本>-linux-x64.zip` |

下载后对照发布页的 `SHA256SUMS`。macOS 应用使用本机签名，尚未经过 Apple 公证。Windows 安装程序、便携版和 Linux 压缩包未签名。请在可信环境中使用，并保留需要的资料。

## 第一次使用

1. **打开桌面端**　Windows 双击原名的 `-Setup.exe` 运行安装向导。改名后若直接打开应用，点「设置 → 通用 → 退出并打开安装向导」。便携版可直接使用，已安装的应用不显示这个按钮。macOS 解压后打开应用，Linux 可从解压目录运行或[安装到当前用户](desktop/README.md#安装升级与卸载)。
2. **发第一条消息**　在对话框下方点「选择模型 → 配置服务」，填写已有服务的地址和模型，按需填写密钥并确认联网。本机服务点「保存并返回对话」，远程服务点「仅本次应用此服务」。试着发送「只回复一句『已连接』」。[首次连接说明](desktop/README.md#独立版第一次使用)
3. **找回对话**　在左侧搜索标题或消息内容。要精确定位，打开对话，点「… → 复制 ID」，将完整 ID 粘贴到搜索框。主窗口历史列表默认隐藏短号。[查找与恢复](desktop/README.md#查找归档和恢复对话)
4. **按需连接 Chrome**　[加载同版本扩展](chrome-extension/README.md#使用发行包)。桌面点「配对」自动复制配对码，在侧栏粘贴一次即可。试用[仅本次引用](chrome-extension/README.md#仅本次引用)时，若接收方缺少「本机文件外发」权限，可清除选择并保留问题，或到桌面「设置 → 浏览器扩展」核对后授权，回侧栏点「重新核对」。引用只带入本轮，授权适用于同一接收方的其他对话和任务，随时可[撤销](chrome-extension/README.md#重连与撤销)。

## 常用操作

- **选择对话模型**　点输入框下方的当前模型名，选择已存连接，核对地址和模型，确认本次使用。密钥另选「加密保存此连接」。换接收方需重新核对资料授权。[模型连接](desktop/README.md#选择对话模型)
- **输入和窗口**　在「设置 → 通用」调整发送键、对话字号、小猫显隐和关窗行为。[使用 Mini 截图](desktop/README.md#小猫快捷操作)
- **连接与技能**　在设置里选「MCP」「Skill 技能」或「ACP 智能体」。可浏览推荐、复用本机配置或选择本机智能体。[配置与权限](desktop/README.md#能力中心)
- **让助手下次接着做**　从对话的「…」或一份已保存的纪要进入「我的助手」。先核对摘录并试跑，再按需安排每周汇总。需要你核对的结果集中在「能力 → 任务与交付」。[试跑、对照与定时交付](desktop/README.md#我的助手与定时交付)
- **从 Rust 预览版升级**　退出旧进程后换用新应用。保留应用数据目录，原生版可以继续读取其中的会议和对话。在 macOS 上该目录为 `~/Library/Application Support/CMspark Native/`。首次换到本仓库的版本需手动下载。
- **从集成版迁入**　两个版本使用独立数据库。请先预检会话和附件，核对模型、知识和权限。原有身份、完整远程工具、无人值守任务等仍需使用[集成版](https://github.com/nehcuh/cmspark)。
- **使用已登录的 Chrome**　在侧栏直接提问，或在主窗口、Mini 的已有对话点「当前页」引用一次。本机浏览器工具、远程网页阅读和远程逐次交互需分别授权。[网页权限与撤销](desktop/README.md#远程模型的网页权限)
- **网页巡航**　在 Chrome 侧栏的权限菜单选择[巡航档位](desktop/README.md#选择网页权限)。可以指定网站，也可以选「不限网站」直接提交桌面确认，无需填写网址。点击、填写和提交仍需逐次确认。
- **生成会议纪要**　打开「会议记录」，在「最近的会议文件」中找到已保存的转写。点击「生成纪要」，核对文字模型、接口和发送内容，再选择「仅本次发送」。网关可能把内容转交外部服务。生成后请对照原文核查引用。
- **让其他助手使用 Chrome**　在「设置 → 浏览器扩展 → 授权外部助手」为每个客户端单独登记，按次选择要共享的页面。[配置与撤销](desktop/README.md#授权外部助手)
- **操作 Mac 应用**　在主窗口或快速对话点「应用」选择本轮目标，确认启动、查看控件和点按。[应用操作](desktop/README.md#在-macos-对话中操作应用)
- **在线商店**　在「设置 → MCP → 在线商店」可直接配置已安装的 npm 包，先预览再决定是否运行。也可从「Skill 技能」查找文本技能。[商店来源](desktop/README.md#从在线商店添加)
- **Computer Use 视觉定位**　在设置里用主模型，或连接已部署的本机视觉服务。确认后在自选 PNG 上预览点击或滚动位置。[复用 Dexter MXFP8 权重](verification/dexter/BRIDGE.md)

## 桌面开发

开发交接见[项目记忆](MEMORY.md)、[仓库协作指引](AGENTS.md)和[按问题编号整理的验收记录](docs/superpowers/plans/2026-12-26-integrated-delivery.md)。分支中的验收进度与已发布安装包可能不同。

使用 Rust 2024、Cargo、libclang 与 CMake 3.25–3.x。macOS 需要 Xcode 工具，Linux 和 Windows 的系统依赖见[桌面 CI](.github/workflows/desktop.yml)。在仓库根目录执行以下命令。

```sh
cargo build --locked --release
cargo test --workspace --locked --all-targets
cargo fmt --all -- --check
cargo clippy --workspace --locked --all-targets --all-features -- -D warnings
```

macOS 可以直接执行 `bash desktop/package-macos.sh --dmg`，生成带权限说明的应用、ZIP 与拖放安装镜像。若缺少兼容的 CMake，脚本可用 uv 临时提供。其他平台的打包步骤见[使用指南](desktop/README.md#构建和验收)。

## 维护边界

查看[迁移清单与独立复核](docs/parity/checklist.md)、[逐项证据](docs/parity/coverage.md)和[产品待办](docs/backlog.md)。

- [Cargo.toml](Cargo.toml) 的 `workspace.package.version` 是桌面版本来源。更新检查只读取本仓库的正式发行包。两个 Rust crate 共享根目录锁文件。
- [desktop](desktop) 存放界面、后台、内置模板与资源。[lease](lease) 管理输入权。[verification](verification) 保留 Anneal 对单个版本比较函数的证明、反例和回执。
- [chrome-extension](chrome-extension) 是独立可选的浏览器客户端。只有构建扩展和运行[配对验收](desktop/tests/integration)时才需要 Node。单独编译桌面无需安装扩展或检出其他仓库。
- [拆分记录](docs/history/README.md) 说明源码来源与历史验收范围。请在本仓库提交原生桌面相关修改。

## 发布

先更新桌面工作区版本、扩展清单与锁、发行说明，再推送到 main。等待同一提交的桌面、扩展与配对检查完成。核对提交和版本后推送对应的 `vX.Y.Z` 标签。[发布工作流](.github/workflows/release.yml) 只取该提交在 main 上验证过的制品，复核 ZIP、FFmpeg 来源和草稿附件摘要后才公开。测试提交、分支和手动构建不会直接发版。
