## CMspark Native 2.2.0

这个版本让你能在外部 AI 助手中使用已配对的 Chrome 页面，从侧栏选择模型协议并在桌面确认切换，还可以在 Apple Silicon Mac 上试用本机视觉定位。

### 从其他助手使用一个网页

1. 在桌面打开「设置 → 浏览器扩展 → 授权外部助手」，选择 Codex、Claude Code、Kimi Code 或其他 MCP 客户端，建议先用只读范围。
2. 复制该助手的专用配置。macOS 和 Linux 上也可以检查并确认写入已有的 Codex 或 Claude Code 私人配置文件。配置包含密钥，请勿分享。
3. 在 Chrome 打开一个已配对的侧栏。让助手列出可共享页面，确认后回到桌面选择一页。只有选中的页面会交给助手。助手可能将内容发往其使用的模型服务。

只读范围包括选页、读取可见文字和等待。逐次交互另支持点击、填写普通文本和打开同源链接。读取与交互都会申请确认。一次只共享一页，最长两分钟。可随时停止、暂停全部或单独撤销。已下发的操作无法撤回，回执缺失时请先核对页面。

### Chrome 侧栏

- 对话模型支持 OpenAI Chat Completions、OpenAI Responses、Anthropic Messages 和 Google Gemini，可在侧栏查看当前协议。切换协议需要在桌面配置和授权。
- 网页权限分为「每次确认」「网页巡航」「全自动巡航」「全自动+协议」。默认每次确认。提升权限需要本机模型和桌面授权，外部助手无法继承这些权限。
- 扩展不再申请 Cookie 管理权限。浏览已登录的网站仍使用 Chrome 自己的会话。

### Dexter-1 本机定位预览

在 Apple Silicon Mac 的设置中选择一张支持尺寸的 PNG，输入英文单步指令，查看建议点击位置或滚动方向。实验仅标注自选图片，不捕获实时桌面或控制鼠标。合成图测试中有 14/16 个点击目标命中，2 个未给出建议。拖放与自动停止尚不可靠。

模型需按[安装指南](https://github.com/nehcuh/cmspark-rust/blob/v2.2.0/verification/dexter/README.md)另外准备，约 4.43 GB 的权重和 Python、MLX 环境均未包含在安装包中。

### 安装与升级

从下方选择当前系统的桌面 ZIP，对照 `SHA256SUMS` 核验。退出旧进程并替换应用，保留原有的应用数据目录。使用 Chrome 的用户请同时更新同版本扩展，重新加载后核对配对状态。macOS 包采用本机签名，未经 Apple 公证。Windows 和 Linux 包未签名。

[使用与撤销授权](https://github.com/nehcuh/cmspark-rust/blob/v2.2.0/desktop/README.md#授权外部助手) · [迁移范围与待验收项](https://github.com/nehcuh/cmspark-rust/blob/v2.2.0/docs/parity/coverage.md)
