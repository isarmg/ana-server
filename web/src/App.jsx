import { useEffect, useLayoutEffect, useState } from "react";
import { createRoot } from "react-dom/client";
import { AdministratorAccount, validPassword, validUsername } from "./AdministratorAccount.jsx";
import { CreateBackupAccount } from "./BackupCredentials.jsx";
import { Logs } from "./Logs.jsx";
import { Overview } from "./Overview.jsx";
import { RuntimeProvider, useApp } from "./runtime.jsx";
import { Failure } from "./ui.jsx";
import { UserDetails } from "./UserDetails.jsx";

function IconButton({ label, path, onClick, className = "", disabled = false }) {
  return <button type="button" className={`xcss-button ${className}`} aria-label={label} title={label}
    onClick={onClick} disabled={disabled}>
    <svg width="1em" height="1em" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.7" aria-hidden="true">
      <path d={path} />
    </svg>
  </button>;
}

function PreferenceActions() {
  const { t, theme, switchTheme, switchLanguage } = useApp();
  return <>
    <IconButton label={t("切换为英文", "Switch to Chinese")} onClick={switchLanguage}
      path="M3 5h12M9 3v2M6 5c0 5 4 9 8 11M13 5c0 5-4 9-9 12m10 4 4-10 4 10m-6.5-4h5" />
    <IconButton label={theme === "light" ? t("切换到深色模式", "Switch to dark mode") : t("切换到浅色模式", "Switch to light mode")}
      onClick={switchTheme} path={theme === "light"
        ? "M20.8 13A9 9 0 0 1 11 3.2 9 9 0 1 0 20.8 13Z"
        : "M12 8a4 4 0 1 0 0 8 4 4 0 0 0 0-8M12 2v2m0 16v2M2 12h2m16 0h2M5 5l1.4 1.4m11.2 11.2L19 19M5 19l1.4-1.4M17.6 6.4 19 5"} />
  </>;
}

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
        ? t("请输入用户名。", "Enter your username.") : t("请输入密码。", "Enter your password.") });
      missing.focus();
      return;
    }
    setBusy(true);
    setFailure(null);
    try {
      if (!validUsername(username.value) || !validPassword(password.value)) throw new Error("invalid_credentials");
      await login({ username: username.value, password: password.value });
    } catch (error) {
      setFailure({ error, message: t("登录失败，请检查用户名和密码后重试。",
        "Sign in failed. Check your credentials and try again.") });
      password.value = "";
      password.focus();
    } finally {
      setBusy(false);
    }
  }

  return <form onSubmit={submit} onInput={() => setFailure(null)} aria-busy={busy} noValidate>
    <h1>{t("管理员登录", "Administrator sign in")}</h1>
    <label className="xcss-form-field"><span>{t("用户名", "Username")}</span>
      <input className="xcss-input" name="username" autoComplete="username" maxLength={64} required readOnly={busy} />
    </label>
    <label className="xcss-form-field"><span>{t("密码", "Password")}</span>
      <input className="xcss-input" name="password" type="password" autoComplete="current-password"
        maxLength={1024} required readOnly={busy} />
    </label>
    {failure && <Failure error={failure.error ?? failure} message={failure.message} />}
    <button type="submit" className="xcss-button" disabled={busy}>{busy ? t("正在登录…", "Signing in…") : t("登录", "Sign in")}</button>
  </form>;
}

function LoginPage() {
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

function decodeId(segment) {
  if (segment === undefined) return null;
  try { return decodeURIComponent(segment); } catch { return ""; }
}

function currentRoute(previous) {
  const [section, user, device] = window.location.hash.slice(1).split("/");
  if (section === "account" && user === undefined) return { section, userId: previous?.userId ?? null, deviceId: null };
  if (section === "new-account" && user === undefined) return { section, userId: null, deviceId: null };
  if (section === "details" && user) return { section, userId: decodeId(user), deviceId: null };
  if (section === "logs") return { section, userId: decodeId(user), deviceId: decodeId(device) };
  return { section: "accounts", userId: null, deviceId: null };
}

function Toast({ notice }) {
  const { t, dismiss } = useApp();
  useEffect(() => {
    const timer = setTimeout(() => dismiss(notice.id), 5_000);
    return () => clearTimeout(timer);
  }, [dismiss, notice.id]);
  return <div className="xcss-toast" role="status" aria-live="polite" aria-atomic="true">
    <span>{notice.text}</span>
    <button type="button" className="xcss-button" aria-label={t("关闭通知", "Dismiss notification")}
      onClick={() => dismiss(notice.id)}>×</button>
  </div>;
}

function Header({ route }) {
  const { t, authBusy, logout, navigate, refresh } = useApp();
  const id = route.userId && encodeURIComponent(route.userId);
  return <header className="xcss-page-header">
    <div className="xcss-header-navigation-slot">
      <div className="xcss-header-brand-navigation">
        <strong className="xcss-product-identity">ana-server</strong>
        <nav className="xcss-header-navigation" aria-label={t("管理导航", "Administration navigation")}>
          <button type="button" className="xcss-button" aria-pressed={route.section === "accounts"}
            onClick={() => navigate("accounts")}>{t("账号列表", "Account list")}</button>
          <button type="button" className="xcss-button" aria-pressed={route.section === "details"} disabled={!id}
            onClick={() => navigate(`details/${id}`)}>{t("详细信息", "Details")}</button>
          <button type="button" className="xcss-button" aria-pressed={route.section === "logs"}
            onClick={() => { if (route.section !== "logs") navigate(id ? `logs/${id}` : "logs"); }}>{t("日志", "Logs")}</button>
        </nav>
      </div>
    </div>
    <div className="xcss-header-actions" role="group" aria-label={t("全局操作", "Global actions")}>
      <PreferenceActions />
      <IconButton label={t("退出", "Sign out")} onClick={logout} disabled={authBusy} path="M10 4H4v16h6m3-4 4-4-4-4m-5 4h12" />
      <IconButton label={t("账号设置", "Account settings")} className="xcss-account-entry"
        onClick={() => navigate("account")} path="M20 21v-2a4 4 0 0 0-4-4H8a4 4 0 0 0-4 4v2m8-10a4 4 0 1 0 0-8 4 4 0 0 0 0 8Z" />
      <IconButton label={t("新建账号", "Create account")} onClick={() => navigate("new-account")} path="M12 5v14M5 12h14" />
      <IconButton label={t("刷新", "Refresh")} onClick={refresh} path="M20 11a8 8 0 1 0-2 6M20 4v7h-7" />
    </div>
  </header>;
}

function Management() {
  const { t, locale, notices } = useApp();
  const [route, setRoute] = useState(() => currentRoute());
  useEffect(() => {
    const changed = () => setRoute(currentRoute);
    window.addEventListener("hashchange", changed);
    return () => window.removeEventListener("hashchange", changed);
  }, []);

  let page = <Overview />;
  if (route.section === "account") page = <AdministratorAccount key={locale} />;
  else if (route.section === "new-account") page = <CreateBackupAccount />;
  else if (route.section === "details") page = <UserDetails key={route.userId} userId={route.userId} />;
  else if (route.section === "logs") page = <Logs userId={route.userId} deviceId={route.deviceId} />;

  return <div className="xcss-admin-shell">
    <a className="xcss-skip-link" href="#xcss-main-content" onClick={event => {
      event.preventDefault();
      document.getElementById("xcss-main-content")?.focus();
    }}>{t("跳至正文", "Skip to content")}</a>
    <Header route={route} />
    {notices.length > 0 && <section className="xcss-toast-stack" aria-label={t("通知", "Notifications")}>
      {notices.map(notice => <Toast key={notice.id} notice={notice} />)}
    </section>}
    <div className="xcss-shell-layout xcss-shell-layout--full">
      <main className="xcss-shell-main" id="xcss-main-content" tabIndex={-1}>
        <div className="media-business xcss-content-stack">{page}</div>
      </main>
    </div>
  </div>;
}

function App({ ready }) {
  const { t, auth } = useApp();
  useLayoutEffect(ready, [ready]);
  if (auth.phase === "loading" || auth.phase === "signingOut") {
    return <div className="xcss-application-boot" role="status" aria-busy="true"
      aria-label={t("正在准备应用…", "Preparing application…")} />;
  }
  return auth.phase === "authenticated" ? <Management /> : <LoginPage />;
}

export function mount(root, preferences, ready, fail) {
  createRoot(root, { onUncaughtError: fail }).render(
    <RuntimeProvider {...preferences}><App ready={ready} /></RuntimeProvider>,
  );
}
