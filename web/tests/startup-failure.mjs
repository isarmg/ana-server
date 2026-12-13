import assert from "node:assert/strict";
import { chromium, firefox, expect } from "@playwright/test";
import { previewAdmin } from "./preview.mjs";

const stylesheet = /\.css(?:\?|$)/u;
const font = /\.woff2(?:\?|$)/u;
const entry = /\/assets\/index-[^/]+\.js(?:\?|$)/u;
const application = /\/assets\/App-[^/]+\.js(?:\?|$)/u;

async function testPage(context) {
  const page = await context.newPage();
  await page.route("**/api/**", route => route.fulfill({
    status: 401,
    contentType: "application/problem+json",
    body: JSON.stringify({ status: 401, code: "auth.required" }),
  }));
  await page.clock.install();
  return page;
}

async function checkStartupFailure(browser, url, name, pattern, response) {
  const context = await browser.newContext({ locale: "en-US" });
  try {
    const page = await testPage(context);
    let documents = 0;
    let blocked = 0;
    let sessions = 0;
    page.on("request", request => {
      if (new URL(request.url()).pathname === "/api/v1/auth/session") sessions++;
      if (request.isNavigationRequest() && request.frame() === page.mainFrame()) documents++;
    });
    const reject = route => {
      blocked++;
      return route.fulfill(response);
    };
    await page.route(pattern, reject);
    await page.goto(url, { waitUntil: "commit" });
    const html = page.locator("html");
    const panel = page.locator("#recovery");
    const signIn = page.getByRole("button", { name: "Sign in", exact: true });
    await expect(panel).toBeVisible({ timeout: 30_000 });
    await expect(panel).toHaveAttribute("role", "alert");
    await expect(panel).toBeFocused();
    await expect(html).toHaveAttribute("data-startup", "failed");
    await expect(page.locator("#root")).toBeHidden();
    await expect(signIn).toHaveCount(0);
    assert.ok(blocked > 0, `The ${name} fixture reached a real resource request`);

    const failedRequests = blocked;
    await page.clock.runFor(120_000);
    assert.equal(blocked, failedRequests, "No automatic asset retry after a startup failure");
    assert.equal(documents, 1, "No automatic reload after a startup failure");
    await expect(panel).toHaveCount(1);
    assert.equal(sessions, 0, "A failed startup must not fetch or restore the administrator session");
    await page.unroute(pattern, reject);
    const reload = panel.getByRole("link", { name: "Reload page", exact: true });
    await reload.focus();
    await reload.press("Enter");
    await expect(signIn).toBeVisible({ timeout: 30_000 });
    await expect(html).toHaveAttribute("data-startup", "ready");
    await expect(page.locator("#root")).toBeVisible();
    assert.deepEqual(await page.evaluate(() => [...document.fonts]
      .filter(face => face.status === "loaded").map(face => face.weight).sort()), ["400", "700"]);
    await expect(panel).toHaveCount(0);
    assert.equal(documents, 2, "One keyboard activation reloads the page once");
    assert.equal(sessions, 1);
    console.log(`${browser.browserType().name()}: ${name} failure visible, no automatic retries, keyboard reload recovered`);
  } finally { await context.close(); }
}

async function checkEntryFailure(browser, url) {
  const context = await browser.newContext({ locale: "en-US" });
  try {
    const page = await testPage(context);
    let entries = 0;
    const reject = route => {
      entries += 1;
      return route.fulfill(unavailable);
    };
    await page.route(entry, reject);
    await page.goto(url);
    const panel = page.locator("#recovery");
    await expect(panel).toBeVisible();
    await expect(panel).toContainText("If the administration console did not start");
    await expect(page.getByRole("button", { name: "Sign in", exact: true })).toHaveCount(0);
    await page.clock.runFor(31_000);
    assert.equal(entries, 1, "entry failure must leave usable static feedback, without automatic retries");
    await page.unroute(entry, reject);
    await panel.getByRole("link", { name: /Reload page/ }).press("Enter");
    await expect(page.getByRole("button", { name: "Sign in", exact: true })).toBeVisible({ timeout: 30_000 });
    await expect(panel).toHaveCount(0);
    console.log(`${browser.browserType().name()}: startup entry failure leaves a usable HTML reload link`);
  } finally { await context.close(); }
}

async function checkStartupTimeout(browser, url) {
  const context = await browser.newContext({ locale: "en-US" });
  let release;
  const held = new Promise(resolve => { release = resolve; });
  try {
    const page = await testPage(context);
    await page.route(font, async route => {
      await held;
      await route.continue();
    });
    await page.goto(url, { waitUntil: "commit" });
    const html = page.locator("html");
    await expect(html).toHaveAttribute("data-startup", "pending", { timeout: 30_000 });
    await expect(page.getByRole("status")).toContainText("Loading administration console");
    await expect(page.locator("#root")).toBeHidden();
    await page.clock.runFor(30_001);
    const panel = page.locator("#recovery");
    await expect(panel).toBeVisible();
    await expect(panel).toHaveAttribute("data-stage", "timeout");
    release();
    await page.evaluate(() => document.fonts.ready);
    await page.clock.runFor(1_000);
    await expect(html).toHaveAttribute("data-startup", "failed");
    await expect(page.locator("#root")).toBeHidden();
    await expect(panel).toBeVisible();
    await expect(page.getByRole("button", { name: "Sign in", exact: true })).toHaveCount(0);
    console.log(`${browser.browserType().name()}: bounded font wait, late completion preserves the visible failure`);
  } finally { release(); await context.close(); }
}

async function checkThemePreference(browser, url, storageAllowed) {
  const context = await browser.newContext({ locale: "en-US", colorScheme: "light" });
  try {
    if (!storageAllowed) await context.addInitScript(() => {
      Object.defineProperty(window, "localStorage", { get() {
        throw new DOMException("Storage blocked by theme fixture", "SecurityError");
      } });
    });
    const page = await testPage(context);
    await page.goto(url);
    const html = page.locator("html");
    const toDark = page.getByRole("button", { name: "Switch to dark mode", exact: true });
    const toLight = page.getByRole("button", { name: "Switch to light mode", exact: true });
    await expect(toDark).toBeVisible({ timeout: 30_000 });

    await page.evaluate(() => {
      const query = window.matchMedia("(prefers-color-scheme: dark)");
      query.addEventListener("change", ({ matches }) => {
        document.documentElement.dataset.testSystemTheme = matches ? "dark" : "light";
      });
    });
    async function systemTheme(theme) {
      await page.emulateMedia({ colorScheme: theme });
      await expect(html).toHaveAttribute("data-test-system-theme", theme);
    }
    await systemTheme("dark");
    await expect(toLight).toBeVisible();
    await toLight.click();
    await expect(toDark).toBeVisible();
    await systemTheme("light");
    await systemTheme("dark");
    await expect(html).toHaveAttribute("data-theme", "light");

    await page.reload();
    await expect(storageAllowed ? toDark : toLight).toBeVisible({ timeout: 30_000 });
    console.log(`${browser.browserType().name()}: manual theme wins over system changes with storage ${storageAllowed ? "allowed" : "blocked"}`);
  } finally { await context.close(); }
}

const unavailable = { status: 503, contentType: "text/plain", body: "resource unavailable fixture" };
const invalidModule = { status: 200, contentType: "text/javascript", body: "export const =" };
const brokenMount = {
  status: 200, contentType: "text/javascript",
  body: "export function mount(root, preferences, ready, fail) { ready(); fail(); }",
};
const server = await previewAdmin();
const url = new URL("/admin/?lang=en", server.origin).href;
try {
  for (const engine of [chromium, firefox]) {
    const browser = await engine.launch();
    try {
      await checkEntryFailure(browser, url);
      await checkStartupFailure(browser, url, "stylesheet", stylesheet, unavailable);
      await checkStartupFailure(browser, url, "font", font, unavailable);
      await checkStartupFailure(browser, url, "application module", application, unavailable);
      await checkStartupFailure(browser, url, "invalid application module", application, invalidModule);
      await checkStartupFailure(browser, url, "runtime after first render", application, brokenMount);
      await checkStartupTimeout(browser, url);
      await checkThemePreference(browser, url, true);
      await checkThemePreference(browser, url, false);
    } finally { await browser.close(); }
  }
} finally { await server.close(); }
