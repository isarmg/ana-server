# 管理后台维护说明

React 页面位于 `web/src`。Vite 将页面和静态资源写入 `web/dist`，服务端构建时读取该目录、生成资源清单并将资源内嵌到二进制。安装后由同一个 `ana-server` 进程通过 Axum 提供 `/admin/` 和 `/api/v1/`，运行环境只需服务器二进制及安装包的配置和数据文件。

## 开发与验收

使用 `.node-version` 指定的 Node.js。在仓库根目录获取并构建前端。

```sh
npm ci --prefix web --ignore-scripts --no-audit
npm run check:dependencies --prefix web
npm run build --prefix web
cargo build --locked
```

`npm run dev --prefix web` 在 `127.0.0.1:5173/admin/` 提供开发页面，将 `/api/v1` 代理到 `127.0.0.1:8080`。`npm run preview --prefix web` 预览已构建的页面。

在 `web` 目录安装 Playwright 浏览器后执行验收。

```sh
npx playwright install chromium firefox
npm run test:browser
npm run test:startup
```

浏览器验收覆盖登录和会话、账号及设备管理、日志过滤与分页、明暗模式、键盘操作和启动失败后的重载。发布流程还验证实际内嵌资源的 SHA-256，记录 npm 运行时模块及上游许可证，并在安装候选包上检查生产环境认证与 systemd 生命周期。

账号列表按备份账号显示在线设备数、登记设备总数、最后在线时间和存储配额。打开账号详情可查看各设备的平台和状态，并对指定设备执行操作。

面板和输入框的圆角使用 `mac-mini-bezier7` 的 SVG 轮廓。四角由原 XCSS 几何实现以 `0.02 CSS px` 容差生成，九宫格切片仅拉伸直边。 [原始轮廓生成器](https://github.com/isarmg/ana-server/blob/51cc04ea4ee897929537a466facfdf475ee3aadd/web/vendor/xcss/admin-ui/server-corner-geometry.js)

## 请求与页面状态

- [请求模块](../web/src/shared/api.js)统一处理同源请求、取消和 10 秒超时。读取 JSON 时，成功响应默认上限为 1 MiB，错误响应上限为 64 KiB。
- [账号总览和详情](../web/src/accounts/models.js)、[日志](../web/src/logs/logPage.js)使用[共享校验](../web/src/shared/responses.js)检查必需字段、类型、整数和列表上限，允许额外字段。详情读取和保存核对账号 ID，日志核对日期范围和设备。密码更新、设备撤销和删除要求空响应。数据结构不匹配时返回界面错误，而不是渲染无效数据。
- [读取状态](../web/src/shared/ui.jsx)在请求路径或刷新版本变化时取消旧请求。切换路径不展示旧数据；同路径等待刷新时保留当前数据，刷新失败后则清除数据并显示错误。
- 分页使用服务器返回的游标；账号详情未修改配额时，保存请求沿用原始字节整数，不从 GiB 显示值换算。

## 实例取消与永久删除

撤销实例时同时撤销设备访问令牌和相关 API 密钥。已撤销且没有备份记录或待回收文件的实例可以永久删除。页面执行写操作后重新从服务端读取详情和列表。
