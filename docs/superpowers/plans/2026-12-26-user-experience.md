# CMspark 用户体验优化实施计划

> **给实施者**　可使用 `superpowers:subagent-driven-development` 分任务实现并交叉复核，或用 `superpowers:executing-plans` 顺序执行。以下复选框用于跟踪实施，本次仅完成审查与规划。

**目标**　让用户能从任务出发完成配对、授权、查资料和处理个人页面，避免试填、重试或清理时影响无关工作。

**架构**　桌面和扩展使用相同的范围与连接状态定义。公开浏览、已登录 Chrome、单页本机预览保留不同的数据边界。用户界面只显示与本次任务有关的选择，接收模型、页面范围和实际执行动作由已有执行层继续校验。

**技术栈**　Rust 2024、GPUI Kit、SQLite、TypeScript、React、Plasmo、Node 22.23.4。

**依据**　[3.0 用户体验审查及 40 项验收条件](../../design/2026-12-26-user-experience-audit.md)。下列编号对应审查条目。文件以仓库根目录为基准，D 表示 `desktop/src/`，E 表示 `chrome-extension/src/`。

## 全局约束

> **实施更新**　排期和验收进度见[统一改进顺序与验收记录](2026-12-26-integrated-delivery.md)。参阅[产品与工程复盘](../../design/product-engineering-principles.md)和[Alma 工程对照](../../design/2026-12-26-alma-engineering-review.md)。[16 个验收样例](../../design/behavior-cases.json)中的四个范围样例已由两端读取。以下控件布局用于验证方案。交付依据是用户能完成任务，且未选中的资料、会话和权限不受影响。

- 指定网站可以推荐，不能成为启用网页巡航及更高档位的必填项。未获确认、旧数据缺失或解析失败都不代表用户选择了全站。
- 配对主路径是桌面点一次自动复制，插件粘贴一次。用户不需要读取、理解或传递扩展 ID。
- 默认对话无需装扩展。普通联网不可读取个人标签页，Chrome 内发起任务无需回桌面选聊天模式。保留已有公开网址直连、逐次确认、阅读来源、撤销和停止能力。
- 不删除用户数据来实现升级。保存、应用、授权、删除和停止必须对应界面写明的对象。取消不得写入，重试不自动重放可能已提交的操作。
- 不把聊天正文、剪贴板内容、网址参数或个人材料写进体验统计。下列指标均为验收目标，以测试夹具和人工走查计数。

---

## 排期与依赖

| 批次 | 独立交付 | 涉及条目 | 何时可验收 |
| --- | --- | --- | --- |
| 第一批 A | 先保护已有任务与资料，和第一批 B 并行 | 04–09、38 | 试跑、删除、编辑、停止、取消均不影响未选择的对象 |
| 第一批 B | 免填网站、单向复制配对、原地启用和重连 | 01–02、10–14 | 新装、已绑定离线、更换扩展、旧版混用四种环境通过 |
| 第一批 C | 收起四档模式，按需带入页面 | 03、15–18 | 可先用模拟连接开发，接入 B 后跑真实 Chrome。主窗、Mini、侧栏三处都测 |
| 第二批 | 草稿与历史、会议、任务持续性、知识与迁移 | 19–32、34 | 分模块发布，重启、失败、取消、换端能继续 |
| 第三批 | 连接复用、偏好、安装、商店、引用、文案 | 33、35–37、39–40 | 快捷入口与完整设置语义相同，帮助可照做 |

优先顺序按影响划分，未估算未经排期确认的人天。每个任务先写可失败的测试，确认旧行为确实触发，再改实现并运行同一用例。每个通过的任务独立提交，涉及协议的桌面端与扩展端一起验收。相关文案和帮助随功能同步改，第三批再做全量检查。

## 第一批 A　避免误用资料与误伤任务

涉及对照试跑和停止范围时，同步核对[协作优化计划 0A、0B](2026-12-26-multi-agent-collaboration.md)。这些修复可独立交付，无需等待新增编排能力。

### A1　分开试跑、正式使用和复制编辑（04、07、38）

- [ ] 按 `assistant.trial` 逐一检查试跑、保存、重开、下一次起草的真实输入。检查正式材料清单及生成的指令、摘要，防止试跑专用内容被间接带入。用 `assistant.copy_failed` 检查失败返回原稿。

改动 D `ui/delivery.rs`、`ui/delivery/view.rs`、`store/delivery.rs`，测试 D `ui/delivery/tests.rs`、`store/delivery/tests.rs`。

- [ ] 在 `learn_selected_history_hold_out_an_example_then_save_and_reopen` 中保留 A、B 两份材料，B 点「仅供试跑」。增加显式的正式材料选择 A，替换目前保存后期待 B 的断言。另测未指定正式材料时不能擅自关联任何材料。
- [ ] 将 `Editor::inputs()` 分成试跑选择和正式选择。保存前列出「以后运行会读取」的名称及是否跟随版本，`save_assistant` 只保存明确选中的正式材料。已有助手仍可查看实际关联项，无法判断旧留样意图时请用户复核后再运行，不猜测并替换来源。
- [ ] `reuse_assistant` 先在独立编辑状态加载。用缺失材料、取消复制、复制成功返回三种结果验证原稿。对照按钮改为「保存这组分工」。
- [ ] 重开助手并查看下一次起草的输入。测试断言示意如下，沿用原测试的 `data`，A 的夹具正文加入「正式材料」标记。

```rust
assert_eq!(data.len(), 1);
assert!(data[0].text.contains("正式材料"));
assert!(!data[0].text.contains("留样材料"));
```

### A2　分开记录、方法与预约（05、06）

- [ ] 按 `assistant.cleanup` 把已存在的助手和预约放进同一个界面测试。从用户点击进入，逐项比对确认框列出的对象和操作后实际变更的对象。保留整项删除的存储测试。用 `proof.cancel` 验证取消后记录版本未变。

改动 D `ui/goals.rs`、`ui/studio.rs`、`planner.rs`、`store/plans.rs`、`store/delivery.rs`、`store/schedules.rs`，测试 D `tests.rs`、`store/delivery/tests.rs`、`store/schedules/tests.rs`。

- [ ] 构造有一个预约、一份已完成记录的助手。先断言点「重新核对」再取消后版本、证据和完成状态不变。点「清理记录」后方法与预约仍各一份。
- [ ] 原证据预填到按清单和步骤区分的编辑缓存。仅保存时在计划副本上做 `reopen(i)` 和 `record(i, &proof)`，两步成功后一次 `update_plan`。旧版本冲突时提供重新加载，保留未保存文本供核对。
- [ ] 第一个可发布修正先显示删除影响清单和数量，未知影响时保留对象。随后将「清理记录」改为只清选定历史，不调 `delete_plan`。涉及当前有效试跑依据时提示需重新核对，不能静默让旧授权继续执行。
- [ ] 仅「删除助手及关联数据」可走整项删除。分别验收保留、清理记录、取消预约和删除助手四条路径。保留原有「同一清单、同一版本、确认后才删除」测试。

### A3　停止与配置只作用于目标（08、09）

- [ ] 用 `task.stop_one` 从任务行点击停止 A1，继续发送 A2 并注入 A1 迟到回复，确认 A2 能完成且 B1 还在运行。用 `settings.cancel` 拆分 D `tests.rs:821–874` 的两个判断，校验密钥不沿用和试填不打断原连接。

改动 D `ui/studio.rs`、`main.rs`、`connection.rs`、`host/book.rs`、`ui.rs`、`ui/model_picker.rs`，测试 D `tests.rs`、`connection.rs` 内的测试。

- [ ] 两个模拟模型请求 A、B 并行。点任务页 A 的停止，A 收到停止信号，B 仍产生下一段内容。再测任务完成后旧按钮不影响后来启动的同名任务。
- [ ] 用现有 `active_ticket_threads()` 生成任务行。将 `stop_selected` 内单任务处理提取为按会话和运行编号核对的操作，输入框与任务行共用。全局 `stop` 仅由明确「全部停止（N）」或确需全局停止的系统流程调用。
- [ ] 给设置页单独的编辑副本。切供应商、编辑地址或密钥时只清空草稿内不再适用的凭据、模型列表与试连结果。保存成功后才切换生效连接；主动撤销仍立即生效。
- [ ] A 生成中试填 B，分别测试返回、试连失败、确认切换。前两种不得打断 A。保留 `address_edit_cannot_reauthorize_a_previous_key_even_in_one_ui_transaction` 的旧密钥不可复用断言，并验证切换生效后的授权重核。

## 第一批 B　让 Chrome 自己完成网页任务

### B1　网站范围独立于动作档位（01、13、14）

- [ ] 让插件和桌面共同读取 `scope.all`、`scope.empty`、`scope.legacy`、`scope.reject`。同步修改 `desktop/tests/integration/host-chrome.mjs:229–242` 对必填站点和确认词的旧假设。不能只验证按钮可点击，还要核对最终动作。

改动 E `sidepanel/components/NativeCruiseControls.tsx`、`sidepanel/components/autopilot-tier.ts`、`sidepanel/utils/native-cruise.ts`、`background/native-cruise.ts`、`background/ws-client.ts`，D `host/browser/protocol_v2.rs`、`host/cruise.rs`、`host/browser/calls.rs`、`ui/host.rs`。更新 `chrome-extension/tests/native-cruise.test.ts`、D `host/cruise/tests.rs`、`desktop/README.md`。

- [ ] 先给两个菜单、消息解析、桌面预检与实际动作分派使用同一张用例表。保留旧版拒绝空清单的断言，另加明确选择全站的有效路径。新范围建议使用以下可区分的类型，服务端与插件使用一致的字段名。

```ts
type CruiseScope =
  | { kind: "all_supported" }
  | { kind: "sites"; sites: [string, ...string[]] }
```

| 输入 | 预期 |
| --- | --- |
| 三个档位分别选择不限网站，没有 sites 字段 | 可申请并核对全站范围，无需用户输入网站 |
| 指定网站但清单空、解析失败、范围未知 | 引导修正，不改变原授权 |
| 粘贴带路径的网址两次 | 显示一条规范化站点并可移除；只将站点送审 |
| 正在 A 站巡航，申请同档新增 B 站 | 批准前 B 仍需询问，拒绝后保留 A。移除 B、降档和停止立即生效 |
| 已选全站，点击提交、列全部标签、遇敏感页面或无法辨认来源 | 不因范围放宽而改为自动操作，按现有动作规则确认或交还用户 |
| 老桌面或老扩展、旧授权、缺少范围字段 | 只沿用已明确指定的站点或逐次询问。双方均支持新协议后才显示全站选项 |

- [ ] 范围同时进入申请、审批预览、当前状态、逐步执行和批量预检。将 `within_scope`、`try_consume_rule` 和 `permits_protocol` 改用同一套范围判定。仅单站允许的首页动作继续要求明确单站；全站不能被视作一个站点。
- [ ] 扩大范围、增加动作或混合变更需重新批准；纯缩小范围直接生效。双方协商新版范围能力后，移除抄写短语的交互和对应必填校验。旧端仍按兼容规则处理，不能代用户提交确认词。侧栏只展示当前有效权限与待审批差异，标明有效期、剩余次数、适用模型。桌面审批不强制跳页。
- [ ] 对照 `automatic_rule`、本地读取和协议动作逐项列出「自动」「需确认」「需接管」。首版保留档位兼容，撤下与行为不符的承诺。不同档位若没有用户可见差异，再合并选择，避免改变既有授权。

### B2　配对只走一次单向粘贴（02、10、11）

- [ ] 按 `pair.fresh`、`pair.reconnect`、`pair.conflict` 复查。区分连接与任务可用性。多个侧栏时引导处理连接冲突，不能再引导生成配对码。保留 D `host/tests.rs:804–828` 的自动复制与权限默认关闭断言，单独修订 D `ui/phase3a_tests.rs:2247–2254` 的位置断言。

改动 D `ui.rs`、`ui/host.rs`、`host.rs`、`host/wire.rs`、`ui/tabs.rs`、`tabs.rs`、`tabs/transport.rs`，E `sidepanel/App.tsx`、`sidepanel/components/PairingCode.tsx`、`sidepanel/components/SelectedTabDialog.tsx`、`sidepanel/selected-tab.ts`。测试 D `host/wire/tests.rs`、`tabs/tests.rs`、`tests.rs`、`chrome-extension/tests/{pairing-code,selected-tab}.test.ts`。

- [ ] 用未配对、等待粘贴、已绑定离线、在线、过期、更换扩展六种状态做渲染和点击测试。顶部与设置页共用状态判断。模拟剪贴板失败不能显示无条件成功。无法可靠确认时提供「重新复制」「手动复制」。
- [ ] 首配复用 `quick_pair` 和插件完整码自动验证。已绑定离线时，桌面监听关闭才用 `reopen_host`，监听仍在则引导打开侧栏并等待重连。两条分支都不能改写剪贴板。换端与同端换码用不同操作；切换活动桌面端仍要确认，普通重连不升级已有权限。
- [ ] 「仅预览当前页」从常规配对区移出。已配对时复用现有连接识别扩展，未配对时用仅预览的一次性邀请完成识别，仍由用户确认页面。不得为预览创建工作区配对、授予读写历史或外发正文。
- [ ] 用普通配置和全新 Chrome 配置各走首配、断线、重开、换装、过期、换端取消。首配 0 次传递 ID、1 次粘贴，绑定后重连 0 次粘贴，单页预览至多 1 次粘贴。换页、撤销和关闭后旧预览仍失效。

### B3　首次请求能在原处继续（12）

改动 E `sidepanel/components/NativeCruiseControls.tsx`、`sidepanel/App.tsx`，D `host/web_intent.rs`、`ui/host.rs`、`ui/web_turn.rs`、`host/desktop_web.rs`。测试 D `ui/host/tests.rs`、`ui/web_turn.rs` 和 `chrome-extension/tests/native-cruise.test.ts`。

- [ ] 已配对、工具未开，在侧栏发「总结当前网页」。先断言问题仍可编辑且有与缺失条件相符的动作，不再只有一段重发提示。
- [ ] 将模型未选、扩展离线、工具未开、仅可阅读、需确认分别映射到选模型、重连、申请本次阅读、了解限制、核对操作。确认卡写明页面、动作和接收模型。需要桌面批准时由桌面展示该请求，侧栏保留上下文。
- [ ] 同一申请只可完成一次。断线、换页、改文或切模型后先重新展示差异；用户拒绝时保留草稿且不发送。首次阅读不能顺带开通持续巡航。

## 第一批 C　让主窗口回到对话（03、15–18）

- [ ] 在 D `ui/phase3a_tests.rs:678–706` 把「审批只生效一次」和「两个窗口的本轮意图」拆成独立场景。按 `chat.no_extension`、`chat.late_receipt`、`composer.ime` 核对正常、晚到与输入中断。将新方案的控件数量视为假设，验证成功后再定型。

改动 D `ui.rs`、`ui/web_turn.rs`、`ui/evidence_drawer.rs`、`main.rs`、`studio.rs`、`host/overlay/agent.rs`、`host/overlay.rs`、`host/research.rs`、`host/coordinator/policy.rs`、`host/coordinator/runtime.rs`、`host/handoff.rs`，E `background/index.ts`、`sidepanel/App.tsx`。测试 D `tests.rs`、`ui/web_turn.rs`、`host/overlay/agent_tests.rs`、`host/coordinator/tests.rs`、`host/coordinator/tests_gates.rs`。

- [ ] 先保留现行四条执行路径的隔离测试。为主窗与 Mini 增加发送行为测试，断言同一份草稿不受另一窗口切换影响。不要单纯删除 `TaskMode`，否则历史重试、菜单和 `--browser` 的调用会失去含义。
- [ ] 用一个「查网页」菜单代替四个常驻模式按钮、「网页」和「自动联网」。主窗口与 Mini 各自保存本轮选择，不改另一窗口。首次开启只核对当前操作所需范围，保存长期偏好另有明确入口。
- [ ] 分离本轮选择与持久授权。主窗关闭当前入口只停止该入口的公开请求。全局撤销前列出受影响入口；原本没有授权的入口继续关闭。公开检索和直连网址的设置在「查网页」菜单可达，无需进入插件设置。
- [ ] 首页将「查公开资料」接入本次查证，将「整理会议」改为选会议或粘贴文字，移除强制插入「我的 Chrome」的模板。插入模板与执行动作要有不同名称。
- [ ] 为「＋ → 引用 Chrome 页面」提供页面选择、内容预览、移除和接收方说明。真正需要点击、填写时从「更多 → 在 Chrome 中继续」交接，将问题交给用户确认。不要将本机预览通道直接改成模型输入。
- [ ] 现有交接主要是打开指定视图。新增草稿交接，插件「发到已有对话」先选择目标并预览内容，到达桌面只加入待发区。目标已有草稿时可追加、另开或取消。两端确认接收前保留原稿，拒开侧栏、断线或取消时仍可原地继续，不重复插入。
- [ ] 在登录墙卡片加继续、用现有内容回答和取消。若隔离浏览已经结束，清楚说明将新开一轮，不承诺接续原浏览器会话。跨会话确认从输入框移至待处理列表，按标题定位原请求与图片。
- [ ] 按下表逐项走查主窗和 Mini；无扩展的前四项也须成立。每次发送必须立即出现已提交、正在等待明确选择或可操作的原因，不能只改变按钮状态。

| 输入或情景 | 必须发生 | 不应发生 |
| --- | --- | --- |
| 「帮我润色这段话」并选不查网页 | 使用当前模型，显示接收方 | 访问网页或弹配对 |
| 已授权查公开资料，问「查一下营业时间并给来源」 | 展示实际读取的来源或失败原因 | 要求用户选浏览器、预先列域名 |
| 只授权直连并要求「打开这个公开 HTTPS 网址」 | 能直接浏览则打开。缺少运行条件时提示如何继续 | 自动开启搜索服务 |
| 私密上下文中要求公开查证 | 提供可编辑的独立查询和取消 | 把附件或整段私密历史带入检索 |
| 「总结我当前的 Chrome 页面」 | 一次性选页，未连接时有配对入口，取消保留草稿 | 静默读取或下一轮仍绑定页面 |
| 已选 Chrome 页面又移除 | 恢复本轮之前的普通选择，单击发送按界面所示处理 | 首次点击仅展开旧条，第二次才发送 |
| 公开页要求登录 | 用户决定是否交给 Chrome，未确认时保持隔离 | 自动使用个人身份 |
| 从侧栏向已有草稿的会话引用页面 | 选对话并看到现有草稿，可取消、追加或另开 | 直接覆盖、重复插入或自动发给模型 |
| 旧版历史、CLI 浏览入口、两个窗口并行 | 原问题可恢复，支持取消和检查来源 | 一个窗口改动另一个窗口的任务或草稿 |

## 第二批　把用户带回原任务

每项先在审查报告指定的触发位置构造旧行为，按以下变更逐一验收。D1、D2 见 [P1.1 逐项销号记录](2026-12-27-p11-ledger.md)。D3、D4 见 [P1.3 逐项记录](2026-12-27-p13-ledger.md)。D3 的 25 已销号，24 的 Windows 与 Linux X11 框选已通过，仍待 macOS 系统识字。E1、E2、E3（40）见 [P2.1 安装版记录](2026-12-27-p21-ledger.md)。

| 任务与文件 | 实施步骤 | 最小回归场景 |
| --- | --- | --- |
| [x] D1　历史与重试（19–21、34）。D `ui.rs`、`main.rs`、`store.rs`、`host/routes.rs`、`store/host_threads/tests.rs` | 复用现有回收站与还原机制，归档按目标会话判断。搜索返回命中行与片段，打开时滚动到行。保留未完成答案版本，重试显示上轮查证方式 | A 正在生成时归档 B。插件恢复桌面删除的 B。命中第 2 条而非最后 1 条。中断后重试仍可看到旧片段，外部动作不自动重放 |
| [x] D2　跨窗草稿（22–23）。D `host/overlay/expand.rs`、`host/overlay/composer.rs`、`host/overlay/recent.rs`、`host/overlay.rs`、`ui.rs`、`studio.rs`、`host/overlay/agent_tests.rs` | 以会话和草稿版本标识待发内容。转入先检查目标草稿，再移动文字与附件引用。移除单项后重算材料范围。退出显式选择保留文字或丢弃 | 两个会话各有草稿，Mini 两附件删一转入。取消冲突时两边原样，转入成功只保留一份，未经确认无发送 |
| [ ] D3　图片与本机转写（24–25）。D `mini/actions.rs`、`mini/tools.rs`、`host/mini.rs`、`ui/studio.rs`、`ui/studio/voice.rs`、`studio.rs` | 选区或录音保留来源，显示模型需求和可选动作。准备完成返回原条目，检查来源仍存在 | Windows 无模型、macOS 系统识字、超大选区、下载取消、原录音已删除。不得选中其他录音或擅自外发 |
| [x] D4　纪要与录音（26–28）。D `ui/minutes/view.rs`、`ui/minutes.rs`、`runtime/model/minutes.rs`、`ui/studio.rs`、E `sidepanel/components/MeetingPanel.tsx` | 分开模板保存、临时资料和本场资料。按用户需求列本次能力。仅对已获准保存的内容保留分段结果，材料变化使旧结果失效 | 3 段中第 2 段失败，恢复时只补 2、3 段，变更模板后重新核对。重启只恢复明确保存的资料 |
| [x] D5　预约与待核对（29、31）。D `ui/schedules.rs`、`ui/schedules/view.rs`、`store/schedules.rs`、`ui/delivery/view.rs`、`store/delivery.rs` | 提供日期时间选择、下次执行和暂停原因。复核接收模型、材料版本、计划和试跑结果。待办总数单独查询，列表按日期分页 | 正常预约、错过窗口、重启、切换模型、跨日 13 条待核对。无重复执行，能打开最早一条 |
| [x] D6　资料管理与迁移（30、32）。D `ui/tools/center.rs`、`ui/speakers.rs`、`ui/minutes/view.rs`、`ui/migrate.rs`、`store/host_resources.rs` | 提供保存后直达、删除与引用。迁移预检与完成页复用逐项结果，给出可导出的脱敏清单 | 不安装插件完成保存、引用、移除。迁入成功、冲突、跳过各一项，三项均可定位，重试无重复 |

## 第三批　清理长期摩擦

- [x] E1（33、35）在 D `ui/model_picker.rs`、`host/book.rs`、`ui/settings_nav.rs`、`ui/studio.rs`、`ui.rs` 提供常用连接与偏好入口。确认选用已保存服务前能看到地址和模型。新装用户能在「通用」找到关窗行为和发送键，修改后重新打开仍一致。
- [x] E2（36、37）在 D `installer/setup.rs`、`installer.rs`、`ui/tools/center/market.rs` 为重命名安装包保留安装路径，给常见服务提供参数表单。验证原文件名、浏览器副本名、任意改名和便携启动四种情况。没有本地运行环境时展示缺失项，不自动安装。
- [x] E3（39）在 E `sidepanel/components/TurnReferences.tsx`、`sidepanel/App.tsx` 与 D `host/routes/matched.rs` 恢复引用选择和状态提示。D5、D6 和本项见 [P1.4 安装版记录](2026-12-27-p14-ledger.md)。
- [x] E3（40）更新 `README.md`、`desktop/README.md`、`chrome-extension/README.md`、`DESIGN.md`、`docs/ROADMAP.md`。按新手指南完成首次聊天、首配、引用和撤销，旧名只能出现在迁移说明里。

## 回归命令与发布判断

以下 Rust 用例已在审查基线上合并复跑，25 项全部通过。Windows 需要已配置的 Visual Studio 编译环境、Windows SDK、libclang 和 CMake 3.x；本机复用了 NMake 的构建缓存。

```powershell
cargo test --locked --offline -p cmspark-native --bin cmspark-native -- `
  phase2b_dual_engine_routing_four_modes_and_no_silent_chrome_escalation `
  origin_allowlist_never_authorizes_unlisted_sites_or_all_tab_titles `
  learn_selected_history_hold_out_an_example_then_save_and_reopen only_opted_in_updates_and_no_archived_sources `
  store::schedules::tests:: ui::web_turn::tests:: `
  paired_panel_asks_but_only_desktop_can_enable_and_downgrade_is_immediate `
  narrow_draft_and_connection starters_search_history_and_confirmation `
  single_document_pairing_is_visible_but_off_by_default `
  address_edit_cannot_reauthorize_a_previous_key_even_in_one_ui_transaction `
  delete_plan_requires_a_fresh_choice_on_the_same_plan picker_manual_entry_and_cancel_preserve_draft_on_small_window `
  expand_respects_settings_and_empty_chat_keeps_the_existing_draft unpaired_web_turn_does_not_fall_back_to_chat_and_can_expand_unsent `
  browser_permissions_show_before_pairing_and_turn_off_for_remote_models templates_preserve_draft_and_display_scope_in_small_window --test-threads=1
```

上述命令使用已缓存的 Rust 依赖。扩展已有依赖且已配置 nvm 时，从仓库根目录执行以下命令。审查基线共 40 项通过。实施后还应运行完整的 `npm test` 与 `cargo test --workspace --locked --all-targets`，不以旧用例数量限制新增测试。

```powershell
Push-Location chrome-extension
try {
    nvm ls
    nvm use 22.23.4
    if ($LASTEXITCODE -ne 0) { throw "无法切换 Node 版本" }
    $node = if ($env:NVM_HOME) { Join-Path $env:NVM_HOME 'v22.23.4\node.exe' } else { 'node' }
    if ((& $node --version) -ne 'v22.23.4') { throw "请核对项目 Node 版本" }
    $out = '.test-dist/ux-review-1226'
    & $node node_modules/typescript/bin/tsc -p tsconfig.test.json --outDir $out
    if ($LASTEXITCODE -ne 0) { throw "扩展测试编译失败" }
    & $node --test "$out/tests/native-cruise.test.js" "$out/tests/pairing-code.test.js" "$out/tests/selected-tab.test.js"
    if ($LASTEXITCODE -ne 0) { throw "扩展回归失败" }
} finally {
    Pop-Location
}
```

**发布前手测**

- [ ] 区分 `.github/workflows/extension.yml` 的默认协议测试、`CMSPARK_TEST_CHROME` 启用的浏览器测试和真正的跨端首配。使用同版本制品，在临时工作区和独立浏览器配置里从桌面按钮走到侧栏粘贴、读页、断线与重连。分别记录实际运行数、跳过原因和结果，内部消息直连不能替代首配验收。

- [ ] Windows、macOS、Linux 分别测新装和 3.0 升级。使用测试资料，新建与已有 Chrome 配置分别测，不操作真实用户账号。未装扩展时普通对话、公开查证和本机资料管理独立可用。
- [ ] 首配记录 ID 操作数、粘贴次数和失败后的恢复步骤；不限网站逐档确认录入网站数为 0。新旧端混用时授权范围不扩大，撤销能即时执行。
- [ ] 以最窄支持窗口、系统 150% 缩放、中文输入法、键盘和屏幕阅读器检查发送、移除附件、审批与停止。组合输入回车不误发，焦点回原输入位置，提示可被读出。
- [ ] 模拟断网、剪贴板写入失败、多侧栏、切页、关闭窗口、退出重启和模型切换。每次记录当前会话、草稿、已发送对象、任务及授权变化。非目标会话被停止、试跑专用材料进入正式运行、撤销后仍继续、重复发送或未告知的数据删除，任何一项出现都应阻止该批发布。
