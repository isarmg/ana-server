import { useApp } from "../app/runtime.jsx";
import { Failure, useMutation } from "../shared/ui.jsx";
import { validateEmpty } from "../shared/responses.js";
import { validateUser } from "./models.js";
import { passwordPattern, usernamePattern } from "../auth/credentials.js";

// Match the server's trimmed Unicode code-point limit, not HTML's UTF-16 maxlength.
const displayNameEdge = String.raw`[^\p{White_Space}\p{Cc}]`;
const displayNamePattern = String.raw`\p{White_Space}*${displayNameEdge}(?:\P{Cc}{0,30}${displayNameEdge})?\p{White_Space}*`;

export function CreateBackupAccount() {
  const mutation = useMutation();
  return <CredentialsForm mutation={mutation} />;
}

export function ResetBackupPassword({ user, mutation, blocked }) {
  return <CredentialsForm key={user.username} user={user} mutation={mutation} blocked={blocked} />;
}

function CredentialsForm({ user, mutation, blocked = false }) {
  const { t, api, refresh, navigate, notify } = useApp();
  const creating = !user;
  const busy = blocked || mutation.busy;

  function submit(event) {
    event.preventDefault();
    if (busy) return;

    const form = event.currentTarget;
    const fields = new FormData(form);
    const username = fields.get("username");
    const password = fields.get("password");
    if (creating) {
      const body = { username, password, display_name: fields.get("display_name") };
      mutation.run(
        async signal => validateUser(await api("/api/v1/admin/users", { method: "POST", body, signal })),
        created => {
          navigate(`details/${encodeURIComponent(created.id)}`);
          refresh();
          notify(t("账号已创建", "Account created"));
        },
      );
    } else {
      const path = `/api/v1/admin/users/${encodeURIComponent(user.id)}/password`;
      mutation.run(
        async signal => validateEmpty(await api(path, { method: "PUT", body: { username, password }, signal })),
        () => {
          form.reset();
          refresh();
          notify(t("密码已保存", "Password saved"));
        },
      );
    }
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
