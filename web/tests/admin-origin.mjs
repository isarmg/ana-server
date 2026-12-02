import assert from "node:assert/strict";
import { expect } from "@playwright/test";
import { adminFixtureHost } from "./preview.mjs";

export async function checkAdminOrigin(browser, previewUrl, session, secure) {
  const origin = `${secure ? "https" : "http"}://${adminFixtureHost}`;
  const cookieName = secure ? "__Host-admin-ana-server-session" : "admin-http-ana-server-session";
  const cookie = `${cookieName}=${"B".repeat(43)}`;
  const cookieFlags = `Path=/; HttpOnly; SameSite=Strict${secure ? "; Secure" : ""}`;
  const context = await browser.newContext({ locale: "en", serviceWorkers: "block" });
  let logoutAttempts = 0;
  const accountStats = {
    total_users: 0, online_users: 0, unlimited_users: 0, used_bytes: 0,
    pending_bytes: 0, quota_bytes: 0, users: [], previous_cursor: null, next_cursor: null,
  };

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
      const authenticated = headers.cookie === cookie;
      const setCookie = value => ({ "set-cookie": `${value}; ${cookieFlags}` });
      switch (`${request.method()} ${url.pathname}`) {
        case "GET /api/v1/auth/session":
          if (authenticated) return route.fulfill({ json: session });
          return route.fulfill({
            status: 401,
            json: { code: "auth.session_required", message: "Sign in required", retryable: false },
          });
        case "POST /api/v1/auth/login":
          assert.equal(headers.origin, origin);
          assert.equal(authenticated, false);
          assert.deepEqual(request.postDataJSON(), {
            username: session.username, password: "browser-fixture-password",
          });
          return route.fulfill({ json: session, headers: setCookie(cookie) });
        case "GET /api/v1/admin/overview":
          assert.equal(authenticated, true);
          return route.fulfill({ json: accountStats });
        case "POST /api/v1/auth/logout":
          assert.equal(headers.origin, origin);
          assert.equal(authenticated, true);
          assert.equal(headers["x-csrf-token"], session.csrf_token);
          if (++logoutAttempts === 1) return route.fulfill({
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
    const cookies = await context.cookies(origin);
    assert.equal(cookies.length, 1);
    assert.equal(cookies[0].name, cookieName);
    assert.equal(cookies[0].secure, secure);
    assert.equal(cookies[0].httpOnly, true);
    assert.equal(cookies[0].sameSite, "Strict");
    assert.equal(cookies[0].domain, new URL(origin).hostname);
    await page.reload();
    await expect(statistics).toBeVisible();
    await page.getByRole("button", { name: "Sign out", exact: true }).click();
    const retry = page.getByRole("button", { name: "Retry sign out", exact: true });
    await expect(retry).toBeVisible();
    await expect(statistics).toHaveCount(0);
    assert.equal(logoutAttempts, 1);
    assert.deepEqual(await context.cookies(origin), cookies);
    const signedOut = page.waitForResponse(response =>
      response.url() === `${origin}/api/v1/auth/logout` && response.status() === 204);
    await retry.click();
    await signedOut;
    await expect(signIn).toBeVisible();
    await expect(retry).toHaveCount(0);
    assert.equal(logoutAttempts, 2);
    assert.deepEqual(await context.cookies(origin), []);
    console.log(`${browser.browserType().name()}: ${secure ? "HTTPS" : "HTTP"} administrator sign-in, restore and sign-out retry passed`);
  } finally {
    await context.close();
  }
}
