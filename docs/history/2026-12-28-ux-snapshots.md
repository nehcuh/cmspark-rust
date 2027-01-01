# 体验改进与协作试验的源码对照

2026-12-28 · [项目记忆](../../MEMORY.md) · [统一台账](../superpowers/plans/2026-12-26-integrated-delivery.md)

本轮从 `6a196bc` 开始。实验记录里的短编号来自隔离工作区。整理为可推送的历史时，逐版排除同一组 6 个自动生成的临时测试文件，核对其余 Git 文件对象及路径均不变。提交号因目录树和父提交变化而改变。原始评分表保留当时字节和摘要，复查时用右侧仓库提交。每个对应提交的 `Local-Snapshot` 行保留原完整编号。

例如，查 L 组出题时的第 185 行可用 `git show 9a60d01:desktop/README.md`。复查 Windows r4 应用请用 `b344a8f`。此后至 `51033d3` 只改动了验收工具与文档。源码对应关系不证明本机打包产物可逐字节重建。

| 原记录 | 仓库提交 | 变更 |
|---|---|---|
| `4d86723` | [`f7408e4bf`](https://github.com/nehcuh/cmspark-rust/commit/f7408e4bf3e378180c3ad5a0a13ef56113fa6afa) | 首批配对、浏览、对话、任务与恢复改进，至 P2.1 |
| `3ad700f` | [`eb0e4518b`](https://github.com/nehcuh/cmspark-rust/commit/eb0e4518bfb946a6feacb4ed5518e88aa45cdbb2) | 匿名试跑和同模型计量 |
| `11049ea` | [`fe62ac963`](https://github.com/nehcuh/cmspark-rust/commit/fe62ac96327c3f4f8f5e877dc853ee145fa0ae8d) | 保存评分表与单步恢复 |
| `71854ed` | [`f109b4a46`](https://github.com/nehcuh/cmspark-rust/commit/f109b4a46498daba89ee82da653adf64cdb9ee45) | 揭晓位置与局部缺证提示 |
| `13f7abd` | [`36f7f6295`](https://github.com/nehcuh/cmspark-rust/commit/36f7f62956936c33d4dd5249bff79d0732aa22eb) | 试点边界及离线对照 |
| `5b9a586` | [`8b54ecfd2`](https://github.com/nehcuh/cmspark-rust/commit/8b54ecfd249f6cee05ad6c35d9e5a0cc0af5b35c) | 首次接收方设置诊断 |
| `11eb17a` | [`bc13e4493`](https://github.com/nehcuh/cmspark-rust/commit/bc13e44930737258b0d01bd89f17d1ce8b89faa4) | 新接收方与同预算重查 |
| `59b8206` | [`398562b70`](https://github.com/nehcuh/cmspark-rust/commit/398562b70d5cf0c26aed447ab23a28be32b4b38c) | 安装对照和首次判定 |
| `b52c802` | [`dba1b749a`](https://github.com/nehcuh/cmspark-rust/commit/dba1b749a5d9f8a11e7be705cf1dd706ff526904) | 离线评审与驱动版本 |
| `229578e` | [`f5c7c5fcc`](https://github.com/nehcuh/cmspark-rust/commit/f5c7c5fcc2ada2a0a80986ab61b0f43cd01950b1) | 逐项核对原件与一次性收取 |
| `7f6e438` | [`78b15f821`](https://github.com/nehcuh/cmspark-rust/commit/78b15f82185c5ca3d00678ed91fccbe1b9691da8) | 按产品事项核对汇总行 |
| `2bcffe7` | [`679a2b5f5`](https://github.com/nehcuh/cmspark-rust/commit/679a2b5f561dd7f63d815b20ddb89cb1f2fe19cb) | 逐字核对标签与启动权限 |
| `3614dc7` | [`265c14f3e`](https://github.com/nehcuh/cmspark-rust/commit/265c14f3e57098e5bf390941e2e79768d4d02c25) | 安装版点击前确认任务板 |
| `295be61` | [`4c948dcc2`](https://github.com/nehcuh/cmspark-rust/commit/4c948dcc26e2f75a991eb1f2aa87c5b759ac4804) | 首轮材料交接与版本复验 |
| `ed35852` | [`f8cb8e5ab`](https://github.com/nehcuh/cmspark-rust/commit/f8cb8e5abae3a42f02587f7b4c10c986edbcbe63) | 分开原文与推断，限定首次收取 |
| `09e7003` | [`9d0549a3e`](https://github.com/nehcuh/cmspark-rust/commit/9d0549a3e374e51d612d9c6c55e795ad30aad82b) | 数量、时间和否定条件 |
| `02d476c` | [`f2554b644`](https://github.com/nehcuh/cmspark-rust/commit/f2554b644256bdc1315b81b2f6972f0b4301c26f) | 试跑结果结构测试 |
| `a0a67f5` | [`15a7f57d4`](https://github.com/nehcuh/cmspark-rust/commit/15a7f57d4e9bf71c822fe56d3535eb9e3aed2b1d) | 保留中断和失败答卷 |
| `6854be2` | [`5d434321d`](https://github.com/nehcuh/cmspark-rust/commit/5d434321df2f4b963843ea3b5a92fc7f62374a8d) | 不转发被截断的工作稿 |
| `14bb3a1` | [`0f4ca64e3`](https://github.com/nehcuh/cmspark-rust/commit/0f4ca64e32c8caea0f02ab9ff34f139e8c33ba3a) | 原件、事项与编号归属 |
| `9d58a2a` | [`2160ac8a5`](https://github.com/nehcuh/cmspark-rust/commit/2160ac8a5ebd2f86db101ee8523c86e2ccdb86bf) | 来源归属独立题组 |
| `cfbbfcb` | [`0603acbdd`](https://github.com/nehcuh/cmspark-rust/commit/0603acbdd4a72104ac5665e5cd2d3a5ff67e7887) | 保留原始失败与恢复失败 |
| `755d74a` | [`aeaff8430`](https://github.com/nehcuh/cmspark-rust/commit/aeaff8430a6f52d6a716c000b547f57ab7429dcb) | 标签与各批独立评分 |
| `a31ad07` | [`4592b632b`](https://github.com/nehcuh/cmspark-rust/commit/4592b632b08c6b9c458b1c6cedf98ced5621f6f5) | 每问绑定依据，同号按操作区分 |
| `dad5c68` | [`c6ae7726d`](https://github.com/nehcuh/cmspark-rust/commit/c6ae7726d89dfe03424606f22c464f0939c083da) | 借用引文生成跟进草稿 |
| `f0b76d0` | [`8e1417e6a`](https://github.com/nehcuh/cmspark-rust/commit/8e1417e6a51e06e71cc1d6dee8379e5fa1ceaf38) | 查证和返工分别计时 |
| `0d78035` | [`f21025a66`](https://github.com/nehcuh/cmspark-rust/commit/f21025a669d72c434e2c82772a25cf786f34ec75) | 单问保留原件条件 |
| `b27e5ae` | [`40a107d48`](https://github.com/nehcuh/cmspark-rust/commit/40a107d481989cb46cb5cfcd279eafafadd929b4) | 均衡分卷和独立核对 |
| `7253f7a` | [`ef478d74e`](https://github.com/nehcuh/cmspark-rust/commit/ef478d74ec9a6cf3028ffdbb5cf9afb9df933ab9) | 区分录音与转写，标明缺失步骤 |
| `5f8528b` | [`8f3256b83`](https://github.com/nehcuh/cmspark-rust/commit/8f3256b83427583e2d1eea702c4decefa999eeb8) | 保留获准范围内的长文依据 |
| `e204e7e` | [`6091e9a01`](https://github.com/nehcuh/cmspark-rust/commit/6091e9a01bacaa4e33d36b49bd8b0572780c89dd) | 两种办法共用逐问输出格式 |
| `b935c17` | [`f6a8c5ecf`](https://github.com/nehcuh/cmspark-rust/commit/f6a8c5ecf4cf68687063c096d8d1090c446c903b) | 单问核对与超限恢复指南 |
| `dfb6efb` | [`9a60d01a8`](https://github.com/nehcuh/cmspark-rust/commit/9a60d01a835115a107950dec515f5e889eb80864) | H、J、K 复验和 L 组出题基线 |
| `c6068fe` | [`e8b8a2580`](https://github.com/nehcuh/cmspark-rust/commit/e8b8a258019f3e4b33bb683ab66abc79032be9d4) | 操作归属、限定检查与疑点筛选 |
| `557bbd8` | [`2fddc04c9`](https://github.com/nehcuh/cmspark-rust/commit/2fddc04c9183411aaed4b7bcb3142e34b95d68c2) | 遗漏的指令、触发时机和数量 |
| `44ad8b7` | [`10d017fcd`](https://github.com/nehcuh/cmspark-rust/commit/10d017fcdf802554e7961f9d71ab92a529e17d7b) | L 组冻结与有无提示对照 |
| `b46ae88` | [`b344a8fc0`](https://github.com/nehcuh/cmspark-rust/commit/b344a8fc017081457929c8b7975a3fcc386c322b) | 区分先后操作，折叠独立意见，r4 应用源码 |
| `3222478` | [`12fb66eed`](https://github.com/nehcuh/cmspark-rust/commit/12fb66eed792951848ea00ec9111cb3b4273b625) | 同题同稿合并复评 |
| `f0eac99` | [`51033d315`](https://github.com/nehcuh/cmspark-rust/commit/51033d3157bfa5202162127a927850cb9b6b40d4) | 第十七批 L 组验收与查证成本 |
