# Rust unsafe 审查

本页记录当前服务端和离线安装器的 Rust `unsafe` 边界。

## 结论与约束

协议包禁止 `unsafe`。服务端和安装器默认拒绝 `unsafe`，仅在现有的底层平台代码中保留明确标注的例外，包括 SQLite 原生限制和防御模式，以及 SQLite 只读快照使用的 Linux 文件锁。相关模块保留调用条件和安全说明，业务代码通过安全接口调用。 [服务端 SQLite](../crates/server/src/platform/sqlite) · [安装器 SQLite](../tools/install/src/support/sqlite)

## 工程证据

服务端与安装器在 Linux x86_64 GNU 上运行格式、Clippy 和测试检查。安装候选包还在同一平台上通过实际 systemd 生命周期验收。

媒体文件通过 `rustix` 的根目录描述符和 `openat2` 检查路径范围、符号链接、文件类型和身份。发行校验检查文件模式、属主、inode、大小与链接数量。
