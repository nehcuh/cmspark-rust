## CMspark Native 2.2.2

### 从主窗口发起网页任务

在已配对的 Chrome 打开目标站点，点主窗口输入框下方的「网页」。核对模型后发送，在 Chrome 确认中心逐步核对。当前轮不继承巡航。未请求工具时会明确提示。远程模型需单独授权，仅支持只读。Computer Use 的桌面视觉定位仍只预览图片，不控制系统键鼠。

### 用 ID 找回对话

主窗口、快速对话和 Chrome 历史显示短号。点短号复制完整 ID，可搜索完整 ID 或带 # 的前缀。现有会话沿用原编号。

### 直接在设置里管理工具

- 「MCP」和「Skill 技能」分别提供推荐、本机已有、已安装。免密钥的推荐 MCP 可一键添加。技能预览确认后保存。手动工具调用、资源与提示词收进连接的高级操作。
- 「ACP 智能体」查找常用客户端和适配器。工作目录指程序启动的位置。发现不会验证登录或自动执行。
- 「通用」收纳导入、登录时启动、更新和外观。原系统应用改为「macOS 窗口操作」，仅在手动工具区显示。

### 升级提示

对照 `SHA256SUMS` 核验文件。退出旧进程并保留数据目录。使用 Chrome 的用户请同步更新同版本扩展并重新加载。macOS 使用本机签名，未经 Apple 公证。Windows 和 Linux 包未签名。

[使用指南](https://github.com/nehcuh/cmspark-rust/blob/v2.2.2/desktop/README.md) · [仍待验收的功能](https://github.com/nehcuh/cmspark-rust/blob/v2.2.2/docs/parity/coverage.md)
