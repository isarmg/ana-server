import { navigate, routes } from "../app/navigation.js";
import { useApp } from "../app/runtime.jsx";
import { Failure, Pagination } from "../shared/ui.jsx";
import { DateRange } from "./DateRange.jsx";
import { useLogView } from "./useLogView.js";

const actions = {
  "account.create": ["创建账号", "Create account"],
  "account.password.set": ["重设密码", "Reset password"],
  "account.login": ["设备登录", "Device sign-in"],
  "device.instance.delete": ["删除设备", "Delete device"],
  "device.instance.revoke": ["撤销设备", "Revoke device"],
  "upload.commit": ["完成上传", "Complete upload"],
  "upload.superseded": ["上传已被替代", "Upload superseded"],
  "asset.update": ["更新媒体", "Update media"],
  "asset.trash": ["移入回收站", "Move to trash"],
  "asset.restore": ["恢复媒体", "Restore media"],
  "asset.delete": ["删除媒体", "Delete media"],
  "album.sync": ["同步相册", "Sync album"],
  "tag.create": ["创建标签", "Create tag"],
  "tag.assets.set": ["设置媒体标签", "Set media tags"],
  "tag.asset.add": ["添加媒体标签", "Add media tag"],
  "tag.asset.remove": ["移除媒体标签", "Remove media tag"],
  "resource.deduplicate": ["复用已有文件", "Reuse existing file"],
  "api_key.create": ["创建 API 密钥", "Create API key"],
  "api_key.revoke": ["撤销 API 密钥", "Revoke API key"],
};

export function Logs({ userId = null, deviceId = null }) {
  return <LogScope key={JSON.stringify([userId, deviceId])} userId={userId} deviceId={deviceId} />;
}

function LogScope({ userId, deviceId }) {
  const { t } = useApp();
  const { scoped, instance, userError, page, error, visibleRange, cursor, reload, applyRange, move } = useLogView(userId, deviceId);

  return (
    <section className="stack" aria-label={t("备份日志", "Backup logs")}>
      <h1>{t("备份日志", "Backup logs")}</h1>
      <div className="panel">
        <p>{t("设备：", "Device: ")}{instance?.name ?? (scoped
          ? t("未选择设备", "No device selected")
          : t("全部设备", "All devices"))}</p>
        <DateRange id="media-log-date" value={visibleRange}
          label={t("日志日期范围（UTC）", "Log date range (UTC)")}
          submitLabel={t("刷新日志", "Refresh logs")} onApply={applyRange}>
          {scoped && (
            <button type="button" onClick={() => navigate(routes.logs())}>
              {t("全部设备", "All devices")}
            </button>
          )}
        </DateRange>
      </div>
      {userError && <Failure error={userError} />}
      {error && (
        <Failure error={error} message={t("日志暂不可用，请重试。", "Logs are temporarily unavailable. Please retry.")}
          onRetry={reload} />
      )}
      {page && !error && (
        <section className="records" tabIndex={0} aria-label={t("日志明细", "Log details")}>
          <table aria-label={t("备份日志记录", "Backup log records")}>
            <thead>
              <tr>
                <th scope="col">{t("时间（UTC）", "Time (UTC)")}</th>
                <th scope="col">{t("操作", "Action")}</th>
                <th scope="col">{t("对象", "Entity")}</th>
              </tr>
            </thead>
            <tbody>
              {page.logs.map(log => (
                <tr key={log.sequence}>
                  <td><time>{log.occurred_at}</time></td>
                  <td>{Object.hasOwn(actions, log.action) ? t(...actions[log.action])
                    : t("未识别的操作", "Unrecognized action")} <code>{log.action}</code></td>
                  <td>{log.entity_id}</td>
                </tr>
              ))}
            </tbody>
          </table>
          {!page.logs.length && <p>{t("所选日期范围内没有日志。", "No log entries for these dates.")}</p>}
        </section>
      )}
      <Pagination page={page} cursor={cursor} onCursor={move}
        label={t("日志分页", "Log pages")} />
    </section>
  );
}
