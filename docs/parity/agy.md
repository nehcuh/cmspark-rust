# agy 独立核查原始清单

2026-12-14，使用本地 agy 的 gemini-4-carbon-high 审阅两仓库改动前的源码节选、用户指南和接口名，未提供主清单。审阅未直接访问浏览器、用户档案或运行时。以下保留其 34 条判断和验收标准，仅调整排版。其行号对应当时快照，部分推断已被源码及测试推翻。请用同一编号对照[复核结果](checklist.md)。

## 01 · 网页巡航、全自动档位与域白名单免确认

网页自主 · 明确缺失

> 原版依据：`AutopilotTier` 支持 `browser`/`full`/`full_protocol`/`unattended`、发送键四档芯片（#325）及 `auto_approved_domains`；新版依据：文档声明“独立版没有网页巡航或全自动档位”，`host_config.rs:347-348` 固定 `security` 三旗为 `false` 且域白名单为空，`browser/calls.rs:159` 固定 `auto_confirm_eligible: false`
>
> 验收准则：确认独立版是否维持强制逐次审批策略；若需对齐巡航，须验证三旗状态机、“我了解风险”口令武装及 L1/L2 豁免矩阵。

## 02 · 远程模型驱动浏览器与本地工具能力

网页自主 · 部分

> 原版依据：默认远程模型（如 `https://api.deepseek.com/v1`）可直接调用浏览器 CDP 与组合面工具；新版依据：文档限定“只有已配对侧栏中使用本机模型的对话可以申请操作”，远程 HTTPS 模型仅支持文本与附件对话流，不能发起网页或本机工具请求
>
> 验收准则：分别用远程模型与本机模型在配对侧栏触发网页操作，核验远程模型工具拦截提示及本机模型逐次确认闭环。

## 03 · 已登录浏览器后台操控与跨站自由导航

网页自主 · 部分

> 原版依据：后台 CDP 在人不在侧栏时仍可操控已登录 Chrome 并支持任意 URL 导航；新版依据：内置浏览器使用隔离临时 Chrome（不连已有登录态，控件 30s 失效），配对扩展 `tools.rs:62,67` 限制 `create_tab` 仅开已列 HTTPS `origin + /`，`navigate` 仅限快照同源无参链接或 MDN/Rust Book/Python 教程等白名单外链
>
> 验收准则：测试未打开站点、带查询串链接及非白名单跨站链接的拒绝提示，并验证切页或断开配对时既有授权自动撤销。

## 04 · 页面脚本执行（evaluate）、原始 HTML 读取与模型按路径上传文件

网页自主 · 明确缺失

> 原版依据：`AUTOPILOT_CONSEQUENCE_ROWS` 含 `evaluate / osascript L2`，L1 支持完整页面读写与文件上传；新版依据：文档明确“结构标签不含属性或源码。没有开放原始 HTML、任意脚本或 Cookie 管理”且“未开放按模型给出的本机路径向网站填入文件”，`tools.rs:61` `press_key` 仅限 `PageUp`/`PageDown`
>
> 验收准则：核查 `browser/tools.rs` 注册表无脚本执行与本地路径填表接口，确认文件上传与复杂按键场景由用户手动接管。

## 05 · 网页文件下载保存与页面截图/单图理解限制

网页自主 · 部分

> 原版依据：L1 支持常规浏览器截图、多模态看图辅助及文件下载；新版依据：`tools.rs:50-53` 限制 `browser_download` 仅限前台 HTTPS 同站指定目录（根/`/docs`/`/files`/`/downloads`/`/reports`）下 ≤256 KiB 的公开 UTF-8 `.txt/.json/.csv/.md` 直链，且 `screenshot`/`analyze_image` 拒绝含输入框或子框架页面
>
> 验收准则：在含输入框页面、脚本下载按钮、重定向及超限文件下验证阻断提示，核验合规直链匿名保存及确认台图片接收方复核。

## 06 · 扩展端修改设置权限与并发保存冲突保护

设置/权限 · 部分

> 原版依据：`settings-save-guard.ts` 支持从扩展 `SettingsSlideout.tsx` 即时保存配置；新版依据：`host_config.rs:21` 以 `RESTRICTED` 拦截扩展修改受限设置，侧栏仅可调整发送键、字号、输出/附件上限和会话要点（`catalog.rs:36-58`）或经 `routes.rs:420` `settings.assistant.*` 生成建议，权限项须回桌面操作
>
> 验收准则：从扩展提交受限字段 `config.set` 及多窗口并发修改，验证准确返回 `RESTRICTED` 或 `config.conflict`（`effort.rs:64`）。

## 07 · 辅助任务与视觉模型凭证继承及思考强度分级

设置/权限 · 部分

> 原版依据：`vision-config.ts` 支持视觉模型继承主模型网关认证复用看图，`llm-extract.ts` 统一注入 `auxiliary_reasoning_effort`；新版依据：「设置 → 任务模型」支持绑定本机免密方案但声明“主对话的密钥不会复制到方案中”，思考强度按主对话（默认中）与普通任务（默认轻/关）分存并受限于上游兼容接口支持
>
> 验收准则：验证主对话配密钥时各任务模型不会隐式复用凭证，测试 `task_models.rs:186` 非法模型名拦截及非标本机接口思考档位降级。

## 08 · 快速对话浮窗与多表面输入权租约（`composer.lease`）

设置/权限 · 需验证

> 原版依据：`composer-lease.ts` 提供唯一 CAS 租约状态机并由 `summoner-web.ts` 按 `role=chat`/`role=meeting` 隔离；新版依据：独立 `lease` crate、`browser.rs:339-345` 及 `routes.rs:548,810` 处理 `composer.lease.claim|release|release_overlay` 与 `overlay.shell.open`，`claim` 含 `LEASE_HOLDER_SURFACE_MISMATCH` 校验
>
> 验收准则：在主窗口、Mini 快速对话、配对侧栏与会议间交叉抢占输入及点「交还侧栏」停止请求，验证租约切换、草稿保留与断连释放一致。

## 09 · 确认台（Cockpit）与原生审批通道（区分平台差异与缺口）

设置/权限 · 部分

> 原版依据：macOS 支持托盘原生确认与 Cockpit 宽屏审批/急停，Win/Linux 因 systray2 限制须开 Chrome 确认台（属原版平台差异）；新版依据：全平台具备 GPUI 桌面原生窗口限时确认，配对单扩展可从「浏览器」页开确认中心，`routes.rs:364-374` 保留 `cockpit.bridge.*` 与 `cockpit.idle.get`
>
> 验收准则：在三平台验证独立桌面原生审批闭环，并测试单/多扩展连接下 `cockpit.bridge.*` 状态同步与多连接不代选浏览器行为。

## 10 · Outbound MCP「租手」服务端与 `cmg_` 授权钥匙

工具与代理 · 明确缺失

> 原版依据：支持 Outbound MCP（ADR-022），对外暴露 `cmspark__*` 工具集并以 `cmg_` 钥匙供外部编程助手调用已登录 Chrome；新版依据：文档声明完整远程工具仍需使用集成版，源码与文档仅实现入站 MCP 客户端，无 Outbound MCP server 与 `cmg_` 钥匙机制
>
> 验收准则：核对独立版监听端口与协议，确认未开放外部 MCP 客户端接入控制浏览器的入口且迁入说明提示清晰。

## 11 · 入站 MCP（stdio / HTTP）临时环境隔离与分步审批

工具与代理 · 部分

> 原版依据：Side Panel MCP 面板接入 stdio/HTTP server 进入 agent loop 并直接注入 `user-env` 子进程密钥；新版依据：桌面支持 stdio 与匿名单次 Streamable HTTP，但扩展对话仅限本机模型调用已分享的手选 stdio MCP，子进程使用临时 `HOME` 不继承终端环境，查目录、执行与结果回传模型须分次独立批准（闲置 5m/总 30m 关闭）
>
> 验收准则：测试依赖用户 HOME 凭证的 MCP 启动失败提示、macOS 审核时同名变量复制到钥匙串流程，以及结果送回模型前的二次确认门控。

## 12 · 桌面坐标键鼠操控（Computer Use）与宿主文件写操作（区分平台差异与缺口）

工具与代理 · 明确缺失

> 原版依据：macOS/Windows 支持 opt-in `host_computer` 白名单窗口坐标键鼠及 `host_read`/`host_write`（原版 Linux 本即为 stub/硬门拒绝，属平台差异）；新版依据：macOS/Windows 均未开放键鼠、屏幕坐标操控或 `host_write`（明确功能缺口），文档声明应用授权“不授予鼠标、键盘、截图或文件操作权限”，`routes.rs:505` `computer.maximum.get` 返回 `expiresAt: null`
>
> 验收准则：确认全平台模型工具集不含键鼠模拟与宿主写文件原语，验证 `routes.rs:394-407` `computer.*` 兼容路由不放行任何后台操控。

## 13 · 白名单应用启动与二进制签名漂移重批（区分平台差异与缺口）

工具与代理 · 部分

> 原版依据：`host_app` 支持 macOS/Windows 白名单应用启动；新版依据：文档仅开放 macOS 无参数「启动应用」（访达/预览/文本编辑/计算器或手动添加项，口令+桌面 60s 确认，限 8h/30 次），但源码 `apps/windows/mod.rs:40` 与 `registry.rs:263-299` 已含 Windows ≤256 MiB 已签名图形应用登记与 SHA-256 `drift_status`/`reapprove` 路由
>
> 验收准则：在 macOS 验证 8h/30 次配额与撤权即停；在 Windows 核验 `apps.*` 登记及应用更新后 SHA-256 漂移重批是否在桌面与侧栏完整闭环。

## 14 · 企业模块（shell / netsec / appsec）与受控程序执行

工具与代理 · 部分

> 原版依据：Mission Pack 支持 `shell_exec`（含 `execution-contract.ts` 网络/包管理正则分级）、`netsec`、`appsec`、`workspace` 供模型自动化调用；新版依据：随包 13 个模板中 2 个因模块要求保留为不可选，模型无 `shell_exec` 工具（缺口），改为桌面「程序与工具」由用户手选可执行文件与 JSON 参数单次批准（90s 有效、3m 超时、1 MiB 内存输出），保留 `modules.*` 路由
>
> 验收准则：确认 2 个受限模板不可绕过启用，验证桌面手工执行子进程的 3 分钟进程组终止、1 MiB 标准输出截断及内存不落盘规则。

## 15 · 内嵌交互终端（PTY）与 ACP 编程接力（区分平台差异与缺口）

工具与代理 · 部分

> 原版依据：内嵌终端支持 macOS/Windows（原版 Linux `unsupported` 为平台基线），ACP client（`acp/manager.ts`）连接本机编程 Agent；新版依据：文档仅说明 macOS 交互终端（临时 `HOME`、焦点输入、切页清理、闲置 15m/2h 关闭，Windows PTY 较原版存在缺口需对照 `terminal/panel.rs` 核验），ACP（`plugins.rs:263-338`）同样使用临时 `HOME` 且不授予反向终端/文件/权限请求
>
> 验收准则：测试 macOS 终端失焦禁输与超时回收，核实 Windows 下 `terminal.*` 路由的平台门控提示，并验证 ACP 单会话追加任务与 `apply_diff` 闭环。

## 16 · 多 Agent 编排、Mission Board 黑板与专家角色组队

工具与代理 · 部分

> 原版依据：Orchestrator 支持并发 worker、tab 锁、`board_complete` 等黑板协作、`stopThreadWork()` 清理矩阵、`worker-effects.ts` 副作用回执及 7 角色专家组队；新版依据：支持委派 1–4 位无工具纯文字专家或逐次确认派发子任务（`fleet.rs:150-156` 暴露 `list_workers`/`get_worker_status`/`worker_cancel`），子任务不继承网页点击审批且仅可二选一查会话摘要或知识索引，保留 `board.*` 管理路由
>
> 验收准则：验证子任务查询会话索引跳过父子关联对话、网页阅读逐次重批、停止父任务联动 `fleet.stop_all`，并核实 `board.*` 路由在扩展侧的实际行为。

## 17 · 技能提炼（`skill.craft`）与任务包扫描蒸馏/安装（`pack.distill_*`）

工具与代理 · 需验证

> 原版依据：`pack-engine.ts` 持有任务包引擎及历史提炼能力；新版依据：文档仅介绍「指令与模板」另存个人模板及只读导入 `SKILL.md`，但 `routes.rs:440,444`、`manage/drafts.rs:117-200` 与 `import/local.rs:304` 实现了 `skill.craft`、`pack.distill_page|all_scan|arm|drain|expert`、`pack.install|uninstall` 及 `pack.yaml` 识别
>
> 验收准则：从配对扩展触发技能提炼与历史批量蒸馏接口，验证本机模型限制、落盘审批及新装模板不附带目录或免确认特权。

## 18 · 系统内录屏幕音视频与外部容器导入（区分平台差异与缺口）

会议 · 部分

> 原版依据：依托 Chrome 扩展跨平台采集桌面/标签页系统音视频（`desktop-capture-guard.ts` 防误关、`meeting-video-upload.ts` 分片上传）；新版依据：独立端全平台支持 16 kHz 麦克风 WAV（限 3h），原生屏幕/窗口+系统声音 MP4 仅限 macOS 15+（Win/Linux 独立端无原生系统内录，须手动导入 ≤32 GiB WAV/M4A/MP4/单 Opus WebM 或经配对扩展 `media.rs:159-266` `meeting.video.*` 上传）
>
> 验收准则：在 macOS 15+ 验收系统声+麦克风 MP4 录制，在 Win/Linux 验收扩展分片视频上传及多音轨/异常时间跳变 WebM 不自动转写的保护提示。

## 19 · 语音识别引擎、硬件加速与说话人区分（区分平台差异与缺口）

会议 · 部分

> 原版依据：子进程运行 Whisper（Windows 提供 `whisper-vulkan-win-x64.zip`，macOS/Linux 排除）及仅 Windows 可用的 SAPI 系统语音；新版依据：全平台静态链接 `whisper.cpp`（macOS Metal 加速，内存校验 `small`/`medium`/`large-v3-turbo` SHA-256），新增 macOS 设备端系统语音（`studio.rs:421`，不支持时停止不切云端），提供匿名声学分组与 `meeting.diarize.*` 路由，无 Windows SAPI/Vulkan 独立包
>
> 验收准则：核验三款 GGML 模型 SHA-256 校验与零时长词 1ms 归并，测试 macOS 系统语音不支持语种时的本地回退提示及声学分组人工核对流程。

## 20 · 会中实时纪要/资料 vs 会后分段确认纪要与中断恢复

会议 · 部分

> 原版依据：`#986` 支持会中实时资料/纪要，`minutes-evidence.ts` 含 4 条核验路径与 `null` 画面容错，`meeting-store.ts` 重启自动 `reconcileStaleRecordings`；新版依据：纪要针对已保存转写手动触发并在 90s 内点「仅本次发送」，逐条核对原句与行号（任一引用不匹配直接令本次生成失败），中断 MP4 可能无法播放需手查 `Recording-*`，且 `assistant.rs:109` 提示仅支持本场文字（`service.rs:43` 含 `LIVE` 取消分支）
>
> 验收准则：用失配引文测试纪要生成失败拦截，核查会中实时纪要/资料是否已在独立版禁用，并验证录音意外中断后的目录残留提示。

## 21 · 校阅波形回放、多语翻译问答与画面理解（区分平台差异与缺口）

会议 · 部分

> 原版依据：支持工作台画面留帧与多模态视觉模型分析；新版依据：新增校阅台 8 语种单段翻译与带行号引文的全文问答，但点击波形跳转回放原录音仅限 macOS（Win/Linux 缺失内置回放，全平台视频均需系统打开），旧版迁入画面文字仅分页只读，新会议画面理解（`vision.rs:186-197` `meeting.visual.prepare|remove`）文档注明“屏幕与视觉能力仍需另行验收”
>
> 验收准则：在 macOS 验证切页/开录自动停播波形，在 Win/Linux 确认外部播放导出路径，并对 `meeting.visual.*` 独立画面复核授权做完整验收。

## 22 · 知识注入机制（默认自动注入 vs 手动单次引用）与库容量上限

知识 · 部分

> 原版依据：Knowledge 每次对话默认 TF-IDF top-k 自动注入 System Prompt（每篇约 500 tokens），无 8 MiB 库上限；新版依据：取消每次对话自动注入，改为扩展上下文菜单「仅本次引用」按标题/说明/标签/完整域名查找（90s 失效，手选 ≤8 项，下次发送不沿用），知识库硬限最多 500 项、总计 8 MiB，导入技能压缩包仅读 `SKILL.md` 不执行脚本
>
> 验收准则：验证第二轮提问不会隐式携带上一轮引用正文，测试超过 500 项或 8 MiB 的导入拦截及含可执行脚本技能包的安全剥离。

## 23 · 知识图谱展示上限与模型整理限制

知识 · 部分

> 原版依据：提供低语料画布与可选「让 AI 整理」（#427）；新版依据：`routes.rs:459` `knowledge.graph` 按共同标签/标题/说明关联且最多展示 200 篇，2–19 篇仅可手动请本机模型整理，20 篇以上自动聚类并保留锁定分组，修改文档时阻止旧整理结果覆盖新图
>
> 验收准则：在 2–19 篇、20–200 篇及 >200 篇规模下分别验证本机模型门控、锁定分组保留、200 篇截断提示与并发编辑防旧图回写。

## 24 · NotebookLM 导入器及 Obsidian 导出/Mermaid 渲染差异

知识 · 明确缺失

> 原版依据：内置 Side Panel NotebookLM 导入器（URL/RSS/YouTube/线程导入，ADR-011–013）、Obsidian 浏览器 Blob 下载/Vault 模板（ADR-008）及消息 Mermaid SVG 渲染（ADR-009）；新版依据：未提供 NotebookLM 导入器（明确缺失），Obsidian 改为桌面选定资料库确认范围与导出核对（`routes.rs:568` `obsidian.forget`），支持读取旧版 `knowledge`/`skills` 加入草稿
>
> 验收准则：确认扩展连接独立版时 NotebookLM 导入入口已隐藏或明确提示不支持，验证 Obsidian 导出文件核对及桌面 GPUI 对话页 Mermaid 代码块渲染表现。

## 25 · 模型检索历史与知识的范围审批及正文隔离

检索 · 部分

> 原版依据：`search_threads` 与 `search_knowledge` 作为 L1 只读工具检索历史标题/摘要与知识笔记（#439）；新版依据：仅限本机模型申请且每次须侧栏人工核对范围，`library.rs:99-173` 限制查询长度，知识索引搜索不读取文档正文，已批准网页文本按会话最多保留最近 48 条删减摘录且回读旧摘录仍需确认
>
> 验收准则：验证本机模型检索知识索引不泄露正文、网页摘录超 48 条滚动淘汰及回读旧摘录的二次确认弹窗。

## 26 · 工作资源本机目录内存快照检索与项目目录整理

检索 · 部分

> 原版依据：支持持久项目目录管理与会话归类整理；新版依据：桌面「工作资源」仅对选定目录建只读内存快照搜 MD/TXT（最多 8 层、4096 项、500 份、单份 512 KiB、总 8 MiB，跳过链接/隐藏项/识别敏感内容，关闭即释放），`manage.rs:85` 返回 `PROJECT_METHOD_DENIED` 拒绝该入口项目整理，但 `directories.rs:49-77` 含 `project_directory.pick|migration.*` 路由
>
> 验收准则：测试含软链接、隐藏文件与超限大小目录的快照过滤和关闭释放，核清 `project_directory.*` 迁移路由与 `PROJECT_METHOD_DENIED` 的触发边界。

## 27 · 独立数据库隔离与旧版迁入凭证剥离

登录存储 · 部分

> 原版依据：使用 `~/.cmspark-agent/` 统一配置与 SQLite，默认可从 `DEEPSEEK_API_KEY` 环境变量读取密钥；新版依据：独立使用 `CMspark Native` 数据目录且固定 `standalone`（传 `--companion` 亦不接旧服务），不读环境变量或旧版密钥，迁入扫描函数 `import_hides_whole_product_credentials_and_counts_the_affected_fields` 剥离全部凭证且未过音轨校验的 WebM 仅归档
>
> 验收准则：对含密钥、历史会话与 `.partial.webm` 的旧版目录执行迁入预检，确认密钥零迁入、剥离计数准确且旧版原数据库未被修改。

## 28 · 模型 API 密钥默认不落盘、代理绕过与 Fake-IP 拦截

登录存储 · 部分

> 原版依据：配置文件持久保存 API Key 与自定义网关地址，兼容系统代理网络；新版依据：默认退出即清除密钥（可选「加密保存此连接」，重载后远程发送仍需确认），远程仅限公网 HTTPS 四种文本流协议（`chat_config.rs:64`），且直接发起 HTTPS 不自动读取系统代理、域名解析命中保留 Fake-IP 时拒绝连接
>
> 验收准则：验证默认连接退出重开后密钥已清空，在系统代理与 Fake-IP 虚拟网卡环境下测试连接拒绝报错的可读性与直连恢复能力。

## 29 · Cookie 信任域关闭与单配对码扩展绑定

登录存储 · 部分

> 原版依据：`trusted_domains`（ADR-005）门控 Cookie 支撑 SSO，扩展通过 `ws_secret` 连接 Companion；新版依据：`host_config.rs:348` 置空 `trusted_domains` 并彻底关闭 Cookie 管理、不向模型返回原始 Cookie/查询字符串/片段，桌面使用 23401/23402 端口与 5 分钟配对码（扩展仅记一码，切回旧版须重贴，断开即取消启动自动连接）
>
> 验收准则：检查 `list_tabs` 返回 URL 无查询串与片段，测试首次 5 分钟超时失效、「验证并切换」端点预检及「撤销并换码」即时中断任务。

## 30 · 用户环境变量（Secrets）5 分钟单连接编辑窗与系统密钥环依赖（含平台差异）

登录存储 · 部分

> 原版依据：`user-env`（ADR-019）常驻提供子进程密钥且不进聊天；新版依据：`routes.rs:99` `user_env.list|set|delete` 仅在唯一扩展连接且桌面开启「允许编辑 5 分钟」时可增删（值不回传，断连/换码即撤），底层依赖 macOS 钥匙串（审核时按同名变量复制副本，原变量变更须单独更新副本）、Windows DPAPI 与 Linux 系统密钥环
>
> 验收准则：验证多扩展连接或超 5 分钟后编辑被拒、macOS 原变量删除后连接副本独立更新机制，以及无密钥环 Linux 环境的错误提示。

## 31 · 无人值守持续执行 Loop（#391）vs 后台目标清单与受限续跑

任务与数据 · 部分

> 原版依据：`loop-kernel.ts`/`loop-state.ts` 支持 L-1/L-3/L-5 持续执行与无人值守预算控制；新版依据：无无人值守任务，桌面「目标清单」限 ≤12 步纯文字起草且每步需人工记录核对依据才可确认完成，侧栏续跑（`routes.rs:350` `thread.run_progress.toggle`）仅限支持工具的本机模型凭验证回执或手工核对推进，结束提示不写历史不自动重试
>
> 验收准则：测试桌面 12 步清单重开续草与重核撤销完成状态，验证侧栏续跑在关工具、断连、撤权或达预算时立即停止且不采信模型口头自述完成。

## 32 · 并发槽位、32 轮/192 KiB 上下文截断与附件不入库

任务与数据 · 部分

> 原版依据：默认 `context_window: 512000`，无 32 轮或 192 KiB 传输硬上限；新版依据：最多 8 个会话并发（每会话单任务，会议/浏览器/目录读取各 1 位置），单次最多发最近 32 轮完整成功记录且总文本 ≤192 KiB（单条输入与附件文本均 ≤128 KiB，图片 ≤4 张/单张 4 MiB/总 6 MiB），原始附件不写对话库（重试须重附），异常退出标中断不自动重发
>
> 验收准则：验证超 8 并发、超 32 轮/192 KiB 文本与超限图片时的边界控制，确认历史含附件会话点重试时提示重新上传原文件。

## 33 · 个人工作中心定时窗口 OCR 与截图待办（区分平台差异与缺口）

任务与数据 · 部分

> 原版依据：0.8.0 已支持 macOS / Windows / Linux X11 前台窗口采集与待办督办（Wayland 主动导入）；新版依据：校准窗口并定时 OCR 检查标题（最长 30 分钟，截图票据 45s 失效）仅限 macOS 15.2+，Win/Linux 在 `mini.rs:245` 与 `activity/preview.rs:107` 均返回暂不支持本机截图/窗口文字 OCR（较原版缺失 Win/X11 持续窗口识别），仅能经扩展 Mini 手选单窗口截单帧（≤6 MiB）调本机多模态模型
>
> 验收准则：在 macOS 15.2+ 验证窗口切后台/尺寸改变停采与删图连带清除候选引文；在 Win/Linux 验证选整屏/标签页/带声音源被拒及取一帧即停共享。

## 34 · 输入缓存统计、常驻守护进程缺失与诊断日志脱敏（含平台差异）

任务与数据 · 部分

> 原版依据：`prompt-cache-report.mjs` 输出缓存报表（#898），提供 `launchd`/任务计划/`systemd --user` 后台常驻服务（含 Linux DEB/RPM 与无 GTK 终端菜单降级）；新版依据：仅在「设置 → 输入缓存」统计当前连接读数（可选 `include_usage` 解析 oMLX/`prompt_cache_hit_tokens`），仅发桌面 ZIP/DMG（无后台 daemon，「登录时启动」只开主窗，macOS 未公证、Win/Linux 未签名），任务日志不存网页/表单/目录/密钥且 `routes.rs:503` 丢弃 `log.event`
>
> 验收准则：验证关闭 `include_usage` 兼容不支持该参数的服务端、各平台登录自启不重放任务或录音，并核查 `history.query|export` 与本地日志无敏感正文落盘。
