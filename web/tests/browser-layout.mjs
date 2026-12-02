import assert from "node:assert/strict";
import { expect } from "@playwright/test";

export async function assertLogControlsLayout(page) {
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
export async function assertColumnContentAlignment(table) {
  const offsets = await table.evaluate(element => {
    const textStart = cell => {
      const walker = document.createTreeWalker(cell, NodeFilter.SHOW_TEXT); let text;
      while ((text = walker.nextNode()) && !text.textContent.trim()) {}
      if (!text) throw new Error("table cell has no visible text");
      const range = document.createRange(); range.selectNodeContents(text);
      return range.getBoundingClientRect().left;
    };
    const headings = [...element.querySelectorAll("thead th")], values = [...element.querySelector("tbody tr").children];
    if (headings.length !== values.length) throw new Error("table column count mismatch");
    return headings.map((heading, index) => Math.abs(textStart(heading) - textStart(values[index])));
  });
  assert.ok(offsets.every(offset => offset < 0.5), `column content offsets: ${JSON.stringify(offsets)}`);
}
export async function expectSvgCorners(surface, width, fill) {
  await expect(surface).toHaveCSS("border-image-source", /data:image\/svg\+xml,/);
  await expect(surface).toHaveCSS("border-image-width", width);
  if (fill) {
    await expect(surface).toHaveCSS("border-image-source", new RegExp(`%22${encodeURIComponent(fill)}%22`));
  }
}
