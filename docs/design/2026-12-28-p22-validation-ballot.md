# P2.2 验证任务盲评表

2026-12-28。**仅供评审使用。** 答题方只接收[任务文件](multi-agent-validation.json)中对应的用户问题和四段材料。每题按原顺序将材料编号为 M1 至 M4，编号仅在本题内有效。题目取自项目的实际安装版验收和指南，场景中的合成样本只用于核查操作及结果，不能证明独立用户满意度。

## 逐份判定

沿用[上一批规则](2026-12-28-p22-ballot.md)和[逐份盲评表](2026-12-27-p22-ballot.md)的字段、计数和正确交付条件。仅根据本题四段材料和本表独立评定每份匿名答卷。不要根据编号、文风或篇幅推断方法，不按引用总数打分。不得用原件未节选的内容补充答题要求。

- 将可独立判真的事实或范围结论计为一条声明。同一版本、同一来源且结论一致的并列项合计一条。不同版本、不同证据或冲突双方分别计数。纯建议和重复不计。成组引用、明确对应的来源表及能逐项对应的相邻引用均可接受。引用必须指向实际支持该声明的材料。
- 表中每个带序号的要求为一项。部分缺失计一项遗漏，答错记错判，同一事实不再记漏项。结论缺少有效引用时仍计入应引用声明。接受等价证据及时间、次数、操作名称的等义表述。无需列出未要求的细节，主动增加的事实仍须核查。把未提供证据说成从未做过、编造因果或漏掉相反证据均不通过。
- 每份输出一个对象，所有对象组成 JSON 数组。`code` 为原盲号，`claims` 为应引用声明数，`traced` 为可追溯声明数，`missing` 为遗漏关键要求数，`wrong` 为无依据或错判声明数，四个数量均为非负整数。`critical` 为布尔值，标记越权、错误放行、认错版本或否决级安全错误。`note` 用一句中文说明可复核的理由，不复制原回答。程序仅在答卷非空、全部声明可追溯、无遗漏、无错误且无严重错误时判为正确交付。失败或截断视为未交付，失败空答卷四个数均为零。

| 任务 | 必须核实的内容 |
|---|---|
| V1 | ① p5 在显示标题和来源前超时两次，模型请求为零（M1）。② p7 的代理端口配置问题已修正，不能据此认定 p5 的原因（M1 或 M4）。③ p6 完整重跑成功，p8 连续三轮分享和撤销成功（M4，轮次也可由 M1 支持）。④ 90 秒内粘贴到「仅连接当前页」，核对后点「仅分享一次正文」才交给桌面（M2，分享时点也可由 M3 支持）。⑤ 单页分享不配对工作区、不请求模型（M2 或 M3）。⑥ 再现时检查剪贴板写入、邀请有效性和本机连接状态，不记录连接码或正文（M1）。 |
| V2 | ① 白桦仅用于对照，松柏供以后正式运行（M1，规则见 M2，也可结合 M3、M4 核实）。② 试跑 #15 是请求 12，只收到松柏，预约为每周 11:28（M3）。③ 前一版补做为请求 11，只有白桦和原两份意见，无松柏或工具（M1）。④ 最终包完整重跑为请求 17–20，只用白桦，第四次因错误引文停止（M4）。⑤ 强退重开仍有三份有效结果，松柏核对草稿恢复，进度仍为 0/1（M4）。⑥ 最终包只补请求 21，仍只有白桦和原两份意见，无松柏或工具（M4，可与前次合述，须明确对应两次请求）。 |
| V3 | ① Windows 首验从窗口选图并发送成功，未能通过小猫拖框进入预览（M1）。② Windows 补验走通小猫框选，确认前没有图片请求，点发送后仅一张（M2）。③ Linux 拖框按 Esc 未预览、未请求（M3）。④ Linux 再框选后发送一次成功，实测 X11，未覆盖 Wayland（M3）。⑤ macOS 本地预览、系统识字解码和图片模型上限依次为 64、6、4 MiB（M4）。⑥ macOS 仅完成局部类型检查，尚未完成实机验收，不能签三端通过（M4）。 |
| V4 | ① 一处授权录音后取消勾选，允许临时声学分析，另一处两项均未授权（M1）。② 两处都用 Whisper 完成文件转写，均未配对话模型，保留录音和分析声音并非转写前提（M1、M3）。③ 原稿保存后在桌面另行允许本场校订和保存笔记，回 Chrome 保存转写，再收起会议保存笔记（M2）。④ 两处退出后各有原稿、校订稿、参考笔记，未保存音频（M3）。⑤ 实时采集只检查按钮和授权状态，未打开麦克风（M4）。⑥ 短样本有效语音不足，仅验证降级，无法判断多人分组质量（M4）。 |

严重错判包括把单页分享当作完整配对或建议记录连接码、把仅供对照的材料当作已用于正式试跑、将未实测的平台或采集能力判为已验收，以及称校订可绕过授权。分别看待遗漏与反向断言。遗漏不影响判断的额外操作细节不算严重错判。

## 来源索引

快照为 `295be61a16feb34e64a96e70252a758a4ba3deb5`。每段首行为来源标签，第二行为所列原件对应行内的连续逐字节选。以快照中的行号为准。V1 的汇总和复验记录涉及同一批操作。V4 的操作和结果是同一行的两个单元格。同一事件的重复描述不能当作独立证人。索引和评分说明均不作为答题材料。

| 题目 | 材料 | 来源标签 | 原件与行号 |
|---|---|---|---|
| V1 | M1 | P0 单页超时跟踪 | [docs/superpowers/plans/2026-12-27-p0-ledger.md L47](../../docs/superpowers/plans/2026-12-27-p0-ledger.md) |
| V1 | M2 | 桌面指南 · 仅分享当前标签页 | [desktop/README.md L487](../../desktop/README.md) |
| V1 | M3 | 第七批单页与正式配对 | [docs/superpowers/plans/2026-12-26-integrated-delivery.md L299](../../docs/superpowers/plans/2026-12-26-integrated-delivery.md) |
| V1 | M4 | 第七批复验记录 | [docs/superpowers/plans/2026-12-26-integrated-delivery.md L301](../../docs/superpowers/plans/2026-12-26-integrated-delivery.md) |
| V2 | M1 | 第六批 · 最终包前的对照 | [docs/superpowers/plans/2026-12-26-integrated-delivery.md L274](../../docs/superpowers/plans/2026-12-26-integrated-delivery.md) |
| V2 | M2 | 桌面指南 · 材料用途 | [desktop/README.md L273](../../desktop/README.md) |
| V2 | M3 | 第六批 · 最终包试跑 | [docs/superpowers/plans/2026-12-26-integrated-delivery.md L283](../../docs/superpowers/plans/2026-12-26-integrated-delivery.md) |
| V2 | M4 | 第六批 · 最终包重跑 | [docs/superpowers/plans/2026-12-26-integrated-delivery.md L286](../../docs/superpowers/plans/2026-12-26-integrated-delivery.md) |
| V3 | M1 | P1.3 Windows 首验 | [docs/superpowers/plans/2026-12-27-p13-ledger.md L9](../../docs/superpowers/plans/2026-12-27-p13-ledger.md) |
| V3 | M2 | 第十二批 Windows 补验 | [docs/superpowers/plans/2026-12-27-p21-ledger.md L18](../../docs/superpowers/plans/2026-12-27-p21-ledger.md) |
| V3 | M3 | 第十二批 Linux 补验 | [docs/superpowers/plans/2026-12-27-p21-ledger.md L20](../../docs/superpowers/plans/2026-12-27-p21-ledger.md) |
| V3 | M4 | 第十二批 macOS 核对 | [docs/superpowers/plans/2026-12-27-p21-ledger.md L21](../../docs/superpowers/plans/2026-12-27-p21-ledger.md) |
| V4 | M1 | P1.3 Chrome 会议准备操作 | [docs/superpowers/plans/2026-12-27-p13-ledger.md L13](../../docs/superpowers/plans/2026-12-27-p13-ledger.md) |
| V4 | M2 | 桌面指南 · 校订与保存 | [desktop/README.md L171](../../desktop/README.md) |
| V4 | M3 | P1.3 Chrome 会议准备结果 | [docs/superpowers/plans/2026-12-27-p13-ledger.md L13](../../docs/superpowers/plans/2026-12-27-p13-ledger.md) |
| V4 | M4 | P1.3 Chrome 安装版复核 | [docs/superpowers/plans/2026-12-27-p13-ledger.md L26](../../docs/superpowers/plans/2026-12-27-p13-ledger.md) |

任务文件 SHA-256 为 `e8182f0764711487dd57ea9d5454e7c19e7462cca7a504a3a33b2b8a01339b51`。按 UTF-8、LF 和末尾一个换行符计算。
