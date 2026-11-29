# ana-server 的公共依赖

服务端通过 `xcss` 使用配置、日志、SQLite、认证和生命周期机制；浏览器通过 `xcss-web` 使用 Rust CSR 组件与函数式视图。产品保留业务协议、权限、数据模型和页面状态。

| 输入 | 实际用途 | 来源与锁定位置 |
|---|---|---|
| `xcss` | Linux x86_64 GNU 原生服务端公共模块 | 根 `Cargo.toml` 引用 `crates/server-foundation`，导入来源见该目录的 `ORIGIN.md` |
| `xcss-web` | `wasm32-unknown-unknown` 浏览器 CSR | `web/xcss-web/vendor/xcss-web/SOURCE.json` 绑定官方修订与逐文件摘要；前端 `Cargo.lock` |
| `@xcss/web` | 当前使用的 CSS、字体与必要 DOM 适配 | `web/vendor/xcss/SOURCE.json` 记录原始 Git 提交及逐文件 SHA-256 |

`ana-server-product.toml` 声明 Axum、`web-csr-admin` 和实际公共能力。浏览器内部核心和过程宏由公共入口引入。本仓库维护这些源码，修改发布资源时一并更新文件清单和摘要。

## 构建与检查

在产品根目录执行：

```sh
cargo metadata --locked --no-deps --format-version 1
cargo tree --locked -e normal
cargo +1.99.0 run --locked --manifest-path tools/web-build/Cargo.toml -- check --product-root .
cargo +1.99.0 run --locked --manifest-path tools/web-build/Cargo.toml -- test --product-root .
cargo +1.99.0 run --locked --manifest-path tools/web-build/Cargo.toml -- build --product-root .
```

生产 Web 构建使用仓库内的 Rust 工具。真实浏览器验收所需的 npm 包收录在 `web/tests/vendor`，使用 `npm ci --prefix web --offline --ignore-scripts --no-audit` 安装。Chromium 和 Firefox 由 Playwright 单独准备。Rust、wasm-bindgen 与验收命令见 [Rust 原生 Web 构建](rust-native-web.md)。

Axum 使用经摘要校验的内嵌资源。构建工具记录实际 WASM、锁文件、来源和资源摘要；正式发行还需通过产品自己的离线初始化材料、依赖物料和资源清单校验。编译通过不等于发行或平台验收完成。

ana-server 的初始化与离线检查由本仓库的 `tools/install` 提供。升级和恢复通过独立的 XSSC 工具执行。

`crates/protocol` 定义 ana-server 的业务类型与校验。ana 维护同一协议的客户端副本。
