import { expect, test, type Page } from "@playwright/test";

import { ACME, NOW, base, stub, uid, whoami } from "./identity-fixtures";

// An organization's accounts at container registries (ADR 0035).
const PATH = `/api/v1/identity/organizations/${ACME.id}/registry-accounts`;
const REGISTRIES = ["https://docker.io", "https://ghcr.io"];
const GHCR = { id: uid(90), server: "https://ghcr.io", username: "acme-puller", updatedAt: NOW, updatedBy: `user:${uid(1)}`, updatedByName: "Alex Smith" };
const PASSWORD = "not-a-real-token";

async function openAcme(page: Page) {
  await page.goto("/#/identity/organizations");
  await page.getByRole("button", { name: "Expand organization Acme Corp" }).click();
}

test("an account is added, replaced and removed, and its password is never kept on the page @smoke", async ({ page }) => {
  let accounts: (typeof GHCR)[] = [];
  let refuse = true;
  let checked = true;
  const calls = await stub(page, {
    ...base(),
    [`GET ${PATH}`]: () => ({ json: { configured: true, items: accounts, registries: REGISTRIES } }),
    [`PUT ${PATH}`]: (c) => {
      if (refuse) {
        refuse = false;
        return { status: 502, json: { error: { code: "registry_account_refused", message: "The registry refuses your organisation's account. Check the user name, the password, and what the account may read there." } } };
      }
      accounts = [{ ...GHCR, username: (c.body as { username: string }).username }];
      return { json: { account: accounts[0], checked } };
    },
    [`DELETE ${PATH}/${GHCR.id}`]: () => { accounts = []; return { status: 204 }; },
  });
  await openAcme(page);
  await expect(page.getByTestId("registry-empty")).toBeVisible();
  await page.getByTestId("registry-open").click();
  const dialog = page.getByTestId("registry-dialog");
  await dialog.getByTestId("registry-save").click();
  await expect(dialog.getByTestId("registry-missing")).toHaveText("Choose a registry. Type the user name. Type the password or token.");
  await expect(dialog.getByTestId("registry-server")).toBeFocused();
  await expect(dialog.getByRole("link", { name: /Where it is kept/ })).toHaveAttribute("href", /\/start\/deploy-and-update\/#use-an-image-that-needs-a-sign-in$/);
  await dialog.getByTestId("registry-server").selectOption({ label: "ghcr.io" });
  await dialog.getByTestId("registry-username").fill(" acme-puller ");
  await dialog.getByTestId("registry-password").fill(PASSWORD);
  await dialog.getByTestId("registry-save").click();
  // Refused: what was typed stays, to be corrected.
  await expect(dialog.getByTestId("registry-error")).toContainText("refuses your organisation's account");
  await expect(dialog.getByTestId("registry-username")).toHaveValue(" acme-puller ");
  await dialog.getByTestId("registry-password").press("Enter");
  await expect(page.getByTestId("registry-notice")).toHaveText("Signed in to ghcr.io as acme-puller. The account is saved.");
  expect(calls.filter((c) => c.method === "PUT")[1]?.body).toEqual({ server: "https://ghcr.io", username: "acme-puller", password: PASSWORD });
  await expect(page.getByTestId("registry-password")).toHaveValue("");
  await expect(page.getByTestId("registry-account")).toContainText("ghcr.io");

  // One account for each registry: the next dialog offers the other one.
  await page.getByTestId("registry-open").click();
  await expect(dialog.getByTestId("registry-server").locator("option:not([disabled])")).toHaveText(["docker.io"]);
  await dialog.getByRole("button", { name: "Cancel" }).click();

  await page.getByRole("button", { name: "Replace the account at ghcr.io" }).click();
  await expect(dialog).toContainText("Replace the account at ghcr.io");
  await expect(dialog.getByTestId("registry-username")).toHaveValue("acme-puller");
  await dialog.getByTestId("registry-username").fill("acme-robot");
  await dialog.getByTestId("registry-password").fill(PASSWORD);
  // The registry asked for no sign-in: nothing says that the account is right.
  checked = false;
  await dialog.getByTestId("registry-save").click();
  await expect(page.getByTestId("registry-account")).toContainText("acme-robot");
  await expect(page.getByTestId("registry-notice")).toContainText("saved, but not checked");

  await page.getByRole("button", { name: "Remove the account at ghcr.io" }).click();
  const confirm = page.getByRole("dialog", { name: "Remove the account at ghcr.io?" });
  await expect(confirm).toContainText("Running applications keep running, but");
  await expect(confirm.getByRole("button", { name: "Remove account" })).toBeDisabled();
  await confirm.getByRole("textbox").fill("ghcr.io");
  await confirm.getByRole("button", { name: "Remove account" }).click();
  await expect(page.getByTestId("registry-notice")).toHaveText("The account at ghcr.io is removed. Withdraw its password or token at the registry too.");
  await expect(page.getByTestId("registry-empty")).toBeVisible();
  expect(calls.find((c) => c.method === "DELETE")?.query.get("confirm")).toBe("https://ghcr.io");
});

test("it says why no account can be added, and shows nothing to people who may not manage them", async ({ page }) => {
  let list: object = { configured: false, items: [], registries: REGISTRIES };
  const calls = await stub(page, { ...base(), [`GET ${PATH}`]: () => ({ json: list }) });
  await openAcme(page);
  await expect(page.getByTestId("registry-no-key")).toContainText("encryption key file");
  await expect(page.getByTestId("registry-open")).toHaveCount(0);

  list = { configured: true, items: [GHCR], registries: [] };
  await page.reload();
  await page.getByRole("button", { name: "Expand organization Acme Corp" }).click();
  await expect(page.getByTestId("registry-none")).toBeVisible();
  // An account from before the mirrors can still be removed, not replaced.
  await expect(page.getByTestId("registry-remove")).toBeVisible();
  await expect(page.getByTestId("registry-replace")).toHaveCount(0);

  calls.length = 0;
  await page.unrouteAll({ behavior: "wait" });
  const viewer = await stub(page, base(whoami(["organization.view", "project.view"], { platform: [] })));
  await page.reload();
  await page.getByRole("button", { name: "Expand organization Acme Corp" }).click();
  await expect(page.getByTestId("project-item").first()).toBeVisible();
  await expect(page.getByTestId("registry-accounts")).toHaveCount(0);
  expect(viewer.some((c) => c.path === PATH)).toBe(false);
});
