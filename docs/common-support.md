# ana-server 的公共依赖

服务端使用本仓库内的 `crates/server-foundation` 提供配置、日志、SQLite、认证和生命周期机制。原始 XCSS Git 修订和许可证见 [导入记录](../crates/server-foundation/ORIGIN.md)。业务协议及校验在 `crates/protocol`，Ana 在客户端仓库维护同一协议。

管理后台使用 React。Vite 打包时读取 `web/vendor/xcss` 中的 CSS 和 Maple Mono 字体，发布打包器根据其中的 `SOURCE.json` 核对原始来源、逐文件 SHA-256 和许可证。Cargo 和 npm 注册表依赖分别根据 Cargo 锁和 `web/package-lock.json` 下载，入口见 [开发与发行验证](development.md)。

`ana-server-product.toml` 声明使用 Axum、`web-csr-admin` 和当前公共能力。正式发行包提供内嵌资源清单、依赖 SBOM 及 `tools/install` 提供的初始化和离线检查工具。升级及恢复由独立的 XSSC 工具执行。
