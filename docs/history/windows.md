> 以下为[拆仓前的历史记录](https://github.com/nehcuh/cmspark/blob/1e082a5012800d0dc8b70ba080c572bf6ea4e1df/docs/windows-development.md)。原路径与旧版验证结果仅用于追溯。当前构建请参阅[主页](../../README.md)。

## 独立桌面的目录句柄与原子发布（#1095）

在 Windows 上，保存到受保护目录时，创建同目录的临时文件成功，最后改名到目标却可能返回系统错误 32。先区分目标目录句柄和叶子文件句柄。对照[同一托管主机的共享模式探针](https://github.com/nehcuh/cmspark/actions/runs/49177949888/job/151283749606)，目录保留 GENERIC_READ 时，仅共享读会阻止子文件改名和替换。共享读和写、继续拒绝共享删除，子文件发布成功，改名目录与改写受保护叶子仍被拒绝。

目录链只走 `library/directory_windows.rs` 的 `pin_directory`。保留句柄身份、卷、目录类型和重解析检查。叶子文件仍走原只读共享路径。回归 `pinned_chain_allows_publish_but_blocks_directory_and_leaf_replacement` 同时验证发布、替换、硬链接拒绝、祖先和叶子保护及释放后的恢复。模型配置、凭据存储、迁移、任务导出和补丁提交都需要验证最终文件。
