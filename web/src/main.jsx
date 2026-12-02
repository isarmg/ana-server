import "./styles/design-tokens/tokens.css";
import "./styles/design-tokens/tokens.dark.css";
import "./styles/design-tokens/reset.css";
import "./styles/design-tokens/accessibility.css";
import "./styles/web-fonts/fonts.css";
import "./styles/admin-ui/styles.css";
import "./app/styles.css";
import "./app/startup.css";
import { applyTheme, initialLocale, initialTheme } from "./app/preferences.js";

const html = document.documentElement;
const panel = document.getElementById("xcss-startup-error");
const locale = initialLocale();
const theme = initialTheme();
panel.hidden = true;
html.lang = locale;
applyTheme(theme);
html.dataset.xcssStartup = "pending";
html.dataset.xcssSelection = "underline";
const timeout = setTimeout(() => fail("timeout"), 30_000);

function fail(stage, error) {
  if (html.dataset.xcssStartup !== "pending") return;
  clearTimeout(timeout);
  html.dataset.xcssStartup = "failed";
  html.dataset.xcssFonts = "failed";
  const chinese = locale === "zh-CN";
  panel.dataset.stage = stage;
  panel.querySelector("h1").textContent = chinese ? "页面启动失败" : "Page could not start";
  panel.querySelector("p").textContent = chinese
    ? "页面所需资源加载失败或超时。请检查网络连接，然后重新加载页面。"
    : "Required page resources failed to load or timed out. Check your connection, then reload the page.";
  const retry = panel.querySelector("a");
  retry.textContent = chinese ? "重新加载页面" : "Reload page";
  retry.addEventListener("click", event => {
    event.preventDefault();
    if (retry.getAttribute("aria-disabled") === "true") return;
    retry.setAttribute("aria-disabled", "true");
    window.location.reload();
  });
  panel.hidden = false;
  panel.focus({ preventScroll: true });
  console.error("Application startup failed", stage, error ?? "");
}

async function loadFonts() {
  const [regular, bold] = await Promise.all([
    document.fonts.load('16px "Sarmg Maple"'),
    document.fonts.load('bold 16px "Sarmg Maple"'),
  ]);
  if (!regular.length || !bold.length) throw new Error("Application font styles are missing");
  await document.fonts.ready;
}

const app = import("./app/App.jsx").catch(error => fail("runtime", error));
const fonts = loadFonts().catch(error => fail("resources", error));
Promise.all([app, fonts]).then(([application]) => {
  if (html.dataset.xcssStartup !== "pending") return;
  application.mount(document.getElementById("root"), { locale, theme }, () => {
    if (html.dataset.xcssStartup !== "pending") return;
    clearTimeout(timeout);
    panel.remove();
    html.dataset.xcssFonts = "ready";
    html.dataset.xcssRuntime = "react";
    html.dataset.xcssStartup = "ready";
  }, error => fail("runtime", error));
}).catch(error => fail("runtime", error));
