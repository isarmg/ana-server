import { checkAccountPage } from "./account-page.mjs";
import { checkAdminOrigin } from "./admin-origin.mjs";
import { rangeEditor, checkDateRangeValidation } from "./date-range.mjs";
import { checkWebLanguage } from "./language.mjs";
import assert from "node:assert/strict";
import { chromium, firefox, expect } from "@playwright/test";
import AxeBuilder from "@axe-core/playwright";
import { previewAdmin } from "./preview.mjs";

const session = { authenticated: true, user_id: "A".repeat(43), username: "admin@example.test", role: "admin", csrf_token: "A".repeat(43) };
async function assertLogControlsLayout(page) {
  const viewport = page.viewportSize();
  for (const width of [1838, 360]) {
    await page.setViewportSize({ width, height: viewport.height });
    const layout = await page.locator(".xcss-log-date-controls").evaluate(element => {
      const label = element.querySelector("label").getBoundingClientRect();
      const button = element.querySelector("button:last-child").getBoundingClientRect();
      const input = element.querySelector(".xcss-date-range-fields").getBoundingClientRect();
      const controls = element.getBoundingClientRect();
      const textTop = node => { const range = document.createRange(); range.selectNodeContents(node); return range.getBoundingClientRect().top; };
      const textOffset = textTop(element.querySelector("button:last-child")) - textTop(element.querySelector("label"));
      return { textOffset, rowOffset: button.top - label.top, leftOffset: input.left - label.left,
        rightOffset: input.right - button.right, widthOffset: controls.width - input.width,
        rowGap: input.top - Math.max(label.bottom, button.bottom), right: controls.right };
    });
    const positions = await page.getByRole("region", { name: "备份日志", exact: true }).evaluate(element => {
      const name = element.querySelector(".xcss-content-panel > p").getBoundingClientRect();
      const label = element.querySelector(".xcss-log-date-controls > label").getBoundingClientRect();
      const table = element.querySelector(".xcss-table-scroll").getBoundingClientRect();
      const pager = element.querySelector('nav[aria-label="日志分页"]').getBoundingClientRect();
      return { nameLeft: name.left-label.left, nameAbove: name.bottom<label.top, pagerBelow: pager.top>=table.bottom, rightAligned: Math.abs(pager.right-table.right)<1 };
    });
    assert.ok(Math.abs(positions.nameLeft)<1 && positions.nameAbove && positions.pagerBelow && positions.rightAligned, JSON.stringify(positions));
    assert.ok(Math.abs(layout.textOffset) <= 1 && Math.abs(layout.rowOffset) < 1 && Math.abs(layout.leftOffset) < 1 && Math.abs(layout.rightOffset) < 1 && Math.abs(layout.widthOffset) < 1, JSON.stringify(layout));
    assert.ok(layout.rowGap >= 7 && layout.rowGap <= 9 && layout.right <= width, JSON.stringify(layout));
  }
  await page.setViewportSize(viewport);
}
async function assertColumnContentAlignment(table) {
  const offsets = await table.evaluate(element => {
    const textStart = cell => {
      const walker = document.createTreeWalker(cell, NodeFilter.SHOW_TEXT); let text;
      while ((text = walker.nextNode()) && !text.textContent.trim()) {}
      if (!text) throw new Error("table cell has no visible text");
      const range = document.createRange(); range.selectNodeContents(text);
      return range.getBoundingClientRect().left;
    };
    const contentStart = cell => textStart(cell);
    const headings = [...element.querySelectorAll("thead th")], values = [...element.querySelector("tbody tr").children];
    if (headings.length !== values.length) throw new Error("table column count mismatch");
    return headings.map((heading, index) => Math.abs(textStart(heading) - contentStart(values[index])));
  });
  assert.ok(offsets.every(offset => offset < 0.5), `column content offsets: ${JSON.stringify(offsets)}`);
}
async function expectSvgCorners(surface, width, fill) {
  await expect(surface).toHaveCSS("border-image-source", /data:image\/svg\+xml,/);
  await expect(surface).toHaveCSS("border-image-width", width);
  if (fill) {
    await expect(surface).toHaveCSS("border-image-source", new RegExp(`%22${encodeURIComponent(fill)}%22`));
  }
}
const time = "2026-09-04T00:00:00Z", userId = "018f1f4b-7a5d-7b5f-8d31-123456789abc";
const instanceId = "018f1f4b-7a5d-7b5f-8d31-123456789abd";
const secondInstanceId = "018f1f4b-7a5d-7b5f-8d31-123456789abf";
const serverDate = "2042-07-06", previousDate = "2042-07-05";
const logBudgetPadding = "x".repeat(128 * 1024);
function instance(overrides = {}) {
  return { id: instanceId, name: "验收手机", platform: "android", status: "active", online: false, created_at: time, last_seen_at: "", ...overrides };
}
function backupUser(overrides = {}) {
  return { id: userId, username: "backup@example.test", display_name: "验收备份账户", storage_path: "blobs/acceptance", quota_bytes: 123456789,
    used_bytes: 1024, pending_bytes: 512, device_count: 1, resource_count: 3, created_at: time, last_seen_at: time,
    instances: [instance()], ...overrides };
}
function onlineDeviceCount(instances) {
  return instances.filter(device => device.status === "active" && device.online).length;
}
async function openAccountForm(page) {
  await page.getByRole("button", { name: "新建账号", exact: true }).click();
  await page.getByLabel("邮箱", { exact: true }).fill("new.backup@example.test");
  await page.getByLabel("显示名称", { exact: true }).fill("新账号");
  await page.getByLabel("密码（至少 12 字节）", { exact: true }).fill("a-sample-backup-password");
}

const server = await previewAdmin();
const adminUrl = new URL("/admin/", server.origin);
try {
  for (const engine of [chromium, firefox]) {
    const browser = await engine.launch();
    try {
      const context = await browser.newContext({ locale: "zh-CN", timezoneId: "UTC", viewport: { width: 390, height: 844 } });
      const page = await context.newPage(), errors = [], mutations = [];
      const logQueries = [], overviewQueries = [], detailQueries = [];
      let users = [backupUser({ device_count: 2, instances: [instance(), instance({
        id: secondInstanceId, name: "验收平板", platform: "ios", online: true, last_seen_at: time,
      })] })], failCreate = true, failDelete = true, oversizeNextLog = false;
      let failOverview = false, failDetails = false;
      const expectedQuotaUpdates = [123456789, 107374182];
      const profileRequests = [];
      let holdQuotaResponse = false, releaseQuotaResponse;
      let loseRevokeResponse = false;
      page.on("pageerror", error => errors.push(error.message));
      await page.route("**/api/v1/**", async route => {
        const request = route.request(), path = new URL(request.url()).pathname, method = request.method();
        if (path === "/api/v1/auth/session") return route.fulfill({ json: session });
        if (method !== "GET") {
          assert.equal(request.headers()["x-csrf-token"], session.csrf_token);
          mutations.push({ path, method });
        }
        if (path === "/api/v1/admin/overview") {
          const cursor = new URL(request.url()).searchParams.get("cursor"); overviewQueries.push(cursor);
          if (failOverview) {
            failOverview = false;
            return route.fulfill({
              status: 503,
              json: {code:"platform.unavailable", message:"Unavailable", retryable:true},
            });
          }
          const fold = value => value.replace(/[A-Z]/g, letter => letter.toLowerCase());
          const compare = (left, right) => {
            for (const [a,b] of [[fold(left.display_name),fold(right.display_name)], [left.display_name,right.display_name], [left.id,right.id]]) {
              if (a !== b) return a < b ? -1 : 1;
            }
            return 0;
          };
          const all = users.toSorted(compare);
          const anchor = cursor === null ? null : JSON.parse(Buffer.from(cursor, "base64url").toString());
          let eligible = anchor === null ? all : all.filter(user => anchor.before ? compare(user,{display_name:anchor.name,id:anchor.id})<0 : compare(user,{display_name:anchor.name,id:anchor.id})>0);
          if (anchor?.before) eligible = eligible.toReversed();
          let pageUsers = eligible.slice(0,50); if (anchor?.before) pageUsers = pageUsers.toReversed();
          const encode = (user,before) => Buffer.from(JSON.stringify({name:user.display_name,id:user.id,before})).toString("base64url");
          return route.fulfill({json:{users:pageUsers.map(({ instances, ...user }) => ({
            ...user, online_device_count: onlineDeviceCount(instances),
          })),
            previous_cursor:pageUsers.length && all.some(user => compare(user,pageUsers[0])<0) ? encode(pageUsers[0],true) : null,
            next_cursor:pageUsers.length && all.some(user => compare(user,pageUsers.at(-1))>0) ? encode(pageUsers.at(-1),false) : null,
            total_users: users.length, online_users:users.filter(user=>onlineDeviceCount(user.instances)>0).length,
            unlimited_users:users.filter(user=>user.quota_bytes===0).length,
            used_bytes:users.reduce((sum,user)=>sum+user.used_bytes,0),
            pending_bytes:users.reduce((sum,user)=>sum+user.pending_bytes,0),
            quota_bytes:users.reduce((sum,user)=>sum+user.quota_bytes,0),
          }});
        }
        if (/^\/api\/v1\/admin\/users\/[^/]+$/.test(path) && method === "GET") {
          const id = path.split("/").at(-1); detailQueries.push(id);
          if (failDetails) {
            failDetails = false;
            return route.fulfill({ status: 503, json: {
              code: "platform.unavailable", message: "Unavailable", retryable: true,
            } });
          }
          const user = users.find(user=>user.id===id);
          return user ? route.fulfill({json:user}) : route.fulfill({status:404,json:{code:"platform.not_found",message:"not found",retryable:false,request_id:"fixture-not-found"}});
        }
        if (path === "/api/v1/admin/logs") {
          const params = new URL(request.url()).searchParams;
          const date = params.get("date");
          const startDate = params.get("start_date"), endDate = params.get("end_date");
          const scope = params.get("instance_id") ?? "all";
          const cursor = params.get("cursor");
          logQueries.push(date);
          if (cursor !== null && date === null && startDate === null) {
            return route.fulfill({
              status: 400,
              json: {code:"platform.bad_request", message:"cursor requires an explicit date range", retryable:false},
            });
          }
          assert.ok(date === null || date === serverDate || date === previousDate);
          assert.ok(scope === "all" || scope === instanceId || users.some(user => user.instances.some(instance => instance.id === scope)));
          const actualDate = date ?? startDate ?? serverDate;
          const cursorDate = endDate ? `${actualDate}/${endDate}` : actualDate;
          const allLogs = (actualDate === previousDate && endDate === null
            ? [{ sequence: 1, action: "account.password.set", entity_id: userId, occurred_at: `${previousDate} 23:59:59 +08:00` }]
            : Array.from({ length: 225 }, (_, index) => ({ sequence: 226 - index, action: `fixture.audit.${224 - index}`, entity_id: index < 5 ? "018f1f4b-7a5d-7b5f-8d31-000000000001" : instanceId, occurred_at: `${serverDate} 00:00:00 +08:00` }))).filter(log => scope === "all" || log.entity_id === scope);
          let eligible = allLogs;
          if (cursor !== null) {
            const parts = cursor.split(":");
            assert.equal(parts[0], cursorDate); assert.equal(parts[1], scope);
            eligible = allLogs.filter(log => parts[2] === "older" ? log.sequence < Number(parts[3]) : log.sequence > Number(parts[3]));
            if (parts[2] === "newer") eligible = eligible.toReversed();
          }
          let logs = eligible.slice(0, 50);
          if (cursor?.split(":")[2] === "newer") logs = logs.toReversed();
          const previous_cursor = logs.length && allLogs.some(log => log.sequence > logs[0].sequence) ? `${cursorDate}:${scope}:newer:${logs[0].sequence}` : null;
          const next_cursor = logs.length && allLogs.some(log => log.sequence < logs.at(-1).sequence) ? `${cursorDate}:${scope}:older:${logs.at(-1).sequence}` : null;
          const padding = oversizeNextLog ? "x".repeat(1024 * 1024 + 1) : logBudgetPadding;
          oversizeNextLog = false;
          return route.fulfill({json: { date: actualDate, ...(endDate ? {end_date:endDate} : {}), instance_id: scope === "all" ? null : scope, logs, previous_cursor, next_cursor, transport_budget_fixture: padding }});
        }

        if (path === `/api/v1/admin/users/${userId}` && method === "PUT") {
          const input = request.postDataJSON();
          profileRequests.push(input);
          const { basis, ...profile } = input;
          const current = Object.fromEntries(Object.keys(profile).map(field => [field, users[0][field]]));
          if (basis && Object.keys(current).some(field => basis[field] !== current[field])) {
            return route.fulfill({ status: 409, json: {
              code: "admin.profile_changed", message: "account settings changed", retryable: false,
            } });
          }
          assert.deepEqual(basis, current);
          if (profile.storage_path === "blobs/assigned-elsewhere") {
            return route.fulfill({status: 409, json: {
              code: "conflict", message: "storage path overlap",
              retryable: false, request_id: "path-conflict-123",
            }});
          }
          if (profile.storage_path !== current.storage_path && (users[0].used_bytes || users[0].pending_bytes)) {
            return route.fulfill({ status: 409, json: {
              code: "admin.storage_in_use", message: "storage_path cannot change",
              retryable: false, request_id: "storage-in-use-123",
            } });
          }
          if (expectedQuotaUpdates.length) assert.equal(input.quota_bytes, expectedQuotaUpdates.shift());
          Object.assign(users[0], profile);
          if (holdQuotaResponse) await new Promise(resolve => { releaseQuotaResponse = resolve; });
          return route.fulfill({ json: users[0] });
        }
        if (path === "/api/v1/admin/users" && method === "POST") {
          const input = request.postDataJSON();
          assert.deepEqual(input, { username: "new.backup@example.test", display_name: "新账号", password: "a-sample-backup-password" });
          if (failCreate) { failCreate = false; return route.fulfill({ status: 500, json: { code: "platform.internal", message: "SECRET", retryable: false, request_id: "create-failure-123" } }); }
          const created = backupUser({ id: "018f1f4b-7a5d-7b5f-8d31-123456789abe", username: input.username, display_name: input.display_name,
            storage_path: "blobs/automatic", quota_bytes: 107374182400, instances: [], used_bytes: 0, pending_bytes: 0, device_count: 0, resource_count: 0 });
          users.push(created);
          return route.fulfill({ status: 201, json: created });
        }
        if (path === "/api/v1/admin/users/018f1f4b-7a5d-7b5f-8d31-123456789abe/password" && method === "PUT") {
          assert.deepEqual(request.postDataJSON(), { username: "new.backup@example.test", password: "a-replacement-password" });
          return route.fulfill({ status: 204 });
        }
        const revokeMatch = path.match(/^\/api\/v1\/admin\/instances\/([^/]+)\/revoke$/);
        if (revokeMatch && method === "POST") {
          const target = users.flatMap(user => user.instances).find(item => item.id === revokeMatch[1]);
          assert.ok(target);
          if (target.status !== "revoked") {
            target.status = "revoked";
            target.online = false;
          }
          if (loseRevokeResponse) { loseRevokeResponse = false; return route.abort("failed"); }
          return route.fulfill({ status: 204 });
        }
        const removeMatch = path.match(/^\/api\/v1\/admin\/instances\/([^/]+)$/);
        if (removeMatch && method === "DELETE") {
          const target = users.flatMap(user => user.instances).find(item => item.id === removeMatch[1]);
          if (failDelete && target?.status === "revoked") {
            failDelete = false;
            return route.fulfill({ status: 409, json: { code: "conflict", message: "SECRET backup path", retryable: false, request_id: "delete-failure-123" } });
          }
          for (const user of users) {
            const current = user.instances.find(item => item.id === removeMatch[1]);
            if (!current) continue;
            if (current.status !== "revoked") return route.fulfill({ status: 409, json: { code: "conflict", message: "Revoke before deleting", retryable: false } });
            user.instances = user.instances.filter(item => item.id !== current.id);
            user.device_count = user.instances.length;
          }
          return route.fulfill({ status: 204 });
        }
        throw new Error(`Unexpected API request ${method} ${path}`);
      });

      await page.goto(adminUrl.href);
      await expect(page.getByRole("button", { name: "账号列表", exact: true })).toHaveAttribute("aria-pressed", "true", { timeout: 30_000 });
      const statistics = page.getByRole("table", { name: "账号统计" });
      await expect(page.locator("h2").filter({ hasText: /^(账号|账号列表|统计)$/ })).toHaveCount(0);
      await page.setViewportSize({ width: 1838, height: 900 });
      const statisticPositions = await statistics.locator("tbody tr").evaluateAll(rows => rows.map(row => ({ label: row.querySelector("th").getBoundingClientRect().top, value: row.querySelector("td").getBoundingClientRect().top })));
      assert.equal(statisticPositions.length, 4);
      assert.ok(statisticPositions.every(row => Math.abs(row.label - statisticPositions[0].label) < 1 && Math.abs(row.value - row.label) < 1), JSON.stringify(statisticPositions));
      await page.setViewportSize({ width: 390, height: 844 });
      await expect(statistics.getByRole("columnheader")).toHaveText(["统计项", "总数 / 在线"]);
      await expect(statistics.getByRole("row").nth(1).locator("th, td")).toHaveText(["账号总数 / 在线", "1 / 1"]);
      const accountTable = page.getByRole("table", { name: "账号列表" });
      await expect(accountTable.getByRole("link", { name: "验收备份账户" })).toBeVisible();
      await expectSvgCorners(accountTable.locator(".."), "16px");
      await checkAccountPage(page);
      const accountNameStyle = await accountTable.getByRole("link", { name: "验收备份账户" }).evaluate(element => ({ color: getComputedStyle(element).color, parentColor: getComputedStyle(element.parentElement).color, decoration: getComputedStyle(element).textDecorationLine }));
      assert.equal(accountNameStyle.color, accountNameStyle.parentColor);
      assert.equal(accountNameStyle.decoration, "none");
      await expect(accountTable.getByRole("columnheader")).toHaveText(["账号", "在线设备 / 总数", "最后在线", "已用容量 / 配额"]);
      const accountRow = accountTable.locator("tbody tr").first();
      await expect(accountRow.getByRole("cell")).toHaveText(["1 / 2", "2026/9/4 00:00:00 UTC", "1.0 KiB / 118 MiB"]);
      await expect(accountRow.getByRole("button")).toHaveCount(0);
      await expect(accountTable).not.toContainText(instanceId);
      assert.ok((await accountTable.locator("th, td").evaluateAll(elements => elements.map(element => getComputedStyle(element).textAlign))).every(value => value === "left"));
      await assertColumnContentAlignment(accountTable);
      await expect(page.getByRole("complementary")).toHaveCount(0);
      assert.deepEqual((await new AxeBuilder({ page }).withTags(["wcag2a", "wcag2aa", "wcag21aa"]).analyze()).violations, []);
      assert.ok(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth));
      await accountRow.getByRole("link").click();
      const phone = page.getByRole("region", { name: "验收手机", exact: true });
      const tablet = page.getByRole("region", { name: "验收平板", exact: true });
      await expect(phone.locator("dd").nth(1)).toHaveText(instanceId);
      await expect(phone.locator("dd").nth(2)).toHaveText("android");
      await expect(tablet.locator("dd").nth(1)).toHaveText(secondInstanceId);
      await expect(tablet.locator("dd").nth(2)).toHaveText("ios");
      await tablet.getByRole("button", { name: "撤销设备", exact: true }).click();
      const tabletDialog = page.getByRole("dialog", { name: "撤销设备", exact: true });
      await expectSvgCorners(tabletDialog, "16px");
      await expect(tabletDialog).toContainText("验收平板");
      await tabletDialog.getByRole("button", { name: "取消", exact: true }).click();
      assert.equal(mutations.length, 0);
      users[0].instances.pop();
      users[0].device_count = 1;
      await page.getByRole("button", { name: "账号列表", exact: true }).click();
      await expect(accountRow.getByRole("cell").first()).toHaveText("0 / 1");
      const globalRefresh = page.getByRole("group", { name: "全局操作" }).getByRole("button", { name: "刷新", exact: true });
      failOverview = true;
      await globalRefresh.click();
      await expect(page.getByText("备份数据暂不可用，请重试。")).toBeVisible();
      await expect(accountTable.getByRole("link", { name: "验收备份账户" })).toHaveCount(0);
      await globalRefresh.click();
      await expect(accountTable.getByRole("link", { name: "验收备份账户" })).toBeVisible();

      await openAccountForm(page);
      const displayName = page.getByLabel("显示名称", { exact: true });
      const fullName = "𠮷".repeat(32);
      const paddedName = "\u00a0" + fullName + " ";
      await displayName.fill(paddedName);
      assert.deepEqual(await displayName.evaluate(input => [
        input.validity.valid, new FormData(input.form).get(input.name),
      ]), [true, paddedName], "32 Unicode characters survive input and form serialization");
      await displayName.fill(fullName + "𠮷");
      assert.ok(await displayName.evaluate(input => input.validity.patternMismatch), "33 characters are invalid");
      await displayName.fill(" \u00a0 ");
      assert.ok(await displayName.evaluate(input => input.validity.patternMismatch), "trimmed empty display names are invalid");
      await displayName.fill("");
      assert.ok(await displayName.evaluate(input => input.validity.valueMissing), "empty fields remain required");
      await displayName.fill("新账号");
      await page.getByRole("button", { name: "创建账号", exact: true }).click();
      await expect(page.getByRole("alert")).toContainText("create-failure-123");
      await expect(page.locator("body")).not.toContainText("SECRET");
      await page.getByRole("button", { name: "创建账号", exact: true }).click();
      await expect(page.getByRole("heading", { name: "重设账号密码", exact: true })).toBeVisible();
      await page.getByLabel("密码（至少 12 字节）", { exact: true }).fill("a-replacement-password");
      await page.getByRole("button", { name: "保存密码", exact: true }).click();
      await expect(page.getByLabel("密码（至少 12 字节）", { exact: true })).toHaveValue("");
      assert.ok(mutations.some(item => item.path.endsWith("/password")));
      const passwordSaved = page.getByRole("status").filter({ hasText: "密码已保存" });
      await expect(passwordSaved.getByRole("button", { name: "关闭通知", exact: true })).toBeVisible();
      await expect(page.getByRole("button", { name: "关闭通知", exact: true })).toHaveCount(0, { timeout: 7_000 });
      const createdAccount = users.find(user => user.username === "new.backup@example.test");
      createdAccount.instances = [instance({ id: "018f1f4b-7a5d-7b5f-8d31-000000000001", name: "新设备", status: "active" })];
      createdAccount.device_count = 1;
      await page.getByRole("button", { name: "账号列表", exact: true }).click();
      await expect(page.getByRole("link", { name: "新账号", exact: true })).toBeVisible();
      await page.getByRole("link", { name: "验收备份账户", exact: true }).click();
      await expect(page.getByRole("button", { name: "详细信息", exact: true })).toHaveAttribute("aria-pressed", "true");
      await expect(page.getByRole("link", { name: "返回账号列表", exact: true })).toHaveCount(0);
      const accountDetails = page.getByRole("region", { name: "备份账号信息" });
      await expect(accountDetails.getByRole("heading", { name: "验收备份账户", exact: true })).toBeVisible();
      await expectSvgCorners(accountDetails, "16px");
      await expect(accountDetails.getByText("账号名称", { exact: true })).toBeVisible();
      await expect(accountDetails.getByText("设备 ID", { exact: true })).toHaveCount(0);
      await expect(phone.getByText("设备 ID", { exact: true })).toBeVisible();
      await expect(phone).toContainText(instanceId);
      await expect(page.getByRole("region", { name: "账号设置" })).toBeVisible();
      await expect(page.getByRole("region", { name: "备份状态", exact: true })).toBeVisible();
      await expect(page.getByRole("form", { name: "编辑备份账号 验收备份账户", exact: true }).getByLabel("密码")).toHaveCount(0);
      await expect(page.getByRole("complementary")).toHaveCount(0);
      const editForm = page.getByRole("form", { name: "编辑备份账号 验收备份账户", exact: true });
      const storageField = editForm.getByLabel("存储路径", { exact: true });
      await expectSvgCorners(accountDetails, "16px", "#f2f2f2");
      await expectSvgCorners(storageField, "10px", "#e3e3e3");
      await editForm.getByLabel("账号名称", { exact: true }).focus();
      await page.keyboard.press("Tab");
      await expect(storageField).toBeFocused();
      await expect(storageField).toHaveCSS("outline-style", "solid");
      await expect(storageField).toHaveCSS("outline-width", "2px");

      await page.emulateMedia({ colorScheme: "dark" });
      await expectSvgCorners(accountDetails, "16px", "#252c31");
      await expectSvgCorners(storageField, "10px", "#354047");
      await page.emulateMedia({ forcedColors: "active" });
      await expect(accountDetails).toHaveCSS("border-image-source", "none");
      await expect(accountDetails).toHaveCSS("border-top-width", "1px");
      await expect(storageField).toHaveCSS("border-image-source", "none");
      await expect(storageField).toHaveCSS("outline-style", "solid");
      await page.emulateMedia({ forcedColors: "none" });
      await expectSvgCorners(storageField, "10px", "#354047");
      await page.getByRole("button", { name: "切换到浅色模式", exact: true }).click();
      await expectSvgCorners(accountDetails, "16px", "#f2f2f2");
      await expectSvgCorners(storageField, "10px", "#e3e3e3");

      const originalForm = await editForm.elementHandle();
      const detailRequestsBeforeSave = detailQueries.length;
      holdQuotaResponse = true;
      await editForm.getByRole("button", { name: "保存设置" }).click();
      await expect.poll(() => expectedQuotaUpdates.length).toBe(1);
      await expect.poll(() => typeof releaseQuotaResponse).toBe("function");
      await expect(editForm.getByRole("button", { name: "正在保存…" })).toBeDisabled();
      await expect(editForm.getByLabel("配额（GiB，0 表示不限）")).not.toBeEditable();
      holdQuotaResponse = false;
      releaseQuotaResponse();
      await editForm.getByLabel("配额（GiB，0 表示不限）").fill("0.1");
      await editForm.getByRole("button", { name: "保存设置" }).click();
      await expect.poll(() => users[0].quota_bytes).toBe(107374182);
      await expect(editForm).toHaveAttribute("aria-busy", "false");
      assert.equal(detailQueries.length, detailRequestsBeforeSave, "validated save responses must not fetch and recreate the editable details form");
      assert.ok(await originalForm.evaluate(element => element.isConnected), "rapid consecutive saves must preserve the original editable form and its second draft");

      const profileForm = page.getByRole("region", { name: "账号设置", exact: true }).getByRole("form");
      const profileName = profileForm.getByLabel("账号名称");
      const profilePath = profileForm.getByLabel("存储路径");
      const profileQuota = profileForm.getByLabel("配额（GiB，0 表示不限）");
      const saveProfile = profileForm.getByRole("button", { name: "保存设置", exact: true });
      await profileName.fill(`\u0085${fullName}\u00a0`);
      await expect(saveProfile).toBeEnabled();
      await profileName.fill("验收备份账户");
      await profileQuota.fill("0.2");
      users[0].storage_path = "blobs/refreshed";
      failDetails = true;
      await globalRefresh.click();
      await expect(profileForm).toBeHidden();
      await page.getByRole("button", { name: "重试", exact: true }).click();
      await expect(profilePath).toHaveValue("blobs/refreshed");
      await expect(profileQuota).toHaveValue("0.2");
      const beforeFresh = profileRequests.length;
      await saveProfile.click();
      await expect.poll(() => profileRequests.length).toBe(beforeFresh + 1);
      assert.equal(profileRequests.at(-1).storage_path, "blobs/refreshed");
      await expect(profileForm).toHaveAttribute("aria-busy", "false");

      await profileName.fill("本地草稿");
      await profileQuota.fill("0.3");
      users[0].display_name = "其他会话的新名称";
      const beforeStale = profileRequests.length;
      await saveProfile.click();
      const conflict = profileForm.getByRole("alert");
      await expect(conflict).toContainText("以下字段已在服务器上更改");
      await expect(conflict).toContainText("账号名称");
      await expect(profileName).toHaveValue("本地草稿");
      await expect(saveProfile).toBeDisabled();
      assert.equal(profileRequests.length, beforeStale + 1, "the stale write must not be retried automatically");
      assert.equal(users[0].display_name, "其他会话的新名称");
      await conflict.getByRole("button", { name: "使用服务器当前值" }).click();
      await expect(profileName).toHaveValue("其他会话的新名称");
      await expect(profileQuota).toHaveValue("0.3");
      await saveProfile.click();
      await expect.poll(() => users[0].quota_bytes).toBe(322122547);
      await expect(profileForm).toHaveAttribute("aria-busy", "false");
      assert.equal(users[0].display_name, "其他会话的新名称");
      await profilePath.fill("blobs/assigned-elsewhere");
      await saveProfile.click();
      await expect(conflict).toContainText("path-conflict-123");
      await expect(conflict).toContainText("请检查名称、路径和配额");
      await profilePath.fill("blobs/rejected");
      await profileQuota.fill("0.4");
      await saveProfile.click();
      await expect(conflict).toContainText("恢复原路径后可保存其他设置");
      await expect(conflict).toContainText("storage-in-use-123");
      await expect(conflict).not.toContainText("storage_path cannot change");
      assert.equal(users[0].storage_path, "blobs/refreshed");
      assert.equal(users[0].quota_bytes, 322122547);
      await expect(profileQuota).toHaveValue("0.4");
      await profilePath.fill("blobs/refreshed");
      await saveProfile.click();
      await expect.poll(() => users[0].quota_bytes).toBe(429496730);
      await expect(profileForm).toHaveAttribute("aria-busy", "false");
      await expect(conflict).toHaveCount(0);
      users[0].display_name = "验收备份账户";
      await globalRefresh.click();
      await expect(accountDetails.getByRole("heading", { name: "验收备份账户", exact: true })).toBeVisible();

      loseRevokeResponse = true;
      const revokeCount = () => mutations.filter(item => item.path.endsWith("/revoke")).length;
      await page.getByRole("button", { name: "撤销设备", exact: true }).click();
      const revokeDialog = page.getByRole("dialog", { name: "撤销设备", exact: true });
      await revokeDialog.getByRole("button", { name: "确认", exact: true }).click();
      await expect(revokeDialog.getByRole("alert")).toBeVisible();
      assert.equal(users[0].instances[0].status, "revoked");
      await revokeDialog.getByRole("button", { name: "确认", exact: true }).click();
      await expect(revokeDialog).toHaveCount(0);
      assert.equal(revokeCount(), 2, "retry must repeat revocation, never permanent deletion");
      assert.ok(users.some(user => user.id === userId), "a lost cancellation response must not delete the account");
      await expect(page.getByText("已撤销", { exact: true })).toBeVisible();
      failDelete = true;
      await phone.getByRole("button", { name: "删除设备", exact: true }).click();
      const deleteDialog = page.getByRole("dialog", { name: "删除设备", exact: true });
      const confirmDelete = deleteDialog.getByRole("button", { name: "确认", exact: true });
      await confirmDelete.click();
      await expect(deleteDialog.getByRole("alert")).toContainText("delete-failure-123");
      await expect(page.locator("body")).not.toContainText("SECRET backup path");
      await confirmDelete.click();
      await expect(phone).toHaveCount(0);

      await page.getByRole("button", { name: "账号列表", exact: true }).click();
      await page.getByRole("button", { name: "日志", exact: true }).click();
      const logDate = rangeEditor(page, "media-log-date");
      await logDate.expectValue(serverDate);
      await expect(page.getByRole("heading", { name: "日志", exact: true })).toHaveCount(0);
      await expect(page.getByText("按服务器日期显示所选日期的全部日志。", { exact: true })).toHaveCount(0);
      await assertLogControlsLayout(page);
      const logRows = page.getByRole("table").locator("tbody tr");
      await expect(logRows).toHaveCount(50);
      await expect(page.getByText("fixture.audit.224", { exact: true })).toBeVisible();
      assert.ok(logQueries.every(date => date === null), "initial date comes from the server response");
      const actions = [];
      for (let index = 0; index < 5; index++) {
        await expect(logRows).toHaveCount(index === 4 ? 25 : 50);
        await expect(logRows.first()).toContainText(`fixture.audit.${224 - index * 50}`);
        actions.push(...await logRows.locator("td:nth-child(2)").allTextContents());
        if (index < 4) {
          await page.getByRole("button", {name: "下一页", exact: true}).click();
          await expect.poll(() => logQueries.at(-1)).toBe(serverDate);
        }
      }
      assert.equal(actions.length, 225); assert.equal(new Set(actions).size, 225, "same-time pages must have no duplicate or missing events");
      await expect(page.getByText("fixture.audit.0", {exact:true})).toBeVisible();
      await expect(page.getByRole("button", {name:"下一页", exact:true})).toBeDisabled();
      await page.getByRole("button", {name:"上一页", exact:true}).click();
      await expect(logRows.first()).toContainText("fixture.audit.74");
      await expect(logRows).toHaveCount(50);
      await globalRefresh.click();
      await expect(logRows.first()).toContainText("fixture.audit.224");
      assert.equal(logQueries.at(-1), null, "refresh resets the cursor and resolves the current UTC date");
      await page.getByRole("button", {name:"下一页", exact:true}).click();
      await expect(logRows.first()).toContainText("fixture.audit.174");
      await page.getByRole("button", {name:"首页", exact:true}).click();
      await expect(logRows.first()).toContainText("fixture.audit.224");
      await expect(page.getByRole("button", {name:"上一页", exact:true})).toBeDisabled();
      oversizeNextLog = true;
      await page.getByRole("button", {name:"刷新日志", exact:true}).click();
      await expect(page.getByText("日志暂不可用，请重试。", {exact:true})).toBeVisible();
      await expect(page.getByRole("table")).toHaveCount(0);
      await page.getByRole("button", {name:"重试", exact:true}).click();
      await expect(logRows).toHaveCount(50);
      await checkDateRangeValidation(logDate, () => logQueries.length, previousDate, serverDate);
      await expect(logRows).toHaveCount(50);
      await logDate.draft(previousDate);
      await page.getByRole("button", { name: "刷新日志", exact: true }).click();
      await expect(page.getByText("account.password.set", { exact: true })).toBeVisible();
      await expect(page.getByRole("table").locator("tbody tr")).toHaveCount(1);
      assert.equal(logQueries.at(-1), previousDate);
      await page.getByRole("button", { name: "刷新日志", exact: true }).click();
      await expect.poll(() => logQueries.filter(date => date === previousDate).length).toBe(2);
      await page.getByRole("group", { name: "全局操作" }).getByRole("button", { name: "刷新", exact: true }).click();
      await expect.poll(() => logQueries.filter(date => date === previousDate).length).toBe(3);
      await logDate.expectValue(previousDate);
      await logDate.fill("");
      await expect(page.getByRole("region", { name: "备份日志", exact: true })).toContainText("请输入有效的年月日。");
      await expect(page.getByRole("button", { name: "刷新日志", exact: true })).toBeDisabled();
      await expect(page.getByRole("region", { name: "备份日志", exact: true }).getByRole("alert")).toHaveCount(1);
      const secondInstance = instance({id:"018f1f4b-7a5d-7b5f-8d31-000000000002", name:"备用设备"});
      createdAccount.instances.push(secondInstance);
      createdAccount.device_count = 2;
      await page.goto(new URL(`#details/${createdAccount.id}`, adminUrl).href);
      await page.getByRole("link", { name: "设备日志: 备用设备", exact: true }).click();
      await expect(page.getByText("设备：备用设备", {exact:true})).toBeVisible();
      const scopedLogs = page.getByRole("table", { name: "备份日志记录", exact: true });
      await expect(scopedLogs).toBeVisible();
      await expect(scopedLogs.locator("tbody tr")).toHaveCount(0);
      await page.getByRole("button", {name:"日志", exact:true}).click();
      assert.equal(new URL(page.url()).hash, `#logs/${createdAccount.id}/${secondInstance.id}`);
      const beforeInvalidScope = logQueries.length;
      const userResolved = page.waitForResponse(response => response.status() === 200 &&
        new URL(response.url()).pathname === `/api/v1/admin/users/${createdAccount.id}`);
      await page.goto(new URL(`#logs/${createdAccount.id}/`, adminUrl).href);
      await userResolved;
      await expect(page.getByText("设备：未选择设备", { exact: true })).toBeVisible();
      await expect(scopedLogs).toHaveCount(0);
      assert.equal(logQueries.length, beforeInvalidScope, "An invalid device scope must not query logs");
      createdAccount.instances.pop();
      createdAccount.device_count = 1;
      await page.goto(new URL("#details/018f1f4b-7a5d-7b5f-8d31-123456789abe", adminUrl).href);
      await expect(page.getByRole("button", { name: "详细信息", exact: true })).toHaveAttribute("aria-pressed", "true");
      await expect(page.getByRole("form", { name: "编辑备份账号 新账号", exact: true })).toBeVisible();
      await page.getByRole("button", {name: "日志", exact:true}).click();
      await expect(page.getByText("设备：新设备", {exact:true})).toBeVisible();
      await expect(page.getByRole("table").locator("tbody tr")).toHaveCount(5);
      await assertLogControlsLayout(page);
      await expect(page.getByRole("table")).not.toContainText(instanceId);
      await page.getByRole("button", {name:"全部设备", exact:true}).click();
      await expect(page.getByText("设备：全部设备", {exact:true})).toBeVisible();
      await page.goto(new URL("#details/018f1f4b-7a5d-7b5f-8d31-123456789abe", adminUrl).href);
      await expect(page.getByRole("button", {name:"详细信息", exact:true})).toBeEnabled();
      await checkWebLanguage(page, { routes: [["details/018f1f4b-7a5d-7b5f-8d31-123456789abe", "Details"], ["accounts", "Account list"], ["logs", "Logs"]], names: ["新账号", "新设备", "验收备份账户"] });
      await page.goto(new URL("#details/018f1f4b-7a5d-7b5f-8d31-123456789abe", adminUrl).href);
      await page.getByRole("button", { name: "撤销设备", exact: true }).click();
      await page.getByRole("dialog").getByRole("button", { name: "确认", exact: true }).click();
      await page.getByRole("button", { name: "删除设备", exact: true }).click();
      failDelete = false;
      await page.getByRole("dialog", { name: "删除设备", exact: true }).getByRole("button", { name: "确认", exact: true }).click();
      await expect(page.getByRole("button", { name: "删除设备", exact: true })).toHaveCount(0);
      await page.getByRole("button", { name: "账号列表", exact: true }).click();
      await expect(page.getByRole("link", { name: "新账号", exact: true })).toBeVisible();
      await expect(page.getByRole("alert")).toHaveCount(0);
      // More than two pages with identical names must retain stable UUID order.
      users = Array.from({length:125}, (_,index)=>backupUser({
        id:`018f1f4b-7a5d-7b5f-8d31-${String(index+100000000000).padStart(12,"0")}`,
        username:`bulk.${index}@example.test`,display_name:"同名账号",used_bytes:1,pending_bytes:0,quota_bytes:1073741824,
        instances:[instance({id:`018f1f4b-7a5d-7b5f-8d31-${String(index+200000000000).padStart(12,"0")}`,name:"同名设备",status:"active",online:index%2===0})],
      }));
      // Reload with a distinct set of accounts to exercise pagination.
      await page.reload();
      const rows = accountTable.locator("tbody tr"), navigation = page.getByRole("navigation",{name:"账号分页",exact:true});
      const visited = [];
      for(let index=0;index<3;index++) {
        await expect(rows).toHaveCount(index===2?25:50);
        await expect(rows.first().getByRole("link")).toHaveAttribute("href",`#details/${users[index*50].id}`);
        await expect(statistics.getByRole("row").nth(1)).toContainText("125 / 63");
        await expect(statistics.getByRole("row").nth(2)).toContainText("125 B");
        visited.push(...await rows.getByRole("link").evaluateAll(links=>links.map(link=>link.getAttribute("href"))));
        if(index<2)await navigation.getByRole("button",{name:"下一页",exact:true}).click();
      }
      assert.equal(visited.length,125);assert.equal(new Set(visited).size,125);
      await expect(navigation.getByRole("button",{name:"下一页",exact:true})).toBeDisabled();
      await navigation.getByRole("button",{name:"上一页",exact:true}).click();
      await expect(rows.first().getByRole("link")).toHaveAttribute("href",`#details/${users[50].id}`);
      const firstPage = navigation.getByRole("button", { name: "首页", exact: true });
      await firstPage.click();
      await expect(rows.first().getByRole("link")).toHaveAttribute("href", `#details/${users[0].id}`);
      assert.equal(overviewQueries.at(-1), null, "first overview page omits the cursor");
      await expect(firstPage).toBeDisabled();
      await navigation.getByRole("button", { name: "下一页", exact: true }).click();
      await expect(rows.first().getByRole("link")).toHaveAttribute("href", `#details/${users[50].id}`);
      const overviewBeforeDetails = overviewQueries.length;
      await page.evaluate(id=>{window.location.hash=`details/${id}`},users[124].id);
      await expect(page.getByRole("form",{name:"编辑备份账号 同名账号",exact:true})).toBeVisible();
      assert.equal(overviewQueries.length,overviewBeforeDetails,"details must query its ID without loading a list page");
      assert.equal(detailQueries.at(-1),users[124].id);
      await page.getByRole("button",{name:"账号列表",exact:true}).click();
      await expect(rows).toHaveCount(50);
      await navigation.getByRole("button",{name:"下一页",exact:true}).click();
      const removed = users[50].id;
      await expect(rows.first().getByRole("link")).toHaveAttribute("href",`#details/${removed}`);
      await rows.first().getByRole("link").click();
      await page.getByRole("button", { name: "撤销设备", exact: true }).click();
      await page.getByRole("dialog", { name: "撤销设备", exact: true }).getByRole("button", { name: "确认", exact: true }).click();
      const deleteDevice = page.getByRole("button", { name: "删除设备", exact: true });
      await expect(deleteDevice).toBeVisible();
      await page.getByRole("button", { name: "账号列表", exact: true }).click();
      await expect(navigation.getByRole("button",{name:"上一页",exact:true})).toBeDisabled();
      await expect(statistics.getByRole("row").nth(1)).toContainText("125 / 62");
      await navigation.getByRole("button",{name:"下一页",exact:true}).click();
      await expect(rows.first().getByRole("link")).toHaveAttribute("href",`#details/${removed}`);
      await rows.first().getByRole("link").click();
      await deleteDevice.click();
      await confirmDelete.click();
      await expect(deleteDevice).toHaveCount(0);
      await page.getByRole("button", { name: "账号列表", exact: true }).click();
      await expect(statistics.getByRole("row").nth(1)).toContainText("125 / 62");
      await expect(navigation.getByRole("button",{name:"上一页",exact:true})).toBeDisabled();
      await openAccountForm(page);
      await page.getByRole("button", { name: "创建账号", exact: true }).click();
      await expect(page.getByRole("heading", { name: "重设账号密码", exact: true })).toBeVisible();
      await page.getByRole("button", { name: "账号列表", exact: true }).click();
      await expect(statistics.getByRole("row").nth(1)).toContainText("126 / 62");
      await expect(navigation.getByRole("button",{name:"上一页",exact:true})).toBeDisabled();
      assert.equal(users.length,126);
      assert.ok(mutations.some(item => item.path.endsWith("/password")));
      assert.deepEqual(errors, []);
      console.log(`${engine.name()}: 125 same-name accounts and 225 same-time logs, bounded bidirectional pages, global statistics, independent details, lifecycle changes, response budget, language and WCAG passed`);
      await context.close();
      for (const secure of [false, true]) {
        await checkAdminOrigin(browser, server.origin, session, secure);
      }
    } finally { await browser.close(); }
  }
} finally { await server.close(); }
