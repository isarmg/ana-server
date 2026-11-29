import { createContext, useCallback, useContext, useEffect, useMemo, useRef, useState } from "react";
import { useAuth } from "../auth/useAuth.js";
import { changeLocale, changeTheme, watchSystemTheme } from "./preferences.js";

const AppContext = createContext(null);

export function useApp() {
  return useContext(AppContext);
}

function navigate(hash) {
  window.location.hash = hash;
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
