import { useState } from "react";
import { PreferenceActions } from "../app/PreferenceActions.jsx";
import { useApp } from "../app/runtime.jsx";
import { Failure } from "../shared/ui.jsx";
import { validPassword, validUsername } from "./credentials.js";

function LoginForm() {
  const { t, login } = useApp();
  const [busy, setBusy] = useState(false);
  const [failure, setFailure] = useState(null);

  async function submit(event) {
    event.preventDefault();
    if (busy) return;
    const username = event.currentTarget.elements.namedItem("username");
    const password = event.currentTarget.elements.namedItem("password");
    if (!username.value || !password.value) {
      const missing = username.value ? password : username;
      setFailure({ message: missing === username
        ? t("请输入邮箱。", "Enter your email.") : t("请输入密码。", "Enter your password.") });
      missing.focus();
      return;
    }
    setBusy(true);
    setFailure(null);
    try {
      if (!validUsername(username.value) || !validPassword(password.value)) throw new Error("invalid_credentials");
      await login({ username: username.value, password: password.value });
    } catch (error) {
      setFailure({ error, message: t("登录失败，请检查邮箱和密码后重试。",
        "Sign in failed. Check your credentials and try again.") });
      password.value = "";
      password.focus();
    } finally {
      setBusy(false);
    }
  }

  return <form onSubmit={submit} onInput={() => setFailure(null)} aria-busy={busy} noValidate>
    <h1>{t("管理员登录", "Administrator sign in")}</h1>
    <label className="xcss-form-field"><span>{t("邮箱", "Email")}</span>
      <input className="xcss-input" name="username" inputMode="email" autoCapitalize="none"
        autoComplete="username" required readOnly={busy} />
    </label>
    <label className="xcss-form-field"><span>{t("密码", "Password")}</span>
      <input className="xcss-input" name="password" type="password" autoComplete="current-password"
        required readOnly={busy} />
    </label>
    {failure && <Failure error={failure.error ?? failure} message={failure.message} />}
    <button type="submit" className="xcss-button" disabled={busy}>{busy ? t("正在登录…", "Signing in…") : t("登录", "Sign in")}</button>
  </form>;
}

export function LoginPage() {
  const { t, locale, auth, logout, restore } = useApp();
  return <main className="xcss-auth-shell">
    <div className="xcss-auth-content">
      <div className="xcss-login-controls"><PreferenceActions /></div>
      {auth.accountUpdated && <p role="status">{t("账号已更新，请使用新凭据登录。",
        "Account updated. Sign in with your updated credentials.")}</p>}
      {auth.phase === "logoutFailed" && <div className="xcss-content-stack">
        <Failure error={auth.error} message={t(
          "未能确认已退出，可重试退出或重新登录。",
          "Sign out could not be confirmed. Retry signing out or sign in again.",
        )} />
        <button className="xcss-button" type="button" onClick={logout}>{t("重试退出", "Retry sign out")}</button>
      </div>}
      <div className="xcss-auth-card">
        <div className="xcss-product-identity"><strong>ana-server</strong></div>
        {auth.phase === "error"
          ? <Failure error={auth.error} message={t("无法恢复管理员会话。", "Unable to restore administrator session.")} onRetry={restore} />
          : <LoginForm key={locale} />}
      </div>
    </div>
  </main>;
}
