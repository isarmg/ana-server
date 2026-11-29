import { createContext, useCallback, useContext, useEffect, useMemo, useRef, useState } from "react";
import { ApiError, AUTH_PATHS, request } from "./api.js";
import { validateEmpty, validateSession } from "./models.js";
import { changeLocale, changeTheme, watchSystemTheme } from "./preferences.js";

const AppContext = createContext(null);
const LOADING = { phase: "loading" };
const ANONYMOUS = { phase: "anonymous" };

export function useApp() {
  return useContext(AppContext);
}

function navigate(hash) {
  window.location.hash = hash;
}

function useAuth() {
  const [auth, setAuth] = useState(LOADING);
  const [authBusy, setAuthBusy] = useState(false);
  const current = useRef(LOADING);
  const epoch = useRef(0);
  const operation = useRef(null);
  const logoutCsrf = useRef(null);

  const publish = useCallback(value => {
    epoch.current += 1;
    current.current = value;
    setAuth(value);
  }, []);

  const busy = useCallback(async action => {
    if (operation.current) throw new ApiError("auth_operation_pending");
    const controller = new AbortController();
    operation.current = controller;
    setAuthBusy(true);
    try {
      return await action(controller.signal);
    } finally {
      if (operation.current === controller) {
        operation.current = null;
        setAuthBusy(false);
      }
    }
  }, []);

  const api = useCallback((path, options) => {
    const from = epoch.current;
    return request(path, options, current.current.session?.csrf_token, () => {
      if (from === epoch.current && current.current.session) publish(ANONYMOUS);
    });
  }, [publish]);

  const restore = useCallback(() => busy(async signal => {
    if (current.current.phase === "logoutFailed") return;
    publish(LOADING);
    try {
      const session = validateSession(await request(AUTH_PATHS.session, { signal }));
      if (!signal.aborted) publish({ phase: "authenticated", session });
    } catch (error) {
      if (!signal.aborted) publish(error.status === 401 ? ANONYMOUS : { phase: "error", error });
    }
  }), [busy, publish]);

  useEffect(() => {
    void restore();
    return () => {
      operation.current?.abort();
      operation.current = null;
    };
  }, [restore]);

  const login = useCallback(body => busy(async signal => {
    const session = validateSession(await request(AUTH_PATHS.login, { method: "POST", body, signal }));
    if (!signal.aborted) {
      logoutCsrf.current = null;
      const landing = new URL(window.location.href);
      landing.hash = "accounts";
      window.history.replaceState(null, "", landing);
      publish({ phase: "authenticated", session });
    }
  }), [busy, publish]);

  const logout = useCallback(() => {
    if (operation.current) return;
    return busy(async signal => {
      logoutCsrf.current = current.current.session?.csrf_token ?? logoutCsrf.current;
      publish({ phase: "signingOut" });
      try {
        validateEmpty(await request(AUTH_PATHS.logout, { method: "POST", signal }, logoutCsrf.current));
      } catch (error) {
        if (!signal.aborted && !(error.status === 401 && error.code === "auth.session_required")) {
          publish({ phase: "logoutFailed", error });
          return;
        }
      }
      if (!signal.aborted) {
        logoutCsrf.current = null;
        publish(ANONYMOUS);
      }
    });
  }, [busy, publish]);

  const updateAccount = useCallback(body => busy(async signal => {
    validateEmpty(await api(AUTH_PATHS.account, { method: "POST", body, signal }));
    if (!signal.aborted) publish({ phase: "anonymous", accountUpdated: true });
  }), [api, busy, publish]);

  return { auth, authBusy, api, login, logout, restore, updateAccount };
}

export function RuntimeProvider({ locale: firstLocale, theme: firstTheme, children }) {
  const [locale, setLocale] = useState(firstLocale);
  const [theme, setTheme] = useState(firstTheme);
  const [revision, setRevision] = useState(0);
  const [notices, setNotices] = useState([]);
  const noticeId = useRef(0);
  const { auth, authBusy, api, login, logout, restore, updateAccount } = useAuth();

  const t = useCallback((chinese, english) => locale === "zh-CN" ? chinese : english, [locale]);
  const switchLanguage = useCallback(() => {
    const next = locale === "zh-CN" ? "en" : "zh-CN";
    changeLocale(next);
    setLocale(next);
    setNotices([]);
  }, [locale]);
  const applyTheme = useCallback(value => {
    document.documentElement.dataset.theme = value;
    setTheme(value);
  }, []);
  useEffect(() => watchSystemTheme(applyTheme), [applyTheme]);
  const switchTheme = useCallback(() => {
    const next = theme === "light" ? "dark" : "light";
    changeTheme(next);
    setTheme(next);
  }, [theme]);
  const refresh = useCallback(() => setRevision(value => value + 1), []);
  const notify = useCallback(text => {
    const id = ++noticeId.current;
    setNotices(previous => [...previous.slice(-4), { id, text }]);
  }, []);
  const dismiss = useCallback(id => setNotices(previous => previous.filter(notice => notice.id !== id)), []);
  useEffect(() => {
    if (auth.phase !== "authenticated") setNotices([]);
  }, [auth.phase]);

  const value = useMemo(() => ({
    t, locale, theme, switchLanguage, switchTheme, revision, refresh, navigate, notify, notices, dismiss,
    auth, authBusy, api, login, logout, restore, updateAccount,
  }), [t, locale, theme, switchLanguage, switchTheme, revision, refresh, notify, notices, dismiss,
    auth, authBusy, api, login, logout, restore, updateAccount]);
  return <AppContext.Provider value={value}>{children}</AppContext.Provider>;
}
