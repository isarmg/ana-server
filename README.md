# ana-server

ana-server 在 Linux x86_64 GNU 上为 [Ana 客户端](https://github.com/isarmg/ana)提供照片和视频备份。管理员创建备份账号。同一账号可在多台设备登录，共用一个图库和配额。

从 [GitHub Releases](https://github.com/isarmg/ana-server/releases) 下载归档和 SHA-256 清单。使用包内工具创建服务账号、数据库和管理员，准备好 HTTPS 反向代理或 WireGuard 后启动服务。 [安装与首次运行](docs/server-release-readme.md)

程序入口为 `ana-server --root /opt/isarmg/ana-server`。管理员浏览器使用 `/admin/`，手机使用同一入口的根地址。配置、运维和开发命令见 [文档](docs/README.md)。

项目采用 [Apache License 2.0](LICENSE)。
