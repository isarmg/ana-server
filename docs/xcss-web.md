# xcss-web 管理界面

当前入口为 `web/xcss-web`，仅通过 `xcss-web` 路径 crate 接入；主分支使用 Rust 生产构建。构建与验收命令见 [Rust 原生 Web 构建与测试](rust-native-web.md)。以下命令对应当前 Rust 原生构建。

管理界面使用 xcss-web CSR：Rust 编译到浏览器 WASM，Axum 继续提供用户、实例、配额、客户端凭据、日志、账户管理及静态资源接口。服务端接口及数据库格式不因前端迁移改变。

当前 `main` 已合并 xcss-web CSR 与 Rust 原生构建；直接在主分支构建和验收。正式发行和线上部署继续使用产品发布流程。

`web/xcss-web/src` 是界面、状态和请求校验的实现；`web/src/main.js` 负责加载字体、CSS、角标绘制适配器和 WASM。退役的 React 对照源码、模拟测试和独立配置已从工作树移除，历史差异可通过 Git 查阅；当前 Rust 单元测试和真实 WASM 浏览器验收继续保留。

## 构建

生产构建仅需要固定 Rust/WASM 工具；Node 26.7.0 仅用于浏览器验收：

```sh
rustup toolchain install 1.99.0 --profile minimal --component rustfmt,clippy --target wasm32-unknown-unknown
(cd "$(mktemp -d)" && cargo +1.99.0 install wasm-bindgen-cli --version 0.2.129 --locked)
cargo +1.99.0 run --locked --manifest-path tools/web-build/Cargo.toml -- build --product-root .
```

默认构建生成优化 WASM，先在临时目录生成绑定，再更新 `web/pkg`。Rust 构建器输出到 `web/dist`；Axum 嵌入资源流程继续使用这个目录。`CARGO_TARGET_DIR` 和 `WASM_BINDGEN` 可以显式指定缓存目录和固定版本工具路径。

每份构建包含 `assets/ana-server-web-build.json`，记录 Rust 输入、锁文件、公共组件输入、构建工具及生成文件的 SHA-256。编译期间输入变化会中止构建。WASM 上限 4 MiB，普通资产上限 512 KiB，完整资产上限 16 MiB；字体保留原许可证。

## 验证

```sh
cargo +1.99.0 run --locked --manifest-path tools/web-build/Cargo.toml -- check --product-root .
cargo +1.99.0 run --locked --manifest-path tools/web-build/Cargo.toml -- test --product-root .
cargo +1.99.0 test --locked --manifest-path tools/web-build/Cargo.toml
npm ci --prefix web --offline --ignore-scripts --no-audit
npm run check:dependencies --prefix web
npx --prefix web playwright install chromium firefox
npm run test:browser --prefix web
```

浏览器验收使用 Chromium、Firefox，必须实际加载独立 `.wasm`，且 Rust 启动后出现 `data-xcss-runtime="xcss-web"`。覆盖用户及实例增删改、凭据轮换、配额原值保存、错误与重试、同时间戳日志分页、同名实例区分、日期范围、中文/英文、移动端和无障碍。验收只针对当前实际运行的 Rust/WASM 实现。

客户端和服务端发布、部署仍遵循原有流程；本次源码迁移不自动部署线上实例。

严格 CSP 仅增加 `wasm-unsafe-eval` 以允许编译 WebAssembly，继续禁止 `unsafe-eval` 和 `unsafe-inline`。日志响应与请求的实例和日期范围绑定，用户详情与所请求 ID 绑定。

## Axum 对 WASM 的适配

后端保留 Axum，并对浏览器资源作针对性优化：构建时生成 `.wasm.gz`，运行时按 `Accept-Encoding` 协商，返回 `application/wasm`、`Content-Encoding: gzip` 和 `Vary: Accept-Encoding`。压缩与原始表示使用各自的强 ETag；HEAD、304 及缺失压缩文件回退保留原资源服务语义。HTML 预加载 WASM，让下载提前开始。沿用原有缓存策略，未以文件名猜测是否可永久缓存。

压缩适配只用于静态 WASM，不涉及认证/API 响应。通用协商实现来自固定 xcss crate 的 `xcss::web_assets::wasm::response`，产品不再保存复制的 Rust 模块或 Vite 插件。浏览器快照使用上游显式 `--destination` 导出并核验来源。

安装候选和正式发行复用仓库内的打包器。它审计服务端、安装助手和浏览器 Rust 的锁文件，检查撤回的依赖版本，并将实际编译的 WASM 依赖、CSS 来源及许可证写入发行包的 CycloneDX SBOM。

### 实例取消与永久删除

管理员实例生命周期使用两个独立动作，均要求管理员会话和 CSRF 校验：

- `POST /api/v1/admin/instances/{id}/revoke` 撤销设备、设备令牌和 API Key。成功返回 `204`。重复请求保持已撤销状态，账号和媒体保留。
- `DELETE /api/v1/admin/instances/{id}` 只永久删除已取消或撤销且没有备份记录、待回收 blob 的空实例及其账号。活动实例返回 `409`，不会隐式取消。成功返回 `204`；不存在的实例返回 `404`。

列表与详情确认时固定动作。取消/撤销的响应丢失后可以重试同一动作；永久删除需要另一次明确确认。详情永久删除成功后返回实例列表，不再保留失效的设置表单。
