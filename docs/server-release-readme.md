# ana-server 安装与首次运行

发行包为 Linux x86_64 GNU。运行、初始化、检查和密码重置使用同一个 `bin/ana-server`。管理员自己建立服务账号、挂载数据盘、准备目录及配置 systemd；程序不会修改这些系统设置。

## 首次部署

1. 核对发行归档的 SHA-256，解包到管理员控制的绝对目录。`share` 随包提供示例、许可证和校验材料，但四个命令仅靠二进制与所选实例目录运行。以下以 `/opt/isarmg/ana-server` 为例；现有实例不要重复解包覆盖。
2. 建立专用非 root 服务账号及私有主组（例中两者同为 `isarmg-ana-server`），再准备目录。

   ```sh
   root=/opt/isarmg/ana-server
   service=isarmg-ana-server
   sudo install -d -o root -g "$service" -m 0750 "$root/config"
   sudo install -o root -g "$service" -m 0640 \
     "$root/share/config/config.json.example" "$root/config/config.json"
   sudo install -d -o "$service" -g "$service" -m 0700 \
     "$root/state" "$root/logs" "$root/run" \
     "$root/state/media" "$root/state/media/uploads" "$root/state/media/blobs"
   ```

   如要另设 `data_dir` 或 `storage_dir`，先编辑 `config/config.json`，再在对应的实际挂载路径准备目录和权限，不要照建默认媒体目录。exFAT 只用于媒体，数据库放本地 ext4 等文件系统；参见[外置媒体盘](configuration.md#外置媒体盘)。

3. 用服务账号初始化，再做离线检查。将示例邮箱换成实际的小写邮箱。密码通过标准输入或无回显提示输入，不传命令行参数。

   ```sh
   sudo -u "$service" "$root/bin/ana-server" --root "$root" init --username admin@example.com
   sudo -u "$service" "$root/bin/ana-server" --root "$root" verify
   ```

4. 管理员编写 systemd 单元（可参考包内 `share/systemd/ana-server.service`，将 `@ROOT@` 替换为实际目录），至少明确 `User`、`Group`、`ExecStart`；`ExecStart` 使用真实绝对路径，例如 `ExecStart=/opt/isarmg/ana-server/bin/ana-server --root /opt/isarmg/ana-server serve`。设置写权限时只放行日志、运行、状态、媒体及其所需锁。外置媒体盘先挂载再启动，可用 `RequiresMountsFor=` 表达依赖。核对 [HTTPS / WireGuard 配置](configuration.md)后，管理员自行执行 `systemctl daemon-reload` 和 `systemctl enable --now ana-server.service`。
5. 访问 `/admin/` 创建备份账号，使用手机登录并验证首次上传和原件读取。

数据库与媒体默认存放在 `ROOT/state`。日志和运行目录分别是 `ROOT/logs`、`ROOT/run`。当前状态使用 `ana-server/v1`、结构修订 2。`init` 只用于全新目录，不是升级命令。

## 从结构修订 1 切换

修订 2 不提供旧账号别名，也不自动转换邮箱、重设密码或迁移数据库。旧管理员表的约束不允许邮箱，旧结构不能原地使用新二进制或安装包。切换前保留现有程序、配置、数据库、媒体和可用备份，并安排明确的离线迁移：为每个管理员和备份账号确认唯一的小写邮箱，保留内部 ID 及媒体归属，验证迁移后的完整性和登录。既有密码哈希不能判定原密码是否包含空白或非 ASCII；确实不符合的密码需经授权另行重设。不要手改数据库指纹，也不要向旧 ROOT 运行 `init`。当前仓库未提供修订 1 到修订 2 的迁移工具。
