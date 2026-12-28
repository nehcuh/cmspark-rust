# 产品待办

## 体验与多智能体协作

**2026-12-28 当前决定**　原问题 49/50。#24 等待 macOS 真机。[P2.2 第二十批](superpowers/plans/2026-12-28-p22-evidence-ledger.md)已支持逐项查看依据变更。保留单助手默认。[S 组](design/2026-12-28-p22-contrast-s-results.md)简短单助手原稿 6/6，小组 4/6。小组模拟查证加返工中位多 0.62%，含等待多 25.48%。[局部提示](design/2026-12-28-p22-impact-results.md)没有省下查阅。下一步 D 处理证据分歧、前提与操作后果，分清只需更新出处的项目。见[项目记忆](../MEMORY.md)。以下按日期保留各轮结论。

按[统一改进顺序与验收记录](superpowers/plans/2026-12-26-integrated-delivery.md)推进。40 个体验问题和 10 个协作问题在同一张表里跟踪。每条路径分别记录实现、已观察结果和仍需验证的场景。设计取舍见[产品与工程复盘](design/product-engineering-principles.md)。

2026-12-27 按原条件核销 [27 个 P0](superpowers/plans/2026-12-27-p0-ledger.md)。继续跟踪[单页连接偶发超时和外部网址直连](superpowers/plans/2026-12-27-p0-ledger.md#仍需跟踪的现象)。

2026-12-27 [P1.1 对话、历史与草稿](superpowers/plans/2026-12-27-p11-ledger.md)已按原编号核销 6/6。

2026-12-27 [P1.2 同一对话连续交付](superpowers/plans/2026-12-27-p12-ledger.md)已按原编号核销 MA07、MA08 共 2/2。

2026-12-27 [P1.3 截图、会议与长任务](superpowers/plans/2026-12-27-p13-ledger.md)已实现 5 项，安装版核销 25–28。24 的 Mini 框选在 Windows 和 Linux X11 已通过，仍待 macOS 系统识字。

2026-12-27 [P1.4 预约、资料与迁移](superpowers/plans/2026-12-27-p14-ledger.md)已在 Windows 安装版核销 29、30、31、32、39 共 5/5。

2026-12-27 [P1.3 补验与 P2.1 安装、偏好和指南](superpowers/plans/2026-12-27-p21-ledger.md)已核销 33、35、36、37、40 共 5/5。累计 49/50，原清单只余 24。[P2.2 协作盲评](superpowers/plans/2026-12-27-p22-ledger.md)单独跟踪。Windows 已实施同预算对照，维持单助手默认。仍需独立试用、macOS 客户端和获准的跨日日常任务验证。

2026-12-28 [P2.2 第二轮](superpowers/plans/2026-12-28-p22-ledger.md)交付逐项原件回查、版本与结论核验、可选的一次收取许可。Windows 最终安装版完成新项目同预算对照。仍需单独验证有材料交接的审批成本与独立试用效果。

## 3.0.0 · CMspark Native V3 独立桌面助手与隔离无头浏览器架构

- [x] 独立 Rust 桌面 AI 助手：支持公网研究、来源防伪校验与按接收方指纹绑定的数据污点外发隔离，消除普通问答工具误报。
- [x] 后台隔离无头 Chrome（`--headless=new`）：临时隔离 Profile、进程树防孤儿托管、Anti-SSRF/代理持续核验及同目标人工接管与恢复。
- [x] 统一 `TaskCoordinator` 任务编排与扩展 v2 能力协商：全路径非阻塞停止、`OutcomeUnknown` 失败关闭禁重放，并完善配对状态反馈。
- [x] Calm-Precision 界面重构与旧 `Page::Web` 退役：精简导航、内联证据抽屉、Mini 统一审批卡、WCAG AA 双主题与完整键盘焦点支持。

## 2.6.0 · [快速对话与主窗口协作](https://github.com/nehcuh/cmspark-rust/issues/21)

- [x] 小猫快速对话支持自动联网、Chrome 网页任务、Mac 应用操作、MCP 和技能。两个窗口共用对话模型与思考强度，普通会话可带草稿或进行中的回复展开。
- [x] [Mac 截图快译](https://github.com/nehcuh/cmspark-rust/issues/19)先在本机识字，核对后可只发文字。提供翻译进度、停止和超时提示。
- [x] [桌面端与 Chrome 扩展图标](https://github.com/nehcuh/cmspark-rust/issues/20)统一使用 Mini 小猫。

## 2.5.0 · [主窗口自动联网](https://github.com/nehcuh/cmspark-rust/issues/17)

- [x] 模型按需检索公开网页、选择来源并阅读正文。主窗口提供设备本地日期和时区，保留显式 Chrome 任务和仅发文字入口。
- [x] [MCP 商店](https://github.com/nehcuh/cmspark-rust/issues/11)支持按完整 npm 包名查找候选，区分公开目录、手动配置和已安装服务。
- [ ] [标准版和清洁版](https://github.com/nehcuh/cmspark-rust/issues/16)的 Node 运行时与依赖管理仍在设计中。

## 2.4.0 · [可复用助手](https://github.com/nehcuh/cmspark-rust/issues/14)

- [x] 当前网页目标核对、普通网页脚本操作、独立任务窗口、用户接手。
- [x] 在会议与对话中选择摘录，归纳方法，试跑，预约并核对每次交付。
- [x] Mac 单窗口指导、预演、受控操作和读回。仅使用手动选图做视觉定位。
- [x] 有来源的单助手与两位专家对照，零匹配时不自动推荐。
- [ ] 真实跨日「一场会议 + 三个网页」对照与不同站点的后台干扰评估。在此之前不开放无人值守网页操作。
- [ ] 真实 macOS 跨进程授权后的多应用覆盖测试，与 Windows 和 Linux 原生控件操作。当前应用控制仅提供 macOS 版本。

## 2.2.1

- [x] [能力中心](https://github.com/nehcuh/cmspark-rust/issues/6)提供推荐目录、按需更新、本机个人配置发现和安装管理，接入现有 MCP 连接与文本技能。
- [x] [Windows 首次使用](https://github.com/nehcuh/cmspark-rust/issues/3)补充窗口控制、图形安装向导和对话模型选择，保留便携版和原有数据。
- [x] [外部视觉定位](https://github.com/nehcuh/cmspark-rust/issues/4)可连接用户部署的服务。未配置时使用主模型。专用服务失败时停止发送，不自动换接收方。
- [ ] 连续桌面控制仍待验收。现阶段只返回单张图片的位置建议。

## 历史决策 · [#1](https://github.com/nehcuh/cmspark-rust/issues/1)

- [x] 外部助手登记与撤销、页面选择、权限隔离、MCP 服务和联调。见[验收范围](superpowers/specs/native-assistants.md)。
- [x] [Dexter-1 本地验证](../verification/dexter/README.md)在 16 项中命中 14 个点击目标，滚动方向 4/4。仅接入自选图片预览。空白画面未主动停止、拖动落点偏离，连续系统控制未通过。
- [x] 移除 Rust 扩展不需要的 Cookie 权限。已登录页面继续通过 Chrome 配对使用，Cookie 管理退出迁移要求。
- [x] 不再单独建设企业网络扫描。保留已有人工批准的程序和交互终端，不将其统计为等价迁移。

## 暂缓的产品需求

以下需求于 2026-12-14 记录，尚未排期。当前版本不会据此保存附件原始路径或启用云同步。

## 从历史对话找回附件

用户希望点击自己曾上传的附件，重新打开或下载一份。

- 本机有原件时，支持在文件管理器中定位、打开或另存。附件路径只用于本机定位，不发送给模型，不随对话分享。
- 文件被修改、移动、删除，或在另一台设备打开时，明确提示原件状态，允许重新定位。仅记录路径无法恢复上传时的内容。
- 评估可选的原件留存，用于恢复上传时的版本。明确空间占用、保留期限和删除行为，避免把同名或已修改的文件当作原件。

## 自选外部存储与多设备同步

用户希望把对话历史、配置等存放到自选位置，例如 iCloud Drive，并在其他设备上继续使用。

- 分别选择要同步的对话和偏好，保留纯本地模式。密钥、设备授权、本机绝对路径默认留在本机。附件原件和会议录音需单独选择。
- 区分更换本机存储目录、备份恢复和持续同步。评估离线编辑、多端并发、删除冲突以及未下载到本机的云端文件，避免直接同步正在写入的数据库。
- 验收时覆盖第二台设备恢复、断网后重连、双方同时修改、暂停同步和切回本机。同步异常应可见、可重试，并能找回冲突前的内容。
