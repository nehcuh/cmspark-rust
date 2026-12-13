# CMspark Native

GitHub: [#1094](https://github.com/nehcuh/cmspark/issues/1094) · [迁移计划](../../docs/superpowers/plans/2026-12-12-rust-native.md) · [#1095 独立运行时与验收边界](../../docs/superpowers/plans/2026-12-12-rust-runtime.md)

同一份 Rust / GPUI Kit 应用提供两种启动方式。以下交付在 Apple Silicon 本机测试。未签发 Developer ID 或做公证，适合本机试装。

| 怎么用 | 功能 | 数据归属 |
| --- | --- | --- |
| 双击 CMspark Native.app | 会议录制与转写、临时 Chrome、后台任务、目录检索、菜单栏、Mini、本机模型、流式问答、停止和失败重试、标题与内容搜索、改名、置顶、归档恢复、确认删除、复制、常用指令、明暗主题 | SQLite 位于 `~/Library/Application Support/CMspark Native/conversations.sqlite3`，仅独立版使用。会话、草稿和设置为本地明文，API 密钥只在进程内输入和使用 |
| Rust 集成包中点击「原生工作台」 | 宽窗查看真实历史，发送、取消、搜索标题、改名和归档。可查看知识和技能正文、MCP 服务、浏览器状态、已授权工作区目录及可读文件 | 通过现有桌面启动器与 Companion 认证。已有模型和数据仍由 Companion 管理。该窗口草稿仅在内存中，正式退出前请保留需要的文字 |
| 同一集成包的「快速对话」、Mini 小猫聊天和已启用的快捷键 | 打开同一个原生客户端的紧凑视图，左上角展开历史 | 复用同一个桌面连接，原有快速对话指定会话、会议、截图和扩展功能仍走各自入口 |

## 独立版怎么用

打开 **CMspark Native.app** 就是独立版。打包使用 `standalone`，即使给它传 `--companion` 也不会接入旧服务。可同时保留原应用。请通过带签名和权限说明的 .app 录音，裸 Cargo 进程仅适合开发调试。首次采集时按系统提示授权。

| 入口 | 操作 | 数据与边界 |
| --- | --- | --- |
| 会议记录 | 仅麦克风保存 16 kHz 单声道 WAV。macOS 15 起可通过系统选择器选择屏幕或窗口并录制系统声音，可加麦克风，保存 MP4。也可以导入 WAV、M4A、MP4 或 Chrome 录制的单 Opus 音轨 WebM。录制前征得参会者同意 | 只保存到本机数据目录下的 `Meetings/`。导入复制原件，最大 32 GiB。录制、转写均有 3 小时上限。录制过程中可从顶部或菜单栏停止。达到上限或中断时请在访达中检查不完整文件和 `Recording-*` 目录。中断的 MP4 可能无法播放 |
| 本机转写 | 按原版清单查找 `~/.cmspark-agent/models/whisper/` 下的 GGML 模型，也可以选择文件。支持 small、medium 和 large-v3-turbo，按文件名、大小和内存中模型的 SHA-256 验证。勾选自动转写后，本次运行内新录制或导入的文件会在保存后转写 | 模型和媒体在本机读取，不随包附送权重。静态链接 whisper.cpp 与 ggml，使用 Metal。按媒体时间写带毫秒区间的 TXT。零时长字词优先并入相邻片段，孤立点标记为所在的 1 毫秒区间，不代表实际发音时长。自动转写不会调用对话模型，退出时不启动下一步 |
| 生成纪要 | 对已保存的转写点「生成纪要」，核对分段数、模型和接口后，再点「仅本次发送」。确认限 90 秒。停止会中止后续请求，已发送的文字无法撤回。使用远端前核实目的地及保密要求。程序逐条核对原句与行号，引用对应时间，写入 Markdown 草稿 | 不匹配的引用会使本次生成失败。引用核对不能保证结论属实。需复核模型整理的内容。网关可能向外转发，发送前请检查会议保密要求 |
| 浏览器 | 需本机 `/Applications/Google Chrome.app`。输入明确的 HTTP(S) 网址，读取页面、后退、点选控件、填写普通文本。控件只在读取后 30 秒内有效，页面变更后重新读取。可选择分析页面，建议由用户点选执行 | 同一个 Rust 可执行文件启动监护进程，持有独立 Chrome 和临时目录。使用私有管道与固定的隔离 DOM 函数，不连接已有标签、登录态或扩展。网页点击可能产生真实结果。只有点「分析页面」并确认「仅本次发送」才会将问题、标题、正文和可点击控件名称发给模型。网页正文可能含隐私 |
| 工作资源 | 通过系统选择器选目录，按文件名或正文搜索 Markdown 和 TXT。最多 8 层、4096 个目录项、500 份文档、每份 512 KiB、累计 8 MiB | 只读内存快照。跳过链接、隐藏条目及识别到的敏感内容。规则不能发现所有机密。关闭目录会释放快照。明确加入对话的部分仍随草稿或历史保留，需再次点发送 |
| 后台任务与菜单栏 | 查看记录、停止任务或隐藏到菜单栏。菜单可回到主窗或切换 Mini 小猫。点击小猫打开对话，拖动可移位，右键关闭小猫 | 任务在应用内运行。点「隐藏到菜单栏」可继续运行。关主窗口、Dock 退出或正常退出会检查未保存校阅，请求停止并等待收尾。异常退出后记录标为中断，不重放浏览器动作。浏览器回执只确认返回结果，网站业务是否成功仍需核对。任务日志不保存网页、表单值、目录内容或模型密钥 |

### 在 Chrome 使用独立版工作区

1. 安装与此版本一起构建的扩展。在 Chrome 的扩展管理页复制该扩展的 32 位 ID。打开原生应用「设置 → 浏览器扩展」，粘贴 ID，开启本机连接。常规端口为 23401，原版仍在运行时可选 23402。
2. 点击「复制配对码」，在扩展连接设置粘贴完整内容。配对码可以读写本机对话和资料，请勿分享。扩展只记住一个配对码，回到旧版需要重新输入旧版配对码。独立版不会读取旧服务的密钥。更换配对时会先验证新端点。验证失败时保留原有连接。启动时若凭证不可用，请检查端口和配对状态，恢复连接不会自行换码。
3. 可选「启动时自动连接」。该设置绑定当前扩展与端口。关闭连接会取消启动时自动连接。「撤销并换码」会中断扩展任务并使旧码失效。模型联网、浏览器工具和程序执行分别授权。重新启动不会自动重复之前的操作。
4. 发送附件时，可解析文本、部分文档及图片。文本合计上限 128 KiB。图片最多四张，单张 4 MiB，合计 6 MiB。原始文件不写入对话库，历史中留有文件名、摘要和模型回答，重试时需重新附上文件。若启用远程模型，附件会连同本次上下文一起发送。
5. 使用扩展操作网页时需在桌面启用浏览器工具，本地模型须能返回工具请求。侧栏逐项确认后才能读取或操作页面。配对工作区与「浏览器」页的一次性标签分享各自独立。
6. 在独立版设置中，仅保留一个已连接的扩展并点「允许编辑 5 分钟」，就可以在扩展中增删本机环境变量。密钥值不回传，关闭连接或换码都会撤销编辑权。macOS 的程序连接可在审核时按同名变量复制凭据到钥匙串。更新或删除原变量后需要单独更新连接副本。Linux 需可用的系统密钥环，Windows 使用当前用户的 DPAPI。
7. 「快速对话」共享当前对话的模型、材料和历史。发往远程模型前，浮窗会列出地址并要求确认。点击「交还侧栏」后，可以从侧栏停止这次请求。归档或删除前请先保留浮窗草稿并交还侧栏。断开最后一个扩展连接时，配对浮窗会关闭，进行中的请求会停止。
8. 在支持本地工具调用的模型中，可以让任务按清单继续执行。只有经过验证的工具回执或手工核对才会勾选进度。关闭浏览器工具、断开、撤销授权或达到预算都会停止续跑。
9. 本地模型可以申请搜索其他会话的标题和摘要、检索知识索引、召回当前会话的短摘录，或按确切名称读取技能说明。每次都要核对侧栏显示的范围。知识索引搜索不会读取文档正文。已批准的网页文字读取会在本机保存站点、删减后的文本和采集时间，按对话保留最近 48 条来源记录。读取旧摘录同样需要确认。缺少关闭回执时不会显示已关闭。
10. 按编号操作页面需要最新、完整的页面快照。下拉框按选项显示文字精确选择，遇到重复、隐藏、禁用项会停止。悬停和双击只分别发送一次 `mouseover` 或 `dblclick` 事件，页面可能不处理该事件。页面刷新或使用过一次后须重新观察。一次可核对并填写最多 8 个普通文本框。拖放只向同一页面内的两个控件派发事件，站内导航只能使用快照中匹配的同源链接。操作可能触发网站请求，请核对实际效果。
11. 只允许本机模型申请使用已分享、在当前对话手动选择的 stdio MCP 连接。先在桌面批准查询目录，实际工具、资源和提示词分别批准。程序执行和将返回内容送回模型是两次独立决定。
12. 在 macOS 上可选定应用并在桌面单独批准由当前连接发出的无参数启动请求。仅对当前连接、本地模型与所选应用有效，最多 8 小时、30 次。换码、断连、撤回或改变范围会终止权限。不会自动批准鼠标、键盘、截图或文件操作。

### 通过侧栏分派任务

使用支持工具调用的本机模型。在原对话提出需求，例如“分别检查这两段说明，列出矛盾和需要核对的原句”。创建计划、启动子任务、读取报告和复核都需要在侧栏逐次确认。每个子任务只收到任务说明，不共享其他会话和工具权限。并行上限为 5 项。计划最多包含 32 项任务，每项最多尝试 3 次。前置任务的报告收齐、各项标准复核通过后，才能派发依赖它的任务。

任务板显示步骤依赖、待复核结果、你已确认的事实和结束时仍需留意的问题。只有在确认框明确说明需要保存时，肯定答复才写入事实。确认事实和结束任务分开处理。结束前必须核对支持本次结论的事实，或明确确认没有依据仍可结束的理由。审批期间如果有人补充了信息，需要重新核对。已结束的任务板只读。

“停止并暂停”会中断当前生成。“解除暂停”不会重放请求。主对话归档前须先结束活跃子任务，永久删除主对话也会删除其子任务。报告里的逐字引文和消息编号可以核对来源，模型判断仍需人工检查。

在侧栏的编程助手中，可选择已在桌面分享的 ACP 连接。命令和参数保留在桌面。补丁需要逐次核对，最多新增或修改 8 个普通 UTF-8 文件。每个文件单独替换。中途失败时请检查已完成的文件。

### 后台与退出

macOS 可在设置中选择关闭窗口后保留菜单栏。独立程序支持 `--status`、`--show`、`--settings`、`--stop`。调用方必须和正在运行的工作区使用同一用户目录。成功回执由界面线程确认。正在收尾的录制可能延迟退出，未保存的复核稿会阻止退出。检查进程是否退出后再替换应用。

在独立版可执行文件后加 `--settings` 可直接进入设置。已有实例会切到设置页。`--status` 的 JSON 回执包含进程号、扩展监听端口和已连接扩展数量，端口为 `null` 表示未监听。

旧命令中的 `start`、`status`、`stop` 及其 `daemon` 前缀形式也可用于独立版。`start` 在当前桌面会话前台启动，已有实例时只查询状态。`stop` 等待工作区释放目录锁，最长 20 秒，超时不会强制结束进程。`settings`、`settings-ui` 会打开原生设置。旧命令遇到指定的 `CMSPARK_DATA_DIR` 会停止，避免误控其他工作区。独立版不接管原系统服务，不支持 `--daemonize` 和命令行导出配对码。

### 从旧版迁入

1. 先退出原版，在「设置 → 从旧版导入」选择 `.cmspark-agent` 或它的完整离线备份。按 ⌘⇧. 可显示隐藏目录。先看只读预检的会话、会议、遮蔽、跳过、冲突和重复数量，再确认导入。保留原目录作为回退。单份 JSON 上限 32 MiB，总计 128 MiB。录音单份 32 GiB，总计 128 GiB。
2. 导入生成独立副本。仅当本机配置空白时可选兼容的回环模型地址和名称，重启生效。账号、密钥、浏览器登录态、工具授权及后台进程均需重新配置。工具输出和不支持的记录可能被跳过。不要直接覆盖 SQLite 文件。
3. 在「会议记录 → 校阅」复查录音、转写、纪要及修订稿之间的关系。可修订分段、批量署名、另存副本和导出。确认迁入时，在私有暂存副本上检查 WebM 的整条音轨。`.partial.webm`、未通过音轨校验和早期版本未校验的 WebM 仅归档。声学分组是基于时间戳和实际音频的匿名实验建议，需逐段核实。不会推断真实身份。
4. 「工作资源 → 本机资料 → 读取旧版资源」支持旧目录或其中的 `knowledge`、`skills`、`builtin-skills`。查看正文后才可加入当前草稿。仅识别简单元数据，技能按纯文本展示。

本机 WebM 导入由 Rust 读取容器，macOS 用系统 AudioToolbox 解码单声道或立体声 Opus，Linux 和 Windows 使用 opus-pure。覆盖旧版 Chrome 的纯音频和 VP8/VP9 视频录制。多音轨、其他编码、块内多帧封装或无法解释的时间跳变不自动转写。对于没有总时长的流式文件，在完整音频包边界截断可能无法由内容识别，请对照原录制时长。

在 macOS 的校阅页可回听原录音或从选中的分段开始播放。点击波形可以跳转。切页、启动录制或退出时会停止回放。视频画面仍需通过系统打开或导出。长纪要可以翻页查看。复制全文会写入系统剪贴板，请留意设备间剪贴板同步。

### 校阅中的转写助手

在「会议记录 → 校阅」选择一份已保存的转写或复核稿。未保存的更改需先另存。点「翻译此段」可选简体中文、繁體中文、英语、日语、韩语、法语、德语和西班牙语。仅提交当前段落正文与目标语种。在问题输入框提问会发送这一版的全部分段正文、署名和问题。两项操作都要独立核对接收模型与地址并批准。离线转写使用的 Whisper 不负责这两项推理。

每条回答需带可核对的行号与逐字引文，证据不足时可以明确说无法回答。原文匹配不保证模型的理解正确。结果保存为单独的 Markdown 记录，回到「关联档案」查看或导出。切换模型、停止任务或更换来源可能让结果无法保存。已发送的文字无法收回。macOS 配对会议单独授权音频转写和会议助手。可按已经保存的分段提问、翻译和生成纪要。屏幕与视觉能力仍需另行验收。

### 授权与任务

| 操作 | 何时执行 | 可撤销的范围 |
| --- | --- | --- |
| 浏览器 → 连接已登录的 Chrome 标签页 | 在现有 CMspark 侧栏「连接独立版」复制扩展 ID，回到原生窗口粘贴，按侧栏提示输入一次性配对码。确认当前页面后才传递本页摘要。沿用现有扩展目录更新后重新加载 | 默认只读。显式允许询问链接时，只能提议已共享的同站链接，仍要在侧栏逐次确认。切页或刷新后旧请求失效。没有该扩展时仍可用独立临时 Chrome |
| 后台任务 → 目标清单 | 每行手写一步，或让模型拆解为至多 12 步。可以选择连续起草剩余文字步骤，每步一次请求，发送目标与该步骤。提交草稿成功后才开始下一步 | 可停止，重新打开后可继续未起草的步骤。每步由用户记录核对依据，最后显式确认完成。重新核对会撤销完成状态。不能凭模型自述判断外部任务已完成 |
| 工作资源 → 程序与工具 | 选择可信可执行文件及工作目录。启动参数是 JSON 字符串数组。查看准确的启动内容后批准一次，90 秒失效。最长等待 3 分钟，标准输出上限 1 MiB，仅保留在内存中 | 子进程以当前用户权限运行，可以访问网络和目录外文件。停止会终止当前进程组，无法撤销已完成的外部操作。请勿输入凭据。加入草稿或复制后会额外留存 |
| MCP 与 ACP | 默认每次新建 stdio 会话。可为可信连接保留同一进程，仍按操作逐次批准。闲置 5 分钟或累计 30 分钟后关闭。MCP 支持列目录、指定工具调用、读取文本资源和提示词。只接受支持的参数结构。ACP 支持在同一会话追加文字任务 | 不授予反向终端、文件或权限请求。工具程序本身须可信。MCP 与 ACP 使用临时 HOME 和临时目录，子进程不会继承终端的密钥或服务登录环境。需要用户配置的服务可能无法启动。可将受信连接保存在桌面并选择是否与扩展分享。共享连接仍需审批，未开放多智能体复用子进程 |
| macOS 交互终端 | 在本机选择工作目录并单独确认，键盘焦点在终端时才能输入 | 临时 HOME，不继承用户密钥。切换对话或离开页面会清理终端，闲置 15 分钟或两小时后关闭。终端仍以当前用户权限运行 |
| MCP → HTTP 服务 | 在「工作资源 → 程序与工具」选择 MCP 目录、工具、资源或提示词，再选 HTTP 服务。填写完整端点并核对地址与参数。支持[单次 Streamable HTTP](https://modelcontextprotocol.io/specification/2025-11-25/basic/transports) 的 JSON 和 SSE 回复 | 公网 HTTPS 或显式端口的 `127.0.0.1`、`[::1]` HTTP。仅匿名请求，不带浏览器 Cookie、模型密钥或代理，不跟随跳转。服务返回的会话 ID 仅用于本次操作，结束时尝试关闭。连接中断不自动重发。工具操作即使取消也可能已在服务端生效 |
| 设置 → 登录时启动 | 仅支持 macOS 13 以上的已安装独立应用。手动切换系统登录项，必要时在系统设置中批准。下次登录打开独立应用主窗口 | 由 macOS 返回当前状态。系统找不到应用或拒绝注册时显示原因。登录不会自动开始录制或重放任务。此开关不改变集成版后台服务 |
| 系统应用 | 用户明确选择访达、预览、文本编辑或计算器，核对目标和动作后批准一次 | 仅支持无参数启动、激活和窗口显隐等固定动作。超时、进程替换或前台变化需重新核对 |
| 设置 → 检查更新 | 手动检查 GitHub 正式版本。仅允许保存匹配本机架构、更新版本且带 SHA-256 的独立 ZIP | 复核远端元数据并校验文件，禁止覆盖、自动解压和执行。未发布对应资产时只显示版本信息 |

原集成版仍负责旧账号与全量配置的写入、已有会话并发同步、完整浏览器扩展协议、常驻服务及旧自动化流程。独立版不会接管这些后台服务。两个安装包的数据目录各自独立。

## 输入缓存与完成提示

独立版在「设置 → 输入缓存」显示当前连接已保存回复的读数。服务主动返回的用量会自动统计。本机及 OpenAI 兼容协议可选择「开启用量请求」，后续流式调用会附带 `stream_options.include_usage`。开关默认关闭并立即保存。服务不支持时请关闭，客户端不会自动重发。读取 [oMLX 的用量结构](https://github.com/jundot/omlx/blob/main/omlx/server.py) 和兼容的 `prompt_cache_hit_tokens` 字段。命中率按有报告的输入 token 加权，未报告和异常值单独计数。更换模型、服务地址、密钥或退出后统计重置。已取消、未保存或过期回复不计入。该视图不能作为账单。

集成版的模型统计通过 [Companion 报表](../../docs/superpowers/specs/2026-11-24-prompt-cache.md) 查看。对话页会在当次执行结束后保留轮次上限、回复截断和缺少确认等提示。提示不写回历史，不会触发自动重试。集成版的持续执行由 Companion 与扩展管理。独立版在「后台任务」核对自己的工作清单。

## 独立版第一次使用

1. 在「设置」选择本机或远程模型。远程支持 OpenAI 兼容、Responses、Anthropic 和 Gemini 文本流。必须使用公网 HTTPS 域名，核对协议和地址、输入密钥并授权本次连接。独立版远程连接和更新使用直接 HTTPS，不自动读取代理设置。网络若把域名解析到保留的 Fake-IP 地址，服务连接会被拒绝。切换服务或撤销后中止对应请求，已经发出的内容无法收回。使用本机时请填写 OpenAI 兼容接口。默认为 `http://127.0.0.1:8000/v1`，Ollama 常用 `http://127.0.0.1:11434/v1`。仅接受 HTTP、显式端口和 IPv4 或 IPv6 回环字面量。改变地址会清空待提交密钥与模型选择。
2. 如果服务要求认证，输入 API 密钥。点「获取模型」，选择可用的对话模型，或手动填写服务支持的名称。点「保存并返回对话」。默认退出后需重新输入密钥。也可以点「加密保存此连接」，复核服务地址、协议和模型名。重新载入只填入设置，远程发送仍需确认。删除本机副本后，已启用的连接仍有效，需要另外撤销服务商令牌。不会自动读取旧版或其他应用的凭证。
3. Enter 发送，Shift + Enter 换行。⌘N 新对话，⌘K 搜索，⌘B 切换侧栏，⌘, 打开设置。指令只插入草稿。对话右上角可复制全文、改名和归档。

独立版最多允许 8 个会话并发，每个会话同时仅有一条生成任务。会议、浏览器和目录读取各有一个独立执行位置。最多发送最近 32 轮完整成功记录，连同本次输入最多约 192 KiB 文本，单条用户输入最多 128 KiB。切换会话保留正在运行的任务。回复完成或主动停止时落盘，异常断电后标记中断，未落盘的片段可能丢失。不会在启动后自动重发。模型返回的链接不执行，外部图片不下载。本机 HTTP 服务本身如何处理数据取决于所选服务。

## 其他平台

Linux 和 Windows 使用同一个 Rust 独立后台。快捷键中的 ⌘ 换成 Ctrl。两端支持对话与历史、模型连接、手动版本查询、Chrome 单页授权、后台任务、旧档预检与导入、本机目录选择、外部程序和 MCP/ACP。旧版 Chrome 的单轨 Opus WebM 由 Rust 解码，和 WAV 一样可用本机 Whisper 离线转写。配对扩展可以在逐项授权后提供会议音频、转写和录屏。Linux 和 Windows 已接入麦克风录音和选段回听，使用前需确认设备与权限。Linux 支持在新资料中启动受管 Chromium。独立临时浏览器的 Windows 路径、菜单栏、Mini 和交互式终端的跨平台能力仍需验收。

### 安装、升级与卸载

1. 在可信发布页核对架构和 ZIP 的 SHA-256。解压后阅读 `README.txt`。可直接运行其中的应用。当前预览包未签名，适合隔离测试。Linux 图形桌面需 Vulkan 驱动、系统字体和 ALSA，凭据保存需 Secret Service 密钥环。Windows x64 预览包需支持 AVX2、FMA、F16C、BMI2 的 CPU 和带系统 ICU 的 Windows 10 或 11。
2. 备份独立工作区并退出原生版。Linux 数据位于 `$XDG_DATA_HOME/cmspark-native` 或 `~/.local/share/cmspark-native`，Windows 优先使用 `%LOCALAPPDATA%\CMspark Native`。在解压目录执行下列命令，安装到当前用户，升级时也使用同一命令。

| 系统 | 命令 | 安装位置 |
| --- | --- | --- |
| Linux 终端 | `chmod +x ./cmspark-native && ./cmspark-native --install-user` | 数据目录旁的 `cmspark-native-app`，同时添加应用菜单入口 |
| Windows PowerShell | `(Start-Process -Wait -PassThru -FilePath '.\CMsparkNative.exe' -ArgumentList '--install-user').ExitCode` | `%LOCALAPPDATA%\Programs\CMspark Native`，同时添加开始菜单快捷方式 |

手动保存更新包时，Linux 需要支持用户扩展属性的目录。Windows 使用系统附件服务验证下载并检查来源标记。如未能标记来源，系统不会发布下载文件。

退出码为 0 表示成功。升级会保留上一份程序。需要回退时，在解压包中将 `--install-user` 换成 `--rollback-user`。回退只替换程序，数据库仍保留当前状态。换成 `--uninstall-user` 可清除应用、程序备份、安装记录和菜单入口，保留数据、无关文件和用于防止并发安装的空锁文件。安装器不会强停应用或接管旧版服务。遇到菜单冲突、文件已改动或占用，请先确认原因。

### 构建和验收

在仓库根目录执行以下命令。Windows 使用 Git Bash 和 Windows SDK 的 `fxc.exe`，通过 `GPUI_FXC_PATH` 指定编译器。空着色器无法通过打包检查。

```bash
nvm use
node scripts/version-lockstep.mjs --check
export CMSPARK_NATIVE_VERSION="$(node -p "require('./companion/package.json').version")"
cd rust/desktop
bin=target/release/cmspark-native
if [[ "$(node -p process.platform)" == win32 ]]; then bin="$bin.exe"; fi
cargo build --locked --release --features standalone --bin cmspark-native
archive=$(cargo run --quiet --release --locked --features standalone --example package-native -- "$bin")
archive="${archive%$'\r'}"
CMSPARK_TEST_NATIVE_ARCHIVE="$archive" cargo test --locked --features standalone --bin cmspark-native -- --ignored --exact updates::download::tests::verify_locally_packaged_release_layout
node tests/package-native.mjs "$bin" "$archive"
```

打包器在仓库 `dist-package` 新目录中生成 ZIP 和校验文件。最后一条命令依赖 Companion 的开发依赖，在临时用户目录内测试解压、菜单注册、重装、冲突拒绝和保留数据。Linux ARM64 已在隔离虚拟机验证窗口、安装和回退。Windows x64 仅完成交叉构建和 Wine 功能验证，原生窗口、系统权限和音频设备仍需在真实 Windows 环境验收。平台门禁见 [Rust desktop platform checks](../../.github/workflows/rust-desktop.yml)。

## 构建与回退

进入仓库根目录，使用仓库固定的 Node、已安装的 Companion 和扩展依赖、Xcode 工具、Rust 与 Cargo。安装 [GPUI Kit 所需平台工具](https://gpui-kit.com/docs/installation/)。锁文件固定 GPUI Kit 0.13.0。独立运行时还需要 CMake 3.25–3.x 和 libclang。打包脚本可用 uv 补齐 CMake，构建工具不会进入应用。

```sh
nvm use
node scripts/version-lockstep.mjs --check
bash rust/desktop/package-macos.sh --dmg
```

脚本在 `dist-package/Native-*` 生成独立 .app 和 ZIP，带 `--dmg` 同时生成拖放安装镜像。对本次输出的 ZIP 执行 `bash rust/desktop/tests/standalone-macos.sh <ZIP路径>` 可验证签名、依赖、空工作区和重启恢复。使用独立 Bundle ID，退出后删除这个应用即可回退。删除应用不会删除上述 SQLite 数据。独立版可用 `--jobs` 打开后台任务，macOS 另可用 `--meeting` 进入会议页。进入页面不会启动任务或录制。

集成版在仓库根目录执行以下命令，沿用项目版本与发布守卫。构建普通包时取消 `CMSPARK_RUST_DESKTOP` 并从第一步重新构建。不要在已签名的包内替换单个文件。两个变体输出路径相同，本地试装前先保留原包。回退时退出集成版，换回原包，不删除配置和会话。

```sh
nvm use
export CMSPARK_RUST_DESKTOP=1 CMSPARK_MACOS_PLATFORM=macos-arm64
bash scripts/package.sh macos-arm64
bash scripts/create-dmg.sh
```

集成包中的 `bin/desktop-native/cmspark-desktop` 由既有 launcher 调用。只接收继承的私有管道，身份错误立即退出，不提供跨服务降级。签名后固定宿主与 launcher 哈希。协议方法与版本以 [capabilities.ts](../../companion/src/desktop/capabilities.ts) 为准，Rust 只允许已实现的子集。授权和运行终态继续由原控制器决定。没有授予编辑资源、修改 MCP、浏览器选中、终端、外部代理写入或代替用户确认的权限。集成包仍包含 Node、Swift 托盘与录音组件、扩展和模型依赖。

## 验证

配对链路使用临时目录、真实 WebSocket 客户端和回环模型。在仓库根目录完成下文的依赖配置后运行 `node rust/desktop/tests/paired-host.mjs`。如要验证真实侧栏和网页控件，先构建扩展，再把 `CMSPARK_TEST_CHROME` 指向本机 Chrome for Testing 可执行文件。测试使用隔离浏览器资料。


```sh
nvm use
node scripts/version-lockstep.mjs --check
bash rust/verification/check.sh --check-receipts
cd rust/desktop
# 如果开发机未安装可用的 CMake
export PATH="$(uv run --no-project --with 'cmake>=3.25,<4' python -c 'import cmake;print(cmake.CMAKE_BIN_DIR)'):$PATH"
cargo fmt --check
cargo clippy --locked --all-targets --all-features -- -D warnings
cargo test --locked --all-targets
cargo test --locked --bin cmspark-native browser::tests::chrome_pipe -- --ignored --test-threads=1
cargo test --locked --bin cmspark-native runtime::tests::web_advice -- --ignored
cargo test --locked --bin cmspark-native browser_reviewed_address -- --ignored
# 启动可见的隔离 Chrome，仅访问本机生成的页面
cargo run --locked --release --features standalone --example headed-chrome
cargo test --locked --bin cmspark-native three_hour_opus_clock -- --ignored
# 为合成语音指定 CMSPARK_SYNTHETIC_WAV 和 CMSPARK_TEST_WHISPER_GGML 环境变量后运行
cargo test --locked --bin cmspark-native runtime::tests::synthetic_speech -- --ignored
cargo build --release --locked --no-default-features
node tests/host-smoke.mjs --dialog
node tests/host-smoke.mjs
# 已在 companion/dist 生成并签名桌面宿主后执行
node tests/host-smoke.mjs --launcher
cargo run --locked --features snapshot -- --empty
cargo run --locked --features snapshot -- --chat --dark
cargo run --locked --features snapshot -- --narrow --chat
cargo run --locked --features snapshot -- --settings
cargo run --locked --features snapshot -- --meeting
cargo run --locked --features snapshot -- --browser --dark --narrow
cargo run --locked --features snapshot -- --jobs
cargo run --locked --features snapshot -- --files
cargo run --locked --features snapshot -- --mini
cargo run --locked --example scroll
```

- 普通测试覆盖 GPUI 真实控件、回环 HTTP 模型夹具、SQLite、认证和协议状态。GPUI 测试调度器限定唤醒线程，回环测试由测试线程转发网络事件。手动启用的 `--dialog` 补跑默认忽略的桌面对话用例，测试真实 TS 服务端和合成运行事件。另两种 smoke 启动真实 release 进程，需图形登录会话。
- `snapshot` 只读内存夹具，导出实际渲染画面到 `target/native*.png`。不要分发开启此特性的二进制。旧的万行离线样机仅保留为 [scroll 压力夹具](examples/scroll.rs)，组件测试覆盖滚动跟随、复制、停止与窄窗。
- 本地状态机核对聊天回执、后台任务就绪、停止及完成编号时复用 [matches_revision](../lease/src/revision.rs)。[Anneal 回执](../verification/README.md)只证明被选函数的等值比较和终止。调用位置、会话归属、状态机、图形和最终二进制仍靠实际测试与审查。

### 录制的真机验收

在非生产工作区使用签名应用和测试内容，不操作个人浏览器资料。每次记录 OS 版本、应用摘要、操作、可见结果和媒体轨道，避免收集录制正文或任何凭证。合成测试不替代以下项目。

| 条件 | 操作与预期 |
| --- | --- |
| 首次权限 | 系统请求由操作者亲自决定。麦克风拒绝或系统选择器取消后不显示成功，开始前停止不留下可转写文件 |
| 麦克风 | 在许可环境中读测试句，观察开始后停止、回放、时长及 WAV 格式。拔出测试设备后核对错误与保留片段 |
| macOS 15 以上录屏 | 只选测试窗口，先播放合成声音，再测静音、加入麦克风和中途关闭源窗口。检查实际画面、声音、终止状态和文件权限。系统可能混合成单音轨，须回放确认两种来源 |
| 转写和纪要 | 复核 TXT 时间与原音频。取消纪要时无外发，单次批准后复核来源、纪要引用与停止状态 |
| 重开 | 强退后只可看到中断记录。不能自动重新录制、发送内容或执行外部动作 |
