# 管理后台维护说明

React 页面位于 `web/src`。Vite 将页面和静态资源写入 `web/dist`，Axum 在编译时读取该目录并生成资源清单。安装后由同一个 `ana-server` 进程提供 `/admin/` 和 `/api/v1/`，运行环境只需服务器二进制及安装包的配置和数据文件。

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

## 实例取消与永久删除

撤销实例时同时撤销设备访问令牌和相关 API 密钥。已撤销且没有备份记录或待回收文件的实例可以永久删除。页面执行写操作后重新从服务端读取详情和列表。
