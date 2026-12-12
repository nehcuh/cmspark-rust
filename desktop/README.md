# CMspark Native

GitHub: [#1094](https://github.com/nehcuh/cmspark/issues/1094) · [迁移计划](../../docs/superpowers/plans/2026-12-12-rust-native.md)

同一份 Rust / GPUI Kit 应用提供两种启动方式。以下交付在 Apple Silicon 本机测试。未签发 Developer ID 或做公证，适合本机试装。

| 怎么用 | 功能 | 数据归属 |
| --- | --- | --- |
| 双击 CMspark Native.app | 本机模型、流式问答、停止和失败重试、标题与内容搜索、改名、置顶、归档恢复、确认删除、复制、常用指令、明暗主题 | SQLite 位于 `~/Library/Application Support/CMspark Native/conversations.sqlite3`，仅独立版使用。会话、草稿和设置为本地明文，API 密钥只在进程内输入和使用 |
| Rust 集成包中点击「原生工作台」 | 宽窗查看真实历史，发送、取消、搜索标题、改名和归档。可查看知识和技能正文、MCP 服务、浏览器状态、已授权工作区目录及可读文件 | 通过现有桌面启动器与 Companion 认证。已有模型和数据仍由 Companion 管理。该窗口草稿仅在内存中，正式退出前请保留需要的文字 |
| 同一集成包的「快速对话」、Mini 小猫聊天和已启用的快捷键 | 打开同一个原生客户端的紧凑视图，左上角展开历史 | 复用同一个桌面连接，原有快速对话指定会话、会议、截图和扩展功能仍走各自入口 |

## 独立版第一次使用

1. 在「设置」输入本机 OpenAI 兼容接口。默认为 `http://127.0.0.1:8000/v1`，Ollama 常用 `http://127.0.0.1:11434/v1`。仅接受 HTTP、显式端口和 IPv4 或 IPv6 回环字面量。改变地址会清空待提交密钥与模型选择。
2. 如果服务要求认证，输入 API 密钥。点「获取模型」，选择可用的对话模型，或手动填写服务支持的名称。点「保存并返回对话」。退出后需重新输入密钥。不会自动读取其他应用的凭证。
3. Enter 发送，Shift + Enter 换行。⌘N 新对话，⌘K 搜索，⌘B 切换侧栏，⌘, 打开设置。指令只插入草稿。对话右上角可复制全文、改名和归档。

独立版同时只运行一条生成任务。最多发送最近 32 轮完整成功记录，连同本次输入最多约 192 KiB 文本，单条用户输入最多 128 KiB。切换会话保留正在运行的任务。回复完成或主动停止时落盘，异常断电后标记中断，未落盘的片段可能丢失。不会在启动后自动重发。模型返回的链接不执行，外部图片不下载。本机 HTTP 服务本身如何处理数据取决于所选服务。

## 构建与回退

进入仓库根目录，使用仓库固定的 Node、已安装的 Companion 和扩展依赖、Xcode 工具、Rust 与 Cargo。安装 [GPUI Kit 所需平台工具](https://gpui-kit.com/docs/installation/)。锁文件固定 GPUI Kit 0.13.0。

```sh
nvm use
node scripts/version-lockstep.mjs --check
cargo run --locked --manifest-path rust/desktop/Cargo.toml
bash rust/desktop/package-macos.sh
```

脚本在 `dist-package/Native-*` 生成独立 .app 和 ZIP。使用独立 Bundle ID，退出后删除这个应用即可回退。删除应用不会删除上述 SQLite 数据。

集成版在仓库根目录执行以下命令，沿用项目版本与发布守卫。构建普通包时取消 `CMSPARK_RUST_DESKTOP` 并从第一步重新构建。不要在已签名的包内替换单个文件。两个变体输出路径相同，本地试装前先保留原包。回退时退出集成版，换回原包，不删除配置和会话。

```sh
nvm use
export CMSPARK_RUST_DESKTOP=1 CMSPARK_MACOS_PLATFORM=macos-arm64
bash scripts/package.sh macos-arm64
bash scripts/create-dmg.sh
```

集成包中的 `bin/desktop-native/cmspark-desktop` 由既有 launcher 调用。只接收继承的私有管道，身份错误立即退出，不提供跨服务降级。签名后固定宿主与 launcher 哈希。协议方法与版本以 [capabilities.ts](../../companion/src/desktop/capabilities.ts) 为准，Rust 只允许已实现的子集。授权和运行终态继续由原控制器决定。没有授予编辑资源、修改 MCP、浏览器选中、终端、外部代理写入或代替用户确认的权限。集成包仍包含 Node、Swift 托盘与录音组件、扩展和模型依赖。

## 验证

```sh
nvm use
node scripts/version-lockstep.mjs --check
bash rust/verification/check.sh --check-receipts
cd rust/desktop
cargo fmt --check
cargo clippy --locked --all-targets --all-features -- -D warnings
cargo test --locked --all-targets
cargo build --release --locked
node tests/host-smoke.mjs --dialog
node tests/host-smoke.mjs
# 已在 companion/dist 生成并签名桌面宿主后执行
node tests/host-smoke.mjs --launcher
cargo run --locked --features snapshot -- --empty
cargo run --locked --features snapshot -- --chat --dark
cargo run --locked --features snapshot -- --narrow --chat
cargo run --locked --features snapshot -- --settings
cargo run --locked --example scroll
```

- 普通测试覆盖 GPUI 真实控件、回环 HTTP 模型夹具、SQLite、认证和协议状态。GPUI 测试调度器限定唤醒线程，回环测试由测试线程转发网络事件。手动启用的 `--dialog` 补跑默认忽略的桌面对话用例，测试真实 TS 服务端和合成运行事件。另两种 smoke 启动真实 release 进程，需图形登录会话。
- `snapshot` 只读内存夹具，导出实际渲染画面到 `target/native*.png`。不要分发开启此特性的二进制。旧的万行离线样机仅保留为 [scroll 压力夹具](examples/scroll.rs)，组件测试覆盖滚动跟随、复制、停止与窄窗。
- 本地状态机接收片段与结束事件时复用 [matches_revision](../lease/src/revision.rs)。[Anneal 回执](../verification/README.md)只证明被选函数的等值比较和终止。调用位置、会话归属、状态机、图形和最终二进制仍靠实际测试与审查。
