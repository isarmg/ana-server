# ana-server 完整功能与取舍清单

本文描述 ana-server 当前工作树的服务端、xcss-web 管理 Web、协议、存储和交付边界。
服务端源码、`schema/generated/current_schema.sql` 和发行 manifest 是实现依据。
移动队列、FFI、Android/iOS 权限与交互由 [ana 文档](https://github.com/isarmg/ana/blob/main/docs/README.md)维护。

## 1. 阅读规则

### 1.1 分类

| 分类 | 含义 |
|---|---|
| 核心 | 直接构成“移动设备把照片/视频可靠备份到自托管 ana-server 并可查询恢复”的主目标 |
| 保障 | 保护认证、账户隔离、完整性、崩溃一致性、资源上限或失败关闭 |
| 可选 | 只服务特定平台、部署或使用习惯，可在接受明确损失后删除 |
| 建议保留 | 不改变核心协议，但显著改善后台可靠性、管理或用户体验 |
| 开发运维 | 构建、验证、配置、诊断、发布、文档和供应链能力 |

### 1.2 复杂度

| 复杂度 | 含义 |
|---|---|
| 低 | 单一页面、字段或独立脚本，通常不改变持久状态 |
| 中 | 跨两个以上模块、语言或配置，需要成组修改 |
| 高 | 跨移动端、FFI、HTTP、Schema、文件系统或发行身份，不能局部删除 |

### 1.3 两类“用户”和两类 `role`

控制面只有 Administrator。`_common_administrators` 表不保存 `role`，Administrator Session 的 `role:"admin"` 是
xcss wire 常量；其身份键是 `_common_administrators.username`。`accounts` 只是照片/视频归属的数据面
租户，不是低权限管理员，也不是客户端登录身份。管理员 username 即使与租户名称文字相同也不会关联。上传
`resources.role` 表示同一资产内的资源用途，例如 `primary` 或 `thumbnail`，也不是权限角色。删除或改名
任一概念时必须保持这三个命名空间彼此独立。

### 1.4 删除闭包

删除功能需同时检查：Rust crates、ana-server route/DTO、两个 SQLite Schema、Kotlin/Swift 宿主、C/JNI FFI、
Rust/WASM 管理页、配置与 systemd、发行 identity/manifest、CI/脚本、正反测试和中文文档。只隐藏按钮、只
停止调用或只删一个平台实现，都不能视为功能已从项目边界移除。

## 2. 产品定位、平台和目录

| ID | 当前功能/特性与真实行为 | 实现/代码锚点 | 分类 | 复杂度 | 删除后的确定后果 | 最低验证/边界 |
|---|---|---|---|---|---|---|
| MED-P-001 | Android/iOS 把授权范围内的照片、视频和设备生成缩略图备份到自托管 ana-server | ana 仓库、`crates/server` | 核心 | 高 | 项目不再是完整移动媒体备份系统 | 两平台至少一条原始媒体+缩略图端到端 |
| MED-P-002 | ana-server 唯一支持 `x86_64-unknown-linux-gnu`，正式主机唯一为 Linux AMD64 | `xcss::server_target`、server `build.rs`、release/systemd/scripts | 保障 | 高 | 会产生未经验证的 ana-server 平台制品 | 非目标编译、错误 ELF、错误 uname、systemd architecture |
| MED-P-004 | ana-server 软件为 `1.0.4`、数据库合同为 `v1`/revision 1，ana 发行与移动状态另有独立身份 | metadata、ana 移动端状态版本、release identity | 保障 | 高 | 混用版本维度会误拒绝兼容状态或误收旧状态 | 各边界按自己的 product/version/revision 精确拒绝 |
| MED-P-005 | 数据库只接受当前精确结构 | ana-server CLI、ana 本地数据库打开流程 | 保障 | 高 | 在线转换会把未知状态带入服务进程 | CLI 清单；Schema mismatch 只读失败 |
| MED-P-006 | ana-server 配置位于 `config/`，部署材料由仓库内的安装工具及产品安装定义生成；移动客户端只存在于独立 ana 仓库 | 仓库目录 | 开发运维 | 低 | 跨仓库路径和构建命令易被混用 | README、CI 和脚本只引用实际存在的目录 |
| MED-P-007 | Rust/xcss-web 管理 Web 位于 `web/`，由仓库内 Rust 工具构建并随 ana-server 交付 | 目录结构、workspace scripts | 开发运维 | 低 | 客户端代码位置不一致，维护人员难以识别边界 | README、CI、构建脚本使用统一路径 |
| MED-P-008 | 原始媒体在 ana-server 使用 `plain-v1` 明文字节，传输机密性由反向代理 HTTPS 或 WireGuard 提供 | `StorageEncoding::PlainV1`、ana `crates/crypto` | 核心 | 高 | 改成端到端密文会重写缩略图、恢复、去重和密钥生命周期 | byte-for-byte round trip；HTTP 明文直连不得公网暴露 |
| MED-P-009 | ana-server Rust 直接编译仓库内的 XCSS，Web 快照固定已发布来源、包 integrity 与逐文件 SHA-256，无相邻工作区来源 | Cargo、`web/vendor/xcss/SOURCE.json`、Rust 构建器 | 保障 | 高 | 平台行为随未固定依赖漂移 | locked 独立构建、XCSS 本地来源校验与 Web 门禁 |

## 3. 身份、认证与请求边界

| ID | 当前功能/特性与真实行为 | 实现/代码锚点 | 分类 | 复杂度 | 删除后的确定后果 | 最低验证/边界 |
|---|---|---|---|---|---|---|
| MED-A-001 | 控制面只有 Administrator，平台表由 xcss Composer 生成 | `_common_administrators`、Admin Core | 核心 | 高 | 删除认证会公开备份实例与路径 | Session 固定 admin；无产品管理员表 |
| MED-A-002 | 仅ana-server 安装流程从 stdin 读取初始密码并初始化当前状态；已有身份不会被覆盖 | 安装材料、包内 `setup`、Admin Core | 保障 | 高 | 避免秘密写入配置或环境，避免隐式重置账户 | 空库初始化、已有管理员保持不变 |
| MED-A-003 | Administrator username 使用 xcss 唯一 canonical 规则：登录 candidate 1..64 printable ASCII，经 trim ASCII + lowercase 后必须为 3..64 bytes、首尾字母数字、字符仅 `[a-z0-9._-]` | `normalize_administrator_username`、`require_canonical_administrator_username`、Schema CHECK | 保障 | 中 | 同一身份可用大小写/空白变体绕过限流或唯一约束，跨项目身份语义会漂移 | 大小写/首尾空白正例；`@`、Unicode、内部空白、控制字符、首尾分隔符和超长负例 |
| MED-A-004 | 管理员密码只接受 xcss 当前 Argon2id 策略 | Admin Core、Admin Auth | 保障 | 高 | 产品不能另设 hash 分支 | PHC 参数与口令策略负例 |
| MED-A-005 | 三个浏览器认证入口精确为 `/api/v1/auth/login`、`/api/v1/auth/session`、`/api/v1/auth/logout` | xcss path constants、`routes.rs` | 保障 | 中 | 路径漂移破坏共享客户端；别名扩大攻击面 | method/path 矩阵，合同外路径拒绝 |
| MED-A-006 | 登录 body 精确 username/password，Session 使用平台五字段合同 | xcss Axum Adapter、Contracts | 保障 | 中 | 产品不能重解释认证结果 | strict DTO、401/403、ErrorEnvelope |
| MED-A-007 | 管理员登录按实际数据库限制每 60 秒 60 次尝试；不识别访客 IP，保留有界请求体读取与 Argon2 并发等待上限 | xcss Admin Core | 保障 | 高 | 密码验证和请求体不得耗尽服务全局容量 | 共享 Adapter 套件 |
| MED-A-008 | 未知账户执行当前 dummy hash | xcss Admin Core | 保障 | 中 | 避免账户存在性时序差异 | dummy verification 测试 |
| MED-A-009 | 管理 Session/CSRF token 只以摘要存储 | xcss Admin SQLite | 保障 | 高 | 产品不得另存明文 token | `_common_admin_sessions` 当前 DDL |
| MED-A-010 | 固定每管理员 32、全局 1024 Session，空闲 30 分钟、绝对 12 小时 | xcss Admin Policy | 保障 | 高 | 无产品 TTL 配置或分叉限额 | 过期、上限、last_seen 写入节流 |
| MED-A-011 | 恢复 Session 轮换当前 CSRF 摘要，客户端协调并发认证请求 | xcss Admin Core、admin-web | 保障 | 中 | 不保留产品历史 CSRF 窗口 | 恢复、失效旧 token、并发客户端测试 |
| MED-A-012 | 写管理请求要求单个 CSRF、同源 Origin 与单一 Host/URI authority | xcss Axum Adapter | 保障 | 高 | 禁止跨站和重复头歧义 | 共享 Axum/Hyper 套件 |
| MED-A-013 | 生产 Cookie 为 __Host-admin-ana-server-session，Secure/HttpOnly/SameSite=Strict/Path=/ | xcss session_set_cookie | 保障 | 低 | 不提供产品 Cookie 别名 | 精确属性与 loopback 开发模式 |
| MED-A-015 | 数据面 accounts 与管理面 _common_administrators 完全分离 | 产品移动授权、xcss 管理授权 | 核心 | 高 | 同名账户不共享凭据或权限 | 移动 /v1 与管理 /api/v1 分域 |
| MED-A-016 | 管理员创建备份账号，默认配额 100 GiB。设备用账号密码登录取得独立令牌，同一账号可以绑定多台手机 | `account_login.rs`、`admin.rs`、`accounts`、`devices` | 核心 | 高 | 账号或设备状态混淆会影响媒体归属 | 密码校验、账号隔离、令牌撤销、多设备登录 |
| MED-A-017 | 移动接口接受有效设备令牌或 API 密钥。重设账号密码或撤销设备时清除相关凭据 | `auth.rs`、`admin.rs` | 核心 | 高 | 失效凭据仍可能访问图库 | 设备令牌/API 密钥、设备撤销、跨账号访问 |
| MED-A-018 | API Key 原值只在创建响应出现一次，库中存 hash/prefix，可列出和撤销 | `api_access.rs`、`api_keys` | 建议保留 | 高 | 自动化/额外客户端只能保存设备 token；明文保存会泄漏 | 创建、列表不含 token、撤销、last_used |
| MED-A-019 | `/metrics` 使用与其他身份分离的可选 Bearer `METRICS_TOKEN` | `metrics.rs`、Config | 保障 | 中 | 聚合容量可被公开，或监控被迫保存 Administrator Cookie | 无/错/对 token；空配置语义 |
| MED-A-020 | 登录按实际账号计数，未知账号共用限额。密码校验使用有界工作池 | `login_admission.rs`、`account_login.rs` | 保障 | 高 | 匿名请求可能耗尽校验资源 | 密码失败、账号隔离、工作池容量 |
| MED-A-021 | 反向代理或 WireGuard 提供传输加密；管理 Cookie 随显式会话模式选择，忽略 X-Forwarded-Proto | `router`、`development` | 保障 | 高 | 安全部署边界必须由入口与防火墙保证 | Cookie 属性、伪造转发头不影响启动/业务 |
| MED-A-022 | 所有 HTTP 错误统一 xcss `ErrorEnvelope`，429 保留 `Retry-After` | `error.rs`、`xcss::error` | 保障 | 中 | Web/移动端需要项目专用错误分支，或内部文本泄漏 | 400/401/403/404/409/429/500 exact keys |

## 4. 上传协议、配额与对象存储

| ID | 当前功能/特性与真实行为 | 实现/代码锚点 | 分类 | 复杂度 | 删除后的确定后果 | 最低验证/边界 |
|---|---|---|---|---|---|---|
| MED-U-001 | 唯一移动 HTTP base 为 `/v1`，上传 DTO 使用 `deny_unknown_fields` | `crates/protocol`、`routes.rs` | 核心 | 高 | 三端 wire 漂移或歧义 JSON 被接受 | 全 DTO 正反 fixture、合同外 route |
| MED-U-002 | create upload 明确声明 source IDs、media kind、资源 role、文件名、MIME、时间、encoding、总 Hash/size、metadata 和 parts | `CreateUploadRequest` | 核心 | 高 | ana-server 无法重建资产/资源或校验完整性 | 每字段缺失/类型/unknown、完整 round trip |
| MED-U-003 | 只接受 `plain-v1` storage encoding | `StorageEncoding`、Schema CHECK | 保障 | 高 | 多 encoding 会要求下载、离线检查和恢复分支 | 非当前枚举拒绝；DB CHECK |
| MED-U-004 | manifest body 最大 1 MiB（最多 4096 块），普通 JSON 最大 256 KiB，metadata 最大 64 KiB | `routes::router`、`validate_upload_request` | 保障 | 中 | 超大 manifest/metadata 可耗尽内存和 DB | 边界、超限、非法 JSON、连接恢复 |
| MED-U-005 | parts 必须从 0 连续编号、非空、每块不超过 `MAX_PART_BYTES`，sizes 总和等于 content size | `validate_upload_request` | 保障 | 高 | 缺块、重叠或溢出会导致错误拼装 | 空文件、零块、gap、overflow、超大 part |
| MED-U-006 | 每块和完整对象使用 64 位十六进制 BLAKE3，创建上传时将摘要统一为小写 | ana `crates/crypto`、ana-server storage/commit | 保障 | 高 | 传输损坏、错序和去重碰撞无法被当前流程识别 | 大小写 hex、错误 part、错误 full hash、篡改 |
| MED-U-007 | create upload 对相同账户内容先检查已有 blob，文件与 size/full hash 均匹配才去重 | `create_upload`、`inspect_object` | 核心 | 高 | 相同媒体重复占空间；只信 DB 会复用损坏文件 | 同账户正例、跨账户隔离、DB/file mismatch |
| MED-U-008 | create 必须携带稳定 UUID `X-Upload-Operation`；同账户/实例、同 operation、相同完整 manifest 重试返回原缺块/提交结果，已有后续提交则 `upload_superseded`；新 generation 不按内容 Hash 合并 | `replay_upload_operation` | 保障 | 高 | 移动网络重试会创建重复暂存和配额预留 | 同请求、不同 hash、已 commit、并发 create |
| MED-U-009 | quota 在创建时计入已用 blob、活跃上传预留和本次总 bytes；0 表示不限 | `ensure_quota` | 保障 | 高 | 单账户可占满共享盘，或并发 upload 越过额度 | 边界、并发预留、overflow、unlimited |
| MED-U-010 | part PUT 在写入前同时取得全局和每账户 admission permit，等待 30 秒后 429 | `UploadAdmission`、`put_part`、Config | 保障 | 高 | 单账户或并发客户端可占满分块写入资源 | create/complete 不经过该闸门；timeout/Retry-After、permit 回收 |
| MED-U-011 | part body 流式写入临时普通文件，实时限制 bytes、校验 size/hash 并 fsync | `LocalStorage::put_part` | 保障 | 高 | 整块缓冲耗内存；成功响应前数据可能未落盘 | 慢流、截断、超长、hash 错、取消、fsync 错 |
| MED-U-012 | 同一 part 的相同重试幂等成功，冲突字节不能覆盖已接收 winner | storage temp/no-clobber path | 保障 | 高 | 并发重试可互相覆盖或损坏 | 相同/不同内容并发、临时清理 |
| MED-U-013 | commit 状态显式为 receiving→commit_started→finalizing→committed，另有 unknown/failed | `upload_commit.rs`、Schema CHECK | 核心 | 高 | 崩溃点无法表达，重启会猜测最终文件/metadata | 每个 failpoint、合法字段组合、重启 |
| MED-U-014 | commit 重新读取每个 part、核对 Hash/size、拼装 stage、核对完整对象并 fsync | `storage::assemble`、`upload_commit` | 保障 | 高 | 仅信 received_at 会把损坏 part 发布为媒体 | part 篡改、缺失、full hash、stage fsync |
| MED-U-015 | final object 与 stage 位于同一受控文件系统，以 no-replace `linkat` 发布同一 inode、核对 device+inode 后 fsync 目标父目录 | `RootedFs::link_no_replace`、`CommitKeys` | 保障 | 高 | 可覆盖 winner、发布错误实体或在崩溃后丢目录项 | `EEXIST`、identity swap、fsync 故障；不是 rename |
| MED-U-016 | metadata commit 有 blob 唯一竞争重试，最终 resource upsert 幂等 | `commit_metadata_with_race_retry`、unique index | 保障 | 高 | 并发相同内容会报随机冲突或重复 blob | 双 complete、唯一约束 race、返回 deduplicated |
| MED-U-017 | commit 前再次核对 storage path、quota 和对象身份 | `begin_commit`、`ensure_commit_quota` | 保障 | 高 | 上传期间修改存储策略后仍可越权提交 | path change、quota shrink |
| MED-U-018 | 服务启动时先协调 未完成 commits、遗留 committed stage 与无引用 blob，之后每 120 秒重复且跳过错过 tick；周期任务不重新 Hash 已完成历史 blob。后台周期与启动共享协调路径，无法证明的未完成状态标 unknown 而非伪成功 | `upload_commit::reconcile_all`、`lib.rs` | 保障 | 高 | 崩溃后的 stage/final/DB 组合或待回收 blob 会永久卡住；反复扫描历史内容会造成随数据量增长的固定负载 | commit_started/finalizing 各物理组合、committed stage 清理、历史资源版本、orphan blob、启动/周期重试；后台协调任务由 xcss runtime 监督并按统一有界停止规则回收 |
| MED-U-019 | rooted filesystem 拒绝绝对路径、`.`/`..`、symlink、特殊文件和账户根逃逸 | `rooted_fs.rs`、`storage.rs` | 保障 | 高 | 上传或下载可越出 `DATA_DIR` | symlink/rename race、FIFO、嵌套账户路径；当前发布会受控创建 hardlink，数据根须独占写权限 |
| MED-U-020 | account storage paths 全局唯一且不得互相包含，保留 `uploads` 内部目录 | `admin.rs` | 保障 | 高 | 两个账户可能读写同一物理树 | equal/parent/child/reserved、并发管理变更 |
| MED-U-021 | resource content 按授权 account 打开 blob，流式返回 Content-Length/MIME 和 encoding header | `resource_content` | 核心 | 高 | 无法恢复原始媒体，或可跨账户读取 | own/cross account、missing file、large stream、Content-Length |

## 5. 图库、同步、审计与业务 API

| ID | 当前功能/特性与真实行为 | 实现/代码锚点 | 分类 | 复杂度 | 删除后的确定后果 | 最低验证/边界 |
|---|---|---|---|---|---|---|
| MED-L-001 | asset 以 account+device+source_asset_id 唯一，resource 以 asset+source_resource_id 唯一 | Schema unique、upserts | 核心 | 高 | 同一手机媒体重扫会产生重复逻辑对象 | 重扫、不同 device、资源更新 |
| MED-L-002 | `resources.role` 保存 primary/thumbnail 等媒体资源用途，不是身份权限 | `resources.role`、mobile scanners | 核心 | 中 | 客户端无法选择原图与缩略图；误删为“角色清理”会破坏恢复 | primary/thumbnail manifest；不得用于 auth |
| MED-L-003 | timeline 使用 source time+UUID 不透明 cursor，limit 1–250，可筛选 trash/favorite/archived/media kind | `library::timeline` | 核心 | 高 | 大媒体库无法稳定分页或筛选 | 相同时间、下一页、坏 cursor、账户绑定 |
| MED-L-004 | sync 使用 account 自增 sequence，limit 1–1000，返回 next_sequence/has_more | `account_changes`、`sync_changes` | 核心 | 高 | 客户端只能反复全量读取或漏变更 | 空页、多页、并发变更、跨账户 |
| MED-L-005 | 收藏/归档为 asset 布尔状态，PATCH 只改变明确提供字段并记录 change/audit | `update_asset` | 建议保留 | 中 | 备份仍在但无法做基础整理 | 单字段/双字段/空 patch、CSRF不适用数据面 token |
| MED-L-006 | trash/restore 通过明确动作改变 deleted_at；普通列表隐藏 trash | `trash_asset`、`restore_asset` | 建议保留 | 高 | 只能直接永久删或永不删除，误删保护下降 | 重复动作、timeline trashed、change event |
| MED-L-007 | 永久删除只允许 trashed asset；先在同一事务删除 asset/resource、写 change/audit，让无引用 blob 行成为 durable 回收意图，再以 rooted unlink 与 blob-row DELETE 的同一 SQLite 事务收口。物理回收完成返回 204，仍待协调返回 202 | `delete_asset_permanently`、`reconcile_orphan_blobs` | 保障 | 高 | 可绕过回收步骤、误删仍被其他 resource 引用的 blob，或在 unlink 失败后留下数据库无法追踪的对象 | 非 trash、最后/非最后引用、unlink 失败回滚保留行、202、启动/120 秒周期重试、commit-after-unlink failure |
| MED-L-008 | 相册按 account+device+source_album_id 同步，支持 replace_members 显式语义 | `sync_album`、Android/iOS scanner | 建议保留 | 高 | 设备相册关系无法保留；错误 replace 会删掉未扫描成员 | full/limited scan、空 album、不同 device |
| MED-L-009 | 标签按账户唯一，同名创建幂等复用（首次 201，已有 200），每个资产最多 16 个不同标签，支持创建、全量 set、单 asset add/remove | `tags`、`tag_assets` routes | 可选 | 中 | 核心备份不受影响，但人工整理能力下降 | 名称边界、跨账户 ID、16/17 边界、重复关系、整批回滚、并发最后名额 |
| MED-L-010 | duplicate groups 按账户内 content BLAKE3+size，limit 1–200 | `duplicate_groups` | 可选 | 中 | 无法发现字节相同媒体；仍不会做视觉相似判断 | 同/异账户、同 hash/size、分页上限 |
| MED-L-011 | resource list 最多返回 1000 条；manifest 给出内容路径与 part 规格 | `list_resources`、`ResourceManifest` | 建议保留 | 中 | 简单客户端无法批量检查远端资源 | 上限、排序、账户隔离、metadata |
| MED-L-012 | audit_events 使用 account sequence，记录 device/API key 动作但不保存 token/媒体正文 | `audit.rs`、`api_access::audit_events` | 建议保留 | 中 | 数据面操作难追踪 | actor kind/id、limit 1–500、敏感字段负例 |
| MED-L-013 | device/API key 成功使用最多每 5 分钟更新 last_seen/last_used，避免每请求写放大 | `auth::require_auth` | 保障 | 中 | 每请求写会放大 SQLite 争用；完全不写则失去活跃性 | 5 分钟边界、失败请求不 touch |

## 6. 客户端契约与归属

服务端在 `crates/protocol/` 维护 `ana-protocol`，客户端编译其仓库内的同版协议源码。
服务端不编译或发布移动端队列、加密核心、FFI、Android/iOS 应用或移动签名材料。

服务端的设备/API key 鉴权、账户隔离、上传续传、图库查询和同步事件形成移动端接口合同。
两端原生交互、权限、后台调度、队列和恢复校验见 ana 仓库；本仓库只验证服务端协议与数据行为。
接口消费者与管理员身份边界见[接口与消费者边界](https://github.com/isarmg/ana-server/blob/main/docs/interface-consumers.md)。

## 7. 基于 Rust/xcss-web 的管理员 Web

| ID | 当前功能/特性与真实行为 | 实现/代码锚点 | 分类 | 复杂度 | 删除后的确定后果 | 最低验证/边界 |
|---|---|---|---|---|---|---|
| MED-W-001 | xcss Shell 统一 restore/login/logout、导航、通知与诊断，Session/CSRF 只在内存；产品没有第二套登录状态机 | `web/xcss-web/src`、公共 Rust `AdminShell` | 保障 | 高 | 认证竞态或 Secret 持久化 | 共享 Shell 测试、消费者 Chromium/Firefox 验收 |
| MED-W-002 | 统一完整有序实例列表、详细信息和日志视图；实例列表按 NOCASE/原名/UUID 排序并以每页 50 条正反 keyset 遍历，全局统计来自 SQL 聚合，详情独立按 ID 读取；日志默认显示 UTC 当天，按 UTC 日历日期范围（包含起止当天）和实例筛选；年月日数字直接编辑、回车应用，前后端拒绝非法日期和倒置范围，以每页 50 条正反游标遍历全部审计记录；管理员账号仅由 xcss Shell 右上角人物图标设置；业务读取失败清除旧数据，安全错误显示 Request ID 和显式重试 | `Application`、`Overview`、`UserDetails`、`Logs` | 建议保留 | 中 | 身份域混淆或失败后仍显示过期状态 | 125 同名实例三页、全局统计、独立详情、创建/删除后复核、超过 200 条同时间日志完整翻页、坏游标、实例过滤与日期边界、失败/重试、账号设置、无内部错误泄漏 |
| MED-W-003 | 总览聚合 total instance、used/pending/quota 和每实例资源数；在线数由实例列表统一计算 | `/api/v1/admin/overview`、Overview guard | 建议保留 | 中 | 容量和实例状态只能手工查询 | unlimited quota、large safe integer、空库 |
| MED-W-004 | 管理页创建备份账号、重设密码、编辑配额和撤销设备。已撤销且没有备份记录的设备可以删除 | `AccountSettings`、`Overview`、`UserDetails` | 核心 | 高 | 撤销凭据后仍能访问，或误删有数据的设备 | 账号创建、密码重设、设备撤销和删除、配额 |
| MED-W-005 | 管理响应在解码为 DTO 时验证必需字段、类型、整数和条数。账号详情和日志再核对请求范围 | `web/xcss-web/src/models.rs`、`common.rs` | 保障 | 中 | 漂移或超出请求范围的响应会进入组件 | 缺失/错误类型、超大整数、错误账号或日期；允许额外响应字段 |
| MED-W-006 | xcss 统一 system/light/dark 主题；产品不读写浏览器存储 | Shell 主题选择器 | 可选 | 低 | 私有外观与平台漂移 | 移动明暗主题 WCAG AA、无横向溢出 |
| MED-W-007 | xcss tokens/reset/accessibility 提供 focus、reduced motion、forced colors 基线 | CSS imports、`data-xcss-scope` | 保障 | 中 | 基础行为跨项目漂移 | keyboard、focus、high contrast、CSS digest |
| MED-W-008 | 业务 CSS 仅保留 `.media-*` 布局，导航/表单/弹窗/通知来自共享 UI，字体使用 Maple 同源资产 | `web/src/styles.css`、xcss CSS imports | 建议保留 | 中 | 重复平台样式重新分叉 | 禁止私有字体/token、窄屏、长文本、progress |
| MED-W-009 | 生产 Web 使用 Rust 1.99.0、独立 Cargo.lock 和 wasm-bindgen 0.2.129；Node 26.7.0 与锁定开发依赖用于浏览器验证 | `rust-toolchain.toml`、`web/xcss-web/Cargo.lock`、`.node-version`、Web package/lock | 开发运维 | 中 | 开发、CI 与发行 bundle 不可复现 | engine、`npm ci`、typecheck、版本断言 |
| MED-W-010 | Rust build 执行来源、许可证和资源预算门禁，普通资产上限 512 KiB、WASM 上限 4 MiB；完整 dist 包含字体与许可 | `tools/web-build`、`web/rust-web.toml` | 开发运维 | 高 | 二进制、字体和发行 manifest 混代 | 构建门禁、实际 dist 浏览器测试 |
| MED-W-011 | xcss 自动生成内嵌清单绑定 HTML/JS/CSS/WOFF2/许可证；发行只附清单，HTTP 与校验共用 binary 字节，保留 CSP 和 nosniff | `web_assets.rs`、`admin.rs`、安装工具的 `package.py` | 保障 | 高 | 字体 404、缺少许可证或发布内容漂移 | 全清单实际 HTTP 字节/类型、HEAD/ETag、篡改/重写清单拒绝 |

## 8. SQLite、运行锁、离线检查、发布与供应链

| ID | 当前功能/特性与真实行为 | 实现/代码锚点 | 分类 | 复杂度 | 删除后的确定后果 | 最低验证/边界 |
|---|---|---|---|---|---|---|
| MED-R-001 | ana-server 数据库 Schema identity 为 ana-server v1、revision 1，当前 SHA-256 由 `database_definition.rs` 定义，管理员和平台 DDL 由 xcss 组合 | `crates/server/src/database_definition.rs`、`schema/generated/current_schema.sql` | 保障 | 高 | 错库或 DDL drift 必须拒绝 | metadata、现场 fingerprint、当前身份精确校验 |
| MED-R-003 | ana-server 持完整运行锁后仅复制一次 main/WAL/journal 私有 generation，源未变化确认后在同一快照上完成 schema、integrity、FK、管理员和业务授权检查 | `crates/server/src/database.rs` | 保障 | 高 | 启动验证可能读取跨时刻混合状态或写源库 | WAL、并发变化、symlink、cleanup |
| MED-R-004 | ana-server open 使用 WAL、foreign keys、busy timeout，离线 setup 做 integrity/FK 校验 | `database.rs`、生成材料和 包内安装辅助程序 | 保障 | 高 | 并发/损坏行为不可预测 | PRAGMA、corruption、FK violation |
| MED-R-005 | runtime lock 同时绑定数据库与 DATA_DIR，防止两个 ana-server 管同一状态 | `runtime_lock.rs` | 保障 | 高 | 双实例可同时提交、清理和改账户路径 | 同 DB/不同 data、同 data/不同 DB、symlink/hardlink |
| MED-R-006 | 包内 setup 只读核对当前结构、完整性和管理员状态。HTTP 上传与读取验证实际内容 | 生成契约、安装工具、`storage.rs` | 开发运维 | 高 | 数据损坏可能遗漏 | 源字节及 mtime 不变、结构漂移、文件完整性 |
| MED-R-007 | `/healthz` 为最小存活检查；`/readyz` 检查 DB/storage；详细诊断要求管理员 | xcss Runtime | 开发运维 | 中 | 负载均衡需区分可响应与可写服务 | 匿名无内部信息、诊断认证、任务监督 |
| MED-R-008 | Prometheus 文本只暴露聚合 user/device/resource/bytes/upload 指标 | `metrics.rs` | 开发运维 | 中 | 容量不可监控；若加 labels 不慎会泄漏用户名/路径 | content type、token、无高基数/Secret |
| MED-R-009 | 同次构建导出 source revision、target、现行 Schema 与 Web 清单，发行包身份与 SHA-256 校验元数据 | `build.rs`、安装工具 | 保障 | 高 | 不同代制品可混用 | 校验摘要与身份一致、精确pin |
| MED-R-010 | 发行包的 SHA-256 校验清单约束文件、mode、size、SHA，拒绝额外/缺失/链接 | 安装工具的 `package.py` | 保障 | 高 | 安装树内容无法证明 | missing/extra/tamper/symlink/hardlink/mode |
| MED-R-011 | 正式 binary 只接受 `--root ROOT` 运行，包验证在执行任何候选 ELF 前完成 | `main.rs`、安装工具 | 保障 | 中 | 下载校验与运行职责不清 | 移除命令拒绝、只读check、摘要核验先于辅助程序执行 |
| MED-R-012 | product build 与独立 setup 限 Linux AMD64；包实际 ELF 与校验 metadata 一致 | target gate、安装工具 | 开发运维 | 中 | 文件名与真实运行平台不一致 | wrong target、ELF检查 |
| MED-R-013 | 发行包包含 binary、配置样例、仓库内的安装工具模板生成的 systemd、脚本、Web 和必要文档 | build script | 开发运维 | 高 | 操作者拿到不完整或跨代部署单元 | expected exact layout、校验元数据与逐文件完整性校验 |
| MED-R-014 | 仓库内的安装工具 systemd 模板，以 isarmg-ana-server 运行，配置/logs/run都由ROOT派生，业务状态允许显式外置 | `tools/install/templates` | 保障 | 高 | 错账户或权限扩大主机范围 | unit escaping、service identity、writable_paths |
| MED-R-015 | 安装脚本初始化；升级先下载并核验 SHA-256，再停服、XSSC备份/当前结构只读检查/替换、启动和就绪检查，失败恢复 | 安装工具、XSSC | 保障 | 高 | 误初始化或换密钥破坏实例 | 初装、并发、升级/回滚、密钥与账号保持 |
| MED-R-016 | 本仓库 CI 覆盖 Rust、管理 Web、协议与 ana-server 发行；移动端 CI 属于 ana 仓库 | `.github/workflows`、`scripts/` | 开发运维 | 高 | 任一平台可在 wire/FFI 漂移时独立发布 | clean checkout jobs、平台矩阵、lock mode |
| MED-R-017 | Rust 固定 1.99.0；Web Node/toolchain 与 Cargo/npm locks 均固定 | toolchain/version/lock files | 开发运维 | 中 | 解析随时间变化，制品难复现 | `--locked`、`npm ci`、version output |
| MED-R-018 | 中文 README、学习、流程、功能取舍和运维文档是发行/维护闭包 | `README.md`、`docs/` | 开发运维 | 低 | 跨五种语言/平台的知识只能口头传递 | 链接、命令、代码锚点和 schema hash 抽查 |

## 9. 明确边界与产品取舍

| ID | 当前决定 | 实现/边界锚点 | 分类 | 复杂度 | 若改变会发生什么 | 实施前最低证据 |
|---|---|---|---|---|---|---|
| MED-X-001 | 不提供 ana-server ARM/musl/Windows/macOS；移动客户端仍支持各自正式 ABI | compile/release/runtime gates | 核心 | 高 | ana-server 扩平台需重做文件系统、systemd、脚本和发行证明 | 新平台完整 CI、真实部署、等价安全测试 |
| MED-X-002 | 不提供桌面同步客户端或双向文件夹镜像 | 无 desktop client/conflict Schema | 核心 | 高 | 会引入文件名、冲突、删除传播和任意文件类型模型 | 独立产品 RFC、冲突状态机、多平台矩阵 |
| MED-X-003 | 不提供端到端加密；ana-server 管理员可读取媒体 | `plain-v1` | 核心 | 高 | E2EE 会改变 key recovery、缩略图、去重、离线检查和恢复 | 双端密钥生命周期、灾备、不可恢复风险设计 |
| MED-X-004 | 服务端支持受限图片解码和 JPEG 派生预览；不提供视频转码或 RAW 派生 | `media_delivery.rs`、`image` | 核心 | 高 | 扩大支持范围需要额外解码预算、格式验证与派生资源生命周期管理 | sandbox、资源预算、job recovery、供应链 |
| MED-X-005 | 不提供人脸识别、语义搜索、地图或视觉相似去重 | 无 model/index Schema | 可选 | 高 | 增加生物特征隐私、模型版本和索引删除责任 | 明示同意、模型 SBOM、删除/重建、算力预算 |
| MED-X-006 | 不提供公开分享链接或跨账户协作 | 所有资源 route 绑定 account auth | 核心 | 高 | 需要公开 token、撤销、滥用控制和新的授权关系 | threat model、限流、审计、有效期 |
| MED-X-007 | 不跨账户去重；blob unique 以 account 为边界 | `blobs_content_unique_idx` | 保障 | 高 | 跨账户内容存在性侧信道和计费归属问题 | 隐私证明、配额/删除语义、加密策略 |
| MED-X-008 | 不自动清空 trash；永久删除必须显式调用 | library routes | 建议保留 | 高 | 自动策略配置错误会不可逆丢失备份 | retention、dry-run、审计、恢复窗口测试 |
| MED-X-009 | 不在产品运行时迁移、双读、alias route 或扫描其他代 state | strict router/schema/epoch | 保障 | 高 | 维护成本随代数增长，错误输入可能触发写入 | 产品保留唯一格式 |
| MED-X-010 | 不把 `accounts` 或 `resources.role` 合并进 Administrator 角色 | 分离 Schema/route/auth | 核心 | 高 | 数据归属、媒体用途和控制权限会混成不可审计模型 | 三域术语、逐 route threat model |
| MED-X-011 | 管理 Web 不是完整媒体图库；时间线/恢复/整理主要由移动端承担 | Web routes/components | 可选 | 高 | 完整 Web 图库需增加安全下载、虚拟列表、预览与恢复 UX | 大库性能、隐私/CSP、浏览器媒体测试 |
| MED-X-012 | 原始媒体、缩略图、SQLite 和 external TLS/Secret 必须作为组合灾备对象；产品不执行备份 | 持久化状态边界 | 保障 | 高 | 只复制 DB 或 data 会得到不可恢复组合 | 停机锁、sidecar-aware snapshot、隔离恢复演练 |

## 10. 关键取舍说明

### 10.1 为什么 ana-server 只支持 AMD64，而移动端不是

ana-server 的 target gate、x86_64 ELF、systemd 和 Linux 文件系统安全形成一套部署证明；Android/iOS Rust
库只是设备内 ana，需要各自 ARM/模拟器 ABI。把两者一概写成“全项目 AMD64”会直接破坏真机客户端，
因此平台矩阵必须按 ana-server 与 client 分栏维护。

### 10.2 为什么有 Administrator、备份账户和资源 role

Administrator 管理部署；备份账户拥有媒体命名空间、配额和设备；resource role 说明一个 asset 的原始
资源或缩略图。三者作用于不同对象、使用不同凭据，也有不同删除后果。控制面只使用管理员身份；数据面账户及 `primary`/`thumbnail` 资源用途分别保留独立语义。

### 10.3 为什么按块上传但最终保存原始字节

分块服务于移动网络续传和有界请求，并不改变存储格式。ana-server 只有在全部 part 和完整 BLAKE3 都成立后
才发布一个 `plain-v1` blob。这样恢复简单，但服务器管理员能读取内容，部署时采用 HTTPS 或 WireGuard、磁盘加密、最小权限
和加密备份补足机密性。

### 10.4 当前状态校验

ana-server 在打开状态前验证唯一当前 Schema 和身份。非当前状态明确失败，原始业务状态保持不变。

## 11. 功能删除检查表

变更某项能力时，按其 ID 核对 ana-server、Web、ana 协议、状态、配置和发行材料，记录用户与数据影响，并执行对应的开发和平台验证。

## 图库接口与派生预览

图库提供类型/日期/设备筛选、UUID 快照水位、资产/资源/标签批量 SQL、1600 像素派生预览，
以及鉴权 Range/HEAD/ETag 内容读取；具体协议与验证见 [图库 API](https://github.com/isarmg/ana-server/blob/main/docs/gallery-api.md)。
移动端实现和原生平台验证由 ana 仓库维护。
