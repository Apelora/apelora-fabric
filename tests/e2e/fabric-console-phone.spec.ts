// SPDX-License-Identifier: AGPL-3.0-only
import { expect, test, type Page } from "@playwright/test";

import { SUPER, auditItem, base, items, stub, uid } from "./identity-fixtures";
import { groups, members, settings } from "./servers-fixtures";

// The Console on a phone: the navigation is a drawer behind a Menu button, the account menu stays
// on screen, and no page scrolls sideways; wide tables scroll inside their own labelled region.
// Everything is stubbed; nothing reaches a real control plane.

const now = "2026-10-20T09:00:00Z";
const LEGACY = ["read-inventory", "read-audit", "manage-tokens", "manage-infrastructure", "design-applications", "deploy"];
// Every page in the navigation: the legacy permissions for the core views, Sessions for its own.
const ADMIN = { ...SUPER, permissions: LEGACY, deployProjects: ["apelora"], capabilities: [...SUPER.capabilities, "instance.console", "application.operate"] };

/** Every view the navigation offers this caller, by address. */
const ROUTES = [
  "overview", "health", "servers/members", "servers/sectors", "servers/machines", "servers/settings", "servers/upgrades", "servers/preflight",
  "applications", "instances", "operations", "networks", "storage", "alerts",
  "identity/users", "identity/groups", "identity/organizations", "identity/tenancy", "identity/memberships", "identity/roles",
  "identity/services", "identity/sign-in", "identity/credentials", "identity/policies", "identity/audit", "sessions",
  "audit", "administration", "account/tokens", "account/sign-ins",
];

const instance = (name: string) => ({ name, project: "apelora", kind: "container", status: "Running", location: "apelora-test-member-03", architecture: "x86_64", description: "", managed: true });

async function console390(page: Page, me: unknown = ADMIN) {
  await stub(page, {
    ...base(me),
    "GET /api/v1/instances": { json: { source: { provider: "mock", observedAt: now }, items: [instance("commerce-stack-prometheus-01-r2"), instance("commerce-stack-web-01-r1")] } },
    "GET /api/v1/cluster": { json: { source: { provider: "mock", observedAt: now }, server: { clustered: true, serverVersion: null }, members: ["apelora-test-member-01", "apelora-test-member-02"].map((name) => ({ name, url: `https://${name}:8443`, roles: ["database", "database-leader"], status: "Online", message: "", architecture: "x86_64", failureDomain: "rack-a", database: true, groups: [] })) } },
    "GET /api/v1/cluster/members": { json: members() },
    "GET /api/v1/cluster/groups": { json: groups() },
    "GET /api/v1/cluster/settings": { json: settings() },
    "GET /api/v1/alerts/rules": { json: { actions: { respond: { allowed: true, reason: null }, configure: { allowed: true, reason: null } }, items: [
      { id: "job-queue-wait", title: "Jobs are waiting too long", description: "How long the oldest job that could run has waited.", unit: "seconds", comparison: "at-least", thresholdEditable: true, thresholdMin: 10, thresholdMax: 86400,
        params: { enabled: true, threshold: 300, forSecs: 60, severity: "warning" }, defaults: { enabled: true, threshold: 300, forSecs: 60, severity: "warning" }, source: "Job queue", sourceState: "ok", firing: 0, runbook: "alerts.md#x", updatedAt: null, updatedBy: null },
    ] } },
    "GET /api/v1/audit": items([
      auditItem(1, "application.deploy.requested", "success", { actor: "control-plane", actorType: "system", target: "apelora/commerce-stack-prometheus-01", scope: { organization: uid(10), project: uid(20), application: uid(30) } }),
      auditItem(2, "token.create_admin", "denied", { target: "token:fabric-admin" }),
    ]),
  });
}

test.describe("fabric console on a phone", () => {
  test.use({ viewport: { width: 390, height: 844 }, isMobile: true, hasTouch: true });

  test("the navigation is a drawer behind a labelled Menu button: focus moves in, stays in, and Escape returns it", { tag: "@smoke" }, async ({ page }) => {
    await console390(page);
    await page.goto("/#/overview");
    const nav = page.getByRole("navigation", { name: "Console" });
    const menu = page.getByRole("button", { name: "Menu", exact: true });
    await expect(page.getByRole("heading", { level: 1 })).toHaveText("Overview");
    // The page starts under the header, not under 20 rows of links.
    expect((await page.getByRole("heading", { level: 1 }).boundingBox())!.y).toBeLessThan(120);
    await expect(nav).toBeHidden();
    await expect(menu).toHaveAttribute("aria-expanded", "false");
    expect(await menu.getAttribute("aria-controls")).toBe(await page.locator("[data-testid=console-nav]").getAttribute("id"));
    const box = (await menu.boundingBox())!;
    expect(box.height).toBeGreaterThanOrEqual(44);

    await menu.click();
    await expect(nav).toBeVisible();
    await expect(menu).toHaveAttribute("aria-expanded", "true");
    // Focus starts on the page being shown, and Tab never leaves the drawer while it is open.
    await expect(nav.getByRole("link", { name: "Overview" })).toBeFocused();
    for (let i = 0; i < 30; i++) {
      await page.keyboard.press(i % 7 === 6 ? "Shift+Tab" : "Tab");
      expect(await page.evaluate(() => !!document.activeElement?.closest("[data-testid=console-nav]"))).toBe(true);
    }
    // The group names are visible in the drawer.
    await expect(nav.getByText("Workloads", { exact: true })).toBeVisible();
    await page.keyboard.press("Escape");
    await expect(nav).toBeHidden();
    await expect(menu).toBeFocused();
    await expect(menu).toHaveAttribute("aria-expanded", "false");

    // Choosing a page closes the drawer and puts focus on the page.
    await menu.click();
    await nav.getByRole("link", { name: "Instances" }).click();
    await expect(page).toHaveURL(/#\/instances$/);
    await expect(nav).toBeHidden();
    await expect(page.getByRole("heading", { level: 1 })).toContainText("Instances");
    await expect(page.locator("main")).toBeFocused();

    // The visible Close button and a tap beside the drawer close it too.
    await menu.click();
    await page.getByRole("button", { name: "Close menu" }).click();
    await expect(nav).toBeHidden();
    await expect(menu).toBeFocused();
    await menu.click();
    await expect(nav).toBeVisible();
    await page.mouse.click(380, 600);
    await expect(nav).toBeHidden();
    await expect(menu).toBeFocused();
  });

  test("the account menu opens inside the screen", async ({ page }) => {
    // A label of this length used to wrap the button onto its own row at the left, and the menu,
    // aligned to the button's right edge, opened partly off screen.
    await console390(page, { ...ADMIN, name: "bd-review", role: "fabric-admin" });
    await page.goto("/#/overview");
    await page.getByTestId("user-menu").click();
    const list = page.getByTestId("user-menu-list");
    await expect(list).toBeVisible();
    const b = (await list.boundingBox())!;
    expect(b.x).toBeGreaterThanOrEqual(0);
    expect(b.x + b.width).toBeLessThanOrEqual(390);
    // The button shows a person glyph on phones; the open menu names the session.
    await expect(list.getByTestId("user-menu-name")).toHaveText("bd-review · fabric-admin");
  });

  test("the header keeps the mock label and every control on the screen", async ({ page }) => {
    // "Mock · not a real cluster" is wide: the account button used to run 100 px off the right edge,
    // clipped and out of reach.
    await console390(page, { ...ADMIN, name: "development", role: "fabric-admin" });
    await page.goto("/#/overview");
    await expect(page.getByTestId("mock-badge")).toHaveText("Mock · not a real cluster");
    const header = page.locator("header").first();
    for (const el of [page.getByTestId("menu-button"), page.getByTestId("mock-badge"), page.getByTestId("user-menu")]) {
      const b = (await el.boundingBox())!;
      expect(b.x, await el.textContent() ?? "").toBeGreaterThanOrEqual(0);
      expect(b.x + b.width, await el.textContent() ?? "").toBeLessThanOrEqual(390);
    }
    // The account button says whose session it is, to screen readers as well.
    await expect(page.getByTestId("user-menu")).toHaveAccessibleName(/development · fabric-admin/);
    expect(await header.evaluate((h) => h.scrollWidth <= h.clientWidth)).toBe(true);
  });

  test("no Console page scrolls sideways, wide tables scroll in their own labelled region, and headings do not skip a level", async ({ page }) => {
    test.setTimeout(120_000);
    await console390(page);
    await page.goto("/#/overview");
    await expect(page.getByRole("heading", { level: 1 })).toBeVisible();
    let wideTables = 0;
    for (const route of ROUTES) {
      await page.goto(`/#/${route}`);
      // A hash change does not reload the page: wait until the view named by the address shows.
      await expect(page.locator("main"), route).toHaveAttribute("data-view", route.startsWith("servers/") ? "servers" : route);
      await expect(page.getByRole("heading", { level: 1 }), route).toHaveCount(1);
      // Let the page's own requests answer before measuring.
      await page.waitForLoadState("networkidle");
      const m = await page.evaluate(() => {
        const main = document.querySelector("main")!;
        const tables = [...main.querySelectorAll("table")].filter((t) => t.getClientRects().length > 0).map((t) => {
          let p: HTMLElement | null = t.parentElement;
          while (p && p !== main && !/(auto|scroll)/.test(getComputedStyle(p).overflowX)) p = p.parentElement;
          const region = p && p !== main ? p : null;
          return { wide: !!region && region.scrollWidth > region.clientWidth + 1, focusable: region?.tabIndex === 0, named: !!region?.getAttribute("aria-label") || !!region?.getAttribute("aria-labelledby"), role: region?.getAttribute("role") };
        });
        // Closed daisyUI modals stay laid out with `visibility: hidden`: count only what shows.
        const levels = [...main.querySelectorAll("h1, h2, h3, h4, h5, h6")].filter((h) => h.checkVisibility({ visibilityProperty: true })).map((h) => Number(h.tagName[1]));
        // What sticks out past the page's right edge, outside any box that scrolls on its own.
        const right = main.getBoundingClientRect().right;
        const out = [...main.querySelectorAll("*")].filter((el) => {
          if (el.getBoundingClientRect().right <= right + 0.5) return false;
          for (let p = el.parentElement; p && p !== main; p = p.parentElement) if (/(auto|scroll|hidden)/.test(getComputedStyle(p).overflowX)) return false;
          return true;
        }).slice(0, 3).map((el) => `${el.tagName.toLowerCase()}[${el.getAttribute("data-testid") ?? el.className}]`);
        // A tab's panel does not repeat the tab's name as a visible heading under it.
        const tab = main.querySelector("nav a[aria-current=page], [role=tab][aria-selected=true]")?.textContent?.trim();
        const repeats = [...main.querySelectorAll("h2")].filter((h) => h.checkVisibility({ visibilityProperty: true }) && h.getBoundingClientRect().width > 1)
          .map((h) => h.textContent!.replace(/\s*\(\d+\)$/, "").trim()).filter((t) => !!tab && t === tab);
        return { page: document.documentElement.scrollWidth, main: main.scrollWidth - main.clientWidth, tables, levels, out, repeats };
      });
      // Soft: one run names every page that does not fit.
      expect.soft(m.page, route).toBeLessThanOrEqual(390);
      expect.soft(m.main, `${route}: ${m.out.join(", ")}`).toBeLessThanOrEqual(0);
      wideTables += m.tables.filter((x) => x.wide).length;
      for (const t of m.tables.filter((x) => x.wide)) expect.soft(t, `${route}: a table wider than the screen scrolls in a focusable, named region`).toEqual({ wide: true, focusable: true, named: true, role: "region" });
      expect.soft(m.levels[0], route).toBe(1);
      expect.soft(m.repeats, `${route}: headings that repeat the tab`).toEqual([]);
      m.levels.forEach((l, i) => { if (i > 0) expect.soft(l, `${route}: heading levels ${m.levels.join(",")}`).toBeLessThanOrEqual(m.levels[i - 1]! + 1); });
    }
    // The walk met tables wider than a phone (members, audit), so the region check above ran.
    expect(wideTables).toBeGreaterThan(0);
  });
});

test.describe("fabric console on a desktop", () => {
  test("the navigation is a sidebar with its group names and no Menu button", async ({ page }) => {
    await console390(page);
    await page.goto("/#/overview");
    const nav = page.getByRole("navigation", { name: "Console" });
    await expect(nav).toBeVisible();
    await expect(page.getByRole("button", { name: "Menu", exact: true })).toBeHidden();
    await expect(page.getByRole("button", { name: "Close menu" })).toBeHidden();
    // Group names and links start their text at the same x.
    const textStart = (el: Element) => el.getBoundingClientRect().x + parseFloat(getComputedStyle(el).paddingLeft);
    const label = await nav.getByText("Workloads", { exact: true }).evaluate(textStart);
    for (const name of ["Overview", "Instances", "Networks"]) expect(Math.abs(label - (await nav.getByRole("link", { name }).evaluate(textStart))), name).toBeLessThanOrEqual(1);
  });
});
