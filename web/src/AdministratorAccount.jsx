import { useState } from "react";
import { useApp } from "./runtime.jsx";
import { Failure } from "./ui.jsx";

const encoder = new TextEncoder();

export function validUsername(value) {
  return /^[\x20-\x7e]{1,64}$/.test(value);
}

export function validPassword(value) {
  const size = encoder.encode(value).length;
  return size >= 12 && size <= 1024 && !/[\x00-\x1f\x7f]/.test(value);
}

export function AdministratorAccount() {
  const { t, auth, updateAccount } = useApp();
  const [busy, setBusy] = useState(false);
  const [failure, setFailure] = useState(null);
  const defaultMessage = t("账号未能更新，请检查输入并重试。",
    "The account could not be updated. Check the input and retry.");

  async function submit(event) {
    event.preventDefault();
    if (busy) return;
    const form = event.currentTarget;
    const username = form.elements.namedItem("username");
    const current = form.elements.namedItem("current_password");
    const password = form.elements.namedItem("new_password");
    const confirmation = form.elements.namedItem("confirm_password");
    const reject = (field, message) => {
      setFailure({ message });
      field.focus();
    };
    if (!validUsername(username.value) || username.value.length < 3) {
      reject(username, t("请输入有效的用户名。", "Enter a valid username."));
      return;
    }
    if (!current.value) {
      reject(current, t("请输入当前密码。", "Enter your current password."));
      return;
    }
    if (password.value && !validPassword(password.value)) {
      reject(password, t("新密码长度不符合要求。", "The new password length is invalid."));
      return;
    }
    if (password.value !== confirmation.value) {
      reject(confirmation, t("两次输入的新密码不一致。", "The new passwords do not match."));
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
      const message = {
        "admin.current_password_invalid": t("当前密码不正确。", "The current password is incorrect."),
        "admin.conflict": t("用户名已被使用。", "The username is already in use."),
      }[error.code] ?? defaultMessage;
      setFailure({ error, message });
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
        <span>{t("用户名", "Username")}</span>
        <input className="xcss-input" name="username" defaultValue={auth.session.username} autoComplete="username"
          minLength={3} maxLength={64} required readOnly={busy} />
      </label>
      {[
        ["current_password", t("当前密码", "Current password"), "current-password"],
        ["new_password", t("新密码", "New password"), "new-password"],
        ["confirm_password", t("确认新密码", "Confirm new password"), "new-password"],
      ].map(([name, label, autocomplete]) => (
        <label className="xcss-form-field" key={name}>
          <span>{label}</span>
          <input className="xcss-input" type="password" name={name} autoComplete={autocomplete}
            required={name === "current_password"} maxLength={1024} readOnly={busy} />
        </label>
      ))}
      {failure && <Failure error={failure.error ?? failure} message={failure.message} />}
      <button className="xcss-button" type="submit" disabled={busy}>
        {busy ? t("正在保存…", "Saving…") : t("保存", "Save")}
      </button>
    </form>
  </section>;
}
