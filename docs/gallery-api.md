# 图库查询、快照与媒体读取

`/v1` 图库接口提供时间线、分页快照、同步事件、资源读取和派生预览。
全部接口经过设备/API key 鉴权，并以实际 account_id 限定查询；管理员会话不是媒体访问凭据。

## 全库时间线

`GET /v1/timeline` 接受 cursor、limit、trashed、favorite、archived、album_id、tag_id，以及以下筛选参数：

| 参数 | 语义 |
|---|---|
| media_kind | photo、video、other；省略表示全部 |
| from_ms | source_created_at_ms >= 此毫秒时间戳 |
| to_ms | source_created_at_ms < 此毫秒时间戳；同时传起止时必须 from_ms < to_ms |
| device_id | 限定当前账户的某台来源设备；其他账户设备不返回数据 |
| capture_month | 按拍摄日期的 UTC 月份筛选，取值 1–12 |
| capture_before_ms | 拍摄时间必须早于此 Unix 毫秒时间戳。回忆录将此设为 UTC 年初，与 capture_month 一起查询往年本月 |
| has_location | 按是否带有有效拍摄坐标筛选。有效位置需要同一非缩略图资源的 `metadata.capture_latitude` 和 `metadata.capture_longitude` 都是范围内的数字 |

筛选在 SQL 中执行，使用现有时间 + UUID 游标、默认 100、最大 250。客户端改变任何筛选必须重置游标。
资产、资源、标签在同一读事务中批量查询；单页为一次 ID 查询和三次批量摘要查询，消除逐资产查询。
`GET /v1/devices` 返回当前账户的 `{device_id,name,platform}` 数组。

## 重复项分组

`GET /v1/duplicates` 按当前账户内的相同内容分组，仅统计未在回收站中的 primary 资源。
同一资产的多个 primary 资源指向同一内容时，组内该资产只出现一次；至少两个不同资产才形成分组。
分组、成员和摘要在同一读事务中读取。分组按资产数降序、blob 创建时间及 UUID 排序，
成员按资产创建时间及 UUID 排序；limit 限制分组数，默认 50、最大 200。

## 首次缓存与增量

1. 请求 `GET /v1/sync/head`，保存 `{sequence,snapshot_protocol:"watermark-before-uuid-walk-v1"}`。
2. 以该 sequence 创建空缓存；请求 `GET /v1/library/snapshot?limit=100`，随后按 next_cursor（UUID）继续。
3. 快照按 UUID 升序，包含普通资产和回收站；每一页 items 与 next_cursor 在客户端同事务保存。
4. 最后一页 next_cursor=null 后，请求 `GET /v1/sync?after=<第1步sequence>&include_assets=true`。
5. `assets` 包含每个不同资产事件 ID 的当前摘要，键为标准小写 UUID。永久删除或无摘要的资产对应 `null`。事件和摘要取自同一账户的 SQLite 读事务；一个摘要可以覆盖多个历史事件。每页最多 64 个事件，并受摘要字节上限约束。使用 `has_more` 和 `next_sequence` 请求下一页。
6. 客户端在同一事务里更新或删除资产、使分页成员缓存失效并推进 `next_sequence`。空页保留原序号。仅消费事件的工具可以省略 `include_assets`，响应不含 `assets`。

快照不是跨请求持有的 SQLite 长事务。水位必须在 UUID 遍历之前捕获：遍历期间插入到游标之前的资产、
已经读过资产的更新、永久删除都由随后重放的事件补齐。同步游标只能在对应事件成功应用后推进。
批量替换标签成员时，对移除及新增的资产生成 asset upsert 事件；相册变动使查询页成员缓存失效。

## 每个文件的标签上限

每个资产最多关联 16 个不同标签。`POST /v1/tags/{tag_id}/assets/{asset_id}` 追加单个关联；
`PUT /v1/tags/{tag_id}/assets` 替换该标签的资产集合，不是替换某个资产的全部标签。
两者均在同一写事务中检查上限并修改关联。新增第 17 个标签返回 HTTP 400，错误字段为
`code: "bad_request"`、`message: "asset cannot have more than 16 tags"`、`retryable: false`。
批量请求中任一新增关联超限时，整个请求回滚，旧成员、其他新增成员、同步事件与审计记录均不改变。

重复的资产 ID 或已有关联不会重复计数。重复追加、移除不存在的关联或将成员替换为相同集合均返回 204，保留审计但不推进同步水位。
历史超限数据不自动清理；读取、保留已有关联和删除关联仍可使用，但不能再增加新标签，直到数量降至 16 以下。

## 资源内容与视频

资源摘要始终包含 `content_blake3`，由 64 个小写 ASCII 十六进制字符组成。

`GET /v1/resources/{id}/content` 和 HEAD 返回 ETag（内容 BLAKE3）、Accept-Ranges: bytes。

- 单段显式、开放尾部、后缀 Range 返回 206、Content-Range 和准确 Content-Length。
- 无效或不可满足的范围（包括多段）返回 416 和 `Content-Range: bytes */<size>`。
- 匹配 If-None-Match 返回 304；If-Range 不匹配时忽略 Range 并返回完整 200。
- 内容从安全打开的 blob 流式 seek/take；原件长度须与记录一致。编码仍为 plain-v1。
- 客户端播放器在每次分段请求中鉴权，请求限定在所选 HTTP 或 HTTPS 来源，拒绝重定向，关闭时取消加载。

## 派生预览

`GET /v1/resources/{id}/preview` 对支持的图片生成最长边 1600 像素 JPEG（质量 85），应用原方向。
JPEG/PNG/WebP/TIFF/GIF 由固定版本图像库解码；视频或不支持的格式/尺寸返回 415，客户端可回退原件。
派生图不是备份资源，不新增/替换 resources 或 blobs 记录；删除派生缓存不会影响恢复。

服务端生成并发 2、解码分配预算 256 MiB、单边最大 20000、派生内存缓存 64 MiB。
缓存键包含账户、内容哈希和派生版本；先鉴权再读缓存。返回私有缓存策略与独立 ETag，支持 If-None-Match。
原始资源的 MIME、内容哈希和字节不因生成预览改变。

## 验证

真实 SQLite/HTTP 集成测试覆盖全库筛选、批量摘要与单项详情一致、分页快照、快照期间插入、
水位后事件、标签旧成员失效、设备隔离、跨账户内容/预览拒绝、HEAD、三种 Range、416、
条件请求、预览尺寸与原件不变、视频预览 415；移动播放/编码兼容性还需手机验收。

## 移动上传与标签约束

`POST /v1/tags` 按账户与精确名称幂等：首次返回 201，同名重试或并发创建返回 200 和原标签身份；不重复写创建事件。名称比较区分大小写。

移动宿主使用 16 MiB 分块，服务端 `max_part_bytes` 必须在 16–64 MiB 范围内；配置文件、环境与命令行每层均严格验证，范围外明确拒绝启动，不静默忽略。上传 manifest 单独允许最多 1 MiB JSON、4096 块；metadata 仍为 64 KiB，普通 JSON 仍为 256 KiB，每块仍受 `max_part_bytes` 硬界限保护。超过界限为永久请求错误，客户端不应自动重试，应修正文件或配置。
