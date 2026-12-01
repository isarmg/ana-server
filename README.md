# ana-server

ana-server hosts the Ana photo and video library. Administrators set up backup accounts, and phones sign in with a lowercase email and password. Each account has its own library and storage quota and can sign in on multiple devices.

The server runs on x86_64 GNU/Linux. Its executable has one runtime entry point:

```sh
ana-server --root /opt/isarmg/ana-server
```

Configuration is `ROOT/config/config.json`. State defaults to `ROOT/state`; an explicit `data_dir` may select external instance data. Logs and transient runtime files always use `ROOT/logs` and `ROOT/run`. Configuration is controlled by the administrator and is read-only to the service account.

The server listens on HTTP. A reverse proxy can serve HTTPS and forward requests to the HTTP listener. Direct HTTP administration is available on private networks such as WireGuard. See the [configuration guide](docs/configuration.md).

The installer and offline maintenance tools are maintained in this repository under `tools/install`. A new installation creates the database and the first administrator using an explicit lowercase email. The current schema cannot open an earlier installation in place. The runtime then starts from that installation. See the [installation guide](docs/server-release-readme.md).

The server manages application authentication, verified instance and file quotas, and bounded resource use. It does not identify client IP addresses or configure any reverse proxy.

See the [documentation](docs/README.md).

管理后台使用 React 和 Vite。准备 Rust 1.100.0 和 Node.js 26.7.0 后，在仓库根目录构建。npm 和 Cargo 根据锁文件从各自的注册表获取依赖。

```sh
npm ci --prefix web --ignore-scripts --no-audit
npm run build --prefix web
cargo build --locked --release
```

Axum 可执行文件内嵌页面及静态资源，部署时从 `/admin/` 访问。开发、验收和打包流程见 [管理后台维护说明](docs/admin-web.md)。

Authentication, storage and embedded Web assets are maintained in the [server platform modules](crates/server/src/platform/ORIGIN.md).
