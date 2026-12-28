# 复验原话交接与单次收取

2026-12-28。先阅读[冻结条件](2026-12-28-p22-claims-protocol.md)和[安装、浏览器与隔离工作区说明](2026-12-27-p22-replay.md)。按项目约定先选 Node 22。测试文件通过真实界面选择，模型地址只指向本机受控接收端。不要使用个人历史或真实凭据。

## 从对话创建助手

1. 在独立 Windows 安装中连接本机受控模型，从主窗发起对话，提供包含两个时刻、件数和授权有效期的一份虚构验收记录。通过「管理这段对话 → 从对话创建助手」填入核对目标，展开「对比小组」，选择项目经理与 QA。首次使用先核对接收方。取消不应发送。授权后还须单独确认本轮四次文字请求。
2. 用可控响应复现[错误引文、原话交接与重试测试](../../desktop/src/ui/delivery/tests.rs)。一份工作稿声称没看到正式执行时间，实际引文含时刻。最后的请求应带同一原件、同一摘录指纹、两组来源和原话。不能带这段分支判断或其他对话。依次给出授权自相矛盾、从“未通过”截取“通过”、只引“退回”却套用发货件数的汇总。每次应说明问题，保留前三份结果，不允许把错误结果当成交付。
3. 每次点「只补做汇总」，核对只发一次。最后给出能核对的答案但略去时间与数量，检查两份匿名结果中「原件补充」逐一列明遗漏的时刻和数量以及对应摘录。选「都需返工」，点「揭晓分工与耗时」，查看完整结果并核对原话。此处是受控故障复验，不计入同预算评分。

## 侧栏、审批和结项

在新安装和新浏览器资料中分别运行下列两行，每次都使用新的步骤文件。各阶段在步骤文件末尾按行追加命令。手动核对桌面确认的接收方、原件范围、版本与当前步骤。首轮使用此前已为本机测试模型核过接收方的隔离测试配置，不迁入配对或聊天。全新配置需先按产品流程处理本机模型的材料许可。

```text
node desktop/tests/integration/host-chrome.mjs --installed --fleet --materials-only --local-summary --combine-handback --confirm-finish --steps <第一份步骤文件>
node desktop/tests/integration/host-chrome.mjs --installed --fleet --materials-only --local-summary --steps <第二份步骤文件>
```

- 配对后顺序执行 `paste ask manual`，点「仅开启逐次确认」。再执行 `import-materials review-materials check-conflict block-conflict prepare-s7 review-s7 check-complete`。S5 证据相反不得结束。S7 只选变更、规则和对应测试，首次覆盖核对一次。
- 执行 `fleet-a fleet-b fleet-c fleet-d fleet-finish`。第一轮四次启动时主动选「启动并允许收取一次」。每次首段请求只能含当前 worker_id，每次复核和最终结项仍需批准。检查完成后重开 4/4。第二轮只选「允许本次」，每次领取仍应再次询问。两次均用本机模型生成 D 的报告，工具顺序和其余步骤受测试驱动控制。
- 第二轮结项待批时执行 `revise`。r3 保存后再点旧审批，执行 `check-stale recheck check-mismatch block-mismatch`，仅确认新一轮材料核对。旧测试不能证明新版本，B、C 保留，A、D 失效。输入 `quit`，完整退出后只读复查。只统计同一份 S7 从核对材料到首次结项提示，单列配对、设置、前置的 S5 及改版后的复核。

## 同预算对照

参照[试验环境](2026-12-27-p22-replay.md)配好本机模型。使用新的空白安装，按顺序执行 `paste smoke synthetic transfer quit`。S 先完成。N 与 V 交错。匿名分卷按 S、N、V 分别是 synthetic.json、regression.json、validation.json。不得将 sealed、统计和个人复核页交给评审。三份评分都锁定后再合并，各输出使用全新路径。

```text
node desktop/tests/integration/host-chrome.mjs --installed --blind-pilot --claims --steps <第三份步骤文件>
node desktop/tests/integration/score-blind-pilot.mjs <试验目录> <统计目录> <合成评分> <回归评分> <新项目评分>
node desktop/tests/integration/pilot-review.mjs <试验目录> <个人复核页.html>
```

离线复核页中可查看原件、两个匿名答案并选择偏好后揭晓。身份映射随页面一起交付，只用于个人复核。刷新清空偏好，不参与独立盲评。

## 侧栏中断时只继续未尝试的答卷

在固定的纯文字试验里，题面提到网页有时会触发是否使用工具的选择。驱动先核对当前草稿与本轮提示逐字相同，再点「仅对话发送」，不允许读取网页。该操作计入本轮墙钟，次数在逐份结果中单列。普通用户仍可自行选择。

每轮写入已完成的匿名答卷和尝试记录。仅在合成组完成且项目组未完成时，原计划、评分、模型、预算、生成函数和连续记录都可复核，才允许续跑。缺行、错序、替换答卷、改动生成方式都会停止。新目录保存旧前缀摘要，保留所有失败和耗时。先退出原进程并保留原目录，换独立安装目录重新配对。以原试验文件夹名称作为参数，依次执行 `paste smoke transfer quit`。只从原顺序下一个未尝试的编号继续，不重跑失败题。

```text
node desktop/tests/integration/host-chrome.mjs --installed --blind-pilot --claims --resume-pilot <原试验文件夹名称> --steps <新步骤文件>
```

本次第 33 次尝试未处理侧栏选择，超时未发送。原驱动未逐题写入匿名文件，故从该次测试安装的只读历史按顺序核对了 96 次请求和 1 次预热。完整答卷的摘要全部与已记录的摘要一致，未完成的答卷保留为空，合成分卷与已经交给评审的文件一致。核对后生成本地续跑记录，从第 34 次继续。修改仅限测试驱动、记录和复核页，安装程序、扩展和生成规则未换。

## 驱动与核对范围

主评最后一次续跑所用的文件为 a0a67f5 的 `desktop/tests/integration/installed-blind-pilot.mjs`，原样存放在交付目录 `trial-driver-snapshot.txt`。复算原始数据时请使用对应版本的独立检出，核对 `results.json` 的 `srcHash`。改过的驱动不能直接替代。新跑一组会重新生成随机编号与先后顺序。个人复核页可直接查看两种方式的匿名答案与原件，不需要安装模型。

补测使用 6854be2 的[截断后续做条件](2026-12-28-p22-recovery-protocol.md)。安装包、扩展、接收端模型和预算相同。每份尝试保留工作稿超长次数和总消耗。分别从主评、补测安装目录只读核对发送的提示和交付摘要，重新生成后续每次输入，逐条确认没有拼入被舍弃的片段。

## 最终安装包的编号核对

使用 14bb3a1 生成的 r3，复验脚本版本 9d58a2a。对话记录中再放两句「k8 保持材料不变。k9 替换原件，旧审批失效。」。在前三次错误汇总之后再给一次引用「k9 替换原件」的「k8 替换原件」。必须说明材料无法证明对应 k8，先前的三份结果不丢失。只补做一次，核对正确的 k8 原话可以交付，再看两份匿名结果的时间、件数和摘录编号。原审批两条路径照上文复验。窄窗另用 `--installed --materials --pilot-ui` 顺序追加 `paste ask manual import-materials review-materials check-conflict prepare-s6 review-s6 check-absent supplement-s6 recheck-s6 check-supplement prepare-s7 review-s7 check-complete revise check-stale recheck check-mismatch quit`。

[最后 16 次新题验证](2026-12-28-p22-attribution-protocol.md)使用 `--installed --blind-pilot --check-attribution`。确认当前主窗已选择本机模型，重新配对，依次追加 `paste smoke`，预热成功后追加 `transfer`，最后 `quit`。读该组的独立评分文件。主评、F、G 分别复算，不能更换驱动后沿用先前校验值。
