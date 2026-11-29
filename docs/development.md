# 开发与发行验证

构建目标为 Linux x86_64 GNU。Rust 和 Node.js 版本分别固定在 `rust-toolchain.toml` 和 `.node-version`。公共 Rust 模块来自本仓库内的 XCSS 导入。

在仓库根目录执行 `npm ci --prefix web --ignore-scripts --no-audit` 和 `npm run build --prefix web`，然后执行 `cargo fmt --all -- --check`、`cargo test --workspace --locked` 和 `cargo clippy --workspace --all-targets --locked -- -D warnings`。根工作区、安装工具及 Web 各自提交锁文件，构建从 crates.io 和 npm 下载所需版本。开发监听与浏览器验收命令见 [管理后台维护说明](xcss-web.md)。

`crates/server/src/config_definition.rs`、`installation_definition.rs`、当前 DDL 及构建入口生成与源码身份绑定的配置、凭据、资源和数据契约。仓库内的独立 setup 辅助程序实施初始化、校验及维护；产品源码中不保留运行入口不可达的安装实现。

正式打包由 `scripts/package-server-release.py` 使用同一提交中的 `tools/install`。打包入口验证干净工作树、与 Cargo 版本对应的带注释标签、编译来源与 Web 清单。SBOM 记录实际依赖图、最终文件、独立程序及第三方资源。打包器验证 `share/package.json`、`share/package.sha256` 和实际载荷后，工作流才发布制品。
