import { Fragment, useCallback, useState } from "react";
import { ResetBackupPassword } from "./BackupCredentials.jsx";
import { deviceAction, requestDeviceAction } from "./deviceActions.js";
import { deviceStatus, timestamp, validateUser } from "./models.js";
import { useApp } from "../app/runtime.jsx";
import { Dialog, Failure, useMutation, useResource } from "../shared/ui.jsx";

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
    setOperation(deviceAction(device));
  }

  function cancelOperation() {
    if (busy) return;
    setOperation(null);
    devices.clearError();
  }

  function confirmOperation() {
    if (!operation || busy) return;
    devices.run(
      signal => requestDeviceAction(api, operation, signal),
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
  const { t, api, notify, refresh } = useApp();
  const [draft, setDraft] = useState({});
  const [quotaDisplay, setQuotaDisplay] = useState(null);
  const basis = {
    username: user.username,
    display_name: user.display_name,
    storage_path: user.storage_path,
    quota_bytes: user.quota_bytes,
  };
  const currentText = {
    display_name: basis.display_name,
    storage_path: basis.storage_path,
    quota_bytes: quotaDisplay?.bytes === basis.quota_bytes
      ? quotaDisplay.text : String(basis.quota_bytes / GIB),
  };
  const labels = {
    display_name: t("账号名称", "Account name"),
    storage_path: t("存储路径", "Storage path"),
    quota_bytes: t("配额（GiB，0 表示不限）", "Quota (GiB; 0 means unlimited)"),
  };
  const name = draft.display_name?.value ?? currentText.display_name;
  const storage = draft.storage_path?.value ?? currentText.storage_path;
  const quota = draft.quota_bytes?.value ?? currentText.quota_bytes;
  const bytes = draft.quota_bytes ? quotaBytes(quota) : basis.quota_bytes;
  const conflicts = Object.entries(draft)
    .filter(([key, edit]) => basis[key] !== edit.basis &&
      basis[key] !== (key === "quota_bytes" ? quotaBytes(edit.value) : edit.value.trim()))
    .map(([key]) => key);
  const valid = validName(name) && bytes !== null;

  function edit(field, value) {
    mutation.clearError();
    setDraft(previous => {
      const next = { ...previous };
      if (value === currentText[field]) delete next[field];
      else next[field] = { value, basis: previous[field]?.basis ?? basis[field] };
      return next;
    });
  }

  function useCurrentValues() {
    mutation.clearError();
    setDraft(previous => Object.fromEntries(
      Object.entries(previous).filter(([key]) => !conflicts.includes(key)),
    ));
  }

  function submit(event) {
    event.preventDefault();
    if (busy || !valid || conflicts.length) return;

    const body = { username: basis.username, display_name: name, storage_path: storage, quota_bytes: bytes, basis };
    mutation.run(
      async signal => {
        try {
          return validateUser(await api(path, { method: "PUT", body, signal }), user.id);
        } catch (error) {
          if (error.code === "admin.profile_changed") refresh();
          throw error;
        }
      },
      reply => {
        setQuotaDisplay(reply.quota_bytes === bytes ? { text: quota, bytes } : null);
        setDraft({});
        setData(reply);
        notify(t("账号设置已保存", "Account settings saved"));
      },
    );
  }

  return (
    <section className="xcss-content-panel" aria-label={t("账号设置", "Account settings")}>
      <h2>{t("账号设置", "Account settings")}</h2>
      <form
        aria-label={t("编辑备份账号 ", "Edit backup account ") + user.display_name}
        aria-busy={busy}
        onSubmit={submit}
      >
        {conflicts.length ? (
          <div className="xcss-error" role="alert">
            <p>{t("以下字段已在服务器上更改，请先采用服务器当前值，再重新编辑。", "These fields changed on the server. Use the current values before editing them again.")}</p>
            <p>{conflicts.map(key => labels[key]).join(t("、", ", "))}</p>
            <button className="xcss-button" type="button" disabled={busy} onClick={useCurrentValues}>
              {t("使用服务器当前值", "Use current values")}
            </button>
          </div>
        ) : (
          <Failure error={mutation.error} message={mutation.error?.code === "admin.profile_changed"
            ? t("账号设置已在服务器上更改。请核对刷新后的设置，再重新保存。", "Account settings changed on the server. Review the refreshed values before saving again.")
            : mutation.error?.code === "admin.storage_in_use"
              ? t("此账号已有备份数据或尚未完成的上传，不能更改存储路径。恢复原路径后可保存其他设置。",
                "This account has backup data or an unfinished upload. Restore the original storage path to save other settings.")
              : t("未能保存备份账号，请检查名称、路径和配额后重试。",
                "Unable to save the backup account. Check the name, path, and quota, then retry.")} />
        )}
        <label className="xcss-form-field">
          <span>{labels.display_name}</span>
          <input className="xcss-input" name="display_name" value={name} required readOnly={busy} onChange={event => edit("display_name", event.target.value)} />
        </label>
        <label className="xcss-form-field">
          <span>{labels.storage_path}</span>
          <input className="xcss-input" name="storage_path" value={storage} required readOnly={busy} onChange={event => edit("storage_path", event.target.value)} />
        </label>
        <label className="xcss-form-field">
          <span>{labels.quota_bytes}</span>
          <input
            className="xcss-input"
            name="quota_gib"
            type="number"
            min="0"
            step="any"
            value={quota}
            required
            readOnly={busy}
            onChange={event => edit("quota_bytes", event.target.value)}
          />
        </label>
        <div className="xcss-actions">
          <button className="xcss-button" type="submit" disabled={busy || !valid || conflicts.length > 0}>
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
