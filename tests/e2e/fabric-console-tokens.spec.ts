// SPDX-License-Identifier: AGPL-3.0-only
// Administration → API tokens: the create dialog offers the four built-in roles (what each may do
// comes from GET /api/v1/identity/roles), the table marks tokens that hold an older, wider role,
// and a Fabric Administrator token shows the API's answer about the approval it needs.
import AxeBuilder from "@axe-core/playwright";
import { expect, test, type Page, type Request } from "@playwright/test";

const NOW = "2026-12-11T00:00:00Z";
const health = { status: "ok", service: "control-plane", version: "0.1.0", apiVersion: "v1", provider: "incus", auth: "tokens", incus: { connected: true }, checkedAt: NOW };
const ADMIN = ["read-inventory", "read-audit", "manage-tokens", "manage-infrastructure", "design-applications", "deploy"];
const whoami = { name: "alex", role: null, permissions: ADMIN, deployProjects: ["apelora"] };
const system = { version: "0.0.0", apiVersion: "v1", incusPinned: "v7.0.3", incusSeries: "7.0", incusTestedRelease: "", certificates: [] };

// The built-in role definitions as the control plane answers them (crates/auth/src/role.rs).
const builtin = (key: string, name: string, description: string) =>
  ({ key: "builtin:" + key, reference: { type: "builtin", key }, name, description, builtin: true, permissions: [], scopes: ["platform"] });
const ROLES = [
  builtin("platform-super-admin", "Platform Super Admin", "Everything, including identity, security settings and emergency access. Keep to a few named people."),
  builtin("fabric-administrator", "Fabric Administrator", "Runs the cluster: members, networks, storage and enrolment. Does not manage people or hardware power."),
  builtin("application-designer", "Application Designer", "Creates and edits application graphs and previews plans. Cannot deploy."),
  builtin("application-operator", "Application Operator", "Deploys approved designs and starts, stops and recovers applications."),
  builtin("viewer", "Viewer", "Reads what the scope contains."),
  builtin("auditor", "Auditor", "Reads what the scope contains, plus its audit trail, changing nothing."),
];

const token = (id: string, name: string, role: string, legacy: boolean) =>
  ({ id, name, role, legacy, createdAt: NOW, expiresAt: "2027-03-11T00:00:00Z", revokedAt: null, lastUsedAt: null });

type Answer = { status?: number; json?: unknown };
async function stub(page: Page, routes: Record<string, (req: Request) => Answer>) {
  await page.route("**/api/v1/**", async (route) => {
    const req = route.request();
    const key = req.method() + " " + new URL(req.url()).pathname;
    const handler = routes[key];
    if (!handler) return route.fulfill({ status: 404, json: { error: { code: "not_found", message: "no stub for " + key } } });
    const r = handler(req);
    return r.json === undefined ? route.fulfill({ status: r.status ?? 204, body: "" }) : route.fulfill({ status: r.status ?? 200, json: r.json });
  });
}

const base = (tokens: unknown[]): Record<string, (req: Request) => Answer> => ({
  "GET /api/v1/health": () => ({ json: health }),
  "GET /api/v1/whoami": () => ({ json: whoami }),
  "GET /api/v1/system": () => ({ json: system }),
  "GET /api/v1/tokens": () => ({ json: { items: tokens } }),
  "GET /api/v1/identity/roles": () => ({ json: { items: ROLES } }),
});

const sentence = (s: string) => s.charAt(0).toUpperCase() + s.slice(1);

test.describe("fabric console API tokens", () => {
  test.beforeEach(async ({ page }) => {
    await page.route("**/api/**", (route) => route.abort());
    await page.emulateMedia({ reducedMotion: "reduce" });
  });

  test("the dialog offers the four built-in roles with what each may do; the table names roles and marks legacy tokens", { tag: "@smoke" }, async ({ page }) => {
    const items = [
      token("t1", "first-admin", "fabric-admin", true),
      token("t2", "old-reader", "auditor", true),
      token("t3", "new-reader", "auditor", false),
      token("t4", "cluster-bot", "fabric-administrator", false),
      token("t5", "ci", "operator", true),
    ];
    let body: unknown = null;
    await stub(page, {
      ...base(items),
      "POST /api/v1/tokens": (req) => {
        body = req.postDataJSON();
        return { status: 201, json: { token: "apl_" + "c".repeat(64), info: token("t6", "deployer", "application-operator", false) } };
      },
    });
    await page.goto("/#/administration");

    // Table: the role by its display name; a legacy token says so in words, not colour alone.
    const rows = page.getByTestId("token-row");
    await expect(rows).toHaveCount(5);
    const roleOf = (i: number) => rows.nth(i).getByTestId("token-role-cell");
    await expect(roleOf(0)).toHaveText(/^Fabric admin\s*Legacy$/);
    await expect(roleOf(1)).toHaveText(/^Auditor\s*Legacy$/);
    await expect(roleOf(2)).toHaveText("Auditor");
    await expect(roleOf(3)).toHaveText("Fabric Administrator");
    await expect(roleOf(4)).toHaveText(/^Operator\s*Legacy$/);
    await expect(rows.getByTestId("token-legacy")).toHaveCount(3);

    // Dialog: exactly the four built-in roles, each with the API's description, Auditor first and chosen.
    await page.getByTestId("token-open").click();
    const dialog = page.getByTestId("token-dialog");
    await expect(dialog.getByRole("radio")).toHaveCount(4);
    await expect(dialog.getByRole("radio", { name: /^Auditor/ })).toBeChecked();
    const options = dialog.getByTestId("token-role-option");
    await expect(options).toHaveCount(4);
    await expect(options.nth(0)).toContainText("Auditor");
    await expect(options.nth(0)).toContainText("Reads what the scope contains, plus its audit trail, changing nothing.");
    await expect(options.nth(1)).toContainText("Application Designer");
    await expect(options.nth(1)).toContainText("Cannot deploy.");
    await expect(options.nth(2)).toContainText("Application Operator");
    await expect(options.nth(2)).toContainText("Deploys approved designs and starts, stops and recovers applications.");
    await expect(options.nth(3)).toContainText("Fabric Administrator");
    await expect(options.nth(3)).toContainText("Does not manage people or hardware power.");
    for (const old of [/^Fabric admin\b/, /^Operator\b/, /^Studio designer\b/]) await expect(dialog.getByRole("radio", { name: old })).toHaveCount(0);
    await expect(dialog.getByTestId("token-approval")).toHaveCount(0);
    expect((await new AxeBuilder({ page }).include("[data-testid=token-dialog]").analyze()).violations).toEqual([]);

    // Create token says what is missing when pressed, and sends nothing.
    await dialog.getByTestId("token-days").fill("0");
    await dialog.getByTestId("token-submit").click();
    await expect(dialog.getByTestId("token-missing")).toHaveText("Type a name. Type a whole number of days from 1 to 365.");
    await expect(dialog.getByTestId("token-name")).toBeFocused();
    await dialog.getByTestId("token-name").fill("deployer");
    await expect(dialog.getByTestId("token-missing")).toHaveText("Type a whole number of days from 1 to 365.");
    await dialog.getByTestId("token-submit").click();
    await expect(dialog.getByTestId("token-days")).toBeFocused();
    expect(body).toBeNull();
    await dialog.getByRole("radio", { name: /^Application Operator/ }).check();
    await dialog.getByTestId("token-days").fill("30");
    await expect(dialog.getByTestId("token-missing")).toHaveCount(0);
    await dialog.getByTestId("token-submit").click();
    expect(body).toEqual({ name: "deployer", role: "application-operator", expiresInDays: 30 });
    await expect(page.getByTestId("new-token-value")).toHaveValue("apl_" + "c".repeat(64));
  });

  test("a Fabric Administrator token: the dialog says an approval is needed, shows the API's answer, and sends the approval id", async ({ page }) => {
    const message = "token.create_admin on token:fabric-admin needs another person's approval: create a request (POST /api/v1/approvals), have an approver grant it, then repeat this call with the header apelora-approval: <approval id>";
    const approval = "5b8e6a1c-3f2d-4c9a-8e71-2a6f0d4b9c13";
    const sent: { body: unknown; header?: string }[] = [];
    await stub(page, {
      ...base([]),
      "POST /api/v1/tokens": (req) => {
        const header = req.headers()["apelora-approval"];
        sent.push({ body: req.postDataJSON(), header });
        if (!header) return { status: 409, json: { error: { code: "approval_required", message } } };
        return { status: 201, json: { token: "apl_" + "d".repeat(64), info: token("t9", "cluster-bot", "fabric-administrator", false) } };
      },
    });
    await page.goto("/#/administration");
    await page.getByTestId("token-open").click();
    const dialog = page.getByTestId("token-dialog");
    await dialog.getByTestId("token-name").fill("cluster-bot");
    await dialog.getByRole("radio", { name: /^Fabric Administrator/ }).check();
    const hint = dialog.getByTestId("token-approval");
    await expect(hint).toContainText("Another person must approve this token first.");
    await expect(hint).toContainText("token.create_admin");
    await expect(hint).toContainText("token:fabric-admin");
    await expect(hint.getByRole("link", { name: "Approvals" })).toHaveAttribute("href", "#/identity/policies");

    // Without an approval: the API's own words as it answers them (an identifier first, so no capital), in the dialog, which stays open.
    await dialog.getByTestId("token-submit").click();
    await expect(dialog.getByTestId("token-error")).toHaveText(message);
    expect(sent).toEqual([{ body: { name: "cluster-bot", role: "fabric-administrator", expiresInDays: 90 }, header: undefined }]);
    await expect(page.getByTestId("new-token")).toHaveCount(0);

    // With the approval another person granted: sent as Apelora-Approval.
    await dialog.getByTestId("token-approval-id").fill(" " + approval + " ");
    await dialog.getByTestId("token-submit").click();
    await expect(page.getByTestId("new-token-value")).toHaveValue("apl_" + "d".repeat(64));
    expect(sent[1]).toEqual({ body: { name: "cluster-bot", role: "fabric-administrator", expiresInDays: 90 }, header: approval });
  });

  test("signed in with an API token, the API's refusal of a Fabric Administrator token is shown as it answers", async ({ page }) => {
    const message = "a fabric-administrator or fabric-admin token needs another person's approval, which an API token cannot present: sign in as a person, or use the command line on the server";
    await stub(page, {
      ...base([]),
      "POST /api/v1/tokens": () => ({ status: 403, json: { error: { code: "approval_unavailable", message } } }),
    });
    await page.goto("/#/administration");
    await page.getByTestId("token-open").click();
    const dialog = page.getByTestId("token-dialog");
    await dialog.getByTestId("token-name").fill("cluster-bot");
    await dialog.getByRole("radio", { name: /^Fabric Administrator/ }).check();
    await dialog.getByTestId("token-submit").click();
    await expect(dialog.getByTestId("token-error")).toHaveText(sentence(message));
  });

  test("without access to the role definitions, the dialog still offers the four roles by name and invents no descriptions", async ({ page }) => {
    await stub(page, {
      ...base([]),
      "GET /api/v1/identity/roles": () => ({ status: 403, json: { error: { code: "forbidden", message: "you may not do this (role.assign)" } } }),
    });
    await page.goto("/#/administration");
    await page.getByTestId("token-open").click();
    const options = page.getByTestId("token-dialog").getByTestId("token-role-option");
    await expect(options).toHaveCount(4);
    await expect(options).toHaveText(["Auditor", "Application Designer", "Application Operator", "Fabric Administrator"]);
  });

  test.describe("on a phone", () => {
    test.use({ viewport: { width: 390, height: 844 }, isMobile: true, hasTouch: true });
    test("the dialog and the table fit without sideways scrolling", async ({ page }) => {
      await stub(page, base([token("t1", "first-admin", "fabric-admin", true), token("t2", "new-reader", "auditor", false)]));
      await page.goto("/#/administration");
      await expect(page.getByTestId("token-legacy")).toHaveCount(1);
      expect(await page.evaluate(() => document.documentElement.scrollWidth)).toBeLessThanOrEqual(390);
      await page.getByTestId("token-open").click();
      await expect(page.getByTestId("token-role-option")).toHaveCount(4);
      expect(await page.evaluate(() => document.documentElement.scrollWidth)).toBeLessThanOrEqual(390);
    });
  });

  test("revoked and expired tokens stay readable: their rows are muted, but at 4.5:1", async ({ page }) => {
    const revoked = { ...token("t2", "old-ci", "auditor", false), revokedAt: "2026-12-01T00:00:00Z" };
    const expired = { ...token("t3", "last-year", "auditor", false), expiresAt: "2025-12-01T00:00:00Z" };
    await stub(page, base([token("t1", "new-reader", "auditor", false), revoked, expired]));
    await page.goto("/#/administration");
    const rows = page.getByTestId("token-row");
    await expect(rows).toHaveCount(3);
    await expect(rows.nth(1)).toContainText("Revoked");
    await expect(rows.nth(2)).toContainText("Expired");
    const axe = await new AxeBuilder({ page }).include("[data-testid=token-row]").withRules(["color-contrast"]).analyze();
    expect(axe.violations).toEqual([]);
    await page.getByTestId("token-open").click();
    expect((await new AxeBuilder({ page }).include("[data-testid=token-dialog]").withRules(["color-contrast"]).analyze()).violations).toEqual([]);
  });
});
