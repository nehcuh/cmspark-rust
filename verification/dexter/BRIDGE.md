# 用已有的 Dexter MXFP8 权重提供本机视觉定位

这是独立运行的示例，适用于 Apple Silicon Mac。CMspark 只连接你选定的本机服务，不会安装或启动本示例。已有其他兼容服务时可以直接配置。

**复用的是磁盘上的权重。** 本机 oMLX 0.8.5 将 `Dexter-1-0.8B-MXFP8` 列为 `llm`，用一张合成图向它的对话接口发出请求，实际返回 HTTP 409，模型加载器未找到权重。这个版本的 Dexter 是预测鼠标动作的视觉策略，使用独立的动作头。仅能在模型列表里看到它，不能证明服务能推理。

桥接程序按固定版本校验 [OsaurusAI 的 11 个数据文件](https://huggingface.co/OsaurusAI/Dexter-1-0.8B-MXFP8/tree/5fc06cd0a8b463a02b5b20e84f9e911200102f69)，在内存中将 237 组 MXFP8 权重还原为 BF16，再交给 [Steelman 的官方推理代码](https://github.com/Steelman-Labs/dexter/tree/959f53a545d23359ad28ee374ba9b7fcd1718692)。因此会额外占用统一内存。它不修改 oMLX 配置、覆盖模型或保存转换后的权重，不需要 oMLX 的 API 密钥。

## 使用

需要 Git、[uv](https://docs.astral.sh/uv/) 和已经下载的上述权重。下面的命令从本仓库根目录运行。

1. 创建独立环境。这一步会联网获取固定版本的 Python、官方推理代码和锁定依赖，`--runtime-only` 跳过模型下载。安装目录必须是新的绝对路径。

   ```bash
   D="$HOME/CMsparkModels/Dexter-Bridge"
   bash verification/dexter/setup.sh --runtime-only "$D"
   ```

2. 用密码管理器生成一串专用的随机密钥，例如 32 个英文字母和数字。启动时按提示输入，终端不会显示密钥。不要使用 oMLX 或对话模型的密钥。

   ```bash
   uv run --offline --no-project --python "$D/.venv/bin/python" python -E -s -B verification/dexter/bridge.py
   ```

   默认权重目录为 `~/.omlx/models/OsaurusAI/Dexter-1-0.8B-MXFP8`。如有不同，在命令末尾加 `--model-dir "/实际绝对路径"`，选择包含 `pretrained_model` 和 `processor` 的目录。用 `--port` 可更换本机端口。自动化场景可通过进程环境变量 `CMSPARK_DEXTER_BRIDGE_KEY` 提供 24–128 位专用令牌，避免把密钥写入命令行、脚本或日志。

3. 等待终端显示 `Dexter preview ready`。在 CMspark 的「设置 → Computer Use · 视觉定位 → 配置与预览 → 配置服务」中填入 `http://127.0.0.1:18083/v1` 和这次的专用密钥，选择或输入 `Dexter-1-0.8B-MXFP8`，点「使用此服务」。选择不含隐私的 PNG 并填写一句明确的单步指令，例如 `Click the Save button.`。退出时在桥接终端按 Control+C。

服务只监听 IPv4 环回地址，两个接口都校验 Bearer 令牌，拒绝浏览器跨域请求，不记录请求内容。请勿设置公网转发。它无法截取桌面或执行输入，输出仅供预览。请在发送前自行遮盖图片中的隐私信息。

## 接口和复验

- `GET /v1/models` 返回一个模型。向 `POST /v1/chat/completions` 提交一条用户消息，包含一条文本和一个 PNG 数据 URL。可在前面附加一条格式说明用的系统消息，模型只接收用户指令。指令最多 512 字节。静态不透明 PNG 最多 4 MiB，每边 64–4096 像素，总像素不超过 8,388,608。
- `stream: true` 返回 OpenAI 格式的增量事件并以 `[DONE]` 结束。拼接 `choices[0].delta.content` 后得到 `{"action":"click","x":776,"y":234}` 等结果。仅支持点击和上下滚动，分别为 `click`、`scroll_up`、`scroll_down`。等比适配到模型画布后会去除留白影响。坐标范围为 0–1000，像素位置按 `round(x × (原宽 − 1) / 1000)` 映射，纵坐标同理。空图、落在补白区、拖放或意图不明确时返回 `{"action":"none"}`。
- [实测记录](bridge-measurement.json)采用 1280×800 合成界面，真实启动本机 HTTP 服务并解析 SSE。四个位置的 Save 均命中，向下滚动方向正确，拖放、目标不存在和空图均未给出点击建议。这八项小样本不能预测复杂网页的成功率。该次启动约 6.6 秒，四次点击请求耗时 188–278 毫秒。首次导入运行依赖可能更慢。

```bash
uv run --offline --no-project --python "$D/.venv/bin/python" python -E -s -B verification/dexter/test_bridge.py
uv run --offline --no-project --python "$D/.venv/bin/python" python -E -s -B verification/dexter/smoke_bridge.py
```

第一条仅测试接口和拒绝条件。第二条使用已有权重，在一次性环回端口生成临时密钥并发起真实推理，测试结束后终止子进程。无需启动或关闭 oMLX。
