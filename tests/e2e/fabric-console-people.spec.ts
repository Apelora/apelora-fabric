// SPDX-License-Identifier: AGPL-3.0-only
import { expect, test } from "@playwright/test";

import { ACME, ME, NOW, SAM, SHOP, base, items, stub, uid, whoami } from "./identity-fixtures";

// What people with different roles meet first in the Fabric Console: a new administrator, someone
// whose roles are below the platform, and an approver. The control plane is stubbed.

test.beforeEach(async ({ page }) => { await page.route("**/api/**", (route) => route.abort()); });

const cluster = { json: { source: { provider: "mock", observedAt: NOW }, server: { clustered: true, serverVersion: null }, members: [] } };
const soon = () => new Date(Date.now() + 20 * 60_000).toISOString();

test("someone without platform rights sees what they can use, and no page that would refuse them", async ({ page }) => {
  const me = { ...whoami(["application.view", "application.deploy"], { platform: [] }), roles: [{ role: "Application Operator", scope: { type: "project", id: SHOP.id }, viaGroup: false, emergency: false, expiresAt: null }] };
  const calls = await stub(page, base(me));
  await page.goto("/");
  await expect(page.getByTestId("your-role")).toHaveText(/^Application Operator/);
  await expect(page.getByTestId("members")).toHaveCount(0);
  const nav = page.getByRole("navigation", { name: "Console" });
  await expect(nav.getByRole("link", { name: "Instances" })).toHaveCount(0);
  // The notices of the software in use are for everybody; the rest of Administration is not asked for.
  await nav.getByRole("link", { name: "Licence notices" }).click();
  await expect(page.getByRole("heading", { level: 1, name: "Licence notices" })).toBeVisible();
  await expect(page.getByTestId("system")).toHaveCount(0);
  expect(calls.map((c) => c.path).filter((p) => /\/(cluster|system|projects|image-mirrors|monitoring)$/.test(p) && !p.includes("identity"))).toEqual([]);
});

test("an approver is told that a request waits, in the navigation and on the overview", async ({ page }) => {
  const ask = (n: number, requester: string) => ({ id: uid(90 + n), action: "instance.console", target: "instance:shop/shop-web-01", requester, approver: null, state: "pending", reason: "Look at the log", createdAt: NOW, expiresAt: soon() });
  await stub(page, { ...base(whoami(["application.view", "approval.request", "approval.grant"], { platform: [] })), "GET /api/v1/approvals": items([ask(1, `user:${SAM.id}`), ask(2, `user:${ME}`)]) });
  await page.goto("/");
  await expect(page.getByTestId("overview-approvals")).toContainText("1 request waits for your approval");
  await expect(page.getByTestId("nav-approvals")).toHaveText(/^1/);
  await page.getByTestId("overview-approvals").getByRole("link").click();
  const row = page.getByTestId("approval-row").first();
  await expect(row).toContainText("on the module shop/shop-web-01");
  await expect(row).toContainText("Reason: Look at the log");
  // The menu names approvals, and its link opens them while one waits, also from the other tab.
  await page.goto("/#/audit");
  await page.getByRole("navigation", { name: "Console" }).getByRole("link", { name: /^Policies & approvals/ }).click();
  await expect(page.getByTestId("tab-approvals")).toHaveAttribute("aria-selected", "true");
  await expect(page.getByTestId("approval-row").first()).toBeVisible();
});

test("a session that ends on a page that only counts approvals asks to sign in, and stops asking", async ({ page }) => {
  await page.clock.install();
  await page.addInitScript(() => sessionStorage.setItem("apelora.apiToken", "apu_x"));
  await stub(page, { ...base(whoami(["application.view", "approval.request", "approval.grant"], { platform: [] })), "GET /api/v1/approvals": items([]) });
  let ended = false;
  let refusals = 0;
  await page.route("**/api/v1/**", (r) => {
    if (!ended || /\/(health|sign-in)$/.test(new URL(r.request().url()).pathname)) return r.fallback();
    refusals += 1;
    return r.fulfill({ status: 401, json: { error: { code: "unauthenticated", message: "the session has ended" } } });
  });
  await page.goto("/");
  await expect(page.getByRole("heading", { name: "What you can use" })).toBeVisible();
  ended = true;
  await page.clock.runFor(61_000);
  await expect(page.getByText("Your session ended. Sign in again.")).toBeVisible();
  const first = refusals;
  await page.clock.runFor(300_000);
  expect(refusals).toBe(first);
});

test("the menu's link opens the waiting approvals from the policies tab of the same page", async ({ page }) => {
  await stub(page, { ...base(), "GET /api/v1/approvals": items([{ id: uid(91), action: "instance.console", target: "instance:shop/shop-web-01", requester: `user:${SAM.id}`, approver: null, state: "pending", reason: null, createdAt: NOW, expiresAt: soon() }]) });
  await page.goto("/#/identity/policies");
  await expect(page.getByTestId("tab-policies")).toHaveAttribute("aria-selected", "true");
  await page.getByRole("navigation", { name: "Console" }).getByRole("link", { name: /^Policies & approvals/ }).click();
  await expect(page.getByTestId("tab-approvals")).toHaveAttribute("aria-selected", "true");
});

test("a new administrator is led to the first environment, and not once there is one", async ({ page }) => {
  const orgs: unknown[] = [];
  const handlers = { ...base(), "GET /api/v1/cluster": cluster, "GET /api/v1/identity/organizations": () => items(orgs), "GET /api/v1/identity/projects": () => items(orgs.length ? [SHOP] : []), [`GET /api/v1/identity/projects/${SHOP.id}/environments`]: items([{ id: uid(31), projectId: SHOP.id, name: "Production", slug: "production", kind: "production", incusProject: "acme-shop-production", incusProvisioned: true, incusState: "created", incusDetail: null, incusProjectConfig: {}, createdAt: NOW }]) };
  await stub(page, handlers);
  await page.goto("/");
  const steps = page.getByTestId("first-step");
  await expect(steps).toHaveCount(4);
  await expect(steps.locator("a")).toHaveCount(1);
  await expect(steps.first().getByRole("link", { name: "Open organizations" })).toHaveAttribute("href", "#/identity/organizations");
  orgs.push(ACME);
  await page.reload();
  await expect(page.getByTestId("orgs-empty")).toHaveCount(0);
  await expect(page.getByTestId("overview-alerts").or(page.getByTestId("members")).first()).toBeVisible();
  await expect(page.getByTestId("first-steps")).toHaveCount(0);
});

test("a name suggests its identifier until somebody types another", async ({ page }) => {
  await stub(page, base());
  await page.goto("/#/identity/organizations");
  await page.getByTestId("org-open").click();
  await page.getByTestId("org-dialog-name").pressSequentially("Café & Söhne 24");
  await expect(page.getByTestId("org-dialog-slug")).toHaveValue("cafe-sohne-24");
  await page.getByTestId("org-dialog-slug").fill("cafe");
  await page.getByTestId("org-dialog-name").fill("Café Berlin");
  await expect(page.getByTestId("org-dialog-slug")).toHaveValue("cafe");
});

test("a local account made while they are turned off says so; its link names the person", async ({ page }) => {
  let on = false;
  const signIn = () => ({ json: { providers: [], apiTokens: true, localAccounts: on, directories: [] } });
  await stub(page, { ...base(), "GET /api/v1/sign-in": signIn, "POST /api/v1/sign-in/password-setup": { status: 204 } });
  await page.goto("/#/identity/users");
  await page.getByTestId("local-account-open").click();
  await expect(page.getByTestId("local-accounts-off")).toContainText("turned off");
  await page.keyboard.press("Escape");
  on = true;
  await page.getByTestId("local-account-open").click();
  await expect(page.getByTestId("local-username")).toBeVisible();
  await expect(page.getByTestId("local-accounts-off")).toHaveCount(0);
  await page.goto(`/#/set-password?token=apw_${"b".repeat(64)}&user=rita`);
  await expect(page.getByTestId("set-password-page")).toContainText("your username, rita");
});
