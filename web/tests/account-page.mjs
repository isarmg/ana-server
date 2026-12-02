import assert from 'node:assert/strict';
import { expect } from '@playwright/test';

export async function checkAccountPage(page) {
  const trigger = page.getByRole('banner').getByRole('button', { name: '账号设置', exact: true });
  const appearance = node => ({ image: node.querySelector('svg').innerHTML, decoration: getComputedStyle(node).textDecorationLine,
    size: node.querySelector('svg').getBoundingClientRect().width });
  await page.mouse.move(0, 0);
  const before = await trigger.evaluate(appearance), fonts = [];
  const requested = request => { if (new URL(request.url()).pathname.endsWith('.woff2')) fonts.push(request.url()); };
  page.on('request', requested);
  await trigger.click(); await page.mouse.move(0, 0);
  const account = page.getByRole('region', { name: '账号设置', exact: true });
  await expect(account).toBeVisible();
  await expect(page).toHaveURL(/#account$/);
  await expect(page.getByRole('dialog')).toHaveCount(0);
  await expect(page.locator('.xcss-header-navigation [aria-pressed="true"]')).toHaveCount(0);
  assert.deepEqual(await trigger.evaluate(appearance), before);
  assert.equal(before.decoration, 'none');
  await expect(account.locator('.xcss-form-field > span')).toHaveText(['邮箱', '当前密码', '新密码', '确认新密码']);
  await expect(account.getByRole('button')).toHaveText(['保存']);
  await account.getByLabel('当前密码', { exact: true }).fill('discarded-account-draft');
  await account.getByLabel('新密码', { exact: true }).fill('draft-replacement-password');
  await account.getByRole('button', { name: '保存', exact: true }).click();
  await expect(account.getByRole('alert')).toContainText('两次输入的新密码不一致');
  await page.getByRole('button', { name: '切换为英文', exact: true }).click();
  const englishAccount = page.getByRole('region', { name: 'Account settings', exact: true });
  await expect(englishAccount.getByRole('alert')).toContainText('The new passwords do not match.');
  await expect(englishAccount.getByLabel('Current password', { exact: true })).toHaveValue('discarded-account-draft');
  await expect(englishAccount.getByLabel('New password', { exact: true })).toHaveValue('draft-replacement-password');
  await page.getByRole('button', { name: 'Switch to Chinese', exact: true }).click();
  await page.getByRole('button', { name: '账号列表', exact: true }).click();
  await expect(account).toHaveCount(0);
  await trigger.click();
  await expect(account.getByLabel('当前密码', { exact: true })).toHaveValue('');
  await page.getByRole('button', { name: '账号列表', exact: true }).click();
  await expect(page.getByRole('table', { name: '账号统计', exact: true })).toBeVisible();
  assert.equal(fonts.length, 0, 'Account navigation must not reload any font');
  page.off('request', requested);
}
