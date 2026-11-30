# 运行入口

运行 `ana-server --root ROOT`，或从安装包启动 `bin/ana-server --root ROOT`。ROOT 必须是规范化的物理绝对路径，默认安装目录是 `/opt/isarmg/ana-server`。

首次安装由包内的 `install.sh --username <小写邮箱>` 创建配置、数据库和初始管理员。正常运行读取 `ROOT/config/config.json` 及已初始化的 `ROOT/state/ana-server.sqlite3`。

通过 `systemctl start ana-server.service` 与 `systemctl stop ana-server.service` 启停系统服务。只读检查和管理员密码恢复使用包内的 `maintenance.sh`，操作入口见[安装与首次运行](server-release-readme.md)。
