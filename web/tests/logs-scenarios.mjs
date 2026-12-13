import assert from "node:assert/strict";
import { expect } from "@playwright/test";
import { backupUser, createdDeviceId, createdUser, createdUserId, instance, instanceId, previousDate, serverDate } from "./admin-fixture.mjs";
import { assertLogControlsLayout } from "./browser-layout.mjs";
import { rangeEditor, checkDateRangeValidation } from "./date-range.mjs";
import { checkWebLanguage } from "./language.mjs";

export function logAccounts() {
  return [
    backupUser({ instances: [], device_count: 0 }),
    createdUser({ instances: [instance({ id: createdDeviceId, name: "新设备" })], device_count: 1 }),
  ];
}

export async function checkLogs(page, state, adminUrl) {
  const { logQueries, users } = state;
  const account = users.find(user => user.id === createdUserId);
  const globalRefresh = page.getByRole("group", { name: "全局操作" }).getByRole("button", { name: "刷新", exact: true });
  await page.goto(adminUrl.href);
  await expect(page.getByRole("button", { name: "账号列表", exact: true })).toHaveAttribute("aria-pressed", "true", { timeout: 30_000 });
  await page.getByRole("button", { name: "日志", exact: true }).click();
  const logDate = rangeEditor(page, "media-log-date");
  await logDate.expectValue(serverDate);
  await expect(page.getByRole("heading", { name: "日志", exact: true })).toHaveCount(0);
  await expect(page.getByText("按服务器日期显示所选日期的全部日志。", { exact: true })).toHaveCount(0);
  await assertLogControlsLayout(page);
  const records = page.getByRole("region", { name: "日志明细", exact: true });
  await records.focus();
  await expect(records).toBeFocused();
  await page.keyboard.press("ArrowRight");
  await expect.poll(() => records.evaluate(element => element.scrollLeft)).toBeGreaterThan(0);
  assert.ok(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth));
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
  state.failNext.add("oversized-logs");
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
  account.instances.push(secondInstance);
  account.device_count = 2;
  await page.goto(new URL(`#details/${account.id}`, adminUrl).href);
  await page.getByRole("link", { name: "设备日志: 备用设备", exact: true }).click();
  await expect(page.getByText("设备：备用设备", {exact:true})).toBeVisible();
  const scopedLogs = page.getByRole("table", { name: "备份日志记录", exact: true });
  await expect(scopedLogs).toBeVisible();
  await expect(scopedLogs.locator("tbody tr")).toHaveCount(0);
  await expect(records).toContainText("所选日期范围内没有日志。");
  await page.getByRole("button", {name:"日志", exact:true}).click();
  assert.equal(new URL(page.url()).hash, `#logs/${account.id}/${secondInstance.id}`);
  const beforeInvalidScope = logQueries.length;
  const userResolved = page.waitForResponse(response => response.status() === 200 &&
    new URL(response.url()).pathname === `/api/v1/admin/users/${account.id}`);
  await page.goto(new URL(`#logs/${account.id}/`, adminUrl).href);
  await userResolved;
  await expect(page.getByText("设备：未选择设备", { exact: true })).toBeVisible();
  await expect(scopedLogs).toHaveCount(0);
  assert.equal(logQueries.length, beforeInvalidScope, "An invalid device scope must not query logs");
  account.instances.pop();
  account.device_count = 1;
  await page.goto(new URL(`#details/${createdUserId}`, adminUrl).href);
  await expect(page.getByRole("button", { name: "详细信息", exact: true })).toHaveAttribute("aria-pressed", "true");
  await expect(page.getByRole("form", { name: "编辑备份账号 新账号", exact: true })).toBeVisible();
  await page.getByRole("button", {name: "日志", exact:true}).click();
  await expect(page.getByText("设备：新设备", {exact:true})).toBeVisible();
  await expect(page.getByRole("table").locator("tbody tr")).toHaveCount(5);
  await assertLogControlsLayout(page);
  await expect(page.getByRole("table")).not.toContainText(instanceId);

  // Another device becomes first while the account refresh is still pending.
  account.instances.unshift(secondInstance);
  account.device_count = 2;
  const detailsBeforeRefresh = state.detailQueries.length;
  const logsBeforeRefresh = state.logScopes.length;
  const hold = Promise.withResolvers();
  state.detailHold = hold;
  await globalRefresh.click();
  await expect.poll(() => state.detailQueries.length).toBe(detailsBeforeRefresh + 1);
  state.detailHold = null;
  hold.resolve();
  await expect(page.getByText("设备：备用设备", { exact: true })).toBeVisible();
  await expect(scopedLogs).toBeVisible();
  await expect(scopedLogs.locator("tbody tr")).toHaveCount(0);
  assert.deepEqual(state.logScopes.slice(logsBeforeRefresh), [secondInstance.id],
    "refresh requests logs only for the newly resolved device");
  account.instances.shift();
  account.device_count = 1;

  await page.getByRole("button", {name:"全部设备", exact:true}).click();
  await expect(page.getByText("设备：全部设备", {exact:true})).toBeVisible();
  await page.goto(new URL(`#details/${createdUserId}`, adminUrl).href);
  await expect(page.getByRole("button", {name:"详细信息", exact:true})).toBeEnabled();
  await checkWebLanguage(page, { routes: [[`details/${createdUserId}`, "Details"], ["accounts", "Account list"], ["logs", "Logs"]], names: ["新账号", "新设备", "验收备份账户"] });
  await page.goto(new URL(`#details/${createdUserId}`, adminUrl).href);
  await page.getByRole("button", { name: "撤销设备", exact: true }).click();
  await page.getByRole("dialog").getByRole("button", { name: "确认", exact: true }).click();
  await page.getByRole("button", { name: "删除设备", exact: true }).click();
  await page.getByRole("dialog", { name: "删除设备", exact: true }).getByRole("button", { name: "确认", exact: true }).click();
  await expect(page.getByRole("button", { name: "删除设备", exact: true })).toHaveCount(0);
  await page.getByRole("button", { name: "账号列表", exact: true }).click();
  await expect(page.getByRole("link", { name: "新账号", exact: true })).toBeVisible();
  await expect(page.getByRole("alert")).toHaveCount(0);
}
