# 拆分记录

[2026-12-28 体验改进与协作试验的源码对照](2026-12-28-ux-snapshots.md)列出验收记录里的本地编号和可检出的仓库提交。

本仓库从 [CMspark 原始提交](https://github.com/nehcuh/cmspark/tree/1e082a5012800d0dc8b70ba080c572bf6ea4e1df/rust) 提取了 `rust/` 目录的 52 条相关提交。路径调整后提交编号发生变化。提取后的 [4f9d9d4](https://github.com/nehcuh/cmspark-rust/tree/4f9d9d4938416254e0460193b92b327c3eab35cb) 与原目录的 Git 树对象同为 `c213d2b8dc5ee827db0dee18bfe433fc6d20a288`。

拆分后，桌面、输入权、验证材料移到仓库根目录。内置模板、图标和模型清单随应用维护。配对客户端从[迁移时的浏览器源码](https://github.com/nehcuh/cmspark/tree/bb8e53182539aadbfbbe6774f5de29aa51279875/chrome-extension) 提取，配套测试使用隔离的演示数据。

以下材料用于追溯早期决策，命令与文件路径以[当前使用指南](../../desktop/README.md)为准。

- [迁移验收](migration.md) · [原始模块表](inventory.md) · [平台记录](windows.md)
- [早期试验](../superpowers/plans/2026-12-12-rust-core.md) · [原生界面](../superpowers/plans/2026-12-12-rust-native.md) · [独立运行时](../superpowers/plans/2026-12-12-rust-runtime.md)
- [浅色样机](../design/desktop-1087/native.png) · [深色样机](../design/desktop-1087/native-dark.png) · [输入权对照记录](../evidence/1086)
