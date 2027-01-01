# 桌面与扩展配对验收

这组可选测试从当前 Cargo 工作区编译独立版测试程序，并加载本仓库的扩展源码。Node、SDK 和 TypeScript 只用于测试。

在仓库根目录执行以下命令。已安装扩展依赖时可省略对应的 npm ci。

```bash
cd desktop/tests/integration
nvm use
npm ci --prefix ../../../chrome-extension
npm ci
# macOS 构建本机转写时需要 CMake 3.25–3.x
export PATH="$(uv run --no-project --with 'cmake>=3.25,<4' python -c 'import cmake;print(cmake.CMAKE_BIN_DIR)'):$PATH"
npm test
```

Linux 无图形桌面时使用 `xvfb-run -a npm test`。默认依次验证设置、资源、活动、配对和会话。配对使用临时目录与回环服务，会话使用模拟模型。随后程序向 Rust 测试进程提供 Node 可执行文件和本目录的绝对路径，分别核对双连接浏览器操作与 MCP、ACP SDK。任一项缺失或失败都会终止验收。

## 可选的完整场景

- 在 `chrome-extension` 目录运行 `npm run build`，再设置 `CMSPARK_TEST_CHROME` 为 Chrome for Testing 的可执行文件绝对路径。测试使用临时浏览器资料，默认加载 `chrome-extension/build/chrome-mv3-prod`。可用 `CMSPARK_TEST_EXTENSION` 指向另一份测试构建。
- macOS 可同时设置 `CMSPARK_SYNTHETIC_WAV` 和 `CMSPARK_TEST_WHISPER_GGML`，分别指向 16 kHz 单声道 16 位、时长不足 10 秒的合成 WAV 和测试用 Whisper 权重。另设 `CMSPARK_SYNTHETIC_WEBM` 验证视频流程，音视频轨需要对齐。设置 `CMSPARK_TEST_SPEAKER_ONNX`、`CMSPARK_GROUP_SMOKE=1`、`CMSPARK_GROUP_NEURAL=1` 和另一种合成语音 `CMSPARK_SYNTHETIC_WAV_SECOND`，可核对两组声音、手工改名和重复回执。仅使用合成测试素材。

### 外部助手验收

先按上文准备 Chrome for Testing、生产扩展和依赖，在仓库根目录执行下列命令。测试会使用临时桌面资料、真实 stdio 进程和隔离浏览器，检查只读与逐次交互的工具清单、认领单页、取消、导航及撤销。

```sh
cargo build --locked --features standalone --bin cmspark-native
export CMSPARK_TEST_MCP_BIN="$PWD/target/debug/cmspark-native"
cd desktop/tests/integration
nvm use
node host-browser-real.mjs "$(node --input-type=module -e 'import {buildTestHost} from "./test-host.mjs"; console.log(buildTestHost())')"
unset CMSPARK_TEST_MCP_BIN
```

`fixtures/` 保留自 `nehcuh/cmspark@bb8e5318` 提取的协议对照函数。旧版配对只引用 `issueChallenge` 和 `verifyProof`，会议只引用消息与回执校验逻辑。它们在本目录加载，无需检出旧仓库或启动其他服务。

### Windows ACP 历史分叉复验

[主窗口真实助手用例](../../src/ui/tools/agents/tests/live.rs)需要专用的合成工作区和可信 ACP 程序，会实际产生模型请求。按该用例设置 `CMSPARK_TEST_REAL_ACP=1`、`CMSPARK_TEST_REAL_ACP_WORKSPACE` 和 `CMSPARK_TEST_REAL_ACP_EXE`。加上 `CMSPARK_TEST_ACP_DIRECT=1`、`CMSPARK_TEST_ACP_KEYBOARD=1` 验证键盘直接追问。再加 `CMSPARK_TEST_ACP_FORK=1` 会额外进行一次真实请求。以 `--ignored --exact ui::tools::agents::tests::live::main_window_review_refuse_followup_and_propose` 运行桌面测试二进制。用例逐轮生成两个不同的随机标记，核对分支预览、答复、引用关系与原件。只在测试宿主运行。

[安装版侧栏脚本](installed-acp-manual.mjs)另验同版本升级后的实际进程。临时用户目录与专用 Chrome for Testing 中只操作合成问题，目录分享、发送和桌面审批须人工完成。依次用 `open`、`review`、`followup`、`draft` 准备任务，用 `status` 核对实际回执。保留审查进程，追问完成后结束该会话，另起草差异并保留预览。三项回执均完成时用 `verify` 核对，另用 `restart` 重启桌面并核对问答数、分支引用范围与执行次数，最后用 `quit` 结束。侧栏通过只说明回执符合预期，结果文字和差异仍需核对。

复验主窗口入口时，另设 `CMSPARK_TEST_ACP_LAUNCHER=1`，在上述隔离升级环境中增加两个测试项目和一条程序已移走的私有连接。用 `show` 显示安装版，先写问题再修复连接，取消一次运行，重新核对后由本人授权。检查连续追问、切项目后结束进程、历史重开和未发草稿。只验主窗口时可以直接用 `quit` 收尾。此时脚本只报告环境已关闭，不计为侧栏送达通过。

在上述主窗口夹具中同时设置 `CMSPARK_TEST_ACP_FAULTS=1` 和 `CMSPARK_TEST_ACP_KIMI`（本机真实 Kimi 可执行文件的绝对路径）可准备登录缺失、错误启动参数、普通命令行、Node 依赖缺失、协议版本不符和静默超时。最后两项由[受控对端](../../examples/acp-fault-peer.cjs)响应初始化。使用同一份合成草稿逐个核对，确认未发出、工具数为零、未自动重试。重启后修复最后一个私有连接，保留目录和任务类型。

双助手验收在主窗口夹具中设置 `CMSPARK_TEST_ACP_SECOND_EXE`，使用受信任的本机 OpenCode 启动程序绝对路径，无参数，连接仅对本机可见。两款助手各自读同一个 alpha 样例，工单号分开。写入不含答案的追问，再切换模式和可选模型。核对前后比较进程、草稿、用量和请求，取消后不得新增任务。交付后检查回答、工具和文件，重启后不得自动重发。

真实 GPUI 用例 `ui::tools::agents::tests::live::main_window_review_refuse_followup_and_propose` 可加 `CMSPARK_TEST_ACP_OPTIONS=kimi` 或 `opencode`，分别指定相应的测试程序。该选项使用逐轮核对，代替断线与直接追问路径。测试连接配置 131072 上下文，第二个模式为 plan，OpenCode 的第二个模型为 qa/auto/glm-5.3-flash。约定仅用于这组夹具，产品从会话响应获取选项。

可另设 `CMSPARK_TEST_ACP_IDLE_SECS=40` 模拟读完首答再选择模型的间隔。另在测试程序中将第一条设置请求延迟 33 秒再转发，核对助手收到的提问只有两轮。首次握手仍应在 30 秒无响应后停止，已完成初始化的会话则沿用本轮总时限。

用相同的隔离环境和 `--ignored --exact ui::tools::agents::tests::live::queue::main_window_queued_followups_preserve_newer_draft` 验证运行时按键和按钮各排一条，保留第四条未发草稿。默认使用无需额外审批即可读样例的助手。验证单文件请求时，另用只含合成文件的测试目录，让助手每次读取都申请权限，设置 `CMSPARK_TEST_QUEUE_PERMISSION` 为 `allow`、`deny`、`stop` 或 `pause`。最后一种先在有新草稿时取回，核对本轮读取成功后其余两条仍在队列。仅用于测试宿主。安装版请本人核对程序、目录与每次读取。

在同一个用例中，不设置 `CMSPARK_TEST_QUEUE_PERMISSION`，将 `CMSPARK_TEST_DESKTOP_POLICY` 设为 `read`、`auto` 或 `never`。依次测试审查自动读取、普通对话 YOLO 和免询问，遇到需要手动批准的文件申请就判失败。可用 `CMSPARK_TEST_FINAL_MODE` 同时校验助手上报的实际模式。Kimi Code 2.10.1 对应 `default`、`yolo`、`auto`，OpenCode 1.19.6 在本测试中都应保持 `build`。

用 `--ignored --exact ui::tools::agents::tests::live::project::remember_and_revoke_during_continuous_chat` 同时设置上面的策略和预期模式。使用只包含合成样例的隔离环境。两轮都要求读取一次，检查确认前无授权，确认后同一进程收到两轮问题，撤销后进程退出且新草稿保留。GPUI 宿主用例使用临时项目，另从安装版验证个人选择、切项目、切助手及重启后的实际状态。

在支持原生接续的助手上，完成首问后记录进程、工具数和随机标记。写好不含标记的追问，断开空闲的测试进程。先取消接续，确认任务数不变，再明确批准接续。核对新进程、原标记、同一会话、零条本机历史引用以及没有第二次文件操作。另测闲置到期、切项目完成另一件事、返回原对话和重启。只检查隔离实例的数据，勿结束日常进程。

独立进程回归可用上述真实助手环境加 `CMSPARK_TEST_ACP_RESUME=1` 运行 `--ignored --exact execution::profile::tests::live_agent::review_followup_and_propose`。需使用支持 ACP `session/resume` 的程序。测试宿主在首答后仅结束自己创建的进程，检查接续机会只能领取一次，再用新进程复述未写入追问的随机编号及文件首行。该用例不操作安装版。将同一变量与 `CMSPARK_TEST_ACP_DIRECT=1`、`CMSPARK_TEST_ACP_FORK=1` 用在前述主窗口用例，可额外检查输入后断线、取消后保留、重新核对、新进程恢复两编号、未再调用工具、同一会话分叉。 设为 `CMSPARK_TEST_ACP_DIRECT=0` 时，验证逐轮确认的原会话断开后只接续本轮，后续起草前检查没有遗留进程。
