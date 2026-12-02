import { useState } from "react";
import { useApp } from "../app/runtime.jsx";
import { Failure } from "../shared/ui.jsx";
import { validateUser } from "./models.js";
import {
  describeProfile, discardProfileConflicts, editProfileField, emptyProfileDraft, savedProfileDraft,
} from "./profileDraft.js";

export function ProfileForm({ user, path, setData, mutation, busy }) {
  const { t, api, notify, refresh } = useApp();
  const [draft, setDraft] = useState(emptyProfileDraft);
  const profile = describeProfile(user, draft);
  const { values, conflicts, payload } = profile;
  const { display_name: name, storage_path: storage, quota_bytes: quota } = values;
  const labels = {
    display_name: t("账号名称", "Account name"),
    storage_path: t("存储路径", "Storage path"),
    quota_bytes: t("配额（GiB，0 表示不限）", "Quota (GiB; 0 means unlimited)"),
  };

  function edit(field, value) {
    mutation.clearError();
    setDraft(previous => editProfileField(previous, profile, field, value));
  }

  function useCurrentValues() {
    mutation.clearError();
    setDraft(previous => discardProfileConflicts(previous, conflicts));
  }

  function submit(event) {
    event.preventDefault();
    if (busy || !payload) return;

    mutation.run(
      async signal => {
        try {
          return validateUser(await api(path, { method: "PUT", body: payload, signal }), user.id);
        } catch (error) {
          if (error.code === "admin.profile_changed") refresh();
          throw error;
        }
      },
      reply => {
        setDraft(savedProfileDraft(profile, reply));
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
          <button className="xcss-button" type="submit" disabled={busy || !payload}>
            {mutation.busy ? t("正在保存…", "Saving…") : t("保存设置", "Save settings")}
          </button>
        </div>
      </form>
    </section>
  );
}
