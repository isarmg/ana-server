# ana-server 安装与首次运行

发行包适用于 Linux x86_64 GNU。管理界面与业务程序都在 `bin/ana-server` 中，安装及离线维护工具随包提供。

1. 核对归档 SHA-256、包内 `share/package.json`、`share/package.sha256` 和完整载荷清单。
2. 解包后运行 `./install.sh --help` 查看参数。首次安装使用独立的 ROOT，默认目录为 `/opt/isarmg/ana-server`。
3. 使用 `./install.sh --username admin@example.com` 创建初始管理员，将示例替换为实际小写邮箱。密码按提示输入，不在命令行传递。按[配置指南](https://github.com/isarmg/ana-server/blob/main/docs/configuration.md)选择反向代理 HTTPS 或 WireGuard 内的 HTTP，运行 `systemctl start ana-server.service`，再访问对应地址的 `/admin` 页面。
4. 在管理页面创建备份账号，然后在手机端登录并验证首次上传。

数据库与媒体默认存放在 ROOT/state。日志与运行文件分别存放在 ROOT/logs 和 ROOT/run。新数据库使用 `ana-server/v1`、结构修订 2。若是全新部署，使用独立的 ROOT。

## 从结构修订 1 切换

修订 2 不提供旧账号别名，也不自动转换邮箱、重设密码或迁移数据库。旧管理员表的约束不允许邮箱，旧结构不能原地使用新二进制或安装包。切换前保留现有程序、配置、数据库、媒体和可用备份，并安排明确的离线迁移：为每个管理员和备份账号确认唯一的小写邮箱，保留内部 ID 及媒体归属，验证迁移后的完整性和登录。既有密码哈希不能判定原密码是否包含空白或非 ASCII；确实不符合的密码需经授权另行重设。不要手改数据库指纹，也不要向旧 ROOT 运行新安装程序。当前仓库未提供修订 1 到修订 2 的迁移工具。
