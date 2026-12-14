> 以下为[拆仓前的历史记录](https://github.com/nehcuh/cmspark/blob/1e082a5012800d0dc8b70ba080c572bf6ea4e1df/docs/architecture-inventory.md)。原路径与旧版验证结果仅用于追溯。当前构建请参阅[主页](../../README.md)。

| 使用 Rust 原生对话与工作台（#1094） | Rust 进程以 GPUI Kit 渲染。独立模式由 `store.rs` 写独立 SQLite、`connection.rs` 授权，`inference` 经 `transport.rs` 请求回环或所选公网服务。集成模式由 `desktop/capabilities.ts` 与 `DesktopHostLauncher` 发放，`bridge`、`companion` 分别处理认证与窗口状态，原 Companion 仍是业务记录唯一写入方。 | macOS 选择 `CMSPARK_RUST_DESKTOP=1` 构建。菜单、快捷键和 Mini 通过 `menu-bar-agent.ts` 进入同一个桌面宿主。`tests/host-smoke.mjs` 验证真实 TS 通道与授权撤销。仅装独立包不连接旧会话。 |
| 独立版会议、网页、目录与任务（#1095） | Rust 独立工作台的 `studio.rs` 调用 `runtime.rs`，`store/jobs.rs` 负责 SQLite 作业与中断恢复。录制和本机转写共用 `meeting::local_asset`，导入及迁移通过 `transcription::validate_webm` 复用同一条 Rust WebM 和系统 Opus 解码路径，`browser` 持有临时 Chrome，`library` 只读用户选定目录，模型调用复用 `inference`。`store/migrate`、`store/speakers` 管理导入和校阅。`planner` 与 `store/plans` 管理三平台的文字任务、续写与逐项核对。`execution` 受理经确认的本机进程或 MCP 端点，`protocol` 复用同一客户端处理 stdio 与单次 Streamable HTTP。`menu/login` 读写独立程序的系统登录项，`runtime/model/review` 和 `store/speakers/response` 核实翻译和问答的来源与发布，`desktop` 复核应用目标。 | GPUI 的 `ui/studio.rs`、原生 `menu.rs`、`mini.rs` 均投递到同一个 Workspace。`ui/tabs` 和原扩展 `SelectedTabDialog.tsx` 仅在显式配对时经 `tabs` 交换单页授权。`ui/updates` 经 `updates` 手动查版本和下载。`package-macos.sh` 以 standalone 打包，`tests/standalone-macos.sh` 验收实际应用，`headed-chrome` 在隔离环境实跑正式浏览器监护入口。Linux 和 Windows 的发布窗口分别由 `tests/standalone-linux.sh`、`tests/standalone-windows.ps1` 核对。集成包编译时关闭 native-runtime，保留现有 Chrome 和已授权宿主协议。 |
| 旧会议原对话（#1095） | 会议归属复核同次导入的会话身份、版本和时间，不能凭标题关联。 | 校阅页「打开原对话」在显示和点击时分别核对，原会话已归档或删除时隐藏。 |
| 配对 Chrome 扩展与独立版（#1095） | 桌面配对在本机生成配对码，侧栏配对框交给 `background/ws-client.ts` 验证。首次绑定和端口复用由 `host/wire.rs` 管理。双方确认完成后才保存首次绑定，独立回执同步桌面配置。已配对连接通过 Rust 扩展宿主分发消息，桌面和扩展共享同一个 `Store`、凭据授权和推理入口。浏览器操作需在侧栏逐项确认。 | 回环验收 驱动现有客户端。可选真实 Chrome 消费生产 MV3。旧版凭据继续由旧服务持有。 |
| 独立版托盘与 Mini（#1095） | 关窗与菜单复用 控制服务和正常退出。只由 Mini 手势和操作菜单转发本机点击。 | 快速对话复用 Store 与浮窗，会议小窗复用录制卡片，Mac 框选与 Win32 和 X11 框选共用会议采集锁和截图结果，检索与翻译复用 host/mini，我的待办以原表和 todo.update 同步。主事件及审批回到 update_origin 绑定的发起窗口，macOS 全局热键走原托盘快速对话命令。 |
| 独立版后台、变量与任务循环（#1095） | 后台控制调用正常退出路径。本机变量只提供脱敏列表并复用私有文件写入。任务进度在既有对话事务中保存核对结果。 | 控制台参数、原生窗口、UserEnvSection 和 LoopStatusRow。用 真实客户端联调验证撤销与重发。 |
| 本机模型查询与网页来源（#1095） | 本机查询和页面操作共用 单次确认，确认后才进入 召回和检索或 来源记录。 | 同一条配对工作区工具链。通过 双客户端 与 真实生产扩展核对。 |
| 本机凭证、菜单和程序调用（#1095） | 模型连接与变量共用 系统凭证后端且分开密钥。MCP 审批沿用程序连接、执行与结果复核。应用启动绑定已选应用和当前连接。 | GPUI 设置、Chrome 设置与当前本地模型。扩展不会收到模型连接密钥。 |
| 设置、导入和模型预算（#1095） | 配置事务和旧偏好投影限制写入项。语义设置只提交已确认的候选。推理连接为本轮副本设置输出上限。 | SettingsIntentBar、双窗口输入框、导入预检、流式及工具调用、host-settings.mjs。 |
| 定时检查指定聊天（#1095） | 会话与授权持有系统选择的过滤器。单帧处理在选定内容区复核标题整行，验证应用、尺寸、标题和区域后再交给现有图片存储。 | Chrome 个人待办设置与 GPUI 停止控件。配对改变会移除范围与许可，采集不调用模型。 |
| 独立代码评审（#1095） | 请求审批与评审记录绑定连接、线程及修订。 | 扩展评审页、GPUI 和本机只读工具。交互终端连接不能写入评审。 |
| Chrome 工作区与单次截图（#1095） | 视图路由限定单连接、已知入口和回执。系统选择与会议共用系统选择器和会话互斥。预览与 Mini都使用专用端口。 | 截图待办先显示预览。Mini 页面按一次性票据领取图像，正文查询复用本机分页读取。 |
| 专家与技能归纳（#1095） | 分批读取在总量限制内生成带原文依据的批次。逐层合并检查输入预算和引文。 | 侧栏模板与技能编辑器共用审批与草稿。旧请求不能替代新确认，跨启动只记成功操作的指纹。 |
| 截图待办与笔记（#1095） | 同意范围签发一次性目标。草稿复核引文并复用原待办事务。笔记限制资料库和会话导出。 | ScreenshotTodoEntry、PersonalWorkspace、NativeObsidianSettings、host-screenshot.mjs 与 host-obsidian.mjs。 |
| 侧栏协作与报告复核（#1095） | 派发与撤销复用逐次确认和主会话授权。任务与报告在同一个 SQLite 事务内登记任务、尝试次数和首条消息。计划检查依赖、报告版本与逐字引用。摘录选择独立记录人工决定，审批时复核编辑权。 | 侧栏任务列表、BoardPanel、配对 WSClient 与双客户端测试。模型判定不自动升级为用户确认。 |
| 任务板审批与连接归属（#1095） | 主对话任务板只接受宿主逐次确认的事实及完成决定。任务板视图读取同一投影。暂停与恢复的控制权跟随经过认证的连接。上传按连接与会话限定分片和额度。 |
| 对话分组和旧档（#1095） | 项目表与成员关系以 SQLite 行标识对话。旧档由导入事务核对原 id 和创建时间。 | `thread.list`、`thread.select`、侧栏项目列表和旧档预览。用 `groups_keep_incarnations` 与 `tests/host-session.mjs` 核对同名项目、复用 id 和本地改动。 |
| 场景与专家（#1095） | 构建脚本只读原有内置清单。会话模板保存选用时的版本，安装副本只接收被动模板，工具过滤与调用端共用 `permits`。团队派发复用原有任务表。 | GPUI 指令与模板、PacksPanel、模型请求和任务板。窄窗点击、`tests/host-packs.mjs`、`tests/host-fleet.mjs` 验证版本冲突、撤销和团队回滚。 |
| 知识库、技能与关系图（#1095） | 资料表保存被动文档。关系图与详情共用相似度计算。桌面导入核对用户选择。本机模型的建议与整理经会话入口返回。 | 侧栏知识库、导入预览、知识图谱页与 SkillCraftPanel。手动保存才修改文档或技能。 |
| 对话归纳与专用目录（#1095） | 对话摘录绑定内容、行和授权。专家与技能草稿复用本机摘要许可。项目目录绑定本机选择和配置版本。 | 侧栏场景与专家、项目目录、编程助手和桌面资料检索。目录复制保留原件，不授予程序执行权。 |
| 工具历史与导出（#1095） | 操作表引用实际回答行。导出审批按连接和快照核对。 | 侧栏 HistoryPanel 和实际 TS 导出通道。第二条连接代批、超时、改动后提交均拒绝。 |
| 会议模型及旧画面文字（#1095） | 语音控制复用校验与安装。外部转写分开管理文件与实时授权。旧画面导入保存校验过的文字副本。 | GPUI 校阅、Chrome 会议与听写设置、host-meetings.mjs。 |
| 原生回听与程序交接（#1095） | 分段回听读取原始音轨。ACP 交接将已审差异交给本机补丁执行器。 | GPUI 校阅、侧栏 CodingAgentPanel 与桌面审批页。外部程序不可代用户通过复核，单个文件替换失败后停止后续写入。 |
| Linux 和 Windows 用户安装（#1095） | 打包工具构建独立 ZIP，安装器核对程序指纹、用户目录与运行锁。 | 两端 standalone 验收脚本、应用菜单和开始菜单。安装、升级、回退与移除均保留数据目录。 |
| 核对 Rust 租约和滚动夹具（#1086） | 原服务由 `ws/composer-lease.ts` 持有输入权。独立版原生浮窗和配对侧栏使用 Rust 租约注册表。`revision.rs` 的等值判断也用于本机流式回执校验。万行夹具只接合成数据。 | 差分与变异门直接导入 TS 类与真实 CAS、断连、聊天门函数。Anneal仅选择版本比较；迁移计划记录生产切换条件。 |
