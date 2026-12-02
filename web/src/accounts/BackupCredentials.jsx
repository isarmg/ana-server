import { navigate, routes } from "../app/navigation.js";
import { useApp } from "../app/runtime.jsx";
import { useMutations } from "../shared/requests.js";
import { validateEmpty } from "../shared/responses.js";
import { Failure } from "../shared/ui.jsx";
import { displayNamePattern } from "./displayName.js";
import { validateUser } from "./models.js";
import { accountPath, accountsPath } from "./requests.js";
import { passwordPattern, usernamePattern } from "../auth/credentials.js";

export function CreateBackupAccount() {
  const mutation = useMutations().action("create");
  return <CredentialsForm mutation={mutation} />;
}

export function ResetBackupPassword({ user, mutation, blocked }) {
  return <CredentialsForm key={user.username} user={user} mutation={mutation} blocked={blocked} />;
}

function CredentialsForm({ user, mutation, blocked = false }) {
  const { t, api, refresh, notify } = useApp();
  const creating = !user;
  const busy = blocked || mutation.busy;

  function submit(event) {
    event.preventDefault();
    if (busy) return;

    const form = event.currentTarget;
    const fields = new FormData(form);
    const body = { username: fields.get("username"), password: fields.get("password") };
    if (creating) body.display_name = fields.get("display_name");
    const path = creating ? accountsPath : `${accountPath(user.id)}/password`;
    const method = creating ? "POST" : "PUT";
    const validate = creating ? validateUser : validateEmpty;
    mutation.run(
      async signal => validate(await api(path, { method, body, signal })),
      created => {
        if (creating) navigate(routes.details(created.id));
        else form.reset();
        refresh();
        notify(creating ? t("账号已创建", "Account created") : t("密码已保存", "Password saved"));
      },
    );
  }

  return (
    <section className="xcss-content-panel xcss-content-stack">
      <h2>{creating ? t("新建备份账号", "Create backup account") : t("重设账号密码", "Reset account password")}</h2>
      {!creating && (
        <p>{t(
          "重设密码后，设备需重新登录，现有 API 密钥会失效。",
          "Resetting the password signs devices out and revokes existing API keys.",
        )}</p>
      )}
      <form className="xcss-content-stack" onSubmit={submit}>
        <label className="xcss-form-field">
          <span>{t("邮箱", "Email")}</span>
          <input
            className="xcss-input"
            name="username"
            defaultValue={user?.username ?? ""}
            autoComplete="username"
            required
            inputMode="email"
            autoCapitalize="none"
            pattern={usernamePattern}
            title={t("小写邮箱，仅限字母、数字、@ 和点", "Lowercase email using letters, digits, @ and dots only")}
            readOnly={busy}
          />
        </label>
        {creating && (
          <label className="xcss-form-field">
            <span>{t("显示名称", "Display name")}</span>
            <input
              className="xcss-input"
              name="display_name"
              required
              pattern={displayNamePattern}
              title={t("1 至 32 个字符，不计首尾空白，不含控制字符", "1 to 32 characters, excluding surrounding whitespace; no control characters")}
              readOnly={busy}
            />
          </label>
        )}
        <label className="xcss-form-field">
          <span>{t("密码（至少 12 字节）", "Password (at least 12 bytes)")}</span>
          <input
            className="xcss-input"
            type="password"
            name="password"
            autoComplete="new-password"
            required
            pattern={passwordPattern}
            title={t("12 至 1024 个可见 ASCII 字符，不含空白", "12 to 1024 visible ASCII characters with no whitespace")}
            readOnly={busy}
          />
        </label>
        <Failure
          error={mutation.error}
          message={t(
            "未能保存账号，请检查邮箱和密码后重试。",
            "Unable to save the account. Check the email and password and try again.",
          )}
        />
        <button className="xcss-button" type="submit" disabled={busy}>
          {creating ? t("创建账号", "Create account") : t("保存密码", "Save password")}
        </button>
      </form>
    </section>
  );
}
