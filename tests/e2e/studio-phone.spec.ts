// SPDX-License-Identifier: AGPL-3.0-only
import { expect, test, type Page } from "@playwright/test";

import { open, openProps } from "./helpers";

// The Studio on a phone, with applications kept in this browser (no control plane): no page
// scrolls sideways, wide tables scroll in their own named region, the designer says plainly that
// it needs a wider screen and still leads to the application's other pages, and headings never
// skip a level.

const APP = "/studio/applications/commerce-stack";

async function offline(page: Page) {
  await page.addInitScript(() => {
    if (!sessionStorage.getItem("__seeded")) { localStorage.clear(); localStorage.setItem("apelora.studio.tour.v1", "1"); sessionStorage.setItem("__seeded", "1"); }
  });
  await page.route("**/api/**", (r) => r.abort());
}

/** Overflow, tables and heading levels of what the page shows now. */
const measure = (page: Page) => page.evaluate(() => {
  const tables = [...document.querySelectorAll("table")].filter((t) => t.checkVisibility()).map((t) => {
    let p: HTMLElement | null = t.parentElement;
    while (p && p !== document.body && !/(auto|scroll)/.test(getComputedStyle(p).overflowX)) p = p.parentElement;
    const region = p && p !== document.body ? p : null;
    return { wide: !!region && region.scrollWidth > region.clientWidth + 1, focusable: region?.tabIndex === 0, named: !!region?.getAttribute("aria-label"), role: region?.getAttribute("role") };
  });
  const levels = [...document.querySelectorAll("h1, h2, h3, h4, h5, h6")].filter((h) => h.checkVisibility({ visibilityProperty: true })).map((h) => Number(h.tagName[1]));
  return { page: document.documentElement.scrollWidth, tables, levels };
});

const headingsInOrder = (levels: number[], where: string) => {
  levels.forEach((l, i) => { if (i > 0) expect.soft(l, `${where}: heading levels ${levels.join(",")}`).toBeLessThanOrEqual(levels[i - 1]! + 1); });
};

test.describe("studio on a phone", () => {
  test.use({ viewport: { width: 390, height: 844 }, isMobile: true, hasTouch: true });

  test("the applications list and every application page fit, and wide tables scroll in their own named region", { tag: "@smoke" }, async ({ page }) => {
    await offline(page);
    await page.goto("/studio/applications");
    await expect(page.locator("[data-testid=app-card][data-app=commerce-stack]")).toBeVisible();
    let m = await measure(page);
    expect(m.page).toBeLessThanOrEqual(390);
    expect(m.levels[0]).toBe(1);
    headingsInOrder(m.levels, "applications, cards");

    await page.getByTestId("view-list").click();
    await expect(page.getByTestId("list-view")).toBeVisible();
    // ScrollTable checks for overflow after mounting. Wait for the region before measuring it.
    await expect(page.getByRole("region", { name: /Applications/ })).toBeVisible();
    m = await measure(page);
    expect(m.page).toBeLessThanOrEqual(390);
    // The list is wider than a phone: it scrolls inside a region keyboard users can reach.
    expect(m.tables).toEqual([{ wide: true, focusable: true, named: true, role: "region" }]);

    for (const tab of ["", "/deployments", "/monitoring", "/versions", "/settings"]) {
      await page.goto(`${APP}${tab}`);
      await expect(page.getByTestId("application-workspace")).toBeVisible();
      await page.waitForTimeout(300);
      m = await measure(page);
      expect.soft(m.page, tab || "overview").toBeLessThanOrEqual(390);
      for (const t of m.tables.filter((x) => x.wide)) expect.soft(t, `${tab}: wide table`).toEqual({ wide: true, focusable: true, named: true, role: "region" });
      expect.soft(m.levels[0], tab).toBe(1);
      headingsInOrder(m.levels, tab || "overview");
    }
  });

  test("the designer says it needs a wider screen and leads to the list and the application's other pages", { tag: "@smoke" }, async ({ page }) => {
    await offline(page);
    await page.goto(`${APP}/designer`);
    const note = page.getByTestId("narrow-screen");
    await expect(note).toBeVisible();
    await expect(note).toContainText("needs a wider screen");
    // Before the toolbar, so it is the first thing on the page.
    expect((await note.boundingBox())!.y).toBeLessThan(60);
    for (const name of ["Applications", "Overview", "Deployments", "Monitoring", "Versions", "Settings"]) {
      const link = note.getByRole("link", { name, exact: true });
      await expect(link).toBeVisible();
      const b = (await link.boundingBox())!;
      expect(b.x + b.width, name).toBeLessThanOrEqual(390);
    }
    expect(await page.evaluate(() => document.documentElement.scrollWidth)).toBeLessThanOrEqual(390);
    await note.getByRole("link", { name: "Monitoring", exact: true }).click();
    await expect(page).toHaveURL(/\/commerce-stack\/monitoring$/);
    await expect(page.getByRole("heading", { name: "Replicas" })).toBeVisible();
  });

  test("the assembly library says the canvas needs a wider screen and leads to the applications", async ({ page }) => {
    await offline(page);
    await page.goto("/");
    const note = page.getByTestId("narrow-screen");
    await expect(note).toContainText("needs a wider screen");
    await note.getByRole("link", { name: "Applications", exact: true }).click();
    await expect(page).toHaveURL(/\/studio\/applications$/);
  });
});

test.describe("studio headings", () => {
  test("the designer's notice is not shown on a desktop, and the designer and library have one page title", async ({ page }) => {
    await offline(page);
    await page.goto(`${APP}/designer`);
    await page.waitForSelector("[data-testid=module-node]");
    await expect(page.getByTestId("narrow-screen")).toBeHidden();
    await expect(page.getByRole("heading", { level: 1 })).toHaveText("Designer of commerce-stack");
    headingsInOrder((await measure(page)).levels, "designer");
    await page.goto("/");
    await page.waitForSelector("[data-testid=module-node]");
    await expect(page.getByRole("heading", { level: 1 })).toHaveText(/^Assembly library: /);
  });

  test("an application's status and design are shown once on each of its pages", async ({ page }) => {
    await offline(page);
    for (const tab of ["overview", "deployments", "versions"]) {
      await page.goto(`${APP}/${tab}`);
      await expect(page.getByTestId("workspace-name")).toBeVisible();
      await expect(page.getByTestId("runtime-status"), tab).toHaveCount(1);
      await expect(page.getByTestId("design-status"), tab).toHaveCount(1);
    }
  });

  test("the assembly library sits beside Applications, as in the applications' header", async ({ page }) => {
    await offline(page);
    await page.goto("/");
    await page.waitForSelector("[data-testid=module-node]");
    const nav = page.getByRole("navigation", { name: "Studio sections" });
    await expect(nav.getByRole("link")).toHaveText(["Applications", "Assembly library"]);
    await expect(nav.getByRole("link", { name: "Assembly library" })).toHaveAttribute("aria-current", "page");
    await expect(page.getByRole("navigation", { name: "Breadcrumb" })).toHaveCount(0);
  });

  test("the properties window's sections are headings one level under its title", async ({ page }) => {
    await open(page);
    await openProps(page, "nginx-01");
    const levels = await page.getByTestId("inspector").evaluate((w) => [...w.querySelectorAll("h1, h2, h3, h4, h5, h6")].filter((h) => h.checkVisibility()).map((h) => Number(h.tagName[1])));
    expect(levels[0]).toBe(2);
    expect(levels.length).toBeGreaterThan(1);
    headingsInOrder(levels, "properties window");
  });
});
