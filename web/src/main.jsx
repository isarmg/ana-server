import "../vendor/xcss/web-fonts/boot.css";
import "../vendor/xcss/design-tokens/tokens.css";
import "../vendor/xcss/design-tokens/tokens.dark.css";
import "../vendor/xcss/design-tokens/reset.css";
import "../vendor/xcss/design-tokens/accessibility.css";
import "../vendor/xcss/web-fonts/fonts.css";
import "../vendor/xcss/admin-ui/styles.css";
import "./styles.css";
import "./startup.css";
import { initialLocale, initialTheme } from "./preferences.js";

const html = document.documentElement;
const locale = initialLocale();
const theme = initialTheme();
html.lang = locale;
html.dataset.theme = theme;
html.dataset.xcssStartup = "pending";
html.dataset.xcssSelection = "underline";
const timeout = setTimeout(() => fail("timeout"), 30_000);

function fail(stage, error) {
  if (html.dataset.xcssStartup !== "pending") return;
  clearTimeout(timeout);
  html.dataset.xcssStartup = "failed";
  html.dataset.xcssFonts = "failed";
  const chinese = locale === "zh-CN";
  const panel = document.createElement("section");
  panel.id = "xcss-startup-error";
  panel.setAttribute("role", "alert");
  panel.setAttribute("aria-labelledby", "xcss-startup-error-title");
  panel.dataset.stage = stage;
  panel.tabIndex = -1;
  const title = document.createElement("h1");
  title.id = "xcss-startup-error-title";
  title.textContent = chinese ? "页面启动失败" : "Page could not start";
  const message = document.createElement("p");
  message.textContent = chinese
    ? "页面所需资源加载失败或超时。请检查网络连接，然后重新加载页面。"
    : "Required page resources failed to load or timed out. Check your connection, then reload the page.";
  const retry = document.createElement("button");
  retry.type = "button";
  retry.textContent = chinese ? "重新加载页面" : "Reload page";
  retry.addEventListener("click", () => {
    retry.disabled = true;
    window.location.reload();
  }, { once: true });
  panel.append(title, message, retry);
  document.body.append(panel);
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

const app = import("./App.jsx").catch(error => fail("runtime", error));
const fonts = loadFonts().catch(error => fail("resources", error));
Promise.all([app, fonts]).then(([application]) => {
  if (html.dataset.xcssStartup !== "pending") return;
  application.mount(document.getElementById("root"), { locale, theme }, () => {
    if (html.dataset.xcssStartup !== "pending") return;
    clearTimeout(timeout);
    html.dataset.xcssFonts = "ready";
    html.dataset.xcssRuntime = "react";
    html.dataset.xcssStartup = "ready";
  }, error => fail("runtime", error));
}).catch(error => fail("runtime", error));
