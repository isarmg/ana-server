# 配置与生效

`ana-server --root ROOT` 读取 `ROOT/config/config.json`。ROOT 只能显式传入绝对路径，安装工具的默认位置为 `/opt/isarmg/ana-server`。JSON 拒绝重复键、未知字段及不符合当前契约的类型与业务值。

[配置样例](../config/ana-server.json.example)及 `crates/server/src/config_definition.rs` 是产品字段、默认值和校验的来源。`data_dir` 默认 ROOT/state；明确设置物理绝对路径后，私有数据库和配套密钥可以整体外置。ROOT/logs、ROOT/run 仍在安装根内；状态不得与程序、配置、日志、运行或维护目录重叠。

配置由管理员控制：直属目录 root 所有、0700 或 0750，文件 root 所有、0600 或 0640、单硬链接且与父目录同组；不得有额外访问或默认 ACL。服务账号按实际组权限只读。运行程序不会为了加载文件而改属主、权限或创建文件；管理员修改后需重启服务。

`bind` 选择 HTTP 监听地址，`log_level` 选择结构化日志等级。生产环境可以由反向代理提供 HTTPS，也可在 WireGuard 内通过 HTTP 访问。

- **反向代理**将 `bind` 设为代理可访问的私有地址，例如 `127.0.0.1:8080`。浏览器使用代理的 HTTPS 地址，代理向服务端转发时保留浏览器请求的 `Host`（含非默认端口）。`administrator_http` 默认是 `false`，管理会话使用 HTTPS 的 Secure Cookie。
- **WireGuard** 将 `bind` 设为 WireGuard 接口地址，并配置 `"administrator_http": true`。例如在配置文件内设置 `"bind": "10.112.0.1:8080"`，然后访问 `http://10.112.0.1:8080/admin`。该模式使用独立的 HTTP 会话 Cookie，管理操作仍检查同源及 CSRF 令牌。手机在隧道内可使用同一个 HTTP 根地址。

`administrator_http` 只选择管理界面的浏览器会话模式，手机 API 两种地址均可使用。也可用 `ANA_SERVER_ADMINISTRATOR_HTTP=true` 设置 HTTP 管理模式。`development` 用于显式回环开发模式。只有未绑定发行源码的 debug 构建允许使用开发目录 Web 资源和开发用户所有的私有配置。

产品前缀环境变量的明确映射见 `crates/server/src/config.rs`，优先于 JSON；命令行只选择 ROOT。包内只读维护工具核对当前材料和实际有效配置，诊断不输出凭据。业务程序没有代理或访客 IP 配置。

`storage_dir` 默认 `data_dir/media`，可明确设置外置媒体目录。上传分块按有界全局槽和真实实例限制并发；完成处理最多两个全局任务、每个已持久化设备一个任务，文件配额和内容核验独立执行。
