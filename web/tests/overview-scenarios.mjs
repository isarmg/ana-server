import assert from "node:assert/strict";
import { expect } from "@playwright/test";
import AxeBuilder from "@axe-core/playwright";
import { checkAccountPage } from "./account-page.mjs";
import { backupUser, instance, instanceId, secondInstanceId, time } from "./admin-fixture.mjs";
import { openAccountForm } from "./account-scenarios.mjs";
import { assertColumnContentAlignment, expectSvgCorners } from "./browser-layout.mjs";

export function multiDeviceAccounts() {
  return [backupUser({
    device_count: 2,
    instances: [instance(), instance({ id: secondInstanceId, name: "验收平板", platform: "ios", online: true, last_seen_at: time })],
  })];
}

export function paginationAccounts() {
  return Array.from({ length: 125 }, (_, index) => backupUser({
    id: `018f1f4b-7a5d-7b5f-8d31-${String(index + 100000000000).padStart(12, "0")}`,
    username: `bulk.${index}@example.test`, display_name: "同名账号", used_bytes: 1, pending_bytes: 0,
    quota_bytes: 1073741824,
    instances: [instance({
      id: `018f1f4b-7a5d-7b5f-8d31-${String(index + 200000000000).padStart(12, "0")}`,
      name: "同名设备", online: index % 2 === 0,
    })],
  }));
}

export async function checkOverview(page, state, adminUrl) {
  const { users, mutations } = state;
  await page.goto(adminUrl.href);
  await expect(page.getByRole("button", { name: "账号列表", exact: true })).toHaveAttribute("aria-pressed", "true", { timeout: 30_000 });
  const statistics = page.getByRole("table", { name: "账号统计" });
  await expect(page.locator("h2").filter({ hasText: /^(账号|账号列表|统计)$/ })).toHaveCount(0);
  await expect(statistics).toBeVisible();
  await page.keyboard.press("Tab");
  const skip = page.getByRole("link", { name: "跳至正文" });
  await expect(skip).toBeFocused();
  await skip.press("Enter");
  await expect(page.getByRole("main")).toBeFocused();
  assert.equal(page.url(), adminUrl.href, "Skipping navigation must not change the account route");
  await page.setViewportSize({ width: 1838, height: 900 });
  const widths = await page.getByRole("main").evaluate(main => ({
    summary: main.querySelector("table").parentElement.clientWidth,
    records: main.querySelector(".records").clientWidth,
  }));
  assert.equal(widths.summary, widths.records, "All four totals have the full records width");
  const statisticPositions = await statistics.locator("tbody tr").evaluateAll(rows => rows.map(row => ({ label: row.querySelector("th").getBoundingClientRect().top, value: row.querySelector("td").getBoundingClientRect().top })));
  assert.equal(statisticPositions.length, 4);
  assert.ok(statisticPositions.every(row => Math.abs(row.label - statisticPositions[0].label) < 1 && Math.abs(row.value - row.label) < 1), JSON.stringify(statisticPositions));
  await page.setViewportSize({ width: 390, height: 844 });
  await expect(statistics.getByRole("columnheader")).toHaveText(["统计项", "总数 / 在线"]);
  await expect(statistics.getByRole("row").nth(1).locator("th, td")).toHaveText(["账号总数 / 在线", "1 / 1"]);
  const accountTable = page.getByRole("table", { name: "账号列表" });
  const accountLink = accountTable.getByRole("link", { name: "验收备份账户" });
  await expect(accountLink).toBeVisible();
  await expectSvgCorners(accountTable.locator(".."), "16px");
  await checkAccountPage(page);
  const accountNameStyle = await accountLink.evaluate(element => ({
    color: getComputedStyle(element).color,
    parentColor: getComputedStyle(element.parentElement).color,
    decoration: getComputedStyle(element).textDecorationLine,
  }));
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
  state.failNext.add("overview");
  await globalRefresh.click();
  await expect(page.getByText("备份数据暂不可用，请重试。")).toBeVisible();
  await expect(accountLink).toHaveCount(0);
  await globalRefresh.click();
  await expect(accountLink).toBeVisible();
}

export async function checkPagination(page, state, adminUrl) {
  const { users, overviewQueries, detailQueries } = state;
  await page.goto(adminUrl.href);
  await expect(page.getByRole("button", { name: "账号列表", exact: true })).toHaveAttribute("aria-pressed", "true", { timeout: 30_000 });
  const accountTable = page.getByRole("table", { name: "账号列表" });
  const statistics = page.getByRole("table", { name: "账号统计" });
  const confirmDelete = page.getByRole("dialog", { name: "删除设备", exact: true })
    .getByRole("button", { name: "确认", exact: true });
  const rows = accountTable.locator("tbody tr");
  const navigation = page.getByRole("navigation", { name: "账号分页", exact: true });
  const firstPage = navigation.getByRole("button", { name: "首页", exact: true });
  const previousPage = navigation.getByRole("button", { name: "上一页", exact: true });
  const nextPage = navigation.getByRole("button", { name: "下一页", exact: true });
  const visited = [];
  for (let index = 0; index < 3; index++) {
    await expect(rows).toHaveCount(index === 2 ? 25 : 50);
    await expect(rows.first().getByRole("link")).toHaveAttribute("href", `#details/${users[index * 50].id}`);
    await expect(statistics.getByRole("row").nth(1)).toContainText("125 / 63");
    await expect(statistics.getByRole("row").nth(2)).toContainText("125 B");
    visited.push(...await rows.getByRole("link").evaluateAll(links => links.map(link => link.getAttribute("href"))));
    if (index < 2) await nextPage.click();
  }
  assert.equal(visited.length, 125);
  assert.equal(new Set(visited).size, 125);
  await expect(nextPage).toBeDisabled();
  await previousPage.click();
  await expect(rows.first().getByRole("link")).toHaveAttribute("href", `#details/${users[50].id}`);
  await firstPage.click();
  await expect(rows.first().getByRole("link")).toHaveAttribute("href", `#details/${users[0].id}`);
  assert.equal(overviewQueries.at(-1), null, "first overview page omits the cursor");
  await expect(firstPage).toBeDisabled();
  await nextPage.click();
  await expect(rows.first().getByRole("link")).toHaveAttribute("href", `#details/${users[50].id}`);
  const overviewBeforeDetails = overviewQueries.length;
  await page.evaluate(id => { window.location.hash = `details/${id}`; }, users[124].id);
  await expect(page.getByRole("form", { name: "编辑备份账号 同名账号", exact: true })).toBeVisible();
  assert.equal(overviewQueries.length, overviewBeforeDetails, "details must query its ID without loading a list page");
  assert.equal(detailQueries.at(-1), users[124].id);
  await page.getByRole("button", { name: "账号列表", exact: true }).click();
  await expect(rows).toHaveCount(50);
  await nextPage.click();
  const removed = users[50].id;
  await expect(rows.first().getByRole("link")).toHaveAttribute("href", `#details/${removed}`);
  await rows.first().getByRole("link").click();
  await page.getByRole("button", { name: "撤销设备", exact: true }).click();
  await page.getByRole("dialog", { name: "撤销设备", exact: true }).getByRole("button", { name: "确认", exact: true }).click();
  const deleteDevice = page.getByRole("button", { name: "删除设备", exact: true });
  await expect(deleteDevice).toBeVisible();
  await page.getByRole("button", { name: "账号列表", exact: true }).click();
  await expect(previousPage).toBeDisabled();
  await expect(statistics.getByRole("row").nth(1)).toContainText("125 / 62");
  await nextPage.click();
  await expect(rows.first().getByRole("link")).toHaveAttribute("href", `#details/${removed}`);
  await rows.first().getByRole("link").click();
  await deleteDevice.click();
  await confirmDelete.click();
  await expect(deleteDevice).toHaveCount(0);
  await page.getByRole("button", { name: "账号列表", exact: true }).click();
  await expect(statistics.getByRole("row").nth(1)).toContainText("125 / 62");
  await expect(previousPage).toBeDisabled();
  await openAccountForm(page);
  await page.getByRole("button", { name: "创建账号", exact: true }).click();
  await expect(page.getByRole("heading", { name: "重设账号密码", exact: true })).toBeVisible();
  await page.getByRole("button", { name: "账号列表", exact: true }).click();
  await expect(statistics.getByRole("row").nth(1)).toContainText("126 / 62");
  await expect(previousPage).toBeDisabled();
  assert.equal(users.length, 126);
}
