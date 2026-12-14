# 会话输入权

[桌面端扩展宿主](../desktop/src/host/browser.rs)用 [`cmspark-lease`](src/lib.rs) 协调侧栏与浮窗对会话的输入权。注册表按会话保存版本号，另存一个当前占用浮窗的会话标识。切换浮窗时直接找到原持有者，无需遍历历史会话。

每次申请或释放都要提交当前版本号。过期请求返回 `RevisionMismatch` 和当前状态。切换前会检查新旧持有者的版本号是否都能递增。任一版本达到 `2^53 − 1` 时，涉及该版本的写入返回 `RevisionExhausted`，保留原有持有者和版本号。空会话标识返回 `EmptyThread`。

## 在本仓库验证

从 Cargo 工作区根目录运行以下命令。注册表只用 Rust 标准库，JSON 依赖用于测试示例。

```sh
cargo fmt -p cmspark-lease --check
cargo clippy --locked -p cmspark-lease --all-targets -- -D warnings
cargo test --locked -p cmspark-lease --all-targets
```

单元测试覆盖过期抢占、切换后迟到的释放请求、版本耗尽及失败时状态不变。[Anneal 规约与证明](../verification/README.md)单独核验 [版本比较函数](src/revision.rs) 对全部 `u64` 输入的行为。

## 示例

用 [replay](examples/replay.rs) 在内存中重放合成操作。每行输出一次操作的结果和指定会话的状态。以下第二次抢占把 `a` 归还侧栏，最后一次释放使用过期版本，应返回 `LEASE_REV_MISMATCH`。

```sh
cargo run --quiet --locked -p cmspark-lease --example replay <<'JSON'
{
  "ids": ["a", "b"],
  "ops": [
    {"kind": "claim", "thread_id": "a", "holder": "overlay", "rev": 0},
    {"kind": "claim", "thread_id": "b", "holder": "overlay", "rev": 0},
    {"kind": "release", "thread_id": "a", "rev": 1}
  ]
}
JSON
```

用 [switch](examples/switch.rs) 测量预填注册表中两个会话轮流抢占浮窗的耗时。三个参数依次表示会话总数、每轮切换次数和轮数。每行输出整轮耗时（纳秒）和累计释放版本号之和。测量范围限于进程内注册表，不含网络、界面或实际并发调度。

```sh
cargo run --quiet --release --locked -p cmspark-lease --example switch -- 100 50000 12
```
