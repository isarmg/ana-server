import { useCallback, useEffect, useState } from "react";
import { DateRange } from "./DateRange.jsx";
import { validateLogPage, validateUser } from "./models.js";
import { useApp } from "./runtime.jsx";
import { Failure, Pagination, useResource } from "./ui.jsx";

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

function logPath(range, cursor, instanceId) {
  const query = new URLSearchParams();
  if (range) {
    if (range.start === range.end) query.set("date", range.start);
    else {
      query.set("start_date", range.start);
      query.set("end_date", range.end);
    }
  }
  if (cursor !== null) query.set("cursor", cursor);
  if (instanceId) query.set("instance_id", instanceId);
  return `/api/v1/admin/logs${query.size === 0 ? "" : `?${query}`}`;
}

function pageRange(page) {
  return { start: page.date, end: page.end_date ?? page.date };
}

export function Logs({ userId = null, deviceId = null }) {
  return <LogScope key={JSON.stringify([userId, deviceId])} userId={userId} deviceId={deviceId} />;
}

function LogScope({ userId, deviceId }) {
  const { t, revision, navigate } = useApp();
  const scoped = userId !== null;
  const userPath = userId ? `/api/v1/admin/users/${encodeURIComponent(userId)}` : null;
  const checkUser = useCallback(value => validateUser(value, userId), [userId]);
  const { data: user, error: userError } = useResource(userPath, checkUser, revision);
  const instance = deviceId !== null
    ? user?.instances.find(device => device.id === deviceId)
    : user?.instances[0];

  const [serverRange, setServerRange] = useState(null);
  const [appliedRange, setAppliedRange] = useState(null);
  const [rangeValid, setRangeValid] = useState(false);
  const [selection, setSelection] = useState(null);
  const [attempt, setAttempt] = useState(0);
  const current = selection?.revision === revision ? selection : null;
  const cursor = current?.cursor ?? null;
  const path = scoped && !instance ? null : logPath(appliedRange ?? current?.range, cursor, instance?.id);
  const { data: page, error } = useResource(path, validateLogPage, `${revision}/${attempt}`);

  useEffect(() => {
    if (page) setServerRange(pageRange(page));
  }, [page]);

  function refreshLogs() {
    setSelection(null);
    setAttempt(value => value + 1);
  }

  function applyRange(range) {
    setAppliedRange(range);
    refreshLogs();
  }

  function move(nextCursor) {
    if (nextCursor === null) refreshLogs();
    else if (page) setSelection({ revision, cursor: nextCursor, range: pageRange(page) });
  }

  return (
    <section className="xcss-content-stack" aria-label={t("备份日志", "Backup logs")}>
      <div className="xcss-content-panel xcss-content-stack">
        <p>{t("设备：", "Device: ")}{instance?.name ?? (scoped
          ? t("未选择设备", "No device selected")
          : t("全部设备", "All devices"))}</p>
        <div className="xcss-log-date-controls">
          <label htmlFor="media-log-date-start-year">{t("日志日期范围（UTC）", "Log date range (UTC)")}</label>
          <div className="xcss-actions">
            {scoped && (
              <button className="xcss-button" type="button" onClick={() => navigate("logs")}>
                {t("全部设备", "All devices")}
              </button>
            )}
            <button className="xcss-button" type="button" onClick={refreshLogs} disabled={!rangeValid}>
              {t("刷新日志", "Refresh logs")}
            </button>
          </div>
          <DateRange id="media-log-date" value={appliedRange ?? serverRange}
            onApply={applyRange} onValidityChange={setRangeValid} />
        </div>
      </div>
      {userError && <Failure error={userError} />}
      {error && (
        <Failure error={error} message={t("日志暂不可用，请重试。", "Logs are temporarily unavailable. Please retry.")}
          onRetry={refreshLogs} />
      )}
      {page && !error && (
        <div className="xcss-table-scroll">
          <table className="xcss-table" aria-label={t("备份日志记录", "Backup log records")}>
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
        </div>
      )}
      <Pagination page={page} cursor={cursor} onCursor={move} onFirst={refreshLogs}
        label={t("日志分页", "Log pages")} />
    </section>
  );
}
