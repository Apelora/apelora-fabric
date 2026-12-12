// SPDX-License-Identifier: AGPL-3.0-only
import { expect, test, type Page } from "@playwright/test";

import { open } from "./helpers";

// The Studio's type and spacing stay on the scale: no text below 12 px outside the compact module
// nodes (their sizes are set by the node contract), node titles keep their descenders at every
// zoom step, the editor's page inset is 16 px like the pages', and lists that scroll inside a box
// keep a visible scrollbar.

// Headless Chromium hides scrollbars; show them, as a person's browser does.
test.use({ launchOptions: { ignoreDefaultArgs: ["--hide-scrollbars"] } });

/** Visible text smaller than 12 px, outside what the canvas draws in flow units (nodes, cables, their labels). */
const smallText = (page: Page) => page.evaluate(() => {
  const out: string[] = [];
  const walker = document.createTreeWalker(document.body, NodeFilter.SHOW_TEXT);
  for (let n = walker.nextNode(); n; n = walker.nextNode()) {
    const el = n.parentElement;
    if (!el || !n.textContent?.trim() || el.closest(".react-flow__viewport, .apl-node, svg, .sr-only, .btn-xs, .badge-xs, .kbd")) continue;
    if (!el.checkVisibility({ visibilityProperty: true })) continue;
    const size = parseFloat(getComputedStyle(el).fontSize);
    if (size < 12) out.push(`${size}px: ${n.textContent.trim().slice(0, 30)}`);
  }
  return [...new Set(out)].slice(0, 12);
});

test.describe("studio type and spacing scale", () => {
  test("no text below 12 px in the designer's chrome, the properties window or the applications page", async ({ page }) => {
    await open(page);
    expect(await smallText(page), "designer").toEqual([]);
    await page.locator("[data-node-id=nginx-01]").dblclick();
    await expect(page.getByTestId("inspector")).toBeVisible();
    expect(await smallText(page), "properties window").toEqual([]);
    await page.goto("/studio/applications");
    await expect(page.getByTestId("applications-page")).toBeVisible();
    expect(await smallText(page), "applications").toEqual([]);
  });

  test("node titles have a line box that holds their descenders, and the editor's inset is 16 px", async ({ page }) => {
    await open(page);
    const title = page.locator("[data-node-id=gateway-01] .apl-node-header span").first();
    const { lineHeight, fontSize } = await title.evaluate((el) => ({ lineHeight: parseFloat(getComputedStyle(el).lineHeight), fontSize: parseFloat(getComputedStyle(el).fontSize) }));
    expect(lineHeight).toBeGreaterThanOrEqual(fontSize * 1.3);
    const inset = await page.locator("main").first().evaluate((el) => getComputedStyle(el).padding);
    expect(inset).toBe("16px");
  });

  test("the module catalog's rows are one height", async ({ page }) => {
    await open(page);
    const list = page.getByTestId("catalog-list");
    // Heights of rows whose label fits on one line; at 1440 px every top-level label does.
    const rows = await list.locator("button[aria-expanded]").evaluateAll((els) => els.filter((e) => e.checkVisibility()).map((e) => {
      const label = e.querySelector("span.flex-1") as HTMLElement;
      const lines = Math.round(label.getBoundingClientRect().height / parseFloat(getComputedStyle(label).lineHeight));
      return { text: label.textContent, lines, height: Math.round(e.getBoundingClientRect().height) };
    }));
    expect(rows.filter((r) => r.lines > 1), "labels that wrap").toEqual([]);
    expect([...new Set(rows.map((r) => r.height))]).toEqual([28]);
  });
});

test.describe("studio scroll cue", () => {
  test("lists that scroll inside a box keep an 8 px scrollbar, also where the system hides scrollbars until you scroll", async ({ page }) => {
    await open(page);
    const bar = (sel: string) => page.locator(sel).first().evaluate((el) => {
      const s = getComputedStyle(el);
      return el.offsetWidth - el.clientWidth - parseFloat(s.borderLeftWidth) - parseFloat(s.borderRightWidth);
    });
    expect(await bar("[data-testid=catalog-list]"), "module catalog").toBe(8);
    await page.locator("[data-node-id=nginx-01]").dblclick();
    await expect(page.getByTestId("inspector")).toBeVisible();
    expect(await bar("[data-testid=props-body]"), "properties window").toBe(8);
  });
});
