// SPDX-License-Identifier: AGPL-3.0-only
import { expect, test, type Locator, type Page } from "@playwright/test";

import { assemblyState, expectTargets, open, openProps } from "./helpers";

// Radio groups and tab lists built from buttons behave like native ones: Tab enters the group once,
// at the chosen item; arrow keys move and choose; nothing nudges the canvas selection behind them.
// Navigation tabs that are links stay links. Evidence: MOCK VERIFIED (the browser backend).

/** How many items of a group Tab can reach. */
const tabStops = (group: Locator, role: string) => group.locator(`[role=${role}]:not([tabindex="-1"])`).count();

async function position(page: Page, id: string) {
  const n = (await assemblyState(page)).editor.nodes.find((x) => x.id === id)!;
  return { x: n.x, y: n.y };
}

test.describe("keyboard: radio groups and tabs", () => {
  test("the properties window's tabs move with the arrow keys and never nudge the module", { tag: "@smoke" }, async ({ page }) => {
    await open(page);
    const before = await position(page, "nginx-01");
    await openProps(page, "nginx-01");
    const tabs = page.getByTestId("props-tabs");
    expect(await tabStops(tabs, "tab")).toBe(1);
    await page.getByTestId("props-tab-general").focus();
    await page.keyboard.press("ArrowRight");
    await expect(page.getByTestId("props-tab-config")).toBeFocused();
    await expect(page.getByTestId("props-tab-config")).toHaveAttribute("aria-selected", "true");
    await page.keyboard.press("End");
    await expect(page.getByTestId("props-tab-issues")).toHaveAttribute("aria-selected", "true");
    await page.keyboard.press("ArrowRight");
    await expect(page.getByTestId("props-tab-general")).toHaveAttribute("aria-selected", "true");
    await page.keyboard.press("ArrowLeft");
    await expect(page.getByTestId("props-tab-issues")).toBeFocused();
    expect(await tabStops(tabs, "tab")).toBe(1);
    expect(await position(page, "nginx-01")).toEqual(before);
  });

  test("a zone's shape, colours and border style are radio groups with arrow keys", async ({ page }) => {
    await open(page);
    await page.getByTestId("shapes-button").click();
    await page.getByTestId("add-shape-rect").click();
    // The new zone may sit under a module, so open its properties the way a double-click on its label does.
    await page.evaluate(() => {
      const s = (window as unknown as { __studio: { getState: () => { assembly: { editor: { shapes?: { id: string }[] } }; openProps: (w: { kind: "shape"; id: string }) => void } } }).__studio.getState();
      s.openProps({ kind: "shape", id: s.assembly.editor.shapes![0]!.id });
    });
    await expect(page.getByTestId("inspector")).toHaveAttribute("data-kind", "shape");
    const kind = page.getByTestId("shape-kind");
    expect(await tabStops(kind, "radio")).toBe(1);
    await kind.locator("[data-kind=rect]").focus();
    await page.keyboard.press("ArrowRight");
    await expect(kind.locator("[data-kind=ellipse]")).toBeFocused();
    await expect(kind.locator("[data-kind=ellipse]")).toHaveAttribute("aria-checked", "true");
    expect((await assemblyState(page)).editor.shapes?.[0]?.kind).toBe("ellipse");
    const style = page.getByTestId("shape-stroke-style");
    expect(await tabStops(style, "radio")).toBe(1);
    await style.locator("[role=radio][aria-checked=true]").focus();
    await page.keyboard.press("ArrowDown");
    await expect(style.locator("[role=radio][aria-checked=true]")).toBeFocused();
    expect(await tabStops(page.getByTestId("shape-fill"), "radio")).toBe(1);
    // The properties window's tabs: Style, Label, Layout.
    await page.getByTestId("props-tab-style").focus();
    await page.keyboard.press("ArrowRight");
    await expect(page.getByTestId("props-tab-label")).toHaveAttribute("aria-selected", "true");
  });

  test("the module designer's icons and tabs, and the application icon picker, take arrow keys", async ({ page }) => {
    await open(page);
    await expectTargets(page.getByRole("navigation", { name: "Studio sections" }), { links: true });
    await page.getByTestId("new-module").click();
    const designer = page.getByTestId("designer");
    await expectTargets(designer);
    const icons = designer.getByRole("radiogroup", { name: "Icon" });
    expect(await tabStops(icons, "radio")).toBe(1);
    await icons.locator("[role=radio][aria-checked=true]").focus();
    const first = await icons.locator("[role=radio][aria-checked=true]").getAttribute("aria-label");
    await page.keyboard.press("ArrowRight");
    await expect(icons.locator("[role=radio][aria-checked=true]")).toBeFocused();
    expect(await icons.locator("[role=radio][aria-checked=true]").getAttribute("aria-label")).not.toBe(first);
    await designer.getByTestId("designer-tab-ports").focus();
    await page.keyboard.press("ArrowRight");
    await expect(designer.getByTestId("designer-tab-config")).toHaveAttribute("aria-selected", "true");
    await expect(designer.getByTestId("designer-config")).toBeVisible();
    await page.keyboard.press("Escape");

    await page.goto("/studio/applications");
    await page.getByTestId("new-application").first().click();
    const picker = page.getByTestId("icon-picker").getByRole("radiogroup");
    expect(await tabStops(picker, "radio")).toBe(1);
    await page.getByTestId("new-icon-generic-box").focus();
    await page.keyboard.press("ArrowRight");
    await expect(picker.locator("[role=radio][aria-checked=true]")).toBeFocused();
    await expect(page.getByTestId("new-icon-generic-box")).toHaveAttribute("aria-checked", "false");
  });

  test("an application's section tabs are links: no tab role, the current one marked as the page", async ({ page }) => {
    await page.addInitScript(() => {
      if (!sessionStorage.getItem("__seeded")) { localStorage.clear(); localStorage.setItem("apelora.studio.tour.v1", "1"); sessionStorage.setItem("__seeded", "1"); }
    });
    await page.route("**/api/**", (r) => r.abort());
    await page.goto("/studio/applications/commerce-stack");
    const nav = page.getByRole("navigation", { name: "Application sections" });
    await expect(nav.locator("[role=tab]")).toHaveCount(0);
    await expect(nav.getByRole("link", { name: "Overview" })).toHaveAttribute("aria-current", "page");
    await expect(nav.locator("[aria-current]")).toHaveCount(1);
  });
});
