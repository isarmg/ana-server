# 工程组织与责任边界

此页说明当前源码的模块职责。运行步骤见[文档入口](README.md)，发行身份由程序、源码修订与 SHA-256 校验清单对应。

## 目录约定

根 `Cargo.toml` 管理服务端和协议包。`crates/server/` 保存 Server 源码、构建入口和业务测试，`crates/server/src/platform/` 提供服务端的配置、认证、日志、生命周期和 SQLite 模块。`crates/protocol/` 保存 `ana-protocol` 唯一业务协议源码。

`web/` 保存 React 管理界面。`config/` 保存配置示例，`schema/` 保存当前 DDL 和生成定义，`scripts/` 保存构建、检查与打包入口。主机安装和服务模板位于 `tools/install/`。运行时和安装器以同一份 schema 指纹源码验证数据库，并从同一个源码快照构建。服务端、安装工具和 Web 分别维护根 `Cargo.lock`、`tools/install/Cargo.lock` 和 `web/package-lock.json`。

## 模块与定义来源

管理后台在 `web/src/`，由 `app/` 组合导航和会话，`auth/`、`accounts/`、`logs/` 分别实现登录、账号与设备管理、日志查询，`shared/` 提供请求和共享组件。Axum 使用 Vite 生成的 `web/dist` 作为内嵌资源。

`main.rs` 解析 ROOT，`startup.rs` 组装配置、数据库、存储和 HTTP 运行时。`routes/` 组合路由与入口授权，上传请求和资源读取有各自的处理模块。`admin/` 分管账号、设备、日志和内嵌页面。`library/` 管理图库查询、同步、资产、集合与回收，`upload_commit.rs` 管理持久提交与恢复，`storage.rs` 和 `rooted_fs.rs` 管理实际文件边界。

`database.rs` 管理当前 Schema，`database_tests/` 按业务分组组织真实 SQLite 和 HTTP 测试。`config_definition.rs`、`installation_definition.rs` 和构建导出的契约材料定义当前配置、DDL、凭据与资源。包内的独立 `setup` 工具负责初始化、只读维护和密码重置。

软件身份来自 Cargo，发行配置须与其一致。业务协议来自 `crates/protocol/`，当前 DDL 来自 `schema/`。数据库修订和指纹由 `crates/server/src/database_definition.rs` 定义。管理后台在 `web/src/styles` 维护样式和字体。Cargo 和 npm 依据锁文件下载注册表依赖。

## 运行与安全边界

正式目标保持 `x86_64-unknown-linux-gnu`；其他目标的 Server 构建明确拒绝。业务代码及必要管理 Web 嵌入单个可执行程序，外部传输加密、权限和环境依赖见部署文档。

服务端维护实例归属、权限、持久化条件和资源上限。业务程序接受显式绝对路径 `--root ROOT`，验证状态后锁定实际运行资源。包内安装器只在确认服务已停止后离线写入，并持有 ROOT 内的工具操作锁。两类锁承担不同职责。

## 验证与支持限制

发行必须使用锁定工具链与 Cargo/npm 锁、明确源码 revision，并运行格式、静态检查、相关风险测试及最终归档验收。协议、Web、Linux Server 与最终归档分别验证；每份结果记录具体源码和平台。主机安装与设备上传使用真实目标环境验收。

Rust 固定 [官方当前稳定版 1.100.0](https://blog.rust-lang.org/releases/)，不为制造升级而切换到预发行工具链。依赖最低版本与锁均更新到当前合适稳定线；SQLx 0.9.1、Tokio 1.53.2、Axum 0.8.9 保持已有当前主线，重新解析的传递依赖记录在根 Cargo.lock 中。unsafe 结论见 [审查记录](unsafe-audit.md)。

## 统一规范适用验收

| 条款 | 实现与证据 | 验证边界 |
|---|---|---|
| 二～五：职责、方向、目录与权威来源 | `crates/server` 单向依赖 `crates/protocol`。平台模块随服务端编译，配置、DDL、协议各有唯一来源 | 构建契约和运行时复用产品定义 |
| 六～九：错误、当前契约、授权、配置/CLI | 类型化错误、request ID 和 Session/CSRF。业务入口验证归属与许可，独立 setup 执行离线操作 | Linux CI 验证运行入口、离线权限和无效输入 |
| 十～十二：交付、生命周期、状态/文件 | `build.rs` 从受控 Web manifest 嵌入资源；打包脚本验证单二进制及 Source/资产身份；runtime 锁、当前 schema、数据与实际文件身份检查 | release 工具离线测试已执行；最终 Linux 安装、systemd 和实际恢复需发行验收 |
| 十三～十五：任务、上限、日志/实例 | 业务操作区分接收、提交与观察。分页、响应和上传限制控制资源，文件日志与产品实例事件通过 request ID 关联 | 协议、分页和上传恢复回归见发行说明 |
| 十六：界面一致性 | 共享 Shell/UI、内存会话、正确空/错误/等待状态；能力和权限最终由 Server 执行；嵌入 UI 与 Server 同批发行 | Chromium/Firefox 行为、布局与 WCAG 自动检查；不是实际设备验证 |
| 十七：摄像头适配 | 本产品没有摄像头适配职责 | 不适用，不创建产品无关分支 |
| 十九～二十五：依赖、CI、测试、文档与交付 | Rust 1.100.0 当前稳定线、真实 Cargo/npm 锁、不可变来源和全目标 CI；`docs/unsafe-audit.md` 记录产品边界；发行工具作为独立职责，业务 Server 不包含其实现或专用集成 | 本地协议、Web、release-tool 检查与 Linux 静态编译分别记录；以精准提交 CI 和最终资产决定是否可发布 |

服务启动先检查已有目录和数据库文件，再取得实例与业务数据锁，最后只捕获一次位于 ROOT/run 的私有 SQLite 快照。在同一数据库 generation 上验证当前结构、完整性、外键、管理员和备份账号，校验完成后才打开生产数据库。只读检查使用同一流程，结束后清理快照，不写源数据。
