import assert from "node:assert/strict";
import { expect } from "@playwright/test";

/** Run against product-owned API fixtures. Exempt only fixture names, not UI text. */
export async function checkWebLanguage(page, { routes, names = [] }) {
  const consoleReady = () => expect(page.locator("html")).toHaveAttribute("data-startup", "ready", { timeout: 30_000 });
  await consoleReady();
  await expect(page.locator("html")).toHaveAttribute("lang", "zh-CN");
  await consoleReady();
  const chineseUrl = page.url();
  await page.getByRole("button", { name: "切换为英文", exact: true }).click();
  await expect(page.getByRole("dialog", { name: "切换语言", exact: true })).toHaveCount(0);
  await expect(page.locator("html")).toHaveAttribute("lang", "en");
  await consoleReady();
  await expect(page.getByRole("button", { name: "Switch to Chinese", exact: true })).toBeVisible();
  for (const [hash, label] of routes) {
    await page.getByRole("button", { name: label, exact: true }).click();
    await expect.poll(() => new URL(page.url()).hash).toBe("#" + hash);
    const text = await page.locator("body").innerText();
    const authored = names.reduce((value, name) => value.replaceAll(name, ""), text);
    assert.doesNotMatch(authored, /\p{Script=Han}/u, "English page must not contain untranslated Chinese UI text");
    const attributes = await page.locator("[aria-label], [title], [placeholder]").evaluateAll(nodes => nodes.flatMap(node => ["aria-label", "title", "placeholder"].map(name => node.getAttribute(name) || "")).join("\n"));
    assert.doesNotMatch(names.reduce((value, name) => value.replaceAll(name, ""), attributes), /\p{Script=Han}/u);
    const fits = await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth);
    assert.ok(fits, JSON.stringify(await page.evaluate(() => ({ url:location.href, width:innerWidth, overflow:[...document.querySelectorAll("body *")].filter(element => { const box=element.getBoundingClientRect(); return box.width && box.right>innerWidth+1; }).slice(0,12).map(element => ({tag:element.tagName,class:element.className,text:element.textContent.slice(0,80),width:element.getBoundingClientRect().width})) }))));
  }
  // Storage preference survives a URL without a language parameter.
  const url = new URL(page.url()); url.searchParams.delete("lang");
  await page.goto(url.href); await expect(page.locator("html")).toHaveAttribute("lang", "en");
  await consoleReady();
  await page.getByRole("button", { name: "Switch to Chinese", exact: true }).click();
  await expect(page.getByRole("dialog", { name: "Change language", exact: true })).toHaveCount(0);
  await expect(page.locator("html")).toHaveAttribute("lang", "zh-CN");
  await consoleReady();
  // The static HTML may already say zh-CN before scripts commit the preference.
  await expect(page.getByRole("button", { name: "切换为英文", exact: true })).toBeVisible();
  await page.goto(chineseUrl);
  await consoleReady();
  await expect(page.getByRole("button", { name: "切换为英文", exact: true })).toBeVisible();
}
