## CMspark Native 2.2.1

### Windows 安装与退出

- 推荐下载 `CMspark-Native-v2.2.1-windows-x64-Setup.exe`，保留文件名并双击。安装到当前账户，无需管理员权限，可从开始菜单打开。再次运行安装程序可更新或卸载，保留配置、对话、会议和模型。
- 便携版仍可解压后直接打开 `CMsparkNative.exe`。标题栏可以最小化、最大化和还原。点 × 默认收到托盘，再次启动可恢复。更新前点「完全退出」或按 Ctrl+Q。
- 需要带系统 ICU 的 Windows 10 或 11 x64，CPU 需支持 AVX2、FMA、F16C 和 BMI2。

### 在对话中切换模型

点输入框下的「选择模型」或当前模型名，获取列表后搜索并点选，也可输入完整 ID。更换接口或载入已有连接时，点「配置服务」或「已存连接」。切换保留草稿。远程服务仍需本次授权。

### 统一查找 MCP 和技能

在「工作资源 → 能力中心」浏览推荐，或点「本机已有」发现 Claude Code、Codex 等个人配置。可直接保存兼容的匿名连接，涉及凭据时需另行填写。技能可预览完整文本后保存。不会改写来源、代为启动程序或自动启用工具。

### Computer Use 视觉定位

默认使用支持图片输入的主对话模型。也可在「设置 → Computer Use · 视觉定位」选择自己部署的本机视觉服务，确认后只发送选中的 PNG 和单步指令。专用服务失败不会把图片转发给主模型。仅提供点击或滚动建议，不采集实时屏幕或执行操作。

桌面应用不安装或启动视觉模型。已部署 Dexter MXFP8 权重的用户可参考[独立适配器](https://github.com/nehcuh/cmspark-rust/blob/v2.2.1/verification/dexter/BRIDGE.md)。只登记模型名的聊天服务可能不支持 Dexter 的动作输出。

### 升级提示

对照 `SHA256SUMS` 核验文件。退出旧进程并保留数据目录。使用 Chrome 的用户请同步更新同版本扩展并重新加载。macOS 使用本机签名，未经 Apple 公证。Windows 和 Linux 包未签名。

[使用指南](https://github.com/nehcuh/cmspark-rust/blob/v2.2.1/desktop/README.md) · [仍待验收的功能](https://github.com/nehcuh/cmspark-rust/blob/v2.2.1/docs/parity/coverage.md)
