# P2.2 任务分解与并行交付 Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal**　先让用户看清哪些任务可以独立完成，按每件材料交付可用答案，核查有争议的说法。

**Architecture**　复用已有的分工建议、任务计划和权限校验。另在原会话任务板提供用户主动发起的纯文字批次，宿主拆分和调度，原件隔离，按序拼合，分开记录原答和验证证据。用户可直接选择单助手。

**Tech Stack**　Rust 2024、GPUI、SQLite、Chrome MV3、React、Node 22.23.4。
**Spec**　[架构复盘](../../design/2026-12-29-p22-orchestration-review.md)与[原标准](2026-12-26-multi-agent-collaboration.md)。

## 全局约束

不预选团队。只读本次明确输入，本机模型，不附加对话、页面和工具。先预览，再确认。重连不重发，旧结果不能覆盖新尝试。保留单助手和失败样本。真实端到端耗时包括排队和显示，不能用调用相加替代。

## 优先级与执行顺序

1. 任务分解与能力分配。按输入范围、独立产物、判据、前置依赖分工。相互依赖的整篇改写或无独立产物的问题保留直接作答。
2. 独立交付。每个来源独立产出，按输入顺序合并，先到先查，失败可单补。证实请求重叠和实际墙钟。
3. 定向反证。先封存独立答案，再独立核对待核说法。记录反例、支持和未知，保留正确对照。与看过初答的自查配对。
4. 依据前三项结果再做按执行者的窗口预算与增量恢复，随后评估异构 ACP、浏览器和本机任务互通。各自授权，不继承工具。
5. 继续 E 的换版采纳、按依赖局部重做，再做 F 的真人跨日与两平台试用。待证实净收益才推广。

### 1 任务与能力

- [x] 在 `desktop/src/host/fleet/advice.rs` 和 `desktop/src/store/fleet/proposal.rs` 复现结构化建议丢失，保持旧版字符串兼容，结构化任务进入现有校验。例 `{goal:"核对期限",scope:"公告",output:"截止日",check:"引用原句",tool:"get_page_text"}`。接收不发起执行。
- [x] 在 `desktop/src/store/fleet/briefs.rs` 给 `Brief::validate`、`preview`、`prompt` 和引文解码写边界测试。检查 `assert!(!brief.prompt(&[0], None).contains("另一件私有文字"))`，跨来源引用拒收。
- [x] `cargo test --offline --locked -p cmspark-native --bin cmspark-native store::fleet`。检查预览、依赖、能力和输入范围后提交。

### 2 逐件执行和交付

- [x] 在 `desktop/src/host/fleet/brief_run.rs` 与 `desktop/src/store/fleet/brief_run.rs` 实现按对话持久化、启动、停止和局部补做，接入 `desktop/src/host/routes.rs`。整批一次、同分片串行、同分片并行，模型输出不作为执行指令。
- [x] 先测 `direct` 合并请求、`serial` 单条在途、`parallel` 每份独立，断线与重启不恢复派发，补做后旧回执失效。生产侧栏 `chrome-extension/src/sidepanel/components/BoardPanel.tsx` 单击预览确认。运行扩展测试和生产构建。
- [x] 新装并升级后从配对、打开任务板、填材料、预览取消、确认、单项停止、查看其他结果、补做与重开，核对请求正文、启动和结束时间，未授权动作零请求。

### 3 验证和评估

- [x] 待核说法不进入初答。独立核查不带初答，自查带初答。测试 `assert!(!independent_check.contains("未公开初答"))`。返回 `supports`、`contradicts` 或 `unknown` 与同件连续原句，无法核实不标通过。
- [x] 用最终安装版和生产侧栏跑新项目任务。先登记原件、判据、预算和停止条件。按方案匿名交卷，独立双评。另核对请求隔离、材料恢复、窗口和误伤，不把模拟耗时称为真人用时。
- [x] 将验证记录与限制写回项目记忆及统一台账。用户操作与模型评审各自保留证据。

## 本轮结果与下一步

第二十四批后的待办顺序见[协作设计与验证计划](2026-12-29-p22-orchestration-roadmap.md)。下列完成项对应各自台账。E、F 仍待验，[验收条件和单助手对照](2026-12-29-p22-01-02-ledger.md)已完成首例。

[第二十二批安装验收](2026-12-29-p22-capability-ledger.md)和[逐批盲评](../../design/2026-12-29-p22-delivery-results.md)覆盖上述三个步骤。只验证了用户主动输入的本机文字批次、受控的结构化计划和针对指定说法的查证。自动规划质量、异构工具和真人收益待验。

- [x] [先独立取证再核初答](2026-12-29-p22-audit-ledger.md)。原 W3 时限已提示待核。已对照自查和固定稿，不自动覆盖。结论仍有漏检和误报，未证明节省。额外独立采样的归因对照另待验证。
- [x] [在原位置逐件补做](2026-12-29-p22-scope-ledger.md)。预览接收方、每件材料和调用上限。已验证取消、只补第二件、仅停一件和迟报隔离。
- [x] 为核查增加操作地点、权限名、表格角色和失效条件定位。回放新旧误判，保留同稿自查、正确与缺证对照。按[AA、AB 结果](../../design/2026-12-29-p22-scope-results.md)单独评估能否减少实际查改。
- [ ] E 接入独立交付。只换一件原文，分别验证只更新出处、判断失效和真实冲突。未变件不重读，依赖项按变化失效，确认新接收范围。为每个执行者测三档窗口、修订和恢复。
- [ ] 等明确需要不同能力时，再接入异构执行者。最后做 F 的独立真人与跨日试用，分开记录等待、授权、打开原件、查证和改稿。
