## CMspark Native 2.3.0

### 直接在对话里处理网页

在已配对的 Chrome 侧栏试试「总结当前网页」「打开 GitHub」或「点击当前网页里的展开按钮，然后读取结果」。主窗口也能识别网页请求。打开指定 HTTPS 地址需核对目标。读取当前页时，可仅将确认后的可见文字交给对话模型。操作控件需要支持工具调用的本机模型。远程网页阅读须单独授权。

### 选择 Mac 上的应用

点主窗口输入框下方的「应用」，搜索并选择本轮目标。使用支持工具的本机模型，逐次确认启动、查看和点按。操作控件需要 macOS 辅助功能权限，支持范围取决于应用提供的按钮、复选框和单选框。重新编辑任务时需要重新选择应用。

### 从在线商店添加 MCP 和技能

在「设置 → MCP」里搜索 MCP Registry 或访问 mcp.so 并粘贴服务地址。在「设置 → Skill 技能」里搜索 skills.sh 或查看公开 GitHub 仓库。可以记住来源。安装前请核对服务地址和技能正文。添加连接不会执行服务，技能仅安装文本。

### 升级

核对 SHA256SUMS。退出旧版时保留数据目录。请同时更新 Chrome 扩展并重新加载，已有配对可在「设置 → 浏览器扩展」恢复连接。macOS 使用本机签名，未经 Apple 公证。Windows 和 Linux 包未签名。

[使用指南](https://github.com/nehcuh/cmspark-rust/blob/v2.3.0/desktop/README.md) · [功能边界](https://github.com/nehcuh/cmspark-rust/blob/v2.3.0/docs/parity/coverage.md)
