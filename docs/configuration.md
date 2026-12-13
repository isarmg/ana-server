# 配置与生效

`ana-server --root ROOT` 读取 `ROOT/config/config.json`。ROOT 只能显式传入绝对路径，安装工具的默认位置为 `/opt/isarmg/ana-server`。JSON 拒绝重复键、未知字段及不符合当前契约的类型与业务值。

[配置样例](../config/ana-server.json.example)及 `crates/server/src/config_definition.rs` 是产品字段、默认值和校验的来源。`data_dir` 默认 ROOT/state；明确设置物理绝对路径后，私有数据库和配套密钥可以整体外置。ROOT/logs、ROOT/run 仍在安装根内；状态不得与程序、配置、日志、运行或维护目录重叠。

配置由管理员控制：直属目录 root 所有、0700 或 0750，文件 root 所有、0600 或 0640、单硬链接且与父目录同组；不得有额外访问或默认 ACL。服务账号按实际组权限只读。运行程序不会为了加载文件而改属主、权限或创建文件；管理员修改后需重启服务。

`bind` 选择 HTTP 监听地址，`log_level` 选择结构化日志等级。生产环境可以由反向代理提供 HTTPS，也可在 WireGuard 内通过 HTTP 访问。

- **反向代理**在代理上配置 TLS，将 `bind` 设为代理可访问的私有地址，例如 `127.0.0.1:8080`。代理以 HTTP 转发并保留浏览器请求的 `Host`（含非默认端口）和来源相关请求头。浏览器访问代理的 HTTPS 地址，管理会话使用 Secure Cookie。
- **WireGuard** 将 `bind` 设为 WireGuard 接口地址，例如 `"bind": "10.112.0.1:8080"`，然后访问 `http://10.112.0.1:8080/admin/`。HTTP 管理会话使用独立 Cookie，管理操作继续检查同源及 CSRF 令牌。手机在隧道内可使用同一个 HTTP 根地址。

HTTP 管理会话默认可用。旧版配置升级时，请从 JSON 删除 `administrator_http`，并清理环境变量 `ANA_SERVER_ADMINISTRATOR_HTTP`。`development` 用于显式回环开发模式。只有未绑定发行源码的 debug 构建允许读取开发用户所有的私有配置。开发后台页面请使用 Vite，流程见 [管理后台维护说明](admin-web.md)。

产品前缀环境变量的明确映射见 `crates/server/src/config.rs`，优先于 JSON；命令行只选择 ROOT。包内只读维护工具核对当前材料和实际有效配置，诊断不输出凭据。业务程序没有代理或访客 IP 配置。

`storage_dir` 默认 `data_dir/media`，可明确设置外置媒体目录。上传分块按有界全局槽和真实实例限制并发；完成处理最多两个全局任务、每个已持久化设备一个任务，文件配额和内容核验独立执行。


### 外置媒体盘

SQLite、密钥及服务状态应放在本地支持 Linux 权限和 SQLite 文件锁的文件系统（如 ext4）。只有 `storage_dir` 指向外置媒体盘时，才可使用通过能力检测的 exFAT 等文件系统。请通过安装工具初始化实际媒体位置（须有 `uploads` 和 `blobs`），并给服务账号独占写权限；不要同时允许 SMB 客户端写同一媒体目录。

服务启动会在 `uploads` 和 `blobs` 验证文件同步及不覆盖的原子重命名。临时分片与最终分片、单个账号的暂存目录与对象目录，必须各自在同一挂载内。若文件系统不支持 `renameat2(RENAME_NOREPLACE)` 或持久化同步，服务会报告失败，不使用可能覆盖目标的普通重命名。exFAT 无日志，不能承诺与 ext4 相同的物理掉电保障；请保留独立备份。未验证 SMB、NFS 等网络挂载。
