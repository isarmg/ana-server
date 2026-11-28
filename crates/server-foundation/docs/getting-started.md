# 开始接入 xcss

xcss 的原生服务端、浏览器 CSR 和构建工具分别接入。服务端继续使用 Axum，Web 使用 `xcss-web` 的纯 Rust 函数式视图，只构建 CSR。准备 Linux x86_64 GNU、Rust `1.99.0`、`wasm32-unknown-unknown` target 和 wasm-bindgen CLI `0.2.129`。生产前端构建不要求 Node，浏览器验收按所用 Playwright 工具准备 Node。

## 原生服务端

`ana-server` 在 [Cargo.toml](../../../Cargo.toml) 通过 `crates/server-foundation` 路径接入 `xcss`，并提交生成的 `Cargo.lock`。基础库的原始修订记录于 [IMPORT_REVISION](../IMPORT_REVISION)。当前的构建步骤见 [ana-server 文档](../../../README.md)。

可用实际公开 API 验证接入：

```rust
use xcss::admin_auth::normalize_administrator_username;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let username = normalize_administrator_username(" Admin.Ops ")?;
    assert_eq!(username, "admin.ops");
    println!("{username}");
    Ok(())
}
```

将示例放入产品 `examples/xcss_identity.rs`，执行 `cargo run --locked --example xcss_identity`，预期输出 `admin.ops`。完整服务仍由产品组合路由、认证存储和生命周期。

## 声明产品形态

产品根目录的 [ana-server-product.toml](../../../ana-server-product.toml) 记录本地 `foundation.path` 和 `foundation.version`。`ana-server` 使用以下组件：

```toml
[[components]]
id = "server"
profile = "server-control-plane"
http_adapter = "axum"
web_profile = "web-csr-admin"
capabilities = ["embedded-web", "platform-sqlite", "admin-persistent", "server-runtime", "server-health"]
```

声明 `embedded-web` 后提供实际的 `ana-server-web-build.json`，将最终静态资源内嵌 Server。产品业务 DTO、权限和状态机由产品维护，不进入公共库。

## 浏览器与构建

当前消费者通过仓库内的可校验源码快照使用 `xcss-web` crate；这不表示已发布 crates.io 包。来源修订、文件摘要、原始许可证及接入步骤见 [浏览器 Rust 公共库](xcss-web.md)。不再采用 React/Vite 管理 profile，也不提供旧 profile 别名。

产品 `web/xcss-web/Cargo.toml` 使用公共 API：

```toml
[dependencies]
xcss-web = { path = "vendor/xcss-web", default-features = false, features = ["csr"] }
```

准备工具链后，在产品根目录执行实际生产入口：

```sh
cargo +1.99.0 run --locked --manifest-path tools/web-build/Cargo.toml -- build --product-root .
```

CSS、字体及必要 JavaScript 适配使用固定的公共来源；资源来源不等同于界面运行时。视图与组件 API 见 [集成式 CSR 与 Rust 视图](rust-native-csr.md)。

## 验证接入

生成上述 Web 资源后，在 `ana-server` 仓库根目录编译检查：

```sh
cargo +1.99.0 check --workspace --locked
cargo +1.99.0 check --manifest-path web/xcss-web/Cargo.toml --target wasm32-unknown-unknown --locked
```

项目 CI 负责运行 Rust、浏览器和安装生命周期验收。
