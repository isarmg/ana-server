# 构建、测试与发行

目标为 Linux x86_64 GNU。工具版本固定在 `rust-toolchain.toml` 与 `.node-version`。

~~~sh
npm ci --prefix web --ignore-scripts --no-audit
npm run build --prefix web
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
~~~

`crates/server` 管理配置、认证、存储和持久状态，`crates/protocol` 定义与移动端同步的线上类型。`web` 提供管理界面，`tools/install` 提供编入服务端的离线初始化、校验与维护，以及发行打包。`schema` 和产品定义生成带源码标识的数据库、配置和安装材料。版本、依赖和持久身份分别由 Cargo、锁文件、schema 定义管理。离线契约与建库 SQL 和服务一起编进二进制，普通开发构建也可运行这些命令。正式构建脚本额外导出相同的材料供打包校验。

业务入口和测试分别位于 `crates/server/src` 与 `crates/server/src/database_tests`。本地平台和安装器支撑的来源与许可随代码维护。 [服务端导入记录](../crates/server/src/platform/ORIGIN.md) · [安装器导入记录](../tools/install/ORIGIN.md)

改动管理后台时运行 [浏览器验收](admin-web.md#开发与验收)。改动安装、配置或数据布局时验证实际目标环境中的服务账号、TLS、就绪和 systemd 生命周期。

本地正式打包入口为 `scripts/package-server-release.py`。发布从干净提交的带注释标签构建，使用同一源码快照与各自的 Cargo/npm 锁。经过安装验收与摘要校验的归档随 `SHA256SUMS` 发布。归档包括服务程序、内嵌管理后台、许可证和依赖清单。
