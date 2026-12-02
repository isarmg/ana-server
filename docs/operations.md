# 部署、运维与排障

## 启停与检查

按[安装指南](server-release-readme.md)核对归档和包内清单。安装工具准备服务账号、初始管理员、数据库及 systemd 配置。管理员核对[配置](configuration.md)后手动启动。

~~~sh
sudo systemctl start ana-server.service
systemctl status ana-server.service
journalctl --utc -u ana-server.service
~~~

命令入口为 `bin/ana-server --root ROOT`，ROOT 使用规范化物理绝对路径。默认安装根为 `/opt/isarmg/ana-server`。配置在 `ROOT/config/config.json`，数据库默认在 `ROOT/state/ana-server.sqlite3`，UTC 结构化日志位于 `ROOT/logs`。使用 `/readyz` 检查业务就绪及程序的诊断结果。

## 更新与恢复

停止全部写入者再备份配置、私有数据库、密钥和实际媒体路径，并核对同代关系。使用发行包内的检查与维护工具确认目标数据库契约后再替换程序。升级失败时以同一操作的恢复记录定位源与目标，恢复相互匹配的程序、配置、数据和权限。材料回收遵守明确的保留期限和引用关系。卸载和数据删除由管理员执行。

## 常见问题

| 现象 | 处理 |
|---|---|
| 配置拒绝 | 核对实际 ROOT、文件属主和组权限、额外 ACL 及 systemd 访问范围。配置保持管理员控制。 |
| 状态不兼容 | 使用包内 `maintenance.sh` 检查，保留原库和错误记录。旧结构的切换见[安装指南](server-release-readme.md#从结构修订-1-切换)。 |
| 登录返回 429 | 等待当前数据库的统计窗口结束。忘记管理员密码时停写，通过包内离线维护入口重置。 |
| 存储容量拒绝 | 检查目标分区空间、账号用量和业务配额。依据保留策略回收已确认可清理的材料。 |

排障保存请求 ID、发生时间和同一次启动的错误。日志对外分享前需脱敏。
