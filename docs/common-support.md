# ana-server 的支撑模块

服务端在 `crates/server/src/platform` 维护配置、日志、SQLite、认证和生命周期模块。安装器在 `tools/install/src/support` 维护离线文件访问、数据库检查和密钥处理。两处保留原始 XCSS 和 XCSC 的来源及许可证。 [服务端来源](../crates/server/src/platform/ORIGIN.md) · [安装器来源](../tools/install/src/support/ORIGIN.md)

管理后台在 `web/src/styles` 维护 CSS 和 Maple Mono 字体，打包时按 `SOURCE.json` 核对来源、文件摘要和许可证。Cargo 和 npm 注册表依赖根据各自的锁文件下载。 [开发与发行验证](development.md)

`ana-server-product.toml` 声明使用 Axum、`web-csr-admin` 和当前公共能力。正式发行包提供内嵌资源清单、依赖 SBOM 及 `tools/install` 提供的初始化和离线检查工具。升级及恢复由独立的 XSSC 工具执行。
