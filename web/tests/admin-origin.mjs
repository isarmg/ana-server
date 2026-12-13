import assert from "node:assert/strict";
import { expect } from "@playwright/test";
import { adminFixtureHost } from "./preview.mjs";

export async function checkAdminOrigin(browser, previewUrl, session, secure) {
  const origin = `${secure ? "https" : "http"}://${adminFixtureHost}`;
  const cookieName = secure ? "__Host-admin-ana-server-session" : "admin-http-ana-server-session";
  const cookieFlags = `Path=/; HttpOnly; SameSite=Strict${secure ? "; Secure" : ""}`;
  const context = await browser.newContext({ locale: "en", serviceWorkers: "block" });
  let activeCookie = `${cookieName}=${"B".repeat(43)}`;
  let activeSession = session;
  let sessionReads = 0, accountWrites = 0, logoutAttempts = 0, authorizedLogouts = 0;
  const accountStats = {
    total_users: 0, online_users: 0, unlimited_users: 0, used_bytes: 0,
    pending_bytes: 0, quota_bytes: 0, users: [], previous_cursor: null, next_cursor: null,
  };

  async function replaceSession(letter) {
    const value = letter.repeat(42) + "A";
    activeCookie = `${cookieName}=${value}`;
    activeSession = { ...session, csrf_token: value };
    await context.addCookies([{ name: cookieName, value, url: origin, httpOnly: true, secure, sameSite: "Strict" }]);
  }

  try {
    await context.route("**/*", async route => {
      const request = route.request();
      const url = new URL(request.url());
      assert.equal(url.origin, origin, "the management UI uses its visible origin");
      if (!url.pathname.startsWith("/api/")) {
        // Serve the real built assets from preview, keeping a non-loopback
        // origin visible to both browsers even for plain HTTP.
        const asset = new URL(previewUrl);
        asset.pathname = url.pathname;
        asset.search = url.search;
        return route.fulfill({ response: await route.fetch({ url: asset.href, maxRedirects: 0 }) });
      }

      const headers = await request.allHeaders();
      const authenticated = headers.cookie === activeCookie;
      const setCookie = value => ({ "set-cookie": `${value}; ${cookieFlags}` });
      const rejectSession = () => route.fulfill({ status: 401, json: {
        code: "auth.session_required", message: "Sign in required", retryable: false,
      } });
      const rejectCsrf = () => route.fulfill({ status: 403, json: {
        code: "auth.csrf_rejected", message: "CSRF token rejected", retryable: false,
      } });
      switch (`${request.method()} ${url.pathname}`) {
        case "GET /api/v1/auth/session":
          sessionReads += 1;
          return authenticated ? route.fulfill({ json: activeSession }) : rejectSession();
        case "POST /api/v1/auth/login":
          assert.equal(headers.origin, origin);
          assert.equal(authenticated, false);
          assert.deepEqual(request.postDataJSON(), {
            username: session.username, password: "browser-fixture-password",
          });
          return route.fulfill({ json: activeSession, headers: setCookie(activeCookie) });
        case "GET /api/v1/admin/overview":
          return authenticated ? route.fulfill({ json: accountStats }) : rejectSession();
        case "POST /api/v1/platform/administrators/self":
          assert.equal(authenticated, true);
          accountWrites += 1;
          if (headers["x-csrf-token"] !== activeSession.csrf_token) return rejectCsrf();
          return route.fulfill({ status: 409, json: {
            code: "admin.conflict", message: "Conflict", retryable: false,
          } });
        case "POST /api/v1/auth/logout":
          assert.equal(headers.origin, origin);
          assert.equal(authenticated, true);
          logoutAttempts += 1;
          if (headers["x-csrf-token"] !== activeSession.csrf_token) return rejectCsrf();
          if (++authorizedLogouts === 1) return route.fulfill({
            status: 503,
            json: { code: "platform.unavailable", message: "Unavailable", retryable: true },
          });
          return route.fulfill({ status: 204, headers: setCookie(`${cookieName}=; Max-Age=0`) });
        default:
          throw new Error(`Unexpected administrator request: ${request.method()} ${url.pathname}`);
      }
    });

    const page = await context.newPage();
    await page.goto(`${origin}/admin/?lang=en`);
    const signIn = page.getByRole("button", { name: "Sign in", exact: true });
    const statistics = page.getByRole("table", { name: "Account statistics" });
    await expect(signIn).toBeVisible();
    assert.equal(await page.evaluate(() => window.isSecureContext), secure);
    await page.getByLabel("Email", { exact: true }).fill(session.username);
    await signIn.click();
    await expect(page.getByRole("alert")).toContainText("Enter your password.");
    await page.getByRole("button", { name: "Switch to Chinese", exact: true }).click();
    await expect(page.getByRole("alert")).toContainText("请输入密码。");
    await expect(page.getByLabel("邮箱", { exact: true })).toHaveValue(session.username);
    await page.getByLabel("密码", { exact: true }).fill("browser-fixture-password");
    await page.getByRole("button", { name: "切换为英文", exact: true }).click();
    await expect(page.getByLabel("Password", { exact: true })).toHaveValue("browser-fixture-password");
    await signIn.click();
    await expect(statistics).toBeVisible();
    await expect(page.getByRole("region", { name: "Accounts", exact: true })).toContainText("No backup accounts yet.");
    const cookies = await context.cookies(origin);
    assert.equal(cookies.length, 1);
    assert.equal(cookies[0].name, cookieName);
    assert.equal(cookies[0].secure, secure);
    assert.equal(cookies[0].httpOnly, true);
    assert.equal(cookies[0].sameSite, "Strict");
    assert.equal(cookies[0].domain, new URL(origin).hostname);
    await page.reload();
    await expect(statistics).toBeVisible();

    // A different tab can replace the shared HttpOnly session cookie.
    await replaceSession("C");
    const readsBeforeWrite = sessionReads;
    await page.getByRole("button", { name: "Account settings", exact: true }).click();
    const email = page.getByLabel("Email", { exact: true });
    const password = page.getByLabel("Current password", { exact: true });
    const save = page.getByRole("button", { name: "Save", exact: true });
    await email.fill("other@example.test");
    await password.fill("browser-fixture-password");
    await save.click();
    await expect(page.getByRole("alert")).toContainText("The account could not be updated.");
    assert.equal(sessionReads, readsBeforeWrite + 1);
    assert.equal(accountWrites, 1, "session recovery does not replay an account write");
    await expect(email).toHaveValue("other@example.test");
    await password.fill("browser-fixture-password");
    await save.click();
    await expect(page.getByRole("alert")).toContainText("This email is already in use.");
    assert.equal(accountWrites, 2);

    await replaceSession("D");
    const replacedCookies = await context.cookies(origin);
    await page.getByRole("button", { name: "Sign out", exact: true }).click();
    const retry = page.getByRole("button", { name: "Retry sign out", exact: true });
    await expect(retry).toBeVisible();
    await expect(statistics).toHaveCount(0);
    assert.equal(logoutAttempts, 1);
    assert.equal(authorizedLogouts, 0);
    const readsBeforeRetry = sessionReads;
    const unavailable = page.waitForResponse(response =>
      response.url() === `${origin}/api/v1/auth/logout` && response.status() === 503);
    await retry.click();
    await unavailable;
    await expect(retry).toBeVisible();
    assert.equal(logoutAttempts, 2);
    assert.equal(sessionReads, readsBeforeRetry + 1);
    assert.deepEqual(await context.cookies(origin), replacedCookies);
    const signedOut = page.waitForResponse(response =>
      response.url() === `${origin}/api/v1/auth/logout` && response.status() === 204);
    await retry.click();
    await signedOut;
    await expect(signIn).toBeVisible();
    await expect(retry).toHaveCount(0);
    assert.equal(logoutAttempts, 3);
    assert.deepEqual(await context.cookies(origin), []);

    await email.fill(session.username);
    await page.getByLabel("Password", { exact: true }).fill("browser-fixture-password");
    await signIn.click();
    await expect(statistics).toBeVisible();
    await context.clearCookies({ name: cookieName });
    await page.getByRole("button", { name: "Refresh", exact: true }).click();
    await expect(signIn).toBeVisible();
    await expect(statistics).toHaveCount(0);
    console.log(`${browser.browserType().name()}: ${secure ? "HTTPS" : "HTTP"} administrator sign-in, session replacement, sign-out retry and expiry passed`);
  } finally {
    await context.close();
  }
}
