# 租约版本比较的 Anneal 实验

该实验随 [会话输入权](../lease/README.md) 一起保留。生产构建无需安装 Anneal。

[请求](request.json)直接把 [revision.rs](../lease/src/revision.rs) 当作独立的 Rust 库编译，仅选择 `matches_revision`。它由 [Registry::claim](../lease/src/lib.rs) 调用。[规约](Spec.lean)要求对任意两个合法的 `u64`，程序正常终止，返回值恰好是两个自然数值是否相等。Anneal 用 128 位载体表示标量，所以两个截断前提只限定输入宽度，覆盖零、最大值和任意不相等的值。[证明](Proof.lean)检查捕获的 MIR 指令、所有合法实参的执行安全性以及返回值。

这项结论只覆盖所选函数在指定 MIR 模型中的语义。它没有证明调用方一定执行比较、旧请求不写状态、递增不溢出、浮窗互斥、线程调度或发布二进制的行为。调用方的状态变化由[注册表单元测试](../lease/src/lib.rs)另行检查。

## 离线核对

在仓库根目录执行以下命令。第一条用 Bash、`jq` 和 `shasum` 核对两份存档回执、正例 Rust 与 Lean 源摘要和负例诊断。它不会重跑证明，也无法独立验证回执来源。第二条运行当前工作区中的注册表测试。

```sh
bash verification/check.sh --check-receipts
cargo test --locked -p cmspark-lease
```

## 复现

使用独立的 x86-64 Linux glibc 环境和普通用户。准备 Cargo、Rust 1.89 以上、Bash、shasum、jq，以及可用的 Bubblewrap 或 Landlock ABI 3 以上与 seccomp。保持工具缓存仅所属用户可写，工具安装和验证使用同一缓存。在仓库根目录执行以下命令。

```sh
cargo install --locked cargo-anneal@0.2.0-alpha.18
cargo anneal setup </dev/null
bash verification/check.sh
```

[固定版本](https://github.com/google/anneal/releases/tag/anneal-v0.2.0-alpha.18)对应源提交 `f0489d845663878455604fc70e83fcebf484de7a`。若选用离线安装，用下列两条命令替换 setup 步骤。先下载[官方工具链](https://github.com/google/anneal/releases/tag/anneal-toolchain-f0489d845663-6f5c841a7b2cddad)至执行目录。

```sh
echo '6f5c841a7b2cddada1d3663f88cf8001212da41b31d082b90ed6f9f8881e63b7  anneal-toolchain-linux-x86_64.tar.zst' | sha256sum -c -
cargo anneal setup --local-archive anneal-toolchain-linux-x86_64.tar.zst </dev/null
```

每次重新验证时，脚本会新建临时目录并打印路径。保留 `verified.json` 和 `mutant.json`，检查范围、源码摘要、证明源、假设及沙箱。负例只在临时目录把 `==` 换为 `<=`，此时当前版本 1、请求版本 2 会被错误放行。工具崩溃、环境不支持和超时不能作为成功的负例。

[上游 Alpha 说明](https://github.com/google/anneal/blob/anneal-v0.2.0-alpha.18/docs/alpha.md)明确列出受信边界。规约的合理性、构建主机、编译器和 MIR 捕获仍需人工评审。升级工具链时须复查规约和证明，重新产生回执。

## 本机实验记录（2026-12-12）

- Apple Silicon 上直接运行 OrbStack 的 amd64 容器，官方样例和候选函数都在捕获阶段以 `tool_failed` 退出 2。进程包含 `/mnt/rv/[rosetta]` 映射，捕获器不接受它。
- 改用 QEMU 全系统 x86-64 Linux，保留工具链校验和默认隔离要求。Linux 6.1.0-58 的 Landlock ABI 为 2，低于工具要求的 3。该临时环境下 Bubblewrap 也未通过命名空间探测。接着改用 Linux 6.12.117 和普通用户。
- 源文件 SHA-256 为 `6c8ab134f38a237fdb9ebd1721c6b2323715c84c246aecee45026bdd127c88ba`。将真实生成的 `Captured.lean`、`Expected.lean` 与本目录规约和证明交给工具链的 Lean 4.35.0，正例编译通过，负例在 `Proof.lean` 的比较指令处失败。仅此编译步骤不足以认定 Anneal 审计通过。
- 在 Linux 6.12.117 中独立运行两个 `cargo anneal verify`，均使用默认 `linux_landlock_seccomp` 沙箱。[正例原始回执](receipts/verified.json)为 `selected_unit_verified`，退出 0，内核重放 2,287 个声明，`sorry` 为零，使用公理 `Quot.sound` 与 `propext`。[负例原始回执](receipts/mutant.json)为 `proof_failed`，退出 1，诊断同时含有期望的 `BinOp.eq` 和变异的 `BinOp.le`。两份回执的 `taint_reasons` 均为空。正例仍明确标注实验性，依赖编译捕获、标量 MIR 语义、Lean 内核及环境等假设，Tier 2 沙箱可见部分宿主元数据。
- 回执中的 `art` 与临时路径仅在原临时虚拟机有效。
