import { Fragment, useCallback, useRef, useState } from "react";
import { ResetBackupPassword } from "./BackupCredentials.jsx";
import { deviceStatus, timestamp, validateEmpty, validateUser } from "./models.js";
import { useApp } from "./runtime.jsx";
import { Dialog, Failure, useMutation, useResource } from "./ui.jsx";

const GIB = 1_073_741_824;

function quotaBytes(value) {
  const text = value.trim();
  const gib = Number(text);
  const bytes = Math.round(gib * GIB);
  if (!text || !Number.isFinite(gib) || gib < 0 || (gib > 0 && bytes === 0) || !Number.isSafeInteger(bytes)) {
    return null;
  }
  return bytes;
}

function validName(value) {
  const name = value.trim();
  return name.length > 0 && [...name].length <= 32 && !/\p{Cc}/u.test(name);
}

export function UserDetails({ userId }) {
  const { t, revision } = useApp();
  const path = userId ? `/api/v1/admin/users/${encodeURIComponent(userId)}` : null;
  const validate = useCallback(response => validateUser(response, userId), [userId]);
  const { data, error, setData } = useResource(path, validate, revision);

  return (
    <>
      <h1 className="xcss-visually-hidden">{t("备份详细信息", "Backup details")}</h1>
      <Failure
        error={error}
        message={t("备份数据暂不可用，请重试。", "Backup data is temporarily unavailable. Please retry.")}
      />
      {data && <DetailsContent key={data.id} user={data} path={path} setData={setData} />}
    </>
  );
}

function DetailsContent({ user, path, setData }) {
  const { t, locale, api, refresh } = useApp();
  const profile = useMutation();
  const devices = useMutation();
  const credentials = useMutation();
  const busy = profile.busy || devices.busy || credentials.busy;
  const [operation, setOperation] = useState(null);
  const [selectedDeviceId, setSelectedDeviceId] = useState(null);
  const selectedDevice = user.instances.find(device => device.id === selectedDeviceId) ?? user.instances[0];

  function selectOperation(device) {
    devices.clearError();
    setSelectedDeviceId(device.id);
    setOperation({ id: device.id, deleting: device.status === "revoked" });
  }

  function cancelOperation() {
    if (busy) return;
    setOperation(null);
    devices.clearError();
  }

  function confirmOperation() {
    if (!operation || busy) return;
    const { id, deleting } = operation;
    const endpoint = `/api/v1/admin/instances/${encodeURIComponent(id)}${deleting ? "" : "/revoke"}`;
    devices.run(
      async signal => validateEmpty(await api(endpoint, { method: deleting ? "DELETE" : "POST", signal })),
      () => {
        setOperation(null);
        setSelectedDeviceId(null);
        refresh();
      },
    );
  }

  return (
    <div className="xcss-content-stack">
      <ResetBackupPassword user={user} mutation={credentials} blocked={profile.busy || devices.busy} />
      <section className="xcss-content-panel" aria-label={t("备份账号信息", "Backup account information")}>
        <h2>{user.display_name}</h2>
        <dl className="media-detail-list">
          <dt>{t("账号名称", "Account name")}</dt><dd>{user.display_name}</dd>
          <dt>{t("设备 ID", "Device ID")}</dt><dd><code>{selectedDevice?.id ?? "—"}</code></dd>
        </dl>
      </section>
      <section className="xcss-content-panel xcss-content-stack" aria-label={t("备份状态", "Backup status")}>
        <h2>{t("备份状态", "Backup status")}</h2>
        {user.instances.map(device => (
          <Fragment key={device.id}>
            <dl className="media-detail-list">
              <dt>{t("客户端", "Client")}</dt><dd>{device.name}</dd>
              <dt>{t("平台", "Platform")}</dt><dd>{device.platform}</dd>
              <dt>{t("设备状态", "Device status")}</dt><dd>{deviceStatus(device.status, t)}</dd>
              <dt>{t("在线状态", "Online status")}</dt><dd>{device.online ? t("在线", "Online") : t("离线", "Offline")}</dd>
              <dt>{t("最后在线", "Last seen")}</dt><dd>{timestamp(device.last_seen_at, locale, t)}</dd>
            </dl>
            <div className="xcss-actions">
              <a
                className="xcss-button"
                href={`#logs/${encodeURIComponent(user.id)}/${encodeURIComponent(device.id)}`}
                aria-label={`${t("设备日志", "Device logs")}: ${device.name}`}
              >
                {t("设备日志", "Device logs")}
              </a>
              <button className="xcss-button" type="button" disabled={busy} onClick={() => selectOperation(device)}>
                {device.status === "revoked" ? t("删除设备", "Delete device") : t("撤销设备", "Revoke device")}
              </button>
            </div>
          </Fragment>
        ))}
      </section>
      <ProfileForm user={user} path={path} setData={setData} mutation={profile} busy={busy} />
      {operation && (
        <DeviceConfirmation
          deleting={operation.deleting}
          error={devices.error}
          busy={busy}
          onClose={cancelOperation}
          onConfirm={confirmOperation}
        />
      )}
    </div>
  );
}

function ProfileForm({ user, path, setData, mutation, busy }) {
  const { t, api, notify } = useApp();
  const [name, setName] = useState(user.display_name);
  const [storage, setStorage] = useState(user.storage_path);
  const [quota, setQuota] = useState(String(user.quota_bytes / GIB));
  const savedQuota = useRef({ text: quota, bytes: user.quota_bytes });
  const text = quota.trim();
  const bytes = text === savedQuota.current.text ? savedQuota.current.bytes : quotaBytes(text);
  const valid = validName(name) && bytes !== null;

  function submit(event) {
    event.preventDefault();
    if (busy || !valid) return;

    const body = { username: user.username, display_name: name, storage_path: storage, quota_bytes: bytes };
    mutation.run(
      async signal => validateUser(await api(path, { method: "PUT", body, signal }), user.id),
      reply => {
        savedQuota.current = { text, bytes: reply.quota_bytes };
        setData(reply);
        notify(t("账号设置已保存", "Account settings saved"));
      },
    );
  }

  return (
    <section className="media-card xcss-content-panel" aria-label={t("账号设置", "Account settings")}>
      <h2>{t("账号设置", "Account settings")}</h2>
      <form
        aria-label={t("编辑备份账号 ", "Edit backup account ") + user.display_name}
        aria-busy={busy}
        onSubmit={submit}
      >
        <Failure
          error={mutation.error}
          message={t(
            "未能保存备份账号，请检查名称、路径和配额后重试。",
            "Unable to save the backup account. Check the name, path, and quota, then retry.",
          )}
        />
        <label className="xcss-form-field">
          <span>{t("账号名称", "Account name")}</span>
          <input className="xcss-input" name="display_name" value={name} required readOnly={busy} onChange={event => setName(event.target.value)} />
        </label>
        <label className="xcss-form-field">
          <span>{t("存储路径", "Storage path")}</span>
          <input className="xcss-input" name="storage_path" value={storage} required readOnly={busy} onChange={event => setStorage(event.target.value)} />
        </label>
        <label className="xcss-form-field">
          <span>{t("配额（GiB，0 表示不限）", "Quota (GiB; 0 means unlimited)")}</span>
          <input
            className="xcss-input"
            name="quota_gib"
            type="number"
            min="0"
            step="any"
            value={quota}
            required
            readOnly={busy}
            onChange={event => setQuota(event.target.value)}
          />
        </label>
        <div className="xcss-actions">
          <button className="xcss-button" type="submit" disabled={busy || !valid}>
            {mutation.busy ? t("正在保存…", "Saving…") : t("保存设置", "Save settings")}
          </button>
        </div>
      </form>
    </section>
  );
}

function DeviceConfirmation({ deleting, error, busy, onClose, onConfirm }) {
  const { t } = useApp();
  const title = deleting ? t("删除设备", "Delete device") : t("撤销设备", "Revoke device");
  const description = deleting
    ? t("永久删除这台已撤销且没有备份数据的设备记录。", "Permanently delete the record for this revoked device if it has no backup data.")
    : t("该设备的访问令牌和 API 密钥将立即失效。", "This device’s access token and API keys are invalidated immediately.");
  const failure = deleting
    ? t("删除未能确认，请刷新核对设备状态。", "Deletion could not be confirmed. Refresh and check the device status.")
    : t(
      "撤销未能确认，可重试同一操作或刷新核对状态；重试不会永久删除设备。",
      "Revocation could not be confirmed. Retry this action or refresh and check the device status.",
    );

  return (
    <Dialog title={title} onClose={onClose}>
      <p>{description}</p>
      <Failure error={error} message={failure} />
      <div className="xcss-actions">
        <button className="xcss-button" type="button" data-xcss-initial-focus disabled={busy} onClick={onClose}>
          {t("取消", "Cancel")}
        </button>
        <button className="xcss-button xcss-danger" type="button" disabled={busy} onClick={onConfirm}>
          {busy ? t("正在处理…", "Working…") : t("确认", "Confirm")}
        </button>
      </div>
    </Dialog>
  );
}
