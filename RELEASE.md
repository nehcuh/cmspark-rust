## CMspark Native 3.0.0

### 独立桌面 AI 助手：开箱即用，告别未授权误报

CMspark Native 3.0.0 完成底层架构重构，定位为独立的模型无关 Rust 桌面 AI 助手，同时支持后台隔离无头浏览器与安全 Chrome 扩展协同：

- **直接对话与公网研究**：配置任意本机或远程模型即可流畅聊天；按需开启公开研究（支持多搜索引擎与严格来源防伪校验），所有对外披露严格按接收方指纹与数据污点隔离，根除普通对话误触发工具授权拦截的问题。
- **后台隔离无头 Chrome（`--headless=new`）**：桌面端可直接按需拉起临时隔离 Profile 的后台无头浏览器完成公开网页阅读与操作，内置 Anti-SSRF / DNS / 代理持续核验、进程树防孤儿清理以及同目标人工接管与恢复。
- **安全 Chrome 扩展协同（v2 能力协商）**：向下兼容 v1 鉴权帧，统一由 `TaskCoordinator` 编排本机对话、隔离无头浏览与已登录 Chrome 标签页任务；所有写操作均经过统一接收方审批卡片确认，遇到未确认状态（`OutcomeUnknown`）严格失败关闭且禁止自动重放。

### 全新 Calm-Precision 界面与证据抽屉

- **精简导航与统一能力中心**：左侧栏收口为「对话 / 会议（可隐藏）/ 能力」，旧版独立手动浏览器表单页正式退役，单页分享与扩展配对统一归口至「设置 → 浏览器扩展」。
- **内联证据抽屉与按需只读预览**：浏览器任务自动展示步骤时间线、来源与可验证结果；支持按需开启隔离页面只读预览，以及在抽屉内直接进行人工接管交互。
- **Mini 悬浮快聊同步**：主窗口与 Mini 快速对话共享模型、模式与统一内联审批卡片，并严格隔离各窗口的停止与会话归属权；支持 WCAG AA 双主题高对比度与完整键盘焦点导航。

### 下载与升级

下载对应平台的安装包，对照 `SHA256SUMS` 校验。完整退出旧进程后原位升级，保留原有本机数据目录。使用 Chrome 扩展的用户请更新到 `3.0.0` 同版本并重新加载；如扩展 ID 变化，请在桌面端「设置 → 浏览器扩展」先点「撤销并换码」，再复制新配对码粘贴到扩展侧栏。

macOS Apple Silicon 包采用本机签名，未经 Apple 公证。Windows x64 安装向导、便携版和 Linux x64 压缩包未签名。

[路线图与架构说明](https://github.com/nehcuh/cmspark-rust/blob/v3.0.0/docs/ROADMAP.md) · [设计规范](https://github.com/nehcuh/cmspark-rust/blob/v3.0.0/DESIGN.md) · [使用指南](https://github.com/nehcuh/cmspark-rust/blob/v3.0.0/desktop/README.md) · [Chrome 扩展安装说明](https://github.com/nehcuh/cmspark-rust/blob/v3.0.0/chrome-extension/README.md)
