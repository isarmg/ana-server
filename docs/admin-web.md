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

## 页面与启动

[管理台样式](../web/src/app/styles.css)随 Ana 页面一起维护。宽屏将四项账号统计和设备信息并排显示；窄屏改为分行，账号与日志表可聚焦后用方向键横向滚动。面板和输入框分别使用 16 和 10 像素的 SVG 九切片，每个圆角由两段三次贝塞尔曲线绘制。强制颜色模式改用系统边框和焦点色。

[入口](../web/src/main.jsx)并行加载应用模块及两种字重，资源齐备后才挂载 React、读取管理员会话。等待时用系统字体显示进度。资源失败、启动超过 30 秒或遇到未处理的 React 渲染错误时，页面显示手动重载入口，不自动重试。若入口脚本本身未能执行，[HTML](../web/index.html) 中的双语重载链接仍可用。

[Maple Mono 字体来源及校验值](../web/src/styles/web-fonts/provenance.json)记录了上游版本、拉丁和 CJK 来源、合成参数以及随包交付的两个 WOFF2 文件和三份许可。字体通过旧版 [XCSS Web 源码快照](https://github.com/isarmg/xcss/tree/a055fdf5ce4bdf6cb943284813e42ba864c74b9d/web)引入，字体字节与 SIL OFL 1.1 许可保持不变。样式、启动逻辑与轮廓均由管理台单独实现，不再引入旧样式包。
