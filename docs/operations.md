# 部署、运维与排障

## 启停与检查

按[安装指南](server-release-readme.md)核对归档和包内清单。由管理员准备服务账号、目录、挂载、配置和 systemd；用服务账号运行 `ana-server init` 只初始化业务状态。管理员核对[配置](configuration.md)后手动启动。

~~~sh
sudo systemctl start ana-server.service
systemctl status ana-server.service
journalctl --utc -u ana-server.service
~~~

命令入口为 `bin/ana-server --root ROOT serve`，ROOT 使用规范化物理绝对路径。默认安装根为 `/opt/isarmg/ana-server`。配置在 `ROOT/config/config.json`，数据库默认在 `ROOT/state/ana-server.sqlite3`，UTC 结构化日志位于 `ROOT/logs`。使用 `/readyz` 检查业务就绪及程序的诊断结果。

## 更新与恢复

停止全部写入者再备份配置、私有数据库、密钥和实际媒体路径，并核对同代关系。用服务账号执行 `bin/ana-server --root ROOT verify`，确认数据库与媒体目录符合当前契约，再安排更新。保留一套配套的程序、配置、密钥、数据库和媒体备份；程序不自动迁移旧安装、卸载、删除数据或回收备份材料。新版不提供旧安装包的兼容升级脚本；首次使用新版请准备独立的 ROOT，不要直接覆盖运行中的旧实例。

## 常见问题

| 现象 | 处理 |
|---|---|
| 配置拒绝 | 核对实际 ROOT、文件属主和组权限、额外 ACL 及 systemd 访问范围。配置保持管理员控制。 |
| 状态不兼容 | 用服务账号在停服状态运行 `ana-server --root ROOT verify`，保留原库和错误记录。旧结构的切换见[安装指南](server-release-readme.md#从结构修订-1-切换)。 |
| 登录返回 429 | 等待当前数据库的统计窗口结束。忘记管理员密码时先停服，再用服务账号执行 `ana-server --root ROOT reset-password --username admin@example.com`。它只重置该管理员并注销其现有会话，不需要挂载媒体盘。 |
| 存储容量拒绝 | 检查目标分区空间、账号用量和业务配额。依据保留策略回收已确认可清理的材料。 |

排障保存请求 ID、发生时间和同一次启动的错误。日志对外分享前需脱敏。
