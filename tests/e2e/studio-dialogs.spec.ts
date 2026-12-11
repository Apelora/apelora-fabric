// SPDX-License-Identifier: AGPL-3.0-only
import { expect, test, type Locator, type Page } from "@playwright/test";

import { assemblyState, expectTargets, node, open, openProps } from "./helpers";

// Every Studio dialog is a real modal: opened with showModal(), so the page behind is inert and Tab
// stays inside; Escape closes it (unless the dialog needs an answer); and focus goes back to the
// control that opened it. Evidence: MOCK VERIFIED (no control plane; the browser backend).

/** Opens a dialog from the keyboard, as a keyboard user would, and returns it. */
async function openFrom(page: Page, opener: Locator, dialogId: string) {
  await opener.focus();
  await page.keyboard.press("Enter");
  const dialog = page.getByTestId(dialogId);
  await expect(dialog).toBeVisible();
  return dialog;
}

async function expectModal(page: Page, dialog: Locator, outsideId: string) {
  expect(await dialog.evaluate((d) => d.tagName === "DIALOG" && d.matches(":modal"))).toBe(true);
  // The page behind cannot take focus.
  expect(await page.evaluate((id) => {
    const b = document.querySelector<HTMLElement>(`[data-testid="${id}"]`);
    b?.focus();
    return !!b && document.activeElement === b;
  }, outsideId)).toBe(false);
  // Tab moves through the dialog only.
  for (let i = 0; i < 14; i++) {
    await page.keyboard.press("Tab");
    expect(await dialog.evaluate((d) => !document.activeElement || document.activeElement === document.body || d.contains(document.activeElement)), `Tab ${i + 1} stays in the dialog`).toBe(true);
  }
}

test.describe("Studio dialogs are real modals", () => {
  test("designer dialogs: inert page, Tab inside, Escape closes, focus back on the opener", { tag: "@smoke" }, async ({ page }) => {
    await open(page);
    for (const [openerId, dialogId] of [["help-open", "help-dialog"], ["snapshots-open", "snapshots-dialog"], ["find-open", "find-dialog"], ["new-module", "designer"]] as const) {
      const opener = page.getByTestId(openerId);
      const dialog = await openFrom(page, opener, dialogId);
      await expectModal(page, dialog, "undo");
      await page.keyboard.press("Escape");
      await expect(dialog, `${dialogId} closes on Escape`).toHaveCount(0);
      await expect(opener, `focus returns to ${openerId}`).toBeFocused();
    }
  });

  test("Escape closes only the dialog, not the properties window behind it", async ({ page }) => {
    await open(page);
    await openProps(page, "nginx-01");
    const props = page.getByTestId("inspector");
    await expect(props).toBeVisible();
    const dialog = await openFrom(page, page.getByTestId("help-open"), "help-dialog");
    await page.keyboard.press("Escape");
    await expect(dialog).toHaveCount(0);
    await expect(props).toBeVisible();
  });

  test("keys pressed in a dialog never reach the canvas behind it", async ({ page }) => {
    await open(page);
    await node(page, "nginx-01").click();
    const before = (await assemblyState(page)).spec.modules.length;
    // Enter on a focused header button presses it, even with a module selected.
    const dialog = await openFrom(page, page.getByTestId("help-open"), "help-dialog");
    await page.getByTestId("help-dialog-close").focus();
    for (const key of ["Backspace", "Delete", "ControlOrMeta+a", "ControlOrMeta+d", "ControlOrMeta+z"]) await page.keyboard.press(key);
    await expect(dialog).toBeVisible();
    expect((await assemblyState(page)).spec.modules.length).toBe(before);
    await expect(page.getByTestId("inspector")).toHaveCount(0);
  });

  test("application dialogs: New application and Publish", async ({ page }) => {
    await page.addInitScript(() => {
      if (!sessionStorage.getItem("__seeded")) { localStorage.clear(); localStorage.setItem("apelora.studio.tour.v1", "1"); sessionStorage.setItem("__seeded", "1"); }
    });
    await page.route("**/api/**", (r) => r.abort());
    await page.goto("/studio/applications");
    const create = page.getByTestId("new-application").first();
    const dialog = await openFrom(page, create, "new-application-dialog");
    await expect(page.getByTestId("new-app-name")).toBeFocused();
    await expectTargets(dialog);
    await expectModal(page, dialog, "app-search");
    await page.keyboard.press("Escape");
    await expect(dialog).toHaveCount(0);
    await expect(create).toBeFocused();
    await expectTargets(page.getByTestId("applications-page"));

    await page.goto("/studio/applications/commerce-stack");
    await expectTargets(page.getByRole("navigation", { name: "Breadcrumb" }), { links: true });
    expect((await page.getByTestId("source-chip").boundingBox())!.height).toBeGreaterThanOrEqual(24);
    const publish = page.getByTestId("overview-publish");
    const pd = await openFrom(page, publish, "publish-dialog");
    await expect(page.getByTestId("publish-label")).toBeFocused();
    await expectModal(page, pd, "tab-versions");
    await page.keyboard.press("Escape");
    await expect(pd).toHaveCount(0);
    await expect(publish).toBeFocused();
  });
});
