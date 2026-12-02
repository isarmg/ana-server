import { chromium, firefox } from "@playwright/test";
import { checkAccountCreation, checkAccountProfile, checkDeviceLifecycle } from "./account-scenarios.mjs";
import { backupUser, session, withAdminPage } from "./admin-fixture.mjs";
import { checkAdminOrigin } from "./admin-origin.mjs";
import { checkLogs, logAccounts } from "./logs-scenarios.mjs";
import { checkOverview, checkPagination, multiDeviceAccounts, paginationAccounts } from "./overview-scenarios.mjs";
import { previewAdmin } from "./preview.mjs";
import { checkLogQuery, checkProfileDraft, checkRejectedResponse } from "./state-models.mjs";

checkProfileDraft();
checkLogQuery();
await checkRejectedResponse();
const account = () => [backupUser()];
const scenarios = [
  [checkOverview, multiDeviceAccounts, "account overview, device scope, accessibility and settings navigation"],
  [checkAccountCreation, account, "backup account creation, password reset and Unicode validation"],
  [checkAccountProfile, account, "profile drafts, conflicts, Unicode, keyboard focus and themes"],
  [checkDeviceLifecycle, account, "device revocation, deletion and retries"],
  [checkLogs, logAccounts, "225 audit events, bounded pagination, date filters, language and device scope"],
  [checkPagination, paginationAccounts, "125 accounts with matching names, stable pagination and updated totals"],
];
const server = await previewAdmin();
const adminUrl = new URL("/admin/", server.origin);
try {
  for (const engine of [chromium, firefox]) {
    const browser = await engine.launch();
    try {
      for (const [scenario, users, label] of scenarios) {
        await withAdminPage(browser, users(), (page, fixture) => scenario(page, fixture, adminUrl));
        console.log(`${engine.name()}: ${label} passed`);
      }
      for (const secure of [false, true]) {
        await checkAdminOrigin(browser, server.origin, session, secure);
      }
    } finally {
      await browser.close();
    }
  }
} finally {
  await server.close();
}
