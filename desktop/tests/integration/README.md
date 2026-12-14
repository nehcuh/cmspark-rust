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
