import { ResetBackupPassword } from "./BackupCredentials.jsx";
import { useDeviceAction } from "./deviceActions.js";
import { deviceStatus, timestamp } from "./models.js";
import { ProfileForm } from "./ProfileForm.jsx";
import { useAccount } from "./requests.js";
import { routes } from "../app/navigation.js";
import { useApp } from "../app/runtime.jsx";
import { useMutations } from "../shared/requests.js";
import { Dialog, Failure } from "../shared/ui.jsx";

export function UserDetails({ userId }) {
  const { t, refresh } = useApp();
  const { path, lastData, error, setData } = useAccount(userId);

  return (
    <>
      <h1>{t("备份详细信息", "Backup details")}</h1>
      <Failure
        error={error}
        message={t("备份数据暂不可用，请重试。", "Backup data is temporarily unavailable. Please retry.")}
        onRetry={refresh}
      />
      {lastData && <DetailsContent key={lastData.id} user={lastData} path={path} setData={setData} hidden={!!error} />}
    </>
  );
}

function DetailsContent({ user, path, setData, hidden }) {
  const { t, locale } = useApp();
  const mutations = useMutations();
  const { busy } = mutations;
  const profile = mutations.action("profile");
  const credentials = mutations.action("credentials");
  const devices = useDeviceAction(mutations.action("device"));

  return (
    <div className="profile" hidden={hidden}>
      <section className="panel identity" aria-label={t("备份账号信息", "Backup account information")}>
        <span>{t("账号名称", "Account name")}</span>
        <h2>{user.display_name}</h2>
      </section>
      <section className="panel devices" aria-label={t("备份状态", "Backup status")}>
        <h2>{t("备份状态", "Backup status")}</h2>
        {!user.instances.length && <p>{t("尚未连接设备。", "No devices connected yet.")}</p>}
        {user.instances.map(device => (
          <section className="stack" key={device.id} aria-label={device.name}>
            <dl>
              <dt>{t("客户端", "Client")}</dt><dd>{device.name}</dd>
              <dt>{t("设备 ID", "Device ID")}</dt><dd><code>{device.id}</code></dd>
              <dt>{t("平台", "Platform")}</dt><dd>{device.platform}</dd>
              <dt>{t("设备状态", "Device status")}</dt><dd>{deviceStatus(device.status, t)}</dd>
              <dt>{t("在线状态", "Online status")}</dt><dd className={device.online ? "online" : undefined}>{device.online ? t("在线", "Online") : t("离线", "Offline")}</dd>
              <dt>{t("最后在线", "Last seen")}</dt><dd>{timestamp(device.last_seen_at, locale, t)}</dd>
            </dl>
            <div className="actions">
              <a
                className="device-log"
                href={`#${routes.logs(user.id, device.id)}`}
                aria-label={`${t("设备日志", "Device logs")}: ${device.name}`}
              >
                {t("设备日志", "Device logs")}
              </a>
              <button type="button" className="destructive" disabled={busy} onClick={() => devices.selectDevice(device)}>
                {device.status === "revoked" ? t("删除设备", "Delete device") : t("撤销设备", "Revoke device")}
              </button>
            </div>
          </section>
        ))}
      </section>
      <ProfileForm user={user} path={path} setData={setData} mutation={profile} busy={busy} />
      <ResetBackupPassword user={user} mutation={credentials} blocked={busy} />
      {devices.operation && !hidden && (
        <DeviceConfirmation
          name={devices.operation.name}
          deleting={devices.operation.deleting}
          error={devices.error}
          busy={busy}
          onClose={() => { if (!busy) devices.selectDevice(null); }}
          onConfirm={devices.confirmDevice}
        />
      )}
    </div>
  );
}

function DeviceConfirmation({ name, deleting, error, busy, onClose, onConfirm }) {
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
      <p>{t("设备：", "Device: ")}{name}</p>
      <p>{description}</p>
      <Failure error={error} message={failure} />
      <div className="actions">
        <button type="button" data-initial-focus disabled={busy} onClick={onClose}>
          {t("取消", "Cancel")}
        </button>
        <button className="destructive" type="button" disabled={busy} onClick={onConfirm}>
          {busy ? t("正在处理…", "Working…") : t("确认", "Confirm")}
        </button>
      </div>
    </Dialog>
  );
}
