import { useState } from "react";
import { bytes, timestamp, validateOverview } from "./models.js";
import { routes } from "../app/navigation.js";
import { useApp } from "../app/runtime.jsx";
import { useResource } from "../shared/requests.js";
import { Failure, Pagination } from "../shared/ui.jsx";

function Statistics({ overview, t }) {
  const quota = bytes(overview.quota_bytes) + (overview.unlimited_users > 0 ? t(" + 不限", " + Unlimited") : "");
  const metrics = [
    [t("账号总数 / 在线", "Accounts / online"), `${overview.total_users} / ${overview.online_users}`],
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
  const { t, locale, revision } = useApp();
  const [pageSelection, setPageSelection] = useState(null);
  const cursor = pageSelection && pageSelection.revision === revision ? pageSelection.cursor : null;
  const path = cursor === null ? "/api/v1/admin/overview" : `/api/v1/admin/overview?cursor=${encodeURIComponent(cursor)}`;
  const { data, error } = useResource(path, validateOverview);
  const columns = [
    t("账号", "Account"),
    t("在线设备 / 总数", "Online devices / total"),
    t("最后在线", "Last seen"),
    t("已用容量 / 配额", "Used / quota"),
  ];
  return (
    <>
      <h1 className="xcss-visually-hidden">{t("备份账号列表", "Backup account list")}</h1>
      <Failure
        error={error}
        message={t("备份数据暂不可用，请重试。", "Backup data is temporarily unavailable. Please retry.")}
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
                    const quota = user.quota_bytes === 0 ? t("不限", "Unlimited") : bytes(user.quota_bytes);
                    return (
                      <tr key={user.id}>
                        <th scope="row">
                          <a className="ana-account-link" href={`#${routes.details(user.id)}`}>{user.display_name}</a>
                        </th>
                        <td>{user.online_device_count} / {user.device_count}</td>
                        <td>{timestamp(user.last_seen_at, locale, t)}</td>
                        <td>{bytes(user.used_bytes)} / {quota}</td>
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
        onCursor={nextCursor => setPageSelection({ cursor: nextCursor, revision })}
        label={t("账号分页", "Account pages")}
      />
    </>
  );
}
