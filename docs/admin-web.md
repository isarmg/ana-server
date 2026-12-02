# 管理后台开发

React 源码在 `web/src`。Vite 产物在 `web/dist`，编译时嵌入 Axum 服务程序，从 `/admin/` 提供。管理请求使用 `/api/v1/`。 [账号与设备使用](usage.md)

## 开发与验收

先按[开发指南](development.md)构建。`npm run dev --prefix web` 在 `127.0.0.1:5173/admin/` 提供开发界面，管理 API 转发至 `127.0.0.1:8080`。

在 `web` 目录执行以下命令。

~~~sh
npx playwright install chromium firefox
npm run test:browser
npm run test:startup
~~~

浏览器验收覆盖登录与会话、账号和设备管理、日志分页、明暗模式、键盘操作和启动重载。改变请求状态时，验证取消、确认和旧响应的可观察行为。

页面检查响应结构及账号、设备、日期、游标与本次查询是否匹配。更新账号时使用原始字节配额值及更新依据。组件通过共享请求模块和读取状态处理超时、取消、失败与刷新。 [管理 API](runtime-reference.md#管理员实例与日志接口)

面板和输入框由 `mac-mini-bezier7` SVG 轮廓绘制。四角保持原曲线，切片仅拉伸直边。 [轮廓来源](https://github.com/isarmg/ana-server/blob/51cc04ea4ee897929537a466facfdf475ee3aadd/web/vendor/xcss/admin-ui/server-corner-geometry.js)
