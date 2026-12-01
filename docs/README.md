# ana-server 文档

ana-server 接收 ana 手机客户端的照片和视频，并提供浏览器管理页面。按下面的顺序完成安装、创建备份账号和一次测试上传。

## 开始使用

1. [安装与首次运行](server-release-readme.md)：检查归档、用包内工具安装并手动启动。
2. [管理备份账号](usage.md)：开通账号、连接手机、调整配额与查看日志。
3. [配置参考](configuration.md)：环境变量、存储路径、权限与凭据。
4. [日常运维](operations.md)：服务状态、容量、离线诊断与故障定位。

## 开发与参考

- [开发与构建](development.md)：工具链、源码构建、测试和归档验证。
- [服务命令](cli.md)、[运行与管理 API 参考](runtime-reference.md)。
- [图库 API](gallery-api.md)、[接口消费者](interface-consumers.md)。
- [架构](architecture.md)、[功能设计参考](feature-inventory-and-tradeoffs.md)、[仓库职责](repository-boundary.md)。
- [账号设置](account-settings.md)、[公共支撑](common-support.md)、[安全审查](unsafe-audit.md)。
- [当前 2.0.1 发行说明](releases/2.0.1.md)

新安装的数据库身份为 `ana-server/v1`，结构修订为 2。旧库不能原地使用，见[切换说明](server-release-readme.md#从结构修订-1-切换)。

- [管理后台维护说明](admin-web.md)涵盖 React 构建、浏览器验收和 Axum 内嵌资源。
