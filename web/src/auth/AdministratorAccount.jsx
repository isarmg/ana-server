import { useState } from "react";
import { useApp } from "../app/runtime.jsx";
import { Failure } from "../shared/ui.jsx";
import { validPassword, validUsername } from "./credentials.js";

const updateErrors = new Map([
  ["admin.current_password_invalid", ["当前密码不正确。", "The current password is incorrect."]],
  ["admin.conflict", ["邮箱已被使用。", "This email is already in use."]],
]);
const defaultError = ["账号未能更新，请检查输入并重试。",
  "The account could not be updated. Check the input and retry."];

export function AdministratorAccount() {
  const { t, auth, updateAccount } = useApp();
  const [busy, setBusy] = useState(false);
  const [failure, setFailure] = useState(null);

  async function submit(event) {
    event.preventDefault();
    if (busy) return;
    const form = event.currentTarget;
    const username = form.elements.namedItem("username");
    const current = form.elements.namedItem("current_password");
    const password = form.elements.namedItem("new_password");
    const confirmation = form.elements.namedItem("confirm_password");
    const reject = (field, chinese, english) => {
      setFailure({ message: [chinese, english] });
      field.focus();
    };
    if (!validUsername(username.value)) {
      reject(username, "请输入有效的小写邮箱。", "Enter a valid lowercase email.");
      return;
    }
    if (!validPassword(current.value)) {
      reject(current, "请输入有效的当前密码。", "Enter a valid current password.");
      return;
    }
    if (password.value && !validPassword(password.value)) {
      reject(password, "新密码须为 12 至 1024 个可见 ASCII 字符，不能含空白。",
        "Use 12 to 1024 visible ASCII characters with no whitespace.");
      return;
    }
    if (password.value !== confirmation.value) {
      reject(confirmation, "两次输入的新密码不一致。", "The new passwords do not match.");
      return;
    }
    setBusy(true);
    setFailure(null);
    const body = { username: username.value, current_password: current.value };
    if (password.value) body.new_password = password.value;
    try {
      await updateAccount(body);
    } catch (error) {
      current.value = "";
      password.value = "";
      confirmation.value = "";
      setFailure({ error, message: updateErrors.get(error.code) ?? defaultError });
      (error.code === "admin.conflict" ? username : current).focus();
    } finally {
      setBusy(false);
    }
  }

  const title = t("账号设置", "Account settings");
  return <section className="xcss-content-panel xcss-content-stack" aria-label={title}>
    <h1 className="xcss-visually-hidden">{title}</h1>
    <form className="xcss-content-stack" aria-busy={busy} onSubmit={submit} onInput={() => setFailure(null)} noValidate>
      <label className="xcss-form-field">
        <span>{t("邮箱", "Email")}</span>
        <input className="xcss-input" name="username" defaultValue={auth.session.username} inputMode="email"
          autoCapitalize="none" autoComplete="username" required readOnly={busy} />
      </label>
      {[
        ["current_password", t("当前密码", "Current password"), "current-password"],
        ["new_password", t("新密码", "New password"), "new-password"],
        ["confirm_password", t("确认新密码", "Confirm new password"), "new-password"],
      ].map(([name, label, autocomplete]) => (
        <label className="xcss-form-field" key={name}>
          <span>{label}</span>
          <input className="xcss-input" type="password" name={name} autoComplete={autocomplete}
            required={name === "current_password"} readOnly={busy} />
        </label>
      ))}
      {failure && <Failure error={failure.error ?? failure} message={t(...failure.message)} />}
      <button className="xcss-button" type="submit" disabled={busy}>
        {busy ? t("正在保存…", "Saving…") : t("保存", "Save")}
      </button>
    </form>
  </section>;
}
