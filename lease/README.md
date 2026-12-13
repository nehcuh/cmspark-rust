# 输入权迁移实验

GitHub: [#1086](https://github.com/nehcuh/cmspark/issues/1086) · [迁移门槛](../../docs/superpowers/plans/2026-12-12-rust-core.md) · [证明边界](../verification/README.md)

本 crate 不单独发布。[独立版扩展宿主](../desktop/src/host/browser.rs)在认证后调用 Rust 注册表。旧版继续使用 [ComposerLeaseRegistry](../../companion/src/ws/composer-lease.ts)。两者分别管理各自的会话。Rust 用单个 `overlay` 标识和按线程存储的版本号表示相同状态。抢占前检查双方能否递增，任何业务错误都不得部分写入。Rust 核心不依赖第三方库，JSON 仅用于测试。

从仓库根目录运行，使用 `.nvmrc`、稳定 Rust 与已锁定的 Cargo 依赖。Node 可能提示重新解析 TS 的模块类型，不影响实际导入。

```sh
nvm use
node scripts/version-lockstep.mjs --check
cd rust/lease
cargo fmt --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked
node --experimental-strip-types parity.mjs
node --experimental-strip-types switch.mjs
```

## 差分验收

- 12 步确定性前缀、10,000 步固定种子操作及 13 步实际 Companion 帮助函数调用。每步核对结果和全部 8 个线程的可见状态，包括组合字符、换行和引号。复用 TS 的授权来源检查、CAS 重试、过期释放、连接退出广播与聊天闸门，依次传回 Rust 输出，检查重放中的请求顺序与结果。只统计注册表调用。没有真实 WS 传输、平台窗口或并发调度。
- 无效持有者及空线程在 WS 入口拒绝。差分域限非空、可无损转为 UTF-8 的 JS 字符串和非负安全整数，所有写入后版本仍需安全。实际 WS 还接受整数域之外的兼容情况，详见计划。超过安全上限时 Rust 返回 `RevisionExhausted`，没有在产品中定义新错误码或自动重置。
- 脚本在临时目录编译 5 种破坏，必须恰好在指定步骤产生状态或回包差异。编译失败、行数不符和解析错误直接令整项失败。删除候选或测试适配器后测试无法运行，但已发布产品不依赖这些文件。

## 热注册表切换微基准

2026-12-12，Apple M5 Max，macOS 27.2.1 arm64，Node 22.23.4，Rust 1.100.1 release。预填注册表后固定在 0 和 1 之间切换。计时包括查询和成功抢占，每轮校验累计释放版本总和。12 轮舍去前 3 轮，报告剩余每轮平均纳秒数的中位数。两个运行进程分别计时，无编译、序列化、FFI、UI、网络。只有一台机器上的短标识合成样本。

| 注册表线程数 | 每轮次数 | 原 TS | Rust（与原 TS 配对） | 临时索引 TS | Rust（与索引 TS 配对） |
|---:|---:|---:|---:|---:|---:|
| 2 | 50,000 | 58 | 139 | 62 | 121 |
| 100 | 50,000 | 442 | 121 | 87 | 117 |
| 10,000 | 2,000 | 35,209 | 152 | 57 | 117 |

[原始样本](../../docs/evidence/1086/switch.json) · [仅用于对照的补丁](../../docs/evidence/1086/indexed-control.patch)。对照只在临时副本中为 TS 加一个持有者索引，保留原状态对象。它也通过相同 10,025 步比较。在干净的临时副本根目录应用补丁，重复上面的两条 Node 命令即可复测。不要应用到产品。测试中的回包分配和字符串所有权仍有差异。

**裁决**　从热路径移除全表扫描值得关注。此项没有显示独立引入 Rust 绑定的性能收益。保留为正确性与形式化验证试点，暂缓生产替换。下一步先在真实负载统计线程数、触发频度和用户等待时间，再评估音视频或检索等计算密集模块。
