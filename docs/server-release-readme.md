# ana-server 安装与首次运行

发行包适用于 Linux x86_64 GNU。管理界面与业务程序都在 `bin/ana-server` 中，安装及离线维护工具随包提供。

1. 核对归档 SHA-256、包内 `share/package.json`、`share/package.sha256` 和完整载荷清单。
2. 解包后运行 `./install.sh --help` 查看参数。首次安装使用独立的 ROOT，默认目录为 `/opt/isarmg/ana-server`。
3. 安装时创建初始管理员。按[配置指南](configuration.md)选择反向代理 HTTPS 或 WireGuard 内的 HTTP，运行 `systemctl start ana-server.service`，再访问对应地址的 `/admin` 页面。
4. 在管理页面创建备份账号，然后在手机端登录并验证首次上传。

数据库与媒体默认存放在 ROOT/state。日志与运行文件分别存放在 ROOT/logs 和 ROOT/run。新版使用全新的应用和数据库身份，部署时请使用新实例目录。
