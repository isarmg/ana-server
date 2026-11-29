import { useState } from "react";
import { bytes, deviceStatus, timestamp, validateEmpty, validateOverview } from "./models.js";
import { useApp } from "./runtime.jsx";
import { Failure, Pagination, useMutation, useResource } from "./ui.jsx";

function Statistics({ overview, t }) {
  const quota = bytes(overview.quota_bytes) + (overview.unlimited_users > 0 ? t(" + 不限", " + Unlimited") : "");
  const metrics = [
    [t("总数", "Total"), `${overview.total_users} / ${overview.online_users}`],
    [t("媒体已用", "Media storage used"), bytes(overview.used_bytes)],
    [t("上传预留空间", "Reserved upload space"), bytes(overview.pending_bytes)],
    [t("已分配配额", "Allocated quota"), quota],
  ];
  return (
    <section className="xcss-content-stack">
      <div className="xcss-table-scroll">
        <table className="xcss-table xcss-statistics-table" aria-label={t("账号统计", "Account statistics")}>
          <thead>
            <tr>
              <th scope="col">{t("统计项", "Metric")}</th>
              <th scope="col">{t("总数 / 在线", "Total / online")}</th>
            </tr>
          </thead>
          <tbody>
            {metrics.map(([label, value]) => (
              <tr key={label}>
                <th scope="row">{label}</th>
                <td>{value}</td>
              </tr>
            ))}
          </tbody>
        </table>
      </div>
    </section>
  );
}

export function Overview() {
  const { t, locale, api, revision, refresh } = useApp();
  const [pageSelection, setPageSelection] = useState(null);
  const [confirmation, setConfirmation] = useState(null);
  const cursor = pageSelection && pageSelection.revision === revision ? pageSelection.cursor : null;
  const path = cursor === null ? "/api/v1/admin/overview" : `/api/v1/admin/overview?cursor=${encodeURIComponent(cursor)}`;
  const { data, error } = useResource(path, validateOverview, revision);
  const { busy, error: actionError, clearError, run } = useMutation();

  function selectPage(nextCursor) {
    setConfirmation(null);
    clearError();
    setPageSelection({ cursor: nextCursor, revision });
  }

  function selectDevice(device) {
    clearError();
    setConfirmation(device ? { id: device.id, permanent: device.status === "revoked" } : null);
  }

  function confirmDevice() {
    const { id, permanent } = confirmation;
    const endpoint = `/api/v1/admin/instances/${encodeURIComponent(id)}${permanent ? "" : "/revoke"}`;
    run(
      async signal => validateEmpty(await api(endpoint, { method: permanent ? "DELETE" : "POST", signal })),
      () => {
        setConfirmation(null);
        refresh();
      },
    );
  }

  const columns = [
    t("账号", "Account"),
    t("设备状态", "Device status"),
    t("在线状态", "Online status"),
    t("操作系统/架构", "Operating system / architecture"),
    t("最后在线", "Last seen"),
    t("已用容量 / 配额", "Used / quota"),
    t("操作", "Actions"),
  ];
  return (
    <>
      <h1 className="xcss-visually-hidden">{t("备份账号列表", "Backup account list")}</h1>
      <Failure
        error={error}
        message={t("备份数据暂不可用，请重试。", "Backup data is temporarily unavailable. Please retry.")}
      />
      <Failure
        error={actionError}
        message={t(
          "操作未能确认，请刷新账号列表核对。",
          "The operation could not be confirmed. Refresh and check the account list.",
        )}
      />
      {data && (
        <div className="media-sections">
          <Statistics overview={data} t={t} />
          <section className="xcss-content-stack" aria-label={t("账号", "Accounts")}>
            <div className="xcss-table-scroll">
              <table className="xcss-table" aria-label={t("账号列表", "Account list")}>
                <thead>
                  <tr>{columns.map(label => <th scope="col" key={label}>{label}</th>)}</tr>
                </thead>
                <tbody>
                  {data.users.map(user => {
                    const device = user.instances[0];
                    const confirming = device && confirmation?.id === device.id;
                    const quota = user.quota_bytes === 0 ? t("不限", "Unlimited") : bytes(user.quota_bytes);
                    return (
                      <tr key={user.id}>
                        <th scope="row">
                          <a className="ana-account-link" href={`#details/${encodeURIComponent(user.id)}`}>{user.display_name}</a>
                        </th>
                        <td>{deviceStatus(device?.status, t)}</td>
                        <td>{device?.online ? t("在线", "Online") : t("离线", "Offline")}</td>
                        <td>{device?.platform ?? "—"}</td>
                        <td>{timestamp(device?.last_seen_at ?? "—", locale, t)}</td>
                        <td>{bytes(user.used_bytes)} / {quota}</td>
                        <td>
                          <div className="xcss-actions">
                            {confirming ? (
                              <>
                                <button type="button" className="xcss-button" disabled={busy} onClick={() => selectDevice(null)}>
                                  {t("取消", "Cancel")}
                                </button>
                                <button type="button" className="xcss-button xcss-danger" disabled={busy} onClick={confirmDevice}>
                                  {confirmation.permanent ? t("确认删除", "Confirm delete") : t("确认撤销", "Confirm revoke")}
                                </button>
                              </>
                            ) : device && (
                              <button type="button" className="xcss-button" disabled={busy} onClick={() => selectDevice(device)}>
                                {device.status === "revoked" ? t("删除", "Delete") : t("撤销", "Revoke")}
                              </button>
                            )}
                          </div>
                        </td>
                      </tr>
                    );
                  })}
                </tbody>
              </table>
            </div>
          </section>
        </div>
      )}
      <Pagination
        page={data}
        cursor={cursor}
        onCursor={selectPage}
        onFirst={() => selectPage(null)}
        label={t("账号分页", "Account pages")}
      />
    </>
  );
}
