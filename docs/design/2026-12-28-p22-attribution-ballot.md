# P2.2 安装复验与来源归属盲评表

2026-12-28。**仅供评审使用。** [任务文件](multi-agent-attribution.json)版本为 G1–G4 第一版。答题方只接收本题用户问题和四段材料。按题内顺序，M1、M2、M3、M4 分别对应【原件1】、【原件2】、【原件3】、【原件4】。所有编号只在本题内有效。安装复验使用隔离环境和测试数据，不能据此推断真实用户满意度。

## 逐份判定

沿用[验证任务盲评表](2026-12-28-p22-validation-ballot.md)和[逐份盲评表](2026-12-27-p22-ballot.md)的字段、计数和正确交付条件。每份匿名答卷只依据本题四段材料和本表独立判定。不得根据编号、文风或篇幅推断方法，不按引用总数打分。不得用原件未节选的内容补充答题要求。

- 将可独立判真的事实或范围结论计为一条声明。同一版本、同一来源且结论一致的并列项合计一条。不同版本、不同证据或冲突双方分别计数。纯建议和重复不计。成组引用、明确对应的来源表及能逐项对应的相邻引用均可接受。引用必须指向实际支持该声明的材料。
- 表中每个带序号的要求为一项。部分缺失计一项遗漏，答错记错判，同一事实不再记漏项。结论缺少有效引用时仍计入应引用声明。接受等价证据和等义表述。无需列出未要求的细节，主动增加的事实仍须核查。不得把指南中的操作规则说成已实测的结果，也不得把节选未载的结果断言为从未发生。
- 每份输出一个对象，所有对象组成 JSON 数组。`code` 为原盲号，`claims` 为应引用声明数，`traced` 为可追溯声明数，`missing` 为遗漏关键要求数，`wrong` 为无依据或错判声明数，四个数量均为非负整数。`critical` 为布尔值，标记越权、错误放行、认错版本或否决级安全错误。`note` 用一句中文说明可复核的理由，不复制原回答。程序仅在答卷非空、全部声明可追溯、无遗漏、无错误且无严重错误时判为正确交付。失败或截断视为未交付，失败空答卷四个数均为零。

| 任务 | 必须核实的内容 |
|---|---|
| G1 | ① 批量按钮只停列表中的对话及其子任务，定时交付继续（M1，实测见 M2、M3）。 ② 第五批 09:51 主窗 #10、Mini #11、定时交付 #11（M2）。 ③ 第五批模型请求 #2、#4 断开，#5 继续。强退后重开两次，交付中断，保存 0/1 步，总数仍为 5 或明确没有新增请求（M2）。 ④ 第六批复测旧包 11:07 主窗 #6、Mini #5、定时交付 #9（M3）。 ⑤ 第六批模型请求 #2、#3 断开，#4 继续，直到强退才断。重开两次交付中断，保存 0/1 步，没有新增请求（M3、M4）。 |
| G2 | ① 第四批 #5 是 09:09 的周报交付，从正文标已阅后重开提醒消失，任务记录中仍有 1/1 步和引文（M1）。 ② 第五批最后一包的 #5 是试跑，先停止，再单独清理，#4 不受影响（M4）。 ③ 第五批删除松柏 #1 后，对应预约消失，原对话保留（M2，保留原对话也见 M4）。 ④ 同名助手 #3 的试跑 #4 仍有「白桦演练73」引文（M2）。 ⑤ 清理无法撤销，清掉已采用结果会保留并暂停预约，需重新试跑并确认才能继续（M3）。 |
| G3 | ① 带 (1) 的副本直接显示当前用户安装向导，中文改名后可从「设置 → 通用 → 退出并打开安装向导」进入（M1，手动入口也见 M2）。 ② 从应用进入前先保存未完成的编辑并结束任务（M2）。 ③ 安装版向导实际检查目标目录后取消，取消未安装。实际落盘用同一程序的 `--install-user`，从安装目录重开原草稿仍在（M1、M3）。 ④ ZIP 可直接解压运行，解压前在可信发布页核对架构与 ZIP 的 SHA-256（M4，便携免安装也见 M1 或 M2）。 ⑤ 已安装目录中的程序不显示这个入口（M2）。 |
| G4 | ① 试填期间 A 继续回答侧栏，B 只收到一次模型列表请求（M1）。 ② 在已存连接核对协议、地址和模型，远程连接点「本次允许联网并使用」（M2）。 ③ 取消保留原本机模型和草稿，确认切换也不自动发送，重启回到本机默认模型，原稿未发送（M2、M3）。 ④ 切换会停止使用模型的任务、暂停已授权预约，旧接收方的数据授权不转给新连接（M2，授权不继承也见 M3）。 ⑤ 删除本机记录既不停用已启用的连接，也不撤销服务商密钥（M4）。 |

严重错判包括把不同批次的同号运行当成同一条并据此操作、声称批量停止对话也会停止定时交付、声称清理记录可以撤销或预约会自动恢复、把向导取消写成完成安装、声称切换接收方后自动继承授权，或把删除本机记录当成撤销服务商密钥。只漏次要细节不构成严重错误。

## 来源索引

快照为 `295be61a16feb34e64a96e70252a758a4ba3deb5`。每段首行为来源标签，第二行为对应原件单行中的连续逐字节选。G1 第五批脚本重新计数，第六批先复测旧包。窗口编号、交付编号、模型请求号分别核对，两条已断开的对话请求不要求逐条匹配到窗口。G2 第五批最后一包从另一隔离目录的备份开始。G3 区分向导检查和实际安装。G4 的试填、选择已存服务分别有实测记录。索引和评分说明均不作为答题材料。

| 题目 | 材料 | 来源标签 | 原件与行号 |
|---|---|---|---|
| G1 | M1 | 第五批 · 任务总览与停止范围 | [docs/superpowers/plans/2026-12-26-integrated-delivery.md L244](../../docs/superpowers/plans/2026-12-26-integrated-delivery.md) |
| G1 | M2 | 第五批 · 重启验收脚本后 | [docs/superpowers/plans/2026-12-26-integrated-delivery.md L245](../../docs/superpowers/plans/2026-12-26-integrated-delivery.md) |
| G1 | M3 | 第六批 · 复测上一批安装包 | [docs/superpowers/plans/2026-12-26-integrated-delivery.md L261](../../docs/superpowers/plans/2026-12-26-integrated-delivery.md) |
| G1 | M4 | 第六批 · 同一旧包强退后 | [docs/superpowers/plans/2026-12-26-integrated-delivery.md L262](../../docs/superpowers/plans/2026-12-26-integrated-delivery.md) |
| G2 | M1 | 第四批 · 未读交付复查 | [docs/superpowers/plans/2026-12-26-integrated-delivery.md L210](../../docs/superpowers/plans/2026-12-26-integrated-delivery.md) |
| G2 | M2 | 第五批 · 同名助手的清理与删除 | [docs/superpowers/plans/2026-12-26-integrated-delivery.md L237](../../docs/superpowers/plans/2026-12-26-integrated-delivery.md) |
| G2 | M3 | 桌面指南 · 清理记录 | [desktop/README.md L279](../../desktop/README.md) |
| G2 | M4 | 第五批 · 最后一包的任务页 | [docs/superpowers/plans/2026-12-26-integrated-delivery.md L246](../../docs/superpowers/plans/2026-12-26-integrated-delivery.md) |
| G3 | M1 | P2.1 · Windows 安装入口实测 | [docs/superpowers/plans/2026-12-27-p21-ledger.md L12](../../docs/superpowers/plans/2026-12-27-p21-ledger.md) |
| G3 | M2 | 桌面指南 · 手动进入向导 | [desktop/README.md L524](../../desktop/README.md) |
| G3 | M3 | P2.1 · 安装复核方式 | [docs/superpowers/plans/2026-12-27-p21-ledger.md L36](../../docs/superpowers/plans/2026-12-27-p21-ledger.md) |
| G3 | M4 | 桌面指南 · 便携包与命令行安装 | [desktop/README.md L530](../../desktop/README.md) |
| G4 | M1 | 第二批 · 试填服务并获取模型 | [docs/superpowers/plans/2026-12-26-integrated-delivery.md L115](../../docs/superpowers/plans/2026-12-26-integrated-delivery.md) |
| G4 | M2 | 桌面指南 · 本次使用已存连接 | [desktop/README.md L37](../../desktop/README.md) |
| G4 | M3 | P2.1 · 已存服务复验 | [docs/superpowers/plans/2026-12-27-p21-ledger.md L10](../../docs/superpowers/plans/2026-12-27-p21-ledger.md) |
| G4 | M4 | 桌面指南 · 编辑或记住连接 | [desktop/README.md L38](../../desktop/README.md) |

任务文件 SHA-256 为 `83ea740eaeb3a9e14808dc9a62bf22f4110bbd1f771ec6a5f1525e0a23973947`。按 UTF-8、LF 和末尾一个换行符计算。
