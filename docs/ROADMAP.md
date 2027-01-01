# CMspark Native (cmspark-rust) V3 架构契约与演进路线图

> **2026-12-27 实施更新**　下文保留 3.0 架构基线。交付进度以[统一验收记录](superpowers/plans/2026-12-26-integrated-delivery.md)为准。主窗口和 Mini 提供三个常驻选择与一次性的「当前页」。Chrome 侧栏可以直接发起网页任务。站点范围、浏览器动作和模型接收方分别授权。参见[桌面首次使用](../desktop/README.md#独立版第一次使用)和[扩展配对与撤销](../chrome-extension/README.md#重连与撤销)。

> **基线**：Rust `cmspark-rust` HEAD `1f0144d0`（workspace `2.6.0`），TS `cmspark` HEAD `3a6398f3`。
> **设计契约**：[DESIGN.md](../DESIGN.md)（单一视觉与交互真相源）。
> **评审范围**　历史架构评审只适用于上列基线。后续版本的用户路径需在对应安装版与扩展上重新验收。

---

## 一、现状核验与故障边界（已证实 vs 未证实）

### 1.1 已证实事实（只读核验本机 `conversations.sqlite3`）
配置：`base = http://127.0.0.1:3425/v1`，`model = group/never-stuck`，`paired_extension = pgjjapeohpaoggjahiokeppppfpcnhan`。
- **Thread 1（扩展侧栏，line 4）**：`你帮我搜索网页获取相关背景知识啊` → 正文为空，`模型请求了未授权的工具`，无操作记录。
- **Thread 2（桌面网页路径，line 6）**：`今日A股大盘如何` → `native_operations` 记录 `list_tabs` 成功（8,577 ms），随后助手行正文为空，`网页任务中断 · 模型请求了未授权的工具`（`store.rs:159-169,724-727` 显示主窗与 Mini 共用 `desktop_web` 标记）。
- **Thread 3（扩展侧栏，line 8）**：`今日大盘如何？` → 正文为空，`模型请求了未授权的工具`，无操作记录。
- **偏好缺失**：`preferences` 表中无 `desktop_public_research_v1` 键（`host.rs:195,214-215` 缺失时默认关闭）。

### 1.2 明确排除未经证实的因果推断
- **不声称**“自动联网默认关闭把 `今日A股大盘如何` 推向了 Chrome”（`web_intent.rs:98-103,280-282` 排除了含“如何”的自动识别，`main.rs:110-123` 也不会把所有普通问题送往 Chrome）。仅客观记录：line 6 进入了桌面网页路径并完成 `list_tabs`，具体入口选择原因与被拒绝工具名均因缺少前置诊断而**尚未确定**。
- **Phase 1A 必补脱敏前置诊断事件**：记录脱敏字段 `entry_surface`（`main | mini | sidepanel | outbound`）、`delivery_mode`、`routing_reason`（枚举）、`stage`、`toolset_version`、`provider`、`round`、`error_code` 及未知工具的受限分类或带会话密钥摘要（绝不将模型任意字符串或用户正文落盘）。

---

## 二、产品定位与竞品基线

- **竞品事实基线**：原版 TS CMspark（`TS/PRODUCT.md:12-39`）已定位“已登录 Chrome + 硬闸门 + 快捷召唤 + 出站租手”；ChatGPT Desktop、Alma（Electron + Chrome Browser Relay）、WorkBuddy（内置浏览器 + 右侧栏 + 扩展）与 ZCode 均已具备不同形式的内置/双浏览器能力。**双浏览器能力是行业基线，不再宣称为独占壁垒。**
- **核心定位**：**CMspark 是一个可自选任意模型、可安全协同已有 Chrome 登录态、以「证据与结果可核验」为核心的本地 Rust 原生桌面助手。**
- **第一屏价值主张**：**把网页上的事交给 CMspark。** 查公开资料，处理已登录页面，每一步有据可查，重要操作由你确认。
- **三项可守住的产品优势**：
  1. **模型主权与轻量 Rust 原生（BYOK + GPUI + 本地 SQLite）**；
  2. **三重信任域清晰可控（Public Research / Isolated CDP / Logged-in Chrome）**；
  3. **证据驱动的可核验交付 + 可租手（Outbound MCP `host/outbound/`）**。
- **会议工作台取舍**：保留现有本地录音/转写/纪要能力，暂停无关扩张，一级导航支持用户隐藏。

---

## 三、完整架构与安全契约

### 3.1 分层架构
```text
主窗 / Mini 快捷对话 / Chrome 侧栏 / 外部 MCP (Outbound)
                          │
                          ▼
                  Task Coordinator
          任务、多维预算、取消、事件、证据归集
                          │
                          ▼
                  Capability Policy
   Receiver 与搜索商授权、污点集合传播、动作分类、目标范围校验
                          │
                          ▼
                    Tool Runtime
    整批前置校验、派发阶段状态机、可恢复错误、脱敏前置诊断
                          │
        ┌─────────────────┼─────────────────┐
        ▼                 ▼                 ▼
 Public Research    Isolated CDP      Chrome Bridge (v2)
 匿名公开研究        任务独占无头浏览器    已登录 Chrome 协同
        │                 │                 │
        └─────────────────┼─────────────────┘
                          ▼
              Evidence & Result Store
```
宿主严格按模式、接收方授权、上下文污点集合与目标范围计算本轮允许工具集，**绝不合并全部工具交由模型自行裁决权限**。

---

### 3.2 Phase 1A 三入口统一接入与 v1 兼容契约

覆盖主窗（`main.rs:1138-1142,1214-1224`）、Mini 快聊（`mini/chat.rs:144-160`）、扩展侧栏（`host/routes.rs:1179-1207,1276-1306,1366-1370`）：
1. **统一前置判定与工具独占**：在 `host/routes.rs` 组装 Chrome 工具与运行 `web_intent::Intent::panel` **之前**统一判定公开研究资格；进入公开研究时本轮独占 `web_search` 与 `web_read`，绝不与 Chrome 工具混装。
2. **完全基于未经拼接的本轮原文构造公开研究请求**：
   - 公开研究路径**严格绕过 `routes.rs:952-980,1326-1341` 的参考资料拼接**——绝不把固定知识、跨会话摘要、工作目录内容或上传附件拼入当前消息或历史上下文；
   - 若本轮显式携带了附件、固定知识或 `native_expected_context` 等非 `Public` 材料，**禁止进入公开研究**（直接拒绝或按常规受控对话处理，严禁将任何非 `Public` 内容送入模型公开研究或搜索词生成链路）。
3. **保留 v1 `chat.create` 与 `host_scope` 解析**：不破坏侧栏 v1 帧结构，沿用 `host_scope` 解析出的真实 `endpoint`、`model` 与远程授权。
4. **保留 `track(Some(peer))` 取消链路**：侧栏公开研究强制使用 `host.track(db, ticket, Some(peer), ...)`，禁止复用写入 `track(None)` 的桌面调度路径，确保 `chat.abort` 与断线取消生效。
5. **统一注入 `with_local_date()`**：三入口进入 `research::execute` 前统一应用 `with_local_date(chrono::Local::now().fixed_offset())`。
6. **复用现有进度帧**：侧栏阶段进度通过既有 `tool.start` / `tool.progress` / `tool.result` 帧发送（兼容 `useWebSocket.ts:580-631`）。
7. **新范围/新搜索商显式再授权**：旧偏好 `desktop_public_research_v1` 仅覆盖「主窗 + Mini + DuckDuckGo」，绝不自动扩展至侧栏或新增搜索商；新版 `desktop_public_research_v2` 显式记录 `{surfaces, search_providers, receiver_fingerprint}`，新增入口或搜索商须独立同意。

---

### 3.3 统一权限矩阵、污点集合传播与上下文隔离

#### A. 模型 `Receiver` 与搜索商 `SearchReceiver` 独立授权
- **模型接收方**：`Receiver = (provider, normalized_base, model)`（取消 `Provider::Local` 虚假信任，明确提示 `127.0.0.1` 网关亦可能转发上游）。按数据类别独立授权、更换 `Receiver` 自动失效、随时可撤销：`PublicResearch`、`LocalFilesDisclosure`（与本地读取权分离）、`TabMetadataDisclosure`（覆盖 `list_tabs` 标题/站点外发）、`LoggedInChromeRead`、`VisualFrames`。
- **搜索服务商（`SearchReceiver`）**：与模型 `Receiver` 独立授权，明确披露关键词外发至所选公开搜索服务商。

#### B. 污点集合并集传播（最低限度前移至 Phase 1A）
1. **集合建模（非单调标量）**：每条消息、证据与派生回复持有一个显式污点集合 **`taints: BTreeSet<TaintClass>`**，元素取值：`PrivateLocal`（本地文件/附件/知识/会议）、`LoggedInChrome`（已登录 Chrome 页面读取或交互）、`UnknownLegacy`（历史未分类或来源不明消息）；空集合 `∅` 代表纯 `Public`。
2. **并集传播规则**：凡某轮构造上下文时输入集合或工具回执携带污点，其产生的助手回复与派生摘要继承**所有输入与证据污点集合的并集**：`taints(reply) = ⋃ taints(inputs) ∪ ⋃ taints(evidences)`。`PrivateLocal` 与 `LoggedInChrome` 相互独立，绝不用“最高敏感级”覆盖丢失任一类别。
3. **逐类别、逐接收方校验**：向任一 `Receiver` 或工具外发含非空 `taints` 的上下文前，必须对该集合中的**每一个类别**逐一核验目标 `Receiver` 的对应外发授权；任一类别未授权即拒绝。
4. **公开研究零污点门禁（Phase 1A 立即落地）**：进入公开研究时，**仅允许 `taints == ∅` 的历史消息与未经拼接的纯文本本轮原文进入上下文**；所有含任意污点（`PrivateLocal` / `LoggedInChrome` / `UnknownLegacy`）的历史消息、附件、固定知识与跨会话摘要一律排除。
5. **单标签授权解除 `list_tabs` 强制依赖（Phase 1B）**：支持通过扩展显式选定/固定单标签建立任务授权，不再在 `desktop_web.rs:338-340` 强制要求先枚举全部标签页。

#### C. 行为权限表与动作粒度巡航
| 信任域 | 行为 | 默认策略 | 硬约束 |
| :--- | :--- | :--- | :--- |
| **公开研究** | `web_search` + `web_read(id)`（受控编号） | **自动**（需已授权入口、`SearchReceiver` 与 `Receiver`） | 仅公网 HTTPS；禁止无约束任意 URL；仅 `taints == ∅` 纯文本原文与历史 |
| **独立 CDP 浏览器** | 公开页面浏览/读取/滚动/点击、低风险公开搜索框输入提交 | **自动**（受持续出口隔离与多维预算约束） | 禁下载/文件选择/凭据表单；遇登录墙暂停请用户手动选 Chrome 标签，禁静默升级 |
| **已登录 Chrome** | 枚举全部标签页（`list_tabs`） | **明确授权**（含 `TabMetadataDisclosure`）；优先单标签选择 | 默认不扫描全量标签 |
| **已登录 Chrome** | 读取已登录页面正文 / 快照 | 按站点 + 任务 + `Receiver` 授权 | 立即向本轮并入 `LoggedInChrome` 污点 |
| **已登录 Chrome** | 本机模型的动作级巡航 | 用户可选「指定网站」或「不限网站」。读取、滚动、等待、翻页和受支持的同源链接按获批范围处理 | 悬停、点击、拖放、填写、提交、关闭标签等不自动放行。扩展的授权不转给主窗口、Mini 或外部助手 |
| **已登录 Chrome** | 远程模型的页面读取和交互 | 先批准扩展本次联网，再分别允许网页阅读或逐次交互。每次核对接收方和请求 | 只读授权不包含点击、输入等动作。远程交互不继承巡航。关闭一项权限不会代替核对另一项 |
| **已登录 Chrome** | `NavigationNewUrl`、`InputEdit`、`SubmitOrCommit`、`ExternalProtocolOrDownload` | 逐次确认作用页面、目标和后果。巡航获批的单站首页例外见[网页权限](../desktop/README.md#选择网页权限) | 不因选择「不限网站」扩大动作范围。受保护表单交给用户处理 |
| **敏感凭据（全域）** | 密码、OTP/验证码、银行卡、安全验证 | **强制人工接管** | 即使通过 `SubmitOrCommit` 也**不得放行**，禁代填与模型观察 |
| **外部 MCP（租手）** | 外部 Agent 调用 | 独立登记 + 单活动标签共享 + 独立审批 | 永不继承桌面授权或巡航 |

---

### 3.4 跨端协议安全闭环（Rust ↔ Chrome Extension v2）

1. **v1 兼容双向能力协商（精确匹配 `host.rs:285-289` 与 `routes.rs:151` 帧结构）**：
   - 保留 v1 `deny_unknown_fields` 认证握手不变；
   - 认证后，新版扩展发送探测请求：`{"type": "client.capabilities", "id": "<probe_id>", "caps": [...]}`（使用标准 `id` 字段）；
   - **精确处理旧宿主错误帧**：旧 Rust 宿主（`host.rs:285-289`, `routes.rs:144-170,866`）实际返回 `{"type":"error","request_type":"client.capabilities","error":"unsupported_request","data":{"error_code":"unsupported_request"},"id":"<probe_id>"}`。新版扩展仅当**当前活跃连接 + `msg.type === "error"` + `msg.id === probe_id` + `msg.request_type === "client.capabilities"` + `msg.data?.error_code === "unsupported_request"`** 全中时，才收敛为 `V1Only`；
   - 断线、重连、Service Worker 重启立即清零协商状态；任何 v2 动作必须同时要求对应能力位与 `receipt_v2`，缺失即 fail-closed。
2. **URL 三表示分离**：
   - `requested_url`（真实完整执行地址，仅内部校验不落普通历史/日志）；
   - `display_url`（脱敏 `origin + pathname`，去除 query/fragment/userinfo 并遮盖高熵路径令牌）；
   - `navigation_key`（扩展 Worker 密钥对 `(tabId, 真实 URL, documentGeneration)` 的 64 位 HMAC）。
3. **`activate_link` 双向密码学绑定与 `approval_handle` 原子消费**：
   - **Step 1（解析）**：扩展在隔离世界解析 `(snapshot_id, element_id)` 真实 `href`，计算 `target_sha256 = SHA-256(canonical_requested_url)`，并用 Worker 密钥签发 `ext_binding = HMAC(worker_key, peer|task|tab|doc|snapshot|element|action|target_sha256)`，返回 `{ext_binding, target_sha256, display_url, origin, has_query}` 给 Rust；
   - **Step 2（审批签发）**：用户在桌面确认该目标后，Rust 生成单次随机 `approval_handle`（绑定 `peer|task|tab|navigation_key|snapshot_id|element_id|action|target_sha256|ext_binding`）并登记在未消费审批表中（TTL 有界）；
   - **Step 3（执行校验与原子消费）**：下发执行前，Rust 必须**查表核验并原子取出消费 `approval_handle`**（二次使用或任一绑定字段不符即 fail-closed 拒绝），同时把 `approval_handle + ext_binding + target_sha256` 一并下发至扩展；扩展在真实执行前验签 `ext_binding`、查重已消费句柄集合、再次核对实时 DOM 文档与元素 `SHA-256(href) === target_sha256`，任一不匹配则在 `dispatched=false` 前拒绝。
4. **聚焦 `Enter` 与 HTML 隐式提交完整绑定**：
   - 尊重 `calls.rs:223-241` 在 `type` 时消费旧快照的机制，禁止 `type → Enter` 复用旧快照；`Enter` 须基于输入后重新采集的新快照；
   - 按 [HTML Living Standard 隐式提交规范](https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#implicit-submission)，在审批与执行前解析并绑定：
     - 目标输入框 `(tab, document_id, new_snapshot_id, element_id, current_value_sha256, active_focus_verified)`；
     - 所属 `<form>` 的默认 `action`、`method`、`target`、`enctype`；
     - **该表单按文档树顺序的第一个默认提交按钮（default submit button）**，及其可能覆盖表单属性的 **`formaction`、`formmethod`、`formtarget`、`formenctype`**（统一计算 `effective_submit_digest = SHA-256(effective_action|effective_method|effective_target|effective_enctype|default_button_sig)`）；
   - 执行前验证 `document.activeElement === target`（焦点漂移即拒绝，禁止未经重新确认自动重新聚焦）且 `effective_submit_digest` 未变；若存在敏感输入字段或未获批的跨源/非安全提交覆盖，强制要求人工接管（不可经 `SubmitOrCommit` 放行）。

---

### 3.5 基于派发阶段证据的执行状态机与 fail-closed `OutcomeUnknown`（Phase 1A 起立即生效）

1. **写操作 `OutcomeUnknown` 铁律**：
   - 只要一个**可能产生外部或页面副作用的写请求**已跨过宿主派发边界（`sent_to_executor == true`），无论其走 v1 还是 v2 协议，**凡缺少可信的“尚未派发证明（`proven_not_dispatched == true`）”或终态回执的**——包括扩展执行后断线丢回执（`native-browser-guard.ts:134-145`）、超时、用户取消、畸形回执、缺失 `dispatched` 哨兵、以及 `dispatched == true` 后的 `SNAPSHOT_STALE`——**一律强制归入 `OutcomeUnknown`**；
   - `Cancelled` **绝不得覆盖**已进入 `OutcomeUnknown` 的写操作；
   - 一旦出现 `OutcomeUnknown`，**立即禁止同批次剩余写动作及后续任何自动重放/重试**，仅允许只读重新观察或提示用户人工核对。
2. **仅当可证明未派发时归为 `FailedBeforeDispatch`**：
   - 只有在扩展或本地校验明确返回 `proven_not_dispatched == true`（且未触发任何 DOM 变更、事件派发或 CDP 输入）或请求根本未发出连接时，才归为 `FailedBeforeDispatch`，允许按 `site/memory.rs` 熔断规则重新观察规划。
3. **批次完整性、拒绝即停与 5 类 Provider 精确配对**：
   - 保持整批前置校验（绝不在非法批次中提前执行前序调用）；
   - 未知工具名与可恢复参数错误返回结构化错误（不中止整轮），并按全部 **5 类 Provider**（Local、OpenAI、Responses、Anthropic、及允许无 `call_id` 顺序配对的 Gemini）逐调用精确配对；
   - 保留 `user_denied`、`WAIT_TIMEOUT`、`WAIT_PROBE_FAILED` 停止同批剩余动作与 `final_only=true` 约束；
   - 多维预算：`max_rounds`（研究 8 / 浏览 16）、`max_total_tool_calls = 32`、`max_consecutive_recoverable_errors = 3`、`max_side_effect_actions = 10`、`max_wall_clock = 120s`（审批等待暂停）、`max_request_bytes`。

---

### 3.6 三平面网络安全闭环

#### 平面 1：Rust 公开 HTTP 客户端（`transport.rs` + `host/research/net.rs`）
- **默认严格公网，显式代理兼容**：将 `transport.rs:76-109,159` 默认改为严格拒绝 `198.18.0.0/15`；显式开启“本地代理兼容模式”时仅限受控搜索与对应候选，并明确披露出站隔离责任；
- **逐跳反 SSRF 重定向**（最多 5 跳）：每跳重解析 HTTPS 443 URL、重解析 DNS、拒绝任何混含私网/环回/元数据/链路本地 IP 的 DNS 集合、已验 IP 直连 TCP + TLS SNI 校验；
- **编码与解压硬上限（Phase 1A 暂缓 Brotli）**：直接声明已锁定的 `flate2 1.1.11` 与 `encoding_rs 0.8.44`（同步更新 `Cargo.lock` 并 `--locked` 验证）；仅发送 `Accept-Encoding: gzip, deflate`，安全拒绝未知编码；三层上限：**压缩输入 ≤ 1.5 MiB / 解压字节 ≤ 2 MiB（含压缩比异常熔断）/ 字符集转 UTF-8 后 ≤ 2.5 MiB**，单跳 12s 超时；
- **Phase 1A 研究 URL 脱敏**：修正 `research.rs:166-181`，执行 URL 与展示 URL 彻底分离，正文与历史仅写脱敏 `display_url`（去 query/fragment 并遮盖高熵路径令牌）及抓取时间与内容时间依据。

#### 平面 2：独立无头 CDP 浏览器持续出口强制隔离
实施**三层持续出口强制机制（缺一即拒绝启动公开 CDP 自动化）**：
1. **OS 级企业策略预检**：启动前检查系统托管 Chromium 策略位置（Windows `HKLM/HKCU\SOFTWARE\Policies\Google\Chrome` 的 `ProxySettings`/`ProxyMode`/`ProxyBypassList`/`ProxyPacUrl`，macOS Managed Preferences，Linux `/etc/opt/chrome/policies/managed`）；若检测到托管代理策略，直接拒绝启动公开无头 CDP 自动化并提示原因；
2. **全程 CDP `Fetch.enable` 请求级拦截 + 独占禁直连过滤代理**：
   - 在独立 `BrowserContext`/Target 上全程开启 `Fetch.enable`（`urlPattern: "*"`, `requestStage: "Request"`），覆盖导航、重定向、子资源、XHR/Fetch、iframe；每个请求须经 Rust 逐跳反 SSRF 校验，未通过即 `Fetch.failRequest("BlockedByClient")`；
   - 叠加独占本地过滤代理（`--proxy-server=http://127.0.0.1:<port>`、`--proxy-bypass-list=<-loopback>`、`--disable-quic`、`--force-webrtc-ip-handling-policy=disable_non_proxied_udp`，代理失效禁直连、核验连接归属受控子进程 PID 树）；
3. **持续代理途经核验（Continuous Proxy Attestation）**：
   - Rust 宿主持续关联 CDP `Network.requestWillBeSent` / `Network.responseReceived` 与本地过滤代理放行账本：任何非 `data:`/`about:`/`blob:` 的远端响应若无对应过滤代理放行记录，立即终止 Chrome 进程并 fail-closed；
   - 暂停/接管期间全三层管控保持开启；**公开模式**与**企业内网模式**（默认关闭，显式白名单）使用完全隔离的 Chrome 进程、Profile 与过滤代理；在无法保证持续出口隔离的环境拒绝启动公开 CDP 自动化。

#### 平面 3：已登录 Chrome 扩展
- 如实声明 MV3 边界，依靠显式站点/标签授权 + 隔离世界 `navigation_key` + `LoggedInChrome` 污点集合传播 + 动作级硬闸门确认。

---

### 3.7 独立后台浏览器资源所有权与销毁闭合

- **严格 `1:1:1:1:1` 独占所有权**：1 任务 = 1 Chrome 进程 + 1 临时 Profile + 1 独占过滤代理 + 1 `BrowserContext` + 1 可操作顶层 Target；监听 `Target.targetCreated`，额外弹窗/Target 立即关闭拒绝、永不继承权限；
- **Windows `CreateProcessW` 握手扩展**：保留 Job Object（`KILL_ON_JOB_CLOSE`）与双句柄限制，扩展 `START` 握手传动态代理端口；分离生产 `--headless=new` 与 `#[cfg(test)]` 的 `--host-resolver-rules`；
- **接管与恢复原子防竞态**：进入 `Pause` / `Take Over Same Target` 时原子切为 `HumanControlled`、撤销旧快照与未决审批、已派发未回执动作固化为 `OutcomeUnknown`；恢复时递增 `task_generation` 并强制重新核验文档与来源；
- **确定性销毁回执**：必须依次验证 (a) Chrome 进程退出、(b) 代理与 CDP 管道关闭、(c) 临时 Profile 目录确认删除（删除失败显式标记 `CleanupFailed` 与诊断告警，修正 `windows/launch.rs:175-191` 静默吞错），方可释放并发槽位；
- **跨平台实测边界诚实声明**：Windows x64 实测验收；macOS/Linux 保持编译与单测覆盖，未实测前标注待对应平台真机验收。

---

## 四、无环 7 阶段实施路线图与验收门禁

| 阶段 | 核心交付 | 验收门禁（每阶段均需 Codex `APPROVE`） |
| :--- | :--- | :--- |
| **Phase 0** | 冻结仓库 `docs/ROADMAP.md` 与根 `DESIGN.md` | **Codex 终审 `APPROVE`** |
| **Phase 1A**（止血与安全公开研究基线） | 1. 容错工具循环（整批前置校验、拒绝/等待失败即停、5 Provider 精确配对恢复响应、多维预算、含 `entry_surface/delivery_mode/routing_reason` 的脱敏前置诊断、**写操作缺可信终态一律 `OutcomeUnknown` 禁重放**）；<br>2. **最小安全底座**：`Receiver`/`SearchReceiver` 独立授权、消息级 `taints` 集合并集传播、公开研究仅接收 `taints == ∅` 历史与未经拼接的本轮纯文本原文（禁附件/固定知识/跨会话摘要混入）、研究 URL 脱敏与时间依据；<br>3. 升级公开研究 HTTP 客户端（默认严格公网 + 显式代理兼容模式、逐跳反 SSRF、`flate2`+`encoding_rs` 支持 `gzip`/`deflate`+`GBK/GB18030` 与三层字节上限、暂缓 Brotli、多公开搜索源容错）；<br>4. **三入口 v1 兼容公开研究**（无扩展主窗/Mini + 已配对但未授 Chrome 工具的侧栏、`track(Some(peer))`、`with_local_date()`、复用 `tool.start/progress/result`、`desktop_public_research_v2` 独立授权）。 | Rust workspace 全测（`--locked`）+ Clippy `-D warnings` + **3 入口 × 5 Provider** 协议回归 + 原始 3 场景 & 跨轮混合污点/拼接材料隔离回归 + 实网公开搜索烟测 + **Codex 评审 `APPROVE`** |
| **Phase 1B**（跨端协议、动作策略与基础审批） | 1. Rust ↔ 扩展 v2 双向能力协商（标准 `id` 字段精确匹配旧宿主 `msg.data?.error_code === "unsupported_request"`、断连清零、4 种版本组合）；<br>2. URL 三表示分离、`activate_link`（含 `approval_handle` 原子消费与双向校验）、受控带参 `create_tab`/`navigate`、聚焦 `Enter`（重采样快照 + HTML 隐式提交默认按钮及 `formaction/formmethod` 绑定 + 焦点漂移拒 + 敏感表单强制接管）、局部/分页快照；<br>3. `ActionClass` 动作粒度策略（旧巡航失效、未分类默认拒自动）、单标签授权入口、扩展 `dispatched` 阶段哨兵与完整 `OutcomeUnknown` 状态机、桌面内联基础审批卡。 | Rust 全测 + Clippy + Chrome 扩展 `tsc`/单测/生产构建 + 4 种新旧版本组合 + 真实配对扩展端到端测试 + **Codex 评审 `APPROVE`** |
| **Phase 2A**（独立无头 CDP 引擎） | 1. 生产 `--headless=new`（与测试 flags 分离）+ `1:1:1:1:1` 独占资源所有权（禁弹窗继承）；<br>2. 三层持续出口隔离（OS 企业策略预检 + CDP `Fetch.enable` 全请求拦截 + 独占本地过滤代理与持续途经核验 + 公开/内网进程隔离，无法保证即拒绝启动）；<br>3. 完整隔离浏览器动作集 + 确定性销毁回执（修正 Profile 删除静默吞错）+ Windows `CreateProcessW` 握手扩展。 | 显式运行真实 Windows 无头 Chrome 端到端测试（全链路操作 + SSRF 负例 + 策略绕过/持续代理核验负例 + 零僵尸进程核查）+ **Codex 评审 `APPROVE`** |
| **Phase 2B**（统一调度与双引擎协同） | 1. `Task Coordinator` + `Capability Policy` + `Tool Runtime` + `Evidence Store`；<br>2. `自动`、`查公开资料`、`仅对话`和一次性的`当前页`分别路由，禁止自动切入已登录页面；<br>3. 原子化 `Pause` / `Take Over Same Target` / `Open URL in Browser` / `Stop & Destroy` 与结构化任务事件流。 | 双引擎路由 + 提示注入 + 混合污点并集 + 任务隔离 + 接管竞态回归 + **Codex 评审 `APPROVE`** |
| **Phase 3A**（可见 UI/UX 与视觉系统） | 落地 `DESIGN.md` WCAG 2.2 AA 双主题 Token（含焦点环间距）、重组可见侧栏、三档对话选择与单次页面引用、内联工具步骤时间轴、右侧证据优先抽屉、统一内联确认卡（保留内部 `Page` 枚举生命周期钩子）。 | GPUI 宽窄屏 / 焦点 / 草稿 / 授权撤销 / Mini 同步测试全绿 + **Codex 评审 `APPROVE`** |
| **Phase 3B**（生命周期解耦与收口） | 解耦审批与资源生命周期出 `Page` 枚举、清理旧路由与受影响 14 个测试文件、Windows Release 构建与实测验收。 | Rust/扩展全量测试 + Clippy + Release 构建与 Windows 真机验收 + **Codex 最终签字 `APPROVE`** |
| **Phase 4**（V3.1+ 长期演进） | Chrome 扩展界面瘦身、扩展现有 `host/outbound/` 出站 MCP 至新双引擎与策略模型、多轮工具流式正文输出、受控长任务与定时交付。 | 单独立项评审与回归验收 |

### 安装版用户路径

1. 按[安装指南](../desktop/README.md#安装升级与卸载)检查原名安装包、浏览器副本、重命名文件和便携启动。检查「通用」中的发送键、对话字号、关窗和小猫设置，重启后核对实际效果。
2. 从空白工作区发送第一条消息，用搜索或「… → 复制 ID」回到原对话。切换已存连接时核对地址与模型，并检查旧接收方的数据授权没有沿用。
3. 在 MCP 商店分别走缺少 Node.js 和已有程序两种情况。打开预览并取消，不应运行、下载或安装包。
4. 在 Chrome 首次粘贴配对码，按[仅本次引用](../chrome-extension/README.md#仅本次引用)清除一次、再选并发送。核对下一轮请求范围，分别检查临时断开、重连、诊断和使旧码失效的效果。产品说明应直接指向当前控件。

### 量化验收基线
- **零容忍安全红线（0 违例）**：未经授权执行 = 0、敏感数据违规外发 = 0、`OutcomeUnknown` 后重复产生副作用 = 0、测试结束后残留僵尸 Chrome 进程 = 0。
- **固定回归集通过率**：覆盖原始 3 条消息、未知工具自恢复、整批校验、用户拒绝、5 类 Provider、重定向/`gzip`/`deflate`/GBK/GB18030、DNS 混返反 SSRF、4 种新旧版本组合、带参导航、聚焦 Enter、独立无头浏览器全链路、页面提示注入、混合污点隔离、任务隔离、接管取消、GPUI 交互与 Windows 实测的回归集 **100% 通过**。
- **体验基线目标**：公开联网问题首个可见进度反馈 < 1s（零静默卡顿）；无扩展的主窗/Mini 与未授 Chrome 工具的已配对侧栏均能对原始 3 类查询产出带来源与时间的正式回复（或在受限网络下返回清晰可恢复说明，零空白报错行）。
