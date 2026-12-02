import { useEffect, useLayoutEffect, useState } from "react";
import { createRoot } from "react-dom/client";
import { CreateBackupAccount } from "../accounts/BackupCredentials.jsx";
import { Overview } from "../accounts/Overview.jsx";
import { UserDetails } from "../accounts/UserDetails.jsx";
import { AdministratorAccount } from "../auth/AdministratorAccount.jsx";
import { LoginPage } from "../auth/LoginPage.jsx";
import { Logs } from "../logs/Logs.jsx";
import { IconButton } from "../shared/ui.jsx";
import { PreferenceActions } from "./PreferenceActions.jsx";
import { RuntimeProvider, useApp } from "./runtime.jsx";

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
  const { t, notices } = useApp();
  const [route, setRoute] = useState(() => currentRoute());
  useEffect(() => {
    const changed = () => setRoute(currentRoute);
    window.addEventListener("hashchange", changed);
    return () => window.removeEventListener("hashchange", changed);
  }, []);

  let page = <Overview />;
  if (route.section === "account") page = <AdministratorAccount />;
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
    <div className="xcss-shell-layout">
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
  return auth.phase === "authenticated" ? <Management key={auth.session.user_id} /> : <LoginPage />;
}

export function mount(root, preferences, ready, fail) {
  createRoot(root, { onUncaughtError: fail }).render(
    <RuntimeProvider {...preferences}><App ready={ready} /></RuntimeProvider>,
  );
}
