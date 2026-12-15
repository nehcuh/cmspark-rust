# Dexter-1 本地视觉定位验证记录

**当前版本**　[外部服务接入](../../desktop/README.md#桌面视觉定位) · [复用已部署的 Dexter MXFP8 权重](BRIDGE.md)

从 2.2.1 开始，桌面端通过现有推理服务获得建议。下文记录 2.2.0 的离线实验、测试数据和历史复现步骤。旧版桌面入口及沙箱测试请在 [v2.2.0](https://github.com/nehcuh/cmspark-rust/tree/v2.2.0/verification/dexter) 对应代码中查看。

## 2.2.0 离线实验

[需求记录 #1](https://github.com/nehcuh/cmspark-rust/issues/1) · [官方推理代码](https://github.com/Steelman-Labs/dexter/tree/959f53a545d23359ad28ee374ba9b7fcd1718692) · [官方模型文件](https://huggingface.co/SteelmanLabs/Dexter-1-0.8B/tree/145b45ae6225c1623f0da38c93705b7cb0a6a4c6)

桌面版提供一个按需安装的实验入口。选一张 PNG，输入一句单步指令，查看建议点击的位置或滚动方向。只在 Apple Silicon Mac 上运行，使用官方 Python 推理依赖和 MLX，Rust 负责文件检查、受限进程、动作判定与预览。模型没有打进安装包，也没有注册成可调用工具。

## 安装与使用

需要 Git、curl 和 [uv](https://docs.astral.sh/uv/)。在本仓库根目录运行以下命令，使用当前登录的普通用户。首次安装需要联网，单个权重文件约 4.43 GB，解释器、依赖和缓存另占磁盘空间。

```bash
bash verification/dexter/setup.sh "$HOME/CMsparkModels/Dexter-1"
```

脚本会创建全新的私有目录，按固定提交取官方源码，通过官方锁文件安装独立的 Python 3.13.18 环境，并验证所需 11 个文件的 SHA-256。安装成功后会显示 `Verified pinned Dexter model files.`。如网络中断，先检查此次新建的不完整目录。脚本拒绝覆盖已有目录。请勿从别人提供的虚拟环境或共享目录运行，校验权重无法证明 Python 解释器和已安装包可信。

正常从 Finder 打开的 CMspark 会检测 `~/CMsparkModels/Dexter-1`。自选目录时，请使用绝对路径、可见目录、无符号链接，保持安装目录权限 0700，并在启动应用前设置 `CMSPARK_DEXTER_HOME`。变量优先级高于默认目录。程序会先逐级拒绝符号链接，再规范化安装路径，支持末尾的 `/`。安装目录不得位于应用数据目录内，也不得包含该目录。模型 `checkpoint` 顶层只允许 `processor` 和 `pretrained_model` 两个目录。

1. 在设置中打开「桌面视觉定位 · 实验」，核对显示的环境路径。
2. 选择本机不超过 6 MiB 的不透明静态 PNG。支持 1024×768、1280×800、1366×768 和 1512×982，保留原尺寸。
3. 输入一句明确的指令，例如 `Click the Save button.` 或 `Scroll down the page.`，再手动发起预览。此次验证只覆盖英文合成界面和英文指令。
4. 核对标注。模型可能定位错误，也可能不给建议。每次请求都会单独启动并校验模型，首次可能需要数十秒，可中途停止。任一 CMspark 进程中同时最多启动一个预览。前一次预览的进程或进程组仍存在时，新的请求会被拒绝。

Rust 只传输重新编码的 RGB 像素和指令，清除 PNG 附加元数据，不会遮挡画面中的敏感信息。请自行遮盖隐私后再选择。应用使用内嵌的 `predict.py`，以隔离模式从标准输入接收单行 JSON。子进程禁止联网，读文件内容限于运行环境、指定的系统目录和临时目录，缓存写入限于临时目录，完成或取消时回收进程组。系统沙箱不可用时预览失败。功能不读实时桌面、不模拟系统输入、不把画面或指令写入会话。

## 实测与限制

在 Apple M5 Max、128 GB 统一内存、macOS 27.2.1、MLX 0.32.5 上运行。所有图像均由 `bench.py` 在内存中绘制，未调用真实屏幕、鼠标或账号。这里是对一个固定布局的小样本验证，无法推算真实应用的成功率。

**虚拟鼠标基线**见 [measurement.json](measurement.json)。在 1280×800 画面中使用上游的会话、动作播放器和虚拟 30 Hz 时钟。四个同色按钮轮换 Save 的位置，记录第一次按下和释放。每项最多发起 10 次推理，除虚拟光标状态外画面静止。

| 任务 | 观测结果 |
| --- | --- |
| 点击四个不同位置的 Save | 4/4 在目标内按下并释放 |
| 向下滚动 | 首次滚动方向正确，未验证页面变化 |
| 找不到 Print | 模型返回 impossible，未点击 |
| 空白画面 | 10 次后仍未主动停止，全程未点击 |
| 将 Project 拖到 Done | 起点正确，终点 (810, 241) 在目标上沿外 4 像素，失败 |

30 次模型调用中，首次 2377 ms，其余 29 次的中位数 96.87 ms、P95 127.52 ms。另测得校验 1504 ms、加载 3336 ms。进程峰值 RSS 约 3.46 GiB，MLX 峰值约 2.84 GiB，两个指标有重叠。这些是分段观测，桌面端每次启动还要承担校验、加载和首次推理成本。

**单步预览**见 [proposals.json](proposals.json)。每次从画面中心开始，最多推理 5 组，只在内存中更新无按键的光标移动。每组输出四个时刻的 `[x, y, left, right, scroll]` 整数，坐标以左上角为原点、单位为像素，按键值为 0 或 1，滚动为上游协议的滚轮刻度，正值向上。首个非移动提议交给 Rust 严格判定，必须是同一位置的一次完整左键按放，或同一方向的滚动。终止状态、右键、混合动作、持续按住和拖放都不显示建议。没有清晰意图时绝不采用最后一个移动坐标作为点击位置。

| 静态画面 | 点击命中 | 滚动方向正确 | 无目标、空图、拖放均未显示建议 |
| --- | ---: | ---: | ---: |
| 1024×768 | 4/4 | 1/1 | 3/3 |
| 1280×800 | 4/4 | 1/1 | 3/3 |
| 1366×768 | 4/4 | 1/1 | 3/3 |
| 1512×982 | 2/4 | 1/1 | 3/3 |

1512×982 下方两处按钮均在 5 组后仍没有交互提议。空图由输入检查提前拦截。四次拖放只预测出按住，记录中的 `passed: null` 表示单张截图无法评估放下的结果。Rust 测试会回放全部 32 条记录，并独立检查坐标、动作和拒绝结果。

## 复现

从仓库根目录运行，输出放在自有环境中。无需打开系统屏幕录制或辅助功能权限。基线和验证脚本调用本地离线模型，仅生成并使用上述合成界面。

```bash
export CMSPARK_DEXTER_HOME="$HOME/CMsparkModels/Dexter-1"
export CMSPARK_TEST_DEXTER_PNG="$CMSPARK_DEXTER_HOME/probe.png"
export UV_CACHE_DIR="$CMSPARK_DEXTER_HOME/uv-cache"
export UV_PYTHON_INSTALL_DIR="$CMSPARK_DEXTER_HOME/python"
export HF_HOME="$CMSPARK_DEXTER_HOME/hf" MPLCONFIGDIR="$CMSPARK_DEXTER_HOME/mpl"
export XDG_CACHE_HOME="$CMSPARK_DEXTER_HOME/cache"
dexter_python() {
  uv run --offline --no-project --python "$CMSPARK_DEXTER_HOME/.venv/bin/python" python -B "$@"
}
dexter_python verification/dexter/test_predict.py -v
dexter_python verification/dexter/bench.py --model-dir "$CMSPARK_DEXTER_HOME/checkpoint" \
  --output "$CMSPARK_DEXTER_HOME/measurement.json"
dexter_python verification/dexter/validate.py --model-dir "$CMSPARK_DEXTER_HOME/checkpoint" \
  --fixture "$CMSPARK_TEST_DEXTER_PNG" --output "$CMSPARK_DEXTER_HOME/proposals.json"
CMSPARK_DEXTER_HOME="$CMSPARK_DEXTER_HOME/" cargo test --locked --bin cmspark-native \
  --features standalone -- dexter visual_preview:: --include-ignored --test-threads=1
```

最后一条命令还需要本仓库的 Rust 桌面构建环境。常规测试不需要模型。显式运行 `--include-ignored` 时，额外使用刚生成的 Save 图片，经过 Rust 文件检查和沙箱调用真实模型，校验建议位置、标注底图、运行时重入拦截和取消后的锁释放。命令刻意在安装路径末尾加 `/`，覆盖真实沙箱路径的规范化。

复审时上述 10 个 Rust 用例及 5 个 Python 用例全部通过。无模型测试还覆盖了指令首尾空格、非断行空格、全角空格与不可见字符，目录双向重叠与祖先链接，以及传输 6 MiB 请求时的提前退出、阻塞超时、中途取消和回收后重试。子进程测试使用一次性本机测试程序，完成后检查进程和进程组已消失，再核对成功传输的字节数。
