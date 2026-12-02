# ana-server 运行与管理 API 参考

日常实例操作见[使用指南](usage.md)，安装参数见[配置参考](configuration.md)。

## 管理员、实例与日志接口

浏览器认证合同只有三条：`POST /api/v1/auth/login`、`GET /api/v1/auth/session`、
`POST /api/v1/auth/logout`。登录 body 精确为 `{username,password}`；登录和 session 成功体精确为
`{authenticated:true,user_id,username,role:"admin",csrf_token}`。备份账号与管理后台属于独立身份域。手机客户端使用备份账号，浏览器管理端使用管理员账号。两个身份域均使用小写邮件地址作为 `username`，不接受大小写或空白别名；详见[凭据规则](account-settings.md)。
用户管理等业务位于 `/api/v1/admin/*`，移动端仍只使用 `/v1/*`。邮箱精确匹配、严格
当前 Argon2id、登录准入、Session/CSRF 生命周期、Cookie 和安全审计均由服务端平台的
Admin Core、SQLite Store、Axum Adapter 拥有。空闲 30 分钟、绝对 12 小时、每管理员 32 个/全局 1024 个
Session 是固定平台策略，不提供产品级 TTL 配置。管理员登录按实际数据库每 60 秒最多 60 次尝试；所有已接收尝试计入，成功不清空计数，达到上限返回 429 且不会延长窗口。请求体和密码计算仍受全局资源预算约束，不按 IP、任意账号或会话创建计数桶。

管理端的 `GET /api/v1/admin/overview` 每页最多 50 个备份账号，响应额外包含
`previous_cursor`、`next_cursor` 和全局 `online_users`。其余全局 total/unlimited/used/pending/quota
由 SQL 聚合全部数据，不按当前页推断。按名称 NOCASE、原名、稳定 UUID 排序，使用原样返回的 cursor
正反翻页；名称重复或锚点行被删除仍可继续，刷新、创建和删除后返回第一页以核对最新列表。
每个账号包含在线设备数 `online_device_count` 和登记设备总数 `device_count`，最后在线时间 `last_seen_at` 取该账号所有设备的最新记录。
账号详情列出各台设备，并优先展示在线设备。
`GET /api/v1/admin/users/{account_id}` 直接读取单个详情，`PUT` 保存后也不扫描全表。
密码账号最多同时保留 32 个活跃设备。列表与详情响应预算为 1 MiB、时限 10 秒，错误/空页
与真正零实例分别表达，超出 JavaScript 精确整数范围的统计明确失败，不截断或重写存量数据。

管理 Web 的日志页使用 UTC 日历日期。`GET /api/v1/admin/logs` 返回
`{date,instance_id,logs,previous_cursor,next_cursor}`；多日范围还包含 `end_date`，省略日期时默认 UTC 当天。
单日使用 `?date=YYYY-MM-DD`，范围使用 `?start_date=YYYY-MM-DD&end_date=YYYY-MM-DD`，
包含起止当天，不能与 `date` 混用；`&instance_id=UUID` 按实例筛选。每页最多 50 条，按审计序号倒序，
使用返回的 `cursor` 继续翻页；翻页必须携带相同的显式日期或范围，游标与范围/实例不一致会被拒绝。
实例筛选覆盖设备 actor、属于设备的 API Key actor 及管理员 device entity，不按共同 account 猜测。
从实例详细信息进入日志会保留该实例上下文，“全部实例”恢复全局日志；刷新返回第一页。
日期边界为 UTC 午夜，每天固定 24 小时；展示时间使用带 `Z` 标识的 UTC 时间。
浏览器单页响应预算 1 MiB、时限 10 秒，不积累历史页。账户级 `GET /v1/audit-events` 保持独立
账户授权及分页合同。结构化请求跨度和提交后实例事件提供稳定 instance_id，可独立分析。

上传分片并发默认全局 16、每个已认证实例 4；等候实例配额的请求不占用其他实例可用的全局名额。
预览解码最多并发 2 个任务，取消页面请求后，已开始的解码仍占用名额直到实际结束。
缓存命中的预览无需获取解码名额。上述限制是运行预算，不代表实测吞吐或内存使用量。

手机向 `POST /v1/auth/login` 提交 `{username,password,device_name,platform,device_id?}`。成功响应包含 `account_id`、`device_id` 和设备 `bearer_token`。同一备份账号可以同时登录多台设备，每台设备持有独立令牌。`platform` 记录设备的平台，供账号详情显示。密码使用 Argon2id 存储。服务器限制单账号的登录尝试和同时运行的密码校验。已登录设备可向 `POST /v1/auth/logout` 撤销当前令牌。

## 当前数据库合同

服务端软件版本是 `2.0.4`，数据库合同使用 `v1`。`product_metadata` 必须精确为
`application=ana-server`、`application_version=v1`、
`schema_revision=2`。旧结构的处理见[安装与切换说明](server-release-readme.md)。移动队列对应
`ana` 1.0.0、schema revision 1 与 SHA-256
`87eb55ba9366cd06d5a2e0b69b5fd4c7a6eef59c381e9fd4ea340e9e04ef6dfb`。移动数据库身份由 Client
仓库定义，不属于 Server 启动时验证的数据库。

数据库由随发行包提供的 setup 在首次安装时创建；普通服务启动不创建数据库。启动持锁后在 ROOT/run 内捕获一次私有快照，同一 generation 验证当前结构、平台元数据、完整性、外键、管理员和备份账号。已存在空文件、非当前元数据或结构漂移会在业务写入前拒绝，不能现场手改指纹“修复”。数据库健康检查要求当前结构和平台元数据有效，连接可以执行 SELECT 1 并不代表服务已经就绪。

## 备份账号和配额

管理端通过 `POST /api/v1/admin/users` 创建备份账号。请求包含 `username`、`display_name` 和 `password`。服务器分配独立存储目录及默认 100 GiB 配额。通过 `PUT /api/v1/admin/users/{account_id}/password` 重设密码。重设会撤销该账号的设备令牌和 API 密钥。

管理 API 的账号配额范围为 0～9007199254740991 字节，0 表示不限。管理页面接受小数 GiB，并换算为整数字节。

## 存储协调与诊断预算

服务启动和 120 秒后台周期使用同一协调路径和运行锁，重试未完成 upload commit、无引用
blob rooted unlink/删行及 committed/orphan staging 清理。协调不周期性重新 Hash 全部已完成历史 blob。
资源更新后，旧上传回执按不可变 `commit_blob_id` 验证，不要求当前资源指针指向旧版本。
完成上传的实际工作最多全局 2 个、同一持久实例 1 个；HTTP 取消后已接受的工作保持名额至实际结束。
同一 upload 的文件提交锁同时防止重复提交并发。无效上传 ID 或无权限对象不会创建锁目录。

永久删除响应 202 表示用户可见 metadata 已删除但
物理 blob 尚待该协调路径收口，不能盲目重放 DELETE；204 才表示本次已完成物理回收。指标只暴露聚合
数量和字节数，使用独立 Bearer Token。

## 公共接口标识

当前 Server 使用 `.state-instance.lock`、数据库和存储的实际运行互斥锁。工具互斥由独立安装维护程序管理。服务身份头为 `x-service`，请求标识头为 `x-request-id`。`GET /healthz` 返回存活状态码，`GET /readyz` 返回包含 `ready` 布尔值的 JSON。经代理使用 HTTPS 时，管理会话采用 `__Host-admin-ana-server-session` 和 `Secure`。直接 HTTP 使用 `admin-http-ana-server-session`，开发模式使用 `admin-ana-server-session`。三种会话都使用 HttpOnly、SameSite=Strict、Path=/，写操作验证同源和 CSRF。资源清单格式为 `web-assets-v1`，公共数据库内部表及索引采用 `_common_` 前缀。

### 上传创建重试标识

`POST /v1/uploads` 必须携带 `X-Upload-Operation: <non-nil UUID>`。
移动端使用已持久化的准备 generation UUID；创建响应丢失、分块重试和进程重启后继续使用同一个 UUID。
服务端将此 UUID 用作上传/去重回执 ID，且绑定到已认证账户、实例和完整 manifest。
缺失或非法 UUID 返回 400；不同 manifest 重用同一 UUID 或其他账户/实例复用返回 409。
相同 operation 的重试不会再写入资源元数据或追加回执：接收阶段返回原缺块列表，提交后返回原资源 ID。
若同一资源已有后续成功提交，旧 operation 的创建或完成重试返回 `upload_superseded`。已提交的历史回执仍保留。
真实的新版本（包括 A→B→A 或只更新 metadata）必须使用新的准备 generation UUID；相同内容的新 operation 不与未完成旧 operation 合并。
本契约不改变资源 manifest JSON 或数据库 Schema。

设备撤销使用 `POST /api/v1/admin/instances/{id}/revoke`，同时撤销设备令牌和相关 API 密钥。永久删除使用 `DELETE /api/v1/admin/instances/{id}`，仅接受已撤销且没有备份记录或待回收文件的设备。详见 [Web 生命周期合同](admin-web.md#实例取消与永久删除)。
