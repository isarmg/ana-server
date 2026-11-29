# 服务端基础库来源

Rust 基础库、数据库定义、契约夹具和测试导入自 XCSS。导入提交记录在 [IMPORT_REVISION](IMPORT_REVISION)，原 Apache-2.0 许可证随源码保留。

ana-server 直接编译本目录源码，并通过本目录的 Web 资源模块内嵌 `web/dist` 中的 Vite 产物。
