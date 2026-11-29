# ana-server

ana-server hosts the Ana photo and video library. Administrators set up backup accounts, and phones sign in with a username and password. Each account has its own library and storage quota and can sign in on multiple devices.

The server runs on x86_64 GNU/Linux. Its executable has one runtime entry point:

```sh
ana-server --root /opt/isarmg/ana-server
```

Configuration is `ROOT/config/config.json`. State defaults to `ROOT/state`; an explicit `data_dir` may select external instance data. Logs and transient runtime files always use `ROOT/logs` and `ROOT/run`. Configuration is controlled by the administrator and is read-only to the service account.

The listener speaks HTTP. Deploy it behind a TLS reverse proxy or bind it to a WireGuard interface and enable HTTP administrator sessions with `administrator_http`. See the [configuration guide](docs/configuration.md).

The installer and offline maintenance tools are maintained in this repository under `tools/install`. A new installation creates the database and the first administrator. The runtime then starts from that installation. See the [installation guide](docs/server-release-readme.md).

The server manages application authentication, verified instance and file quotas, and bounded resource use. It does not identify client IP addresses or configure any reverse proxy.

See the [documentation](docs/README.md).

前端使用 xcss-web CSR + Rust/WASM，后端继续使用 Axum。构建、验收和迁移边界见 [xcss-web 界面维护说明](docs/xcss-web.md)。


生产前端构建使用仓库内 Rust 工具，无需安装 npm 依赖。准备 Rust 1.99.0、wasm32-unknown-unknown target 和 wasm-bindgen-cli 0.2.129 后，在产品根目录执行：

```sh
cargo +1.99.0 run --quiet --locked --manifest-path tools/web-build/Cargo.toml -- build --product-root .
```

开发监听、Axum 集成和测试边界见 [Rust 原生 Web 构建与测试](docs/rust-native-web.md)。Node/Playwright 仅用于当前真实浏览器验收，退役的 Vite 与 React 对照实现已移除。

The server compiles its [local XCSS foundation](crates/server-foundation/ORIGIN.md) for authentication, storage and embedded web assets.
