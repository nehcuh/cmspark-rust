# CMspark 独立版迁移核查

以旧版 TypeScript 仓库 f5c185c3 和独立版 51dfe12 之后的工作区为起点。优先核查旧版 README、docs/architecture-inventory.md、实际侧栏入口和 companion/src/tool/companion-dispatch.ts 的消费者。以下清单以用户能完成的一件事为单位。统计覆盖已列出的路径，不能推断未列出的功能也已迁移。

## 如何复核

在独立版根目录运行。旧仓库只读，位置不同时传入实际路径。

```sh
uv run --no-project python scripts/parity-audit.py --self-test
uv run --no-project python scripts/parity-audit.py --legacy ../cmspark --check
uv run --no-project python scripts/parity-audit.py --legacy ../cmspark --json
uv run --no-project python scripts/parity-audit.py --legacy ../cmspark --html > /tmp/cmspark-parity.html
```

[核查脚本](../../scripts/parity-audit.py) 从两棵源码树重算消息分支、模型工具和差集，检查清单编号、证据文件与统计。下方任务结论由人沿着入口、授权、执行和回执核对。改动功能后先更新对应行，再用 `--write` 只重写统计区。脚本无需访问配对信息、日志、用户数据库或模型，无法替代实际操作。

<!-- audit:start -->

按用户任务共 **69 项**，已实现 30 项，部分实现 28 项，未实现 0 项，待验收 9 项，不再迁移 2 项。当前仍有实现差异 28 项，待验收与不再迁移的任务单列。

| 核查对象 | TypeScript | Rust 仓库 | 同名 | 仅旧版 | 仅新版 |
| --- | ---: | ---: | ---: | ---: | ---: |
| 模型工具注册名 | 82 | 67 | 61 | 21 | 6 |
| Chrome 后台消息分支 | 311 | 323 | 310 | 1 | 13 |

- 仅旧版注册的工具有 `acp_apply_diff`、`acp_cancel_session`、`acp_collect_result`、`acp_get_status`、`acp_list_agents`、`acp_propose_session`、`acp_start_session`、`delete_cookie`、`ensure_project_dir`、`evaluate`、`get_cookies`、`get_page_html`、`host_cli`、`host_computer`、`host_read`、`host_write`、`list_all_cookies`、`netsec_port_scan`、`set_cookie`、`shell_exec`、`terminal_tail_read`。
- 仅新版登记的名称有 `get_visible_page_structure`、`mcp_call_tool`、`mcp_get_prompt`、`mcp_list_resources`、`mcp_read_resource`、`scroll_to`。
- 原有扩展后台分支中，新版缺少 `cockpit.self_rect`。
- 新版扩展新增分支有 `acp.toggle_enabled`、`apps.window`、`board.release`、`board.stop`、`browser.window.status`、`browser.window.takeover`、`cockpit.picture`、`knowledge.match_context`、`native.chat.configure`、`native.cruise.get`、`native.cruise.set`、`pack.distill_cancel`、`pack.distill_page`。
- 原侧栏、旧后台和扩展分支共同出现，但 Rust 未找到同名字符串的有 22 条。候选为 `apps.set_coordinate_allowed`、`computer.model.delete`、`computer.model.download`、`computer.model.ensure_python_env`、`computer.model.get_license`、`computer.model.install_deps`、`computer.model.license_response`、`computer.model.pick_model_root`、`computer.model.pick_python_path`、`computer.model.reset_circuit_breaker`、`computer.model.set_download_source`、`computer.model.set_model_root`、`computer.model.set_python_mode`、`computer.model.set_variant`、`meeting.delete`、`netsec.authorize_task`、`outbound_mcp.grants.issue`、`outbound_mcp.grants.list`、`outbound_mcp.grants.revoke`、`outbound_mcp.grants.revoke_all`、`outbound_mcp.set_require_grant`、`shell.exec.abort`。

<!-- inventory-sha256: 764f6044a809b19a2ba91f4e0e8d570ecfb03481af0223afc920849bd0527b40 -->
<!-- audit:end -->

- 老版的模型工具取自 companion/src/llm/adapter.ts 调用的 getToolDefinitions，包含四个注入来源，扣除禁止的 osascript_eval。execution_contract_propose 仅在实验开关开启时出现。连接后才枚举的服务器工具不在旧版静态表内。新表取自 [Rust 工具装配](../../desktop/src/host/routes.rs) 的注册来源，包含可选的 MCP 代理、应用启动等。每次对话的实际工具还要按模型、连接和权限过滤。
- 两端都保留 TypeScript Chrome 前端。消息数字来自 chrome-extension/src/background/index.ts 中 handleRuntimeMessage 的 case 名。getStatus 在浏览器内处理，chat.send 可转为 chat.create 或 chat.steer，自动命名可转为 llm.oneshot。未发现同名字符串只用于初筛。动态生成的消息、状态占位和同名但行为不同的项需手工验证。
- scroll_to 是滚动入口的别名，get_visible_page_structure 只给可见结构。旧版按服务器能力动态添加 mcp_list_resources、mcp_read_resource 与 mcp_get_prompt。它们出现在新版注册表差集里，不能算成三个全新功能。相反，七个 ACP 工具名对应同一条编程助手工作流，见 D03。computer.model 开头的多条管理消息共用 A13 的运行条件。
- 已实现表示在给定范围找到可执行路径和回执。部分实现表示可完成子集。未实现表示指定动作没有可用的执行路径。待验收表示有实现、仍依赖真机、外部服务或多端联调。不再迁移表示已明确退出当前目标，保留原任务和原因，不计入已实现或剩余实现差异。**已实现不代表本次跑过端到端测试**。每行末列给出复查方法或尚缺的动作。限制涉及敏感数据或主机控制时，保留现有审批边界，单独评审需求。原始附件重取与外部同步仍在[后续需求](../backlog.md)，不计入旧版迁移差异。

[独立版第 1 号需求](https://github.com/nehcuh/cmspark-rust/issues/1)将外部助手的访问范围限定为 D09 的六个浏览器工具。它们通过独立的 MCP 服务提供，不加入对话模型的静态工具统计。旧扩展的 `outbound_mcp.*` 消息不会直接签发授权。A10、A14 按[本轮范围](../superpowers/specs/native-assistants.md)退出迁移，旧版工具名仍留在原始差集。A13 仅完成本机图片上的定位预览。

## A · 配对、网页执行和应用权限

对照旧版 chrome-extension/src/sidepanel/components/autopilot-tier.ts、companion/src/bridge/tool-definitions-catalog.json 及工具实际分派。巡航、启动应用和 MCP 是不同授权。

| 编号 | 用户任务 | 进度 | 证据 | 验收 |
| --- | --- | --- | --- | --- |
| A01 | 复制配对码、连接侧栏、撤销并换码 | 已实现 | [配对测试](../../desktop/tests/integration/host-wire.mjs)、[连接处理](../../desktop/src/host/listener.rs) | 重连后新码有效，旧码被拒，断开不重放操作 |
| A02 | 每次确认网页操作并在页面变化后作废 | 已实现 | [主窗口网页任务](../../desktop/src/host/desktop_web.rs)、[请求及回执](../../desktop/src/host/browser/calls.rs)、[浏览器测试](../../desktop/tests/integration/host-browser-real.mjs) | 拒绝不执行，导航后的旧控件需重新读取 |
| A03 | 选择每次确认、网页巡航、全自动巡航、全自动加协议四档 | 已实现 | [权限与期限](../../desktop/src/host/cruise.rs)、[执行分类](../../desktop/src/host/browser/calls.rs)、[分档测试](../../desktop/src/host/cruise/tests.rs) | 验证按站点和模型生效，断连或降档及时终止，协议限核准的页面链接，敏感动作仍需独立确认 |
| A04 | 让远端模型执行网页工具 | 部分实现 | [远程范围](../../desktop/src/host/remote_read.rs)提供五项只读操作，[请求条件](../../desktop/src/host/routes.rs)另行检查远端授权 | 验证切换模型后旧批准作废，远程请求不能继承本机巡航、工作目录或截图授权 |
| A05 | 读取页面文字、来源、控件并管理标签页 | 已实现 | [浏览器工具](../../desktop/src/host/browser/tools.rs)、[网页测试](../../desktop/tests/integration/host-browser-real.mjs) | 打开新标签、读取、核对来源并关闭，失去回执不能显示成功 |
| A06 | 查看完整 HTML 或运行自定义网页脚本 | 部分实现 | [页面结构](../../desktop/src/host/browser/tools.rs)只给可见结构，未提供旧版 get_page_html 或 evaluate | 对照结构化结果是否满足旧工作流，明确脚本和原始 HTML 边界 |
| A07 | 点击、等待、表单填写、拖放及按键 | 部分实现 | [交互定义](../../desktop/src/host/browser/tools.rs)、[控件定位](../../desktop/src/host/browser/tools/locator.rs)有控件、字段数和按键限制 | 验证多字段、过期控件、旧按键工作流及无法操作的原因 |
| A08 | 截图并分析当前页面 | 部分实现 | [图片请求](../../desktop/src/host/browser/tools/picture.rs)只处理可见视口，发送另需确认 | 分别拒绝采集和发送，长页面检查覆盖范围 |
| A09 | 下载网页文件并查找结果 | 部分实现 | [下载策略](../../desktop/src/host/browser/tools/download.rs)限定同源、大小和文本类型 | 在测试页区分支持的直链、登录下载和二进制下载，历史范围可解释 |
| A10 | 让模型管理网站 Cookie | 不再迁移 | 已登录网页继续使用 Chrome 自身的会话。[扩展权限](../../chrome-extension/package.json)移除 cookies，[执行桥](../../chrome-extension/src/background/browser-bridge.ts)删除四个旧读写入口 | [权限回归](../../chrome-extension/tests/outbound-browser.test.ts)检查清单及执行桥，确认配对后不能导出、设置或删除 Cookie |
| A11 | 在独立临时浏览器操作，或只分享一个标签页 | 已实现 | [独立窗口](../../desktop/src/headed_chrome.rs)、[指定页](../../desktop/src/tabs.rs) | 使用测试页确认两种入口范围独立、关闭后停止读取 |
| A12 | 在侧栏申请启动选中的应用 | 部分实现 | [启动范围](../../desktop/src/host/apps.rs)限 macOS 无参数启动，允许列表与桌面审批分离 | 无应用时提示选取，应用变化需复核，旧授权不能复用 |
| A13 | 配置本机视觉控制模型并操作应用窗口 | 部分实现 | 接入本机外部模型或沿用已授权主模型后，[桌面视觉定位](../../desktop/src/ui/visual_preview.rs)可在用户选定的 PNG 上预览点击或滚动位置。[主窗口应用任务](../../desktop/src/host/apps/control.rs)另可在 macOS 选定一个程序，提供指导、预演、后台与可切换模式，核对受支持的原生控件操作和搜索框输入。[Rust 校验](../../desktop/src/dexter.rs)拒绝不明确的动作 | 2.2.0 [四种尺寸回放](../../verification/dexter/proposals.json)中点击命中 14/16，另 2 次未给建议，滚动方向正确 4/4。检查停止与清空。视觉模型本身不执行截屏、拖放、键鼠输入或连续控制 |
| A14 | 在任务中申请网络扫描权限 | 不再迁移 | 取消专用网络扫描工具及授权入口。保留[程序与工具](../../desktop/src/ui/tools.rs)的手动流程，[企业路由](../../desktop/src/host/routes/enterprise.rs)不签发旧授权 | 检查模型目录未暴露 netsec_port_scan，手动运行程序和交互终端均不使任务获得扫描权限 |
| A15 | 使用工作台桥接和原有企业授权 | 部分实现 | [路由](../../desktop/src/host/routes.rs)对 cockpit.bridge.state 返回不可用，[企业路由](../../desktop/src/host/routes/enterprise.rs)未发放旧企业授权 | 核对旧 cockpit.self_rect 的消费者，分开验证普通配对和企业状态 |

## B · 聊天、设置、资料和历史

对照旧版模型适配、侧栏会话管理、知识库、技能和场景。区分能保存配置、能在主界面选中和能在请求中实际使用。

| 编号 | 用户任务 | 进度 | 证据 | 验收 |
| --- | --- | --- | --- | --- |
| B01 | 从侧栏配置本机、OpenAI 兼容、Responses、Anthropic 和 Gemini 对话 | 已实现 | [侧栏投影](../../desktop/src/host/chat_config.rs)、[请求和响应](../../desktop/src/inference/protocol.rs) | 逐个切换，保存后两端显示一致，密钥不随配置广播 |
| B02 | 分别为翻译、待办、纪要和画面选择独立模型 | 部分实现 | [任务绑定](../../desktop/src/store/host_config/tasks.rs)、[独立方案](../../desktop/src/store/host_config/profiles.rs)限制本机免密接口 | 切换和清除单项绑定后核对实际接收方，逐项复核旧远端配置 |
| B03 | 设置任务思考强度 | 已实现 | [强度选择](../../desktop/src/ui/task_models/effort.rs)、[方案](../../desktop/src/store/host_config/profiles.rs) | 检查默认值和覆盖值，服务未上报时不推断实际强度 |
| B04 | 查看模型输入缓存命中 | 已实现 | [用量解析](../../desktop/src/inference/protocol.rs)、[统计入口](../../desktop/src/main.rs) | 缺失用量与零命中分开计，异常字段不能产生虚假命中 |
| B05 | 通过 ID 定位、重命名、搜索、分叉、归档、继续及删除对话 | 已实现 | [管理](../../desktop/src/host/manage.rs)、[会话用例](../../desktop/tests/integration/host-session.mjs)、[管理用例](../../desktop/tests/integration/host-manage.mjs) | 从另一面板核对变化，进行中的请求不可被其他会话接管 |
| B06 | 管理长对话并沿用前文 | 部分实现 | [历史组装](../../desktop/src/store.rs)按轮次和字节数截断，[摘要](../../desktop/src/host/manage.rs)和[分批召回](../../desktop/src/store/recall.rs)可查更早的内容 | 以超 32 轮会话检验超限提示、旧内容召回与摘要继承 |
| B07 | 从快速对话展开历史、添加附件、语音输入和选择项目 | 待验收 | [独立浮窗](../../desktop/src/mini/chat.rs)、[配对浮窗](../../desktop/src/host/overlay/composer.rs)、[语音](../../desktop/src/host/overlay/voice.rs)、[项目](../../desktop/src/host/overlay/projects.rs) | 两种入口分别验证切换、草稿、录音权限和交还侧栏 |
| B08 | 上传文档和图片并发送给本轮模型 | 部分实现 | [文档](../../desktop/src/host/uploads/document.rs)、[图片](../../desktop/src/host/uploads/picture.rs)按格式、大小和接收方限制 | 验证多文件、过大文件、取消和重试，历史只留摘要 |
| B09 | 导入旧对话、会议和偏好 | 部分实现 | [迁移预检](../../desktop/src/store/migrate.rs)、[偏好导入](../../desktop/src/store/host_config/restore.rs)和[收据核对](../../desktop/src/store/migrate/index.rs)补录强度、标签、分组和摘要 | 使用合成备份检查重复导入、取消、源变更及不恢复的绑定与授权 |
| B10 | 导入本机知识、分组、查看图谱和查找片段 | 已实现 | [导入](../../desktop/src/store/host_resources/import.rs)、[图谱](../../desktop/src/store/host_resources/graph.rs)、[资源测试](../../desktop/tests/integration/host-resources.mjs) | 更新文档后旧分组结果不得覆盖新图，删除后索引同步 |
| B11 | 根据提问和站点匹配知识并送入对话 | 部分实现 | [匹配](../../desktop/src/store/host_resources/matched.rs)、[单次引用](../../desktop/src/host/routes/matched.rs)要求用户选择，最多八项 | 核对站点和模型，改变问题或超时后重新匹配。复核旧自动召回场景 |
| B12 | 从对话召回历史、来源、知识索引与技能说明 | 已实现 | [本机模型目录](../../desktop/src/host/browser/library.rs)、[本机检索](../../desktop/src/store/recall.rs) | 区分索引、正文和当前会话短摘录，拒绝后不发送 |
| B13 | 手动导入、让模型安装或使用技能 | 部分实现 | [本机导入](../../desktop/src/host/import/local.rs)及[公开目录](../../desktop/src/hub/market/repository.rs)读取 SKILL.md，[技能安装](../../desktop/src/store/host_resources/learn.rs)允许确认后保存纯文字模板 | 核对模型只可提交内容，不能代传文件路径、执行脚本或覆盖已安装的技能 |
| B14 | 从对话整理可复用经验 | 已实现 | [草稿](../../desktop/src/host/manage/drafts.rs)、[模型经验](../../desktop/src/store/host_resources/learn.rs)支持站点及领域资料 | 核对预览、拒绝不写入、保存后可检索，敏感信息不入库 |
| B15 | 使用内置场景、编辑个人模板及提炼专家 | 部分实现 | [安装](../../desktop/src/store/packs/install.rs)、[专家](../../desktop/src/store/packs/experts.rs)、[提炼](../../desktop/src/store/packs/distill.rs) | 逐项检查内置模板，有模块依赖的不可用模板需标明原因。会话保持原版本 |
| B16 | 从 Obsidian 读取笔记 | 已实现 | [笔记库](../../desktop/src/host/manage/obsidian.rs)、[用例](../../desktop/tests/integration/host-obsidian.mjs) | 使用样例库测试取消、重复导入和未授权目录 |
| B17 | 使用 NotebookLM 导入流程 | 待验收 | [导入面板](../../chrome-extension/src/sidepanel/components/NotebooklmImporterPanel.tsx)、[扩展转发](../../chrome-extension/src/background/index.ts)负责自动命名 | 登录测试环境后逐步核对来源、命名、结果和失败提示 |

## C · 任务、专家协作和核对结果

对照旧版 companion/src/tool/companion-dispatch.ts 的进度、看板、协作、审查和实验工具。区分模型提出了建议、实际动作完成和用户确认效果。

| 编号 | 用户任务 | 进度 | 证据 | 验收 |
| --- | --- | --- | --- | --- |
| C01 | 将目标拆成清单、连续起草并记录核对依据 | 已实现 | [清单](../../desktop/src/store/plans.rs)、[入口](../../desktop/src/ui/goals.rs) | 中途停止后从未完成步骤恢复，重新核对会撤回完成状态 |
| C02 | 根据已验证的进度持续执行 | 已实现 | [进度回执](../../desktop/src/host/progress.rs)、[执行状态](../../desktop/src/store/task_loop.rs) | 无有效回执不能自动完成，预算耗尽或断连需停止 |
| C03 | 模型主动声明任务受阻、保存原因并交还用户 | 已实现 | [进度工具](../../desktop/src/host/progress.rs)、[任务状态](../../desktop/src/store/task_loop.rs)受阻后清除续跑授权 | 原步骤需仍未完成，声明不能当作执行回执，排队续跑停止 |
| C04 | 预约任务并在重启后恢复状态 | 部分实现 | [预约](../../desktop/src/store/schedules.rs)支持单次起草与采用试跑后的周期文字交付。重启或错过后需重新确认时间，结果不明不能重约 | 检查取消、错过执行、重启和防重复执行 |
| C05 | 推荐、启动、查看和取消专家任务 | 已实现 | [专家工具](../../desktop/src/host/fleet.rs)、[协作用例](../../desktop/tests/integration/host-fleet.mjs) | 同时启动多个专家后核对隔离、结果、取消和释放 |
| C06 | 让子任务根据计划读取资料并交回复核 | 部分实现 | [协作计划](../../desktop/src/store/fleet/plan.rs)、[子任务读取](../../desktop/tests/integration/host-worker-read.mjs)使用指定范围 | 验证子任务不能继承未选择的资料和 MCP 授权，区分标题索引和全文 |
| C07 | 多个执行者领取看板任务并维持领取状态 | 部分实现 | [确认和派发](../../desktop/src/host/fleet.rs)、[执行者归属](../../desktop/src/store/fleet/cooperation.rs)、[看板](../../chrome-extension/src/sidepanel/utils/board-view.ts)按步骤启动专属执行者 | 领取即派发，90 秒后需复核，暂停、结束、跨会话及重复续期被拒。旧版让已有执行者同时领取多项的方式未沿用 |
| C08 | 在对话中创建、更新、渲染草稿和代码审查结果 | 已实现 | [注册](../../desktop/src/store/host_threads/reviews/catalog.rs)、[证据核对](../../desktop/src/store/host_threads/reviews/evidence.rs) | 缺证据时提示核查，更新草稿不覆盖已确认版本 |
| C09 | 开启实验模式后生成执行契约建议 | 已实现 | [显式启用](../../desktop/src/host/progress.rs)、[建议校验](../../desktop/src/store/task_loop/contract.rs) | 默认关闭，建议只作参考，不能成为权限、完成证据或可执行输入 |

## D · 编程、外部程序与 MCP

对照旧版 companion/src/mcp、companion/src/tool/companion-dispatch.ts 和侧栏设置。ACP 的七个模型函数属于一组工作流。连接外部 MCP 服务和允许其他程序使用 CMspark 是两个方向。

| 编号 | 用户任务 | 进度 | 证据 | 验收 |
| --- | --- | --- | --- | --- |
| D01 | 桌面保存程序连接并按对话授权工作目录 | 已实现 | [连接共享](../../desktop/src/execution/profile/panel.rs)、[目录](../../desktop/src/host/plugins/workspace.rs)、[目录测试](../../desktop/tests/integration/host-directories.mjs) | 换目录或撤销共享后旧请求失效，其他对话不能继承 |
| D02 | 让模型创建项目目录、列目录及读取工作区文件 | 部分实现 | [绑定和确认](../../desktop/src/host/plugins/workspace_read.rs)、[相对路径与文本](../../desktop/src/library/workspace.rs)、[测试](../../desktop/src/host/plugins/workspace_read/tests.rs) | 编程面板选当前对话的已共享 ACP 目录，先批准路径再确认发送，单层最多 64 项，文件最大 512 KiB、预览前 12 KiB。不自动回退到默认目录或创建新目录 |
| D03 | 通过侧栏调用编程助手，追加会话并应用补丁 | 部分实现 | [本机候选发现](../../desktop/src/ui/tools/agents.rs)、[ACP 分派](../../desktop/src/host/plugins.rs)、[手动交接与补丁](../../desktop/src/host/plugins/handoff.rs)、[多轮](../../desktop/src/host/plugins/turns.rs) | 验证开始、追加、取消、收取及补丁复核，区分操作面板与模型主动调用的七个旧工具 |
| D04 | 在终端交互或将末尾输出交给模型 | 部分实现 | [终端](../../desktop/src/ui/tools/terminal/pty.rs)、[共享](../../desktop/src/ui/tools/terminal/panel.rs)限桌面输入，完整交互限 macOS | 侧栏只读，跨平台和模型末尾读取有差异，切换会话后核对关闭 |
| D05 | 模型执行主机命令和任意文件读写并停止执行 | 部分实现 | [工具界面](../../desktop/src/ui/tools.rs)、[审批](../../desktop/src/host/plugins/reviews.rs)仅提供受控手动流程 | 复核旧 host_cli、host_read、host_write、shell_exec 与 shell.exec.abort 的范围，不能把手动启动视为模型权限 |
| D06 | 管理外部程序环境变量 | 已实现 | [变量检查及保存](../../desktop/src/host/env.rs)、[连接配置](../../desktop/src/execution/profile/panel.rs) | 使用临时变量核对指定连接生效、撤销和不回传值 |
| D07 | 在对话中选用已共享的 MCP 连接并调用工具、资源与提示词 | 部分实现 | [模型代理](../../desktop/src/host/plugins/mcp/catalog.rs)、[连接](../../desktop/src/host/plugins/mcp.rs)使用受限代理而非旧版各服务器动态函数 | 检查目录、参数、批准执行及批准返回，切换模型后权限失效 |
| D08 | 从桌面使用 HTTP MCP 服务 | 部分实现 | [在线商店](../../desktop/src/ui/tools/center/market.rs)、[设置与连接](../../desktop/src/ui/tools/center.rs)、[HTTP](../../desktop/src/protocol/http.rs)、[MCP](../../desktop/src/protocol/mcp.rs)支持单次匿名请求和流式回复 | 测试 JSON、SSE 及需身份认证的服务，确认取消后不自动重发 |
| D09 | 为外部助手签发、查看、暂停和撤销 CMspark 出站授权 | 已实现 | [桌面登记](../../desktop/src/ui/host/outbound.rs)、[授权生命周期](../../desktop/src/host/outbound/registry.rs)、[本机服务](../../desktop/src/host/outbound.rs)与[工具目录](../../desktop/src/host/outbound/catalog.rs)支持只读、逐次交互两档 | [隔离 Chrome 联调](../../desktop/tests/integration/host-browser-real.mjs)核对选页、读正文、等待加载及交互档的点击、填写、同源导航。拒绝不执行，切页和撤销后旧请求不可用 |
| D10 | 查看工具历史和任务回执 | 部分实现 | [本机历史](../../desktop/src/host/history.rs)限摘要信息 | 确认可核对运行结果，敏感参数和原始输出不写入共享历史 |

## E · 会议记录、纪要和音视频

对照旧版 chrome-extension/src/sidepanel/components/MeetingPanel.tsx 与会议本地删除逻辑。录音、转写、纪要和只读分享的批准互不代替。

本轮用四段合成录像直接核验了 [WebM 音视频结尾检查](../../desktop/src/transcription/webm/stream.rs)。Chrome MediaRecorder 和 FFmpeg 各生成一组。音视频对齐的两段都通过，音轨提前约 0.35 秒和 1 秒结束的两段都被拒绝。四段各去掉末字节后也都被拒绝。没有改动生产校验逻辑。仓内可重跑[相应边界用例](../../desktop/src/transcription/webm/tests.rs)。这些结果不覆盖真实设备权限和长时录制。

| 编号 | 用户任务 | 进度 | 证据 | 验收 |
| --- | --- | --- | --- | --- |
| E01 | 从桌面或浏览器发起和结束会议录制 | 待验收 | [桌面录音](../../desktop/src/meeting.rs)、[扩展采集](../../desktop/src/host/meetings/capture.rs)、[会议用例](../../desktop/tests/integration/host-meetings.mjs) | 多平台核对麦克风、共享来源、拒绝、断开与最终文件 |
| E02 | 导入会议文件并回听选段 | 已实现 | [导入](../../desktop/src/host/meetings/import.rs)、[音频](../../desktop/src/transcription.rs)、[工作室](../../desktop/src/studio.rs) | 用样例 WAV 和 WebM 验证时间轴、无效文件与停止 |
| E03 | 下载并登记 Whisper 与 3D Speaker 权重 | 待验收 | [模型目录](../../desktop/src/transcription/catalog.rs)、[说话人模型](../../desktop/src/transcription/embedding.rs)、[语音设置](../../desktop/src/host/meetings/speech.rs) | 分别检查网络不可用、手动选择、校验失败、登记及重启后的选择 |
| E04 | 本机转写、区分发言人并编辑署名 | 已实现 | [语音转写](../../desktop/src/transcription/recognizer.rs)、[声音分组](../../desktop/src/host/meetings/assistant/grouping.rs) | 使用两种合成语音与已校验的 large-v3-turbo、3D Speaker 验证文件转写、分组、署名和篡改拒绝。真实会议的准确率需另测 |
| E05 | 使用外部服务转写和实时字幕 | 待验收 | [外部连接](../../desktop/src/host/meetings/external.rs)、[实时处理](../../desktop/src/host/meetings/assistant/live.rs) | 本机模拟 HTTPS 服务已通过文件、实时授权和拒绝回放测试，真实外部厂商仍待验收 |
| E06 | 设置纪要模板、笔记、知识和技能 | 已实现 | [编辑](../../desktop/src/ui/minutes.rs)、[资料](../../desktop/src/host/meetings/assistant/resources.rs)、[知识快照](../../desktop/src/store/host_resources/minutes.rs) | 检查通用模板和本场副本独立、切换会议和恢复默认 |
| E07 | 从逐字稿生成纪要、核对原文和修改草稿 | 已实现 | [生成](../../desktop/src/host/meetings/assistant/generation.rs)、[修订](../../desktop/src/host/meetings/assistant/refine.rs)、[会议用例](../../desktop/tests/integration/host-meetings.mjs) | 验证模型确认、失败提示、引文与时间对应、停止和重新打开 |
| E08 | 分析会议画面并恢复异常中断的材料 | 部分实现 | [画面处理](../../desktop/src/host/meetings/assistant/vision.rs)和[重试回归](../../desktop/tests/integration/host-meetings.mjs)支持在本次授权内重新核对失败的画面 | 再次确认才发送。重启不保留授权，旧版损坏的证据文件须另行处理 |
| E09 | 将已保存的会议分享给当前侧栏 | 已实现 | [只读分享](../../desktop/src/host/meetings/share.rs)限一个连接及指定版本 | 过期、断连或修改原文后拒绝旧请求 |
| E10 | 归档、还原和清理已有会议 | 已实现 | [最近会议](../../chrome-extension/src/sidepanel/components/RecentWorkbenchMeetings.tsx)识别 desktop_managed，[归档](../../desktop/src/store/jobs/archive.rs)、[清理](../../desktop/src/store/jobs/archive/purge.rs)由桌面负责 | 管理中的会议只提示桌面归档，旧本地会议仍走原删除确认。用临时数据核对还原与清理 |

## F · 桌面交互、活动和交付

对照旧版 Mini、快捷键、工作台、系统菜单及安装流程。平台差异按真实用户路径列出，编译成功不足以代替系统集成验收。

| 编号 | 用户任务 | 进度 | 证据 | 验收 |
| --- | --- | --- | --- | --- |
| F01 | 单击小猫显示快捷入口、长按返回主窗 | 待验收 | [操作](../../desktop/src/mini/actions.rs)、[面板](../../desktop/src/mini/panel.rs)、[浮窗测试](../../desktop/tests/integration/host-mini-window.mjs) | 真机验证单击、长按、拖动、隐藏、快捷对话与会议入口 |
| F02 | 截图识字、翻译和提取待办 | 部分实现 | [区域](../../desktop/src/mini/region.rs)、[翻译](../../desktop/src/host/mini/translation.rs)、[待办](../../desktop/src/mini/todo.rs) | macOS 区域截图及其他平台 Chrome 单窗口选择分别验收，核对取消与提交 |
| F03 | 快捷检索并打开结果 | 已实现 | [检索](../../desktop/src/host/mini/search.rs)、[测试](../../desktop/tests/integration/host-mini-search.mjs) | 变更关键词后旧结果不覆盖，确认目标可打开 |
| F04 | 记录活动、维护待办和提醒 | 已实现 | [活动](../../desktop/src/store/host_activity.rs)、[提醒](../../desktop/src/store/host_activity/reminders.rs)、[测试](../../desktop/tests/integration/host-activity.mjs) | 验证新增、编辑、完成、清除及版本冲突提示 |
| F05 | 关主窗口收至托盘、恢复及明确退出 | 待验收 | [终止处理](../../desktop/src/menu/termination.rs)、[Linux 生命周期](../../desktop/tests/lifecycle-linux.sh)、[Windows 托盘](../../desktop/src/menu/windows.rs) | 在录制和已连接时分别关窗、重开、明确退出，确认无重复任务 |
| F06 | 设置登录时启动和系统快捷键 | 待验收 | [登录](../../desktop/src/menu/login.rs)、[热键](../../desktop/src/menu/hotkey.rs) | 各平台验证安装位置、重复快捷键、重登和关闭登记 |
| F07 | 检查、下载并安装新版本 | 部分实现 | [更新](../../desktop/src/updates.rs)、[安装](../../desktop/src/installer.rs)核对版本及摘要后由用户安装 | 检查架构匹配、摘要异常、取消和保留测试配置。无后台静默替换 |
| F08 | 在三种系统安装并使用原生浏览器 | 待验收 | [macOS](../../desktop/tests/standalone-macos.sh)、[Linux](../../desktop/tests/standalone-linux.sh)、[Windows](../../desktop/tests/standalone-windows.ps1) | 逐个平台核对实际安装、Chrome 定位、系统权限、更新和卸载，模拟环境不能替代真实系统 |
