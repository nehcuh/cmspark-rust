# CMspark 原生对话样机

GitHub: [#1086](https://github.com/nehcuh/cmspark/issues/1086) · [#1087](https://github.com/nehcuh/cmspark/issues/1087)

这是独立的本地试验程序。它把六条中文样例重复填入 10,000 行，便于复现滚动、不同高度的 Markdown 消息和流式更新。实际输入仅在本进程内保留，回复按固定片段生成。程序不连接 Companion、浏览器或模型，不读取用户配置、会话或凭证。退出后丢弃本轮消息。

## 运行

按 [GPUI Kit 安装说明](https://gpui-kit.com/docs/installation/) 配好平台工具链。从仓库根目录执行以下命令。首次构建需要下载锁定的 Rust 依赖，缓存齐全后可在各 Cargo 命令中加 `--offline`。

```sh
nvm use
node scripts/version-lockstep.mjs --check
cd rust/desktop
cargo run --locked
```

用「最早」「最新」定位两端，点击月亮或太阳切换主题。回复旁的复制按钮将当前 Markdown 原文写入系统剪贴板。输入框从两行随换行增高到最多五行，Enter 发送，Shift + Enter 换行。输出期间可以起草下一条，按 Enter 不会打断或排队。点击「停止」中止当前输出并保留新草稿。向上滚动后，后续片段应保持阅读位置，回到末尾恢复自动跟随。

## 验证

在本目录运行以下命令。

```sh
cargo fmt --check
cargo clippy --locked --all-targets --all-features -- -D warnings
cargo test --locked
cargo run --locked --features snapshot
cargo run --locked --features snapshot -- --narrow-dark
```

- 测试通过 GPUI Kit 事件分发操作真实的 Textarea、按钮与 MessageScroller。断言包括回复复制到模拟剪贴板、明暗主题往返切换、首尾定位、全空格不发送、中文文本、修饰键不误发、停止、重发、完整回复，以及滚轮上翻后直到流式输出结束，顶部行号和像素偏移都保持不变。
- `snapshot` 使用原生图形后端，需可用的图形会话。它直接导出样机自身的首帧并退出，分别覆盖 `target/visual.png`（800 × 740 逻辑像素，浅色）和 `target/dark.png`（460 × 420，深色）。物理像素随屏幕缩放变化。两张图都不含系统标题栏。
- 2026-12-12 在 macOS 27.2.1 arm64、Rust 1.100.1、GPUI Kit 0.13.0 完成默认构建、启动、组件测试、Clippy 和双主题导图检查。把 `replace_tail` 改成每个片段都调用 `list.scroll_to_end(cx)` 的临时副本触发 `list.is_scrolled_up()` 断言失败。无修饰键过滤的发送处理也被 Shift + Enter 用例拦截（消息数 10002，预期 10000）。
- 460 × 420 深色窗口另测导航、主题、输入和发送的可见性、边界及触控目标。将发送按钮从 36 px 缩到 28 px 的临时副本被 `narrow_dark_layout` 拦截。还原后两项测试均通过。
- 无头测试注入已完成的中文文本。系统输入法候选与合成、辅助功能、Windows / Linux、真实长消息的解析和帧率、内存及现有 Mini 快捷键配置仍需另验。流式更新仅重测末行高度，每次都传入完整的短回复，未验证增量 Markdown 解析性能。

当前程序直接使用 Kit 的 `MessageScroller`、`TextView`、`Textarea` 与主题。标题栏使用原有的 [CMspark 静态图标](../../companion/assets/cmspark.png)，两套配色均保留图标原色。删除这整个目录即可退役样机，产品构建与输入权归属均不受影响。
