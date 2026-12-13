import "./app/styles.css";
import { applyTheme, initialLocale, initialTheme } from "./app/preferences.js";

const page = document.documentElement;
const root = document.getElementById("root");
const status = document.getElementById("loading");
const recovery = document.getElementById("recovery");
const locale = initialLocale();
const theme = initialTheme();

// Leave the bilingual recovery link usable even when this module never runs.
page.lang = locale;
applyTheme(theme);
recovery.hidden = true;
status.textContent = locale === "zh-CN" ? "正在加载管理后台…" : "Loading administration console…";
status.hidden = false;
page.dataset.startup = "pending";
const deadline = setTimeout(() => fail("timeout"), 30_000);

function fail(stage) {
  if (page.dataset.startup === "failed") return;
  clearTimeout(deadline);
  page.dataset.startup = "failed";
  root.hidden = true;
  status.remove();
  const chinese = page.lang === "zh-CN";
  recovery.dataset.stage = stage;
  recovery.querySelector("h1").textContent = chinese ? "管理后台无法启动" : "Console unavailable";
  recovery.querySelector("p").textContent = chinese
    ? "请检查网络连接，然后重新加载页面。"
    : "Check your connection and reload the page.";
  const retry = recovery.querySelector("a");
  retry.textContent = chinese ? "重新加载页面" : "Reload page";
  retry.onclick = event => {
    event.preventDefault();
    if (retry.hasAttribute("aria-disabled")) return;
    retry.setAttribute("aria-disabled", "true");
    location.reload();
  };
  if (!recovery.isConnected) document.body.append(recovery);
  recovery.hidden = false;
  recovery.focus();
}

function ready() {
  if (page.dataset.startup !== "pending") return;
  clearTimeout(deadline);
  page.dataset.startup = "ready";
  status.remove();
  recovery.remove();
  root.hidden = false;
}

async function loadTypeface() {
  const weights = [400, 700];
  const faces = await Promise.all(weights.map(weight => document.fonts.load(`${weight} 16px "Ana Maple"`)));
  if (faces.some(matches => !matches.length)) throw new Error("Missing console font declarations");
}

async function start() {
  // Both resources must be available before any administrator session request.
  const [{ mount }] = await Promise.all([
    import("./app/App.jsx"),
    loadTypeface().catch(() => fail("fonts")),
  ]);
  if (page.dataset.startup !== "pending") return;
  mount(root, { locale, theme }, ready, () => fail("runtime"));
}

start().catch(() => fail("runtime"));
