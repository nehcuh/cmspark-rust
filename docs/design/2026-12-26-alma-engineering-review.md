# 从 Alma 的修复记录回看 CMspark 3.0

2026-12-26 · [产品与工程复盘](product-engineering-principles.md) · [第一轮 40 项](2026-12-26-user-experience-audit.md) · [实施计划](../superpowers/plans/2026-12-26-user-experience.md) · [验收样例](behavior-cases.json)

**先改我们判断“做完了”的方式。** 桌面能复制、扩展能收码、协议能连通，各自通过测试，用户仍可能从「仅连接当前页」走进复制 ID 的流程。今后评审一项功能时，需要从用户实际点击的入口开始，观察结果，再确认未选中的内容保持原样。停止、失败和重连要再往后走一步，验证下一次操作能否继续。

## 取证范围

对照 [yetone/alma 固定提交](https://github.com/yetone/alma/tree/0b332a3128f7d7953db341bba2ae9c4f92259aba) 和 CMspark Native `6a196bc`。公开源码、事故记录、测试与工作流分别核对，未构建或运行 Alma，未核实其线上成功率或全部 CI 的运行记录。下文区分项目约定、代码行为与我们的建议。所有外链固定到这次阅读的版本。

Alma 同时维护原生桌面、多个移动客户端及正在迁移的后端。它有 [Go 桌面和 Node、Go 两套后端](https://github.com/yetone/alma/blob/0b332a3128f7d7953db341bba2ae9c4f92259aba/README.md)，桌面与浏览器 Web UI [复用 MyGo](https://github.com/yetone/alma/blob/0b332a3128f7d7953db341bba2ae9c4f92259aba/CONTRIBUTING.md#L5-L7)。CMspark 的桌面、Mini 和插件各有合适的运行环境。没有证据表明换语言或合并 UI 框架能解决这里的体验问题。值得借鉴的是它怎样让不同实现遵守同一个用户承诺。

## 八个可以直接用于评审的做法

### 1　把反复出现的故障写成一条能被测试推翻的规则

Alma 里同一次发送的气泡曾重复浮入。本地先显示的消息、服务器回传和重新拉取的记录可能有不同 ID。[复盘 364](https://github.com/yetone/alma/blob/0b332a3128f7d7953db341bba2ae9c4f92259aba/postmortem/364-sent-bubble-floats-in-twice.md#L40-L69)将用户看见的一次发送与数据库行区分开。[桌面测试](https://github.com/yetone/alma/blob/0b332a3128f7d7953db341bba2ae9c4f92259aba/desktop-native/internal/app/sent_float_once_test.go#L138-L177)改变回传到达时机，检查同一气泡是否只播放一次入场动画。[CI](https://github.com/yetone/alma/blob/0b332a3128f7d7953db341bba2ae9c4f92259aba/.github/workflows/tests.yml#L87-L110)在 PR 与 main 上专门跑这些回归。复盘还记录了恢复旧逻辑后哪些断言会失败。

**我们采用**　一次配对、一次发送、一次审批各有其业务身份。断线后回来、窗口重绘和收到旧通知都不能再执行一次。同一操作在两个窗口可以有两个入口，只能产生一次结果。高影响改动先证明旧版会在具体步骤失败，再证明修复后通过。

### 2　给不同语言同一份输入和预期，单独说明各端实现

[静默回复样例](https://github.com/yetone/alma/blob/0b332a3128f7d7953db341bba2ae9c4f92259aba/shared/lib/noOutputReply.cases.json)区分普通文本、流式片段和完整消息。[TypeScript](https://github.com/yetone/alma/blob/0b332a3128f7d7953db341bba2ae9c4f92259aba/shared/lib/noOutputReply.test.ts#L52)、[Go 桌面](https://github.com/yetone/alma/blob/0b332a3128f7d7953db341bba2ae9c4f92259aba/desktop-native/internal/app/n4_silent_test.go#L18-L39)、[Swift](https://github.com/yetone/alma/blob/0b332a3128f7d7953db341bba2ae9c4f92259aba/ios-native/AlmaTests/SilentReplyTests.swift#L10)与[Kotlin](https://github.com/yetone/alma/blob/0b332a3128f7d7953db341bba2ae9c4f92259aba/android-native/app/src/test/java/me/yetone/alma/chat/SilentReplyTest.kt#L15)读取同一份 JSON。会话合并是另一种做法，[参考规则](https://github.com/yetone/alma/blob/0b332a3128f7d7953db341bba2ae9c4f92259aba/shared/lib/threadStateLedger.ts#L4-L26)配合[Go 测试](https://github.com/yetone/alma/blob/0b332a3128f7d7953db341bba2ae9c4f92259aba/desktop-native/internal/ledger/ledger_test.go#L84-L105)按行为对齐。不能据此推断所有客户端共用一份实现或所有测试都在默认 CI 运行。

**我们采用**　先统一有争议的输入含义，再讨论共用代码。第一批从巡航范围和配对开始，让插件表单、后台、Rust 审批和实际执行使用同一组案例。已有的 `desktop/tests/fixtures/desktop-capabilities.json` 可以核对方法集合，但不能证明用户完成了配对。

### 3　移植时保存用户能观察到的行为，明确哪些差异是有意的

Alma 的[后端迁移计划](https://github.com/yetone/alma/blob/0b332a3128f7d7953db341bba2ae9c4f92259aba/server-go/PLAN.md#L13-L46)让新旧实现接受相同的外部检查，按路由逐批接管。[运行脚本](https://github.com/yetone/alma/blob/0b332a3128f7d7953db341bba2ae9c4f92259aba/server-go/scripts/contract.sh#L1-L28)区分 Node、Go 和只经代理的模式。[历史迁移用例](https://github.com/yetone/alma/blob/0b332a3128f7d7953db341bba2ae9c4f92259aba/server-go/contract/ct_threads_pathmigrate_g7_test.go#L33-L84)还核对历史分支、重试后的记录和事件。[路由清单](https://github.com/yetone/alma/blob/0b332a3128f7d7953db341bba2ae9c4f92259aba/server-go/contract/ROUTES.md#L1-L9)统计有测试声明的路由，数值只表示声明覆盖，不能证明每种业务后果正确。

**我们采用**　沿用 CMspark 的 [迁移核对清单](../parity/checklist.md)，给最近变更补上「保留」「有意改动」「尚未实测」及对应场景。例如保留 TypeScript 版自动复制，保留 Rust 首次粘贴自动验证，淘汰预览通道手工传递 ID。两套产品的安装方式、权限边界和界面结构可以不同，不必同时运行两个后端。

### 4　缺少浏览器能力时，让用户在原问题处恢复

Alma 的[浏览器引导](https://github.com/yetone/alma/blob/0b332a3128f7d7953db341bba2ae9c4f92259aba/desktop-native/internal/app/browser_guide.go#L139-L182)按实时状态区分未安装、曾连接但离线、需更新和已就绪。[测试](https://github.com/yetone/alma/blob/0b332a3128f7d7953db341bba2ae9c4f92259aba/desktop-native/internal/app/browser_guide_test.go#L38-L92)检查旧引导何时消失。它的[继续按钮](https://github.com/yetone/alma/blob/0b332a3128f7d7953db341bba2ae9c4f92259aba/desktop-native/internal/app/browser_guide.go#L347-L365)会在用户点击后追加一条继续消息。

**我们采用**　复用已有 `Ready` 和连接状态，在原问题上显示一项下一步操作。新连接只改变就绪状态，不能自动发送。继续时核对草稿、目标页面、模型和版本，保留原问题，不向记录添加用户没有写过的内容。桌面与侧栏共用同一份状态含义，不靠解析助手回复猜测安装状态。

### 5　把用户的显式选择、默认偏好和本次有效权限分开

Alma 的[技能选择逻辑](https://github.com/yetone/alma/blob/0b332a3128f7d7953db341bba2ae9c4f92259aba/desktop-native/internal/app/composer_state.go#L566-L627)与[默认值测试](https://github.com/yetone/alma/blob/0b332a3128f7d7953db341bba2ae9c4f92259aba/desktop-native/internal/app/n1_skills_default_test.go#L5-L67)验证显式选择可以覆盖默认值，还检查实际序列化内容。[设置窗口](https://github.com/yetone/alma/blob/0b332a3128f7d7953db341bba2ae9c4f92259aba/desktop-native/internal/app/settings.go#L90-L164)只为已登记页面暂存未完成的对话框。[专用端到端测试](https://github.com/yetone/alma/blob/0b332a3128f7d7953db341bba2ae9c4f92259aba/desktop-native/internal/app/e2e_settings_keep_test.go#L91-L137)区分临时关闭与明确取消。

**我们采用**　「未选范围」「明确不限」「指定若干站点」是三种意图。「正在申请」「已获批准」「已失效」是另一组状态。选择范围不会立刻获得权限。编辑新服务时可随时返回，正式应用才改变连接。上述 Alma 例子来自技能和设置，不能据此声称 Alma 的巡航策略和我们相同。

### 6　把迟到的状态更新和当前用户输入放在一起测

[会话丢消息复盘](https://github.com/yetone/alma/blob/0b332a3128f7d7953db341bba2ae9c4f92259aba/postmortem/011-thread-state-snapshot-clobber.md#L11-L55)和[桌面合并实现](https://github.com/yetone/alma/blob/0b332a3128f7d7953db341bba2ae9c4f92259aba/desktop-native/internal/ledger/ledger.go#L296-L378)处理「开始拉取 → 本地写入 → 旧结果到达」。另一个细节是[断线提示的绘制位置](https://github.com/yetone/alma/blob/0b332a3128f7d7953db341bba2ae9c4f92259aba/desktop-native/internal/app/mainpane.go#L35-L43)。[输入法测试](https://github.com/yetone/alma/blob/0b332a3128f7d7953db341bba2ae9c4f92259aba/desktop-native/internal/app/ux4_conn_draft_test.go#L12-L53)在文字和未上屏拼音共存时模拟四次连接变化，检查焦点、文字以及 Enter 的效果。

**我们采用**　接收旧回执不能清空新输入。测试应覆盖中文输入法候选态、弹出审批、切换连接及切窗交接。优先利用现有会话标识、请求编号与版本检查，不强行复制时间戳方案。输入法用例证明的是受控界面行为，系统真机仍需另验。

### 7　测试停止之后能不能继续，也测试后台消息会不会打扰前台

[复盘 469](https://github.com/yetone/alma/blob/0b332a3128f7d7953db341bba2ae9c4f92259aba/postmortem/469-a-stop-left-the-compaction-open.md#L9-L38)记录用户停止后后台整理仍占用该对话。[Go 服务契约测试](https://github.com/yetone/alma/blob/0b332a3128f7d7953db341bba2ae9c4f92259aba/server-go/contract/ct_stop_compaction_go_test.go#L20-L104)用慢响应重现，停止后发送下一条并等待回复，同时检查后续能力没有被关闭。[后台审批测试](https://github.com/yetone/alma/blob/0b332a3128f7d7953db341bba2ae9c4f92259aba/desktop-native/internal/app/ux31_approval_notify_test.go#L9-L52)则核对同一请求只提醒一次、重连时已有请求不重复提醒、办结后提醒消失。

**我们采用**　停止 A 后立即发 A 的下一条，验证 B 仍工作，迟到的 A 不会覆盖新结果。有真实外部动作且结果未知时，继续保留核对提示并禁止自动重放。后台审批只提醒和定位，涉及看图或敏感操作仍回到对应请求核对。

### 8　既验证数据库操作的一致性，也验证用户能否找回旧结果

Alma 的[真实 SQLite 替换测试](https://github.com/yetone/alma/blob/0b332a3128f7d7953db341bba2ae9c4f92259aba/electron/database-sqlite.replaceAtSlot.etest.ts#L98-L132)验证失败后可恢复原回复和后续内容，且不能回滚别人的新分支。它还在[截断与追加之间模拟故障](https://github.com/yetone/alma/blob/0b332a3128f7d7953db341bba2ae9c4f92259aba/electron/database-sqlite.replaceAtSlot.etest.ts#L168-L224)，由[原生运行时测试任务](https://github.com/yetone/alma/blob/0b332a3128f7d7953db341bba2ae9c4f92259aba/.github/workflows/tests.yml#L57-L85)准备真实 SQLite 依赖。

**我们采用**　CMspark 的普通重试已把删旧行和创建待答行放在同一事务。下一步要解决提交之后新请求仍可能失败的问题。保存可恢复的旧版本，成功后再切换默认展示。相同思路用于证据编辑、助手复制和清理记录。不能把所有失败都解释成 SQLite 缺事务。

## 借鉴的限度

- [贡献指南](https://github.com/yetone/alma/blob/0b332a3128f7d7953db341bba2ae9c4f92259aba/CONTRIBUTING.md#L5-L22)要求查相关复盘并让一次改动聚焦一个行为。我们采用短复盘和关联测试，不要求每次小改都生成长报告。Alma 的[复盘检查工作流](https://github.com/yetone/alma/blob/0b332a3128f7d7953db341bba2ae9c4f92259aba/.github/workflows/postmortem-check.yml#L1-L20)可手动触发，默认不因提示而失败。[检查输出](https://github.com/yetone/alma/blob/0b332a3128f7d7953db341bba2ae9c4f92259aba/.github/workflows/postmortem-check.yml#L69-L86)也标明需人工判断。不能用模型打分代替实际回归。
- [契约测试入口](https://github.com/yetone/alma/blob/0b332a3128f7d7953db341bba2ae9c4f92259aba/server-go/contract/ct_helpers_test.go#L39-L51)在未设置目标地址时会正常退出。测试存在、进程退出成功和真正跑过指定场景是三件事。CMspark 的 `paired-host.mjs` 已对若干 Rust 忽略用例核对实际运行数量，值得扩展到关键用户路径。
- 不引入第二套后端、统一 UI 框架或额外的用户审批层。Alma 的「技能优先」适用于它的分发方式。CMspark 的配对、保存、取消等基础操作仍应由可预测的本地逻辑完成。

## 第二轮　我们的实现哪里偏了

### 先保留已经做对的部分

- 桌面首配已经可以自动复制，且没有顺便开启工具、远程访问或自动恢复。[当前按钮测试](../../desktop/src/host/tests.rs#L804-L828)应保留。工作区配对和一次性本机预览的用途不同，简化入口不能扩大访问范围。
- Mini 连不上个人 Chrome 时会保留原问题，已有[把未发草稿转入主窗并保留主窗旧稿的测试](../../desktop/src/host/overlay/agent_tests.rs#L147-L184)。下一步是把这个体验扩展到有附件、重新配对和审批场景。
- 已有对[停止后结果未知](../../desktop/src/host/coordinator/tests_gates.rs#L119)、[数据库繁忙时停止](../../desktop/src/host/coordinator/tests_gates.rs#L6026)、[旧任务回执不能覆盖新任务](../../desktop/src/host/coordinator/tests_gates.rs#L6413)的保护。发布流程也会[核对 main、版本标签和成功构建的提交](../../.github/workflows/release.yml#L26-L45)。这些都应继续保留。

### 六处需要修正的工程决策

**一、连接状态与操作可用性混成了一个标签。** [标题栏](../../desktop/src/ui.rs#L1070-L1084)只判断是否存在连接，而[网页任务](../../desktop/src/host/desktop_web.rs#L196-L211)要求唯一可用侧栏和[唯一有效连接](../../desktop/src/host/wire.rs#L441-L445)。两个侧栏在线时，标题可显示「扩展已连接」，网页任务却会得到 `Ready::Connect`。另一个例子是工具关闭时权限档位仍可显示「每次确认」。用户想知道“现在能不能总结这页”，重做配对通常无助于解决冲突。

将“是否配对”“当前连接数与版本”“本次动作获准程度”分别计算，由同一个状态生成标题、引导和可执行的下一步。只有无绑定时引导首配。已绑定离线时区分监听已关与正在等待，多侧栏时提示保留一个，不让用户重配。**这修正了第一轮 B2 仅按未配对、离线、在线等状态设计的不足。**

**二、移除四个按钮后，共享模式仍可能影响另一个窗口。** Mini 的 [WebReview](../../desktop/src/host/overlay/agent.rs#L16-L48)持有会话、模型、连接和模式版本。主窗的 [web_draft](../../desktop/src/host.rs#L1416)只记会话和建议标志，展开时[只带入这两项](../../desktop/src/host/overlay/expand.rs#L123-L132)。另有菜单[直接写入模式](../../desktop/src/studio.rs#L594-L597)，与[统一切换函数](../../desktop/src/host/coordinator/runtime.rs#L2760-L2773)的清理逻辑不同。发送仍有后续校验，这些差别本身不能证明越权。

拆出窗口自己的本轮意图，长期偏好另存。草稿交接记录来源、版本和目标。切模型、换页或重连后重新核对实际对象。共享的是同一审批的处理结果。另一窗口的输入选择应保持独立。先拆[把两种行为绑在一起的现有测试](../../desktop/src/ui/phase3a_tests.rs#L678-L706)，再收起旧控件。

**三、当前测试有时会保护本来应该改变的产品行为。** 例如[服务地址测试](../../desktop/src/tests.rs#L821-L874)既验证新地址不复用旧密钥，又要求当前模型被清空且旧连接返回取消。[助手保存测试](../../desktop/src/ui/delivery/tests.rs#L138-L149)明确要求正式关联材料中只有留样。[单页入口测试](../../desktop/src/ui/phase3a_tests.rs#L2247-L2254)又把「粘贴扩展 ID」所在的位置写进一个同时检查网页证据的长用例。

评审时将断言分为保留、替换、新增三组。一项修复只更新与用户决定冲突的部分。保留新目的地不复用旧密钥，替换试填就清除连接的要求，新增取消后 A 仍能回复。保留试跑材料与归纳材料的隔离，新增保存、重开、下一次实际输入均无试跑专用内容。单独检查生成的指令和摘要是否意外包含试跑内容。

**四、底层操作正确不代表按钮选对了对象。** [任务页「停止生成」](../../desktop/src/ui/studio.rs#L317-L328)进入[全局停止](../../desktop/src/main.rs#L4215-L4228)。已有[停止测试](../../desktop/src/host/coordinator/tests_gates.rs#L11876-L11884)直接调用处理函数，无法单独证明任务行关联正确。[清单删除确认](../../desktop/src/ui/goals.rs#L100-L105)只列部分后果，存储测试却分别验证了[助手消失](../../desktop/src/store/delivery/tests.rs#L65-L67)与[预约消失](../../desktop/src/store/schedules/tests.rs#L229-L232)。

让页面预览与执行消费同一份目标清单。目标版本变了必须刷新，不能把旧按钮作用到新对象。停止从实际任务行进入，验证 A 已停、B 仍在、A 的下一轮成功。删除从有关联数据的界面进入，比较提示前、确认后与重启后的对象集合。只清理无关记录时不调用整项删除。

**五、事务提交是内部成功，用户关心的是下一次失败还能找回什么。** 当前重试在同一[事务](../../desktop/src/store.rs#L1898)中[删除中断行](../../desktop/src/store.rs#L2157-L2174)并[插入待答行后提交](../../desktop/src/store.rs#L2196-L2208)。数据库不会因此处于两个写入之间的状态，但网络请求在提交后仍可能失败。应保留上一版可读片段，避免失败重试把最后可用的文本抹掉。已发出且结果不明的网页动作不得自动重放。

**六、发布验证的起点比用户的起点晚。** [扩展工作流](../../.github/workflows/extension.yml#L64-L81)跑配对协议检查，仓库定义未设置 `CMSPARK_TEST_CHROME`。[驱动脚本](../../desktop/tests/integration/paired-host.mjs#L23-L30)仅在有该配置时运行两组真实浏览器场景。即使开启，[现有 Chrome 用例](../../desktop/tests/integration/host-chrome.mjs#L169-L176)也用内部消息建立连接。[巡航步骤](../../desktop/tests/integration/host-chrome.mjs#L229-L242)还断言不填网站时提交不可用。不能据默认协议任务标绿就声称一次粘贴体验已通过，也不能推断从未有人在其他环境手动验证。

保留快的协议测试。发版候选使用临时数据与独立浏览器配置，从桌面点配对开始，检查一次粘贴、读页、断线重连、申请不限网站及停止。分别报告通过、失败、未运行和所测版本。真机自动化不可用时记录同版本人工走查，并标注自动化尚缺。只依据证据声明覆盖范围。

## 可复用的第一批样例

[behavior-cases.json](behavior-cases.json) 给出 16 个提议场景，覆盖审查 01–09 和中文输入法的额外场景。首次审查时均未接入测试。后续四个范围样例已接入两端测试，详见[实施记录](../superpowers/plans/2026-12-26-integrated-delivery.md)。字段 `given` 描述初始条件，`events` 是按序执行的动作，`expect` 只限定可观察结果。范围样例包含三个档位，实际执行时每档独立初始化。

优先用 `scope.all` 与 `scope.empty` 做第一对跨语言测试。插件对相同输入验证能否申请、发送的范围和是否要求输入网站。Rust 在临时工作区核对授权结果、实际读取和提交表单前是否仍需确认。`scope.legacy` 与 `scope.reject` 检查升级和拒绝不改变旧授权。界面类样例使用真实对应控件，禁止在预期由 UI 触发的用例里直接调用最终处理函数来冒充完整路径。

### 本轮实际核验

Windows 本地对 CMspark 跑了以下 11 个既有 Rust 测试，全部通过。它们和第一轮有重复，不能相加当作独立覆盖。新样例只验证结构与引用，未计算为测试通过项。未启动真实 Chrome、远程服务或安装包。

```powershell
cargo test --locked --offline -p cmspark-native --bin cmspark-native -- `
  chat_pair_button_copies_without_manual_id_and_keeps_permissions_off single_document_pairing_is_visible_but_off_by_default `
  origin_allowlist_never_authorizes_unlisted_sites_or_all_tab_titles `
  phase3a_mini_quick_chat_mode_sync_and_unified_inline_approval_card `
  unpaired_web_turn_does_not_fall_back_to_chat_and_can_expand_unsent `
  learn_selected_history_hold_out_an_example_then_save_and_reopen only_opted_in_updates_and_no_archived_sources `
  restart_never_rearms_queued_or_uncertain_work delete_plan_requires_a_fresh_choice_on_the_same_plan `
  phase2b_gate19_successor_task_authoritative_over_late_evidence_and_scoped_control_errors `
  address_edit_cannot_reauthorize_a_previous_key_even_in_one_ui_transaction --test-threads=1
```

命令使用本机已缓存依赖和已配置的 Rust 构建环境。检查发现，单项功能、用户承诺和发布条件有三种不同的证明方式。团队可以先用「首配一次粘贴」「只停一个任务」「试跑不进入正式输入」串通这三层，其余场景逐批接入。
