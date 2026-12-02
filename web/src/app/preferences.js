import { paintServerCorners } from "./server-corners.js";

const LANGUAGE = "sarmg.admin.language";
const THEME = "sarmg:theme";
let unsavedTheme = null;

function readPreference(name) {
  try { return window.localStorage.getItem(name); } catch { return null; }
}

function storePreference(name, value) {
  try {
    window.localStorage.setItem(name, value);
    return true;
  } catch { return false; }
}

function supportedLocale(value) {
  if (!value || !/^(?:zh|en)(?:-[a-z0-9]{2,8})*$/i.test(value)) return null;
  return value.toLowerCase().startsWith("zh") ? "zh-CN" : "en";
}

export function initialLocale() {
  const value = supportedLocale(new URL(window.location.href).searchParams.get("lang"));
  if (value) {
    storePreference(LANGUAGE, value);
    return value;
  }
  return supportedLocale(readPreference(LANGUAGE)) ??
    navigator.languages.map(supportedLocale).find(Boolean) ?? "en";
}

export function changeLocale(locale) {
  const url = new URL(window.location.href);
  url.searchParams.set("lang", locale);
  window.history.replaceState(null, "", url);
  storePreference(LANGUAGE, locale);
  document.documentElement.lang = locale;
}

const darkMode = () => window.matchMedia("(prefers-color-scheme: dark)");

export function savedTheme() {
  const value = unsavedTheme ?? readPreference(THEME);
  return value === "light" || value === "dark" ? value : null;
}

export function initialTheme() {
  return savedTheme() ?? (darkMode().matches ? "dark" : "light");
}

export function watchSystemTheme(apply) {
  const preference = darkMode();
  const changed = event => { if (!savedTheme()) apply(event.matches ? "dark" : "light"); };
  preference.addEventListener("change", changed);
  return () => preference.removeEventListener("change", changed);
}

export function changeTheme(theme) {
  // If storage is blocked, respect the manual choice until this page reloads.
  unsavedTheme = storePreference(THEME, theme) ? null : theme;
  applyTheme(theme);
}

export function applyTheme(theme) {
  const html = document.documentElement;
  html.dataset.theme = theme;
  paintServerCorners(html);
}
