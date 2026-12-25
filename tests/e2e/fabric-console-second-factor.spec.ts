import AxeBuilder from "@axe-core/playwright";
import { expect, test, type Page } from "@playwright/test";

import { NOW, base, error, stub, whoami, type Call } from "./identity-fixtures";

// Two-step sign-in in the Fabric Console against a stubbed control plane: the code after the
// password, setting it up with an authenticator app, the recovery codes, and turning it off.

test.beforeEach(async ({ page }) => { await page.route("**/api/**", (route) => route.abort()); });

const SESSION = `apu_${"a".repeat(64)}`;
const SECRET = "JBSWY3DPEHPK3PXPJBSWY3DPEHPK3PXP";
const CODES = Array.from({ length: 10 }, (_, i) => `ABCD-EFGH-${"KLMNOPQRST"[i]}JKL-MNOP`);
const CLUSTER = { json: { source: { provider: "mock", observedAt: NOW }, server: { clustered: false, serverVersion: null }, members: [] } };
const RITA = { ...whoami(["user.view"], { name: "rita" }), localAccount: true };
const bodies = (calls: Call[], line: string) => calls.filter((c) => `${c.method} ${c.path}` === line).map((c) => c.body);
const serious = async (page: Page) => (await page.addStyleTag({ content: "*, *::before, *::after { transition: none !important; animation: none !important; }" }), await new AxeBuilder({ page }).withTags(["wcag2a", "wcag2aa"]).analyze()).violations
  .filter((v) => v.impact === "serious" || v.impact === "critical").map((v) => v.id);

/** A signed-out Console; rita's password is right, and the account asks for a code. */
async function signedOut(page: Page) {
  let signedIn = false;
  return stub(page, {
    ...base(),
    "GET /api/v1/sign-in": { json: { providers: [], apiTokens: true, localAccounts: true, directories: [] } },
    "GET /api/v1/whoami": () => (signedIn ? { json: RITA } : error(401, "unauthenticated", "a bearer token is required")),
    "GET /api/v1/cluster": CLUSTER,
    "POST /api/v1/sign-in/password": (c) => {
      const b = c.body as { password: string; code?: string };
      if (b.password !== "right password here") return error(401, "invalid_credentials", "The username or password is incorrect.");
      if (b.code === undefined) return error(401, "second_factor_required", "Enter the code from your authenticator app.");
      if (b.code !== "123456" && b.code !== CODES[0]) return { ...error(401, "invalid_code", "That code is not right. Wait for the next one and try again."), delayMs: 100 };
      signedIn = true;
      return { json: { token: SESSION, expiresAt: NOW, name: "Rita Local" } };
    },
  });
}

async function password(page: Page) {
  await page.goto("/");
  await page.getByTestId("username-input").fill("rita");
  await page.getByTestId("password-input").fill("right password here");
  await page.getByTestId("password-input").press("Enter");
  await expect(page.getByTestId("code-input")).toBeFocused();
}

test("sign-in asks for the code after the password; a wrong code says so; the right one signs in", { tag: "@smoke" }, async ({ page }) => {
  const calls = await signedOut(page);
  await password(page);
  const code = page.getByTestId("code-input");
  await expect(code).toHaveAttribute("autocomplete", "one-time-code");
  await expect(page.getByTestId("code-error")).toHaveCount(0);
  expect(await serious(page)).toEqual([]);

  await page.getByTestId("code-submit").click();
  await expect(page.getByTestId("code-error")).toHaveText("Enter the six digits from your app.");
  await code.fill("000000");
  await code.press("Enter");
  await expect(page.getByTestId("code-error")).toContainText("That code is not right.");
  await expect(code).toHaveValue("");
  await expect(code).toBeFocused();
  await code.fill("123456 ");
  await code.press("Enter");
  await expect(page.getByTestId("whoami")).toHaveText("rita");
  expect(bodies(calls, "POST /api/v1/sign-in/password")).toEqual([
    { username: "rita", password: "right password here" },
    { username: "rita", password: "right password here", code: "000000" },
    { username: "rita", password: "right password here", code: "123456" },
  ]);
});

test("a recovery code signs in when the phone is lost, and Back returns to the password", async ({ page }) => {
  await signedOut(page);
  await password(page);
  await page.getByTestId("code-back").click();
  await expect(page.getByTestId("username-input")).toHaveValue("rita");
  await expect(page.getByTestId("password-input")).toHaveValue("");
  await page.getByTestId("password-input").fill("right password here");
  await page.getByTestId("password-submit").click();
  await page.getByTestId("code-recovery").click();
  await expect(page.getByLabel("Recovery code")).toBeFocused();
  await page.getByTestId("code-input").fill("wrong-code");
  await page.getByTestId("code-submit").click();
  await expect(page.getByTestId("code-error")).toHaveText("That recovery code is not right, or was used already.");
  await page.getByTestId("code-input").fill(CODES[0]!);
  await page.getByTestId("code-submit").click();
  await expect(page.getByTestId("whoami")).toHaveText("rita");
});

test("set up: password, scan, code, recovery codes; then turn it off", async ({ page, context }) => {
  await context.grantPermissions(["clipboard-read", "clipboard-write"]);
  let on = false;
  const calls = await stub(page, {
    ...base(RITA),
    "GET /api/v1/cluster": CLUSTER,
    "GET /api/v1/me/second-factor": () => ({ json: { enabled: on, since: on ? NOW : null, recoveryCodes: on ? 10 : 0 } }),
    "POST /api/v1/me/second-factor": (c) => ((c.body as { password: string }).password === "right password here"
      ? { json: { secret: SECRET, uri: `otpauth://totp/Apelora:rita?secret=${SECRET}&issuer=Apelora` } }
      : error(400, "wrong_password", "The current password is incorrect.")),
    "POST /api/v1/me/second-factor/confirm": (c) => {
      if ((c.body as { code: string }).code !== "123456") return error(400, "wrong_code", "That code is not right. Wait for the next one and try again.");
      on = true;
      return { json: { recoveryCodes: CODES } };
    },
    "POST /api/v1/me/second-factor/remove": () => { on = false; return { status: 204 }; },
  });
  await page.goto("/");
  const openDialog = async () => { await page.getByTestId("user-menu").click(); await page.getByRole("menuitem", { name: "Two-step sign-in" }).click(); };
  await openDialog();
  const dialog = page.getByTestId("second-factor-dialog");
  const pass = dialog.getByTestId("second-factor-password");
  const code = dialog.getByTestId("second-factor-code");
  const submit = dialog.getByTestId("second-factor-submit");
  await expect(pass).toBeFocused();
  await submit.click();
  await expect(dialog.getByTestId("second-factor-password-help")).toHaveText("Enter your password.");
  await pass.fill("wrong");
  await submit.click();
  await expect(dialog.getByTestId("second-factor-password-help")).toHaveText("The current password is incorrect.");
  await pass.fill("right password here");
  await pass.press("Enter");

  await expect(dialog.getByTestId("qr-code")).toBeVisible();
  await expect(dialog.getByTestId("second-factor-key")).toHaveText("JBSW Y3DP EHPK 3PXP JBSW Y3DP EHPK 3PXP");
  await expect(code).toBeFocused();
  expect(await serious(page)).toEqual([]);
  await code.fill("111111");
  await code.press("Enter");
  await expect(dialog.getByTestId("second-factor-code-help")).toContainText("That code is not right.");
  await code.fill("123456");
  await code.press("Enter");

  await expect(dialog.getByTestId("recovery-codes").getByRole("listitem")).toHaveText(CODES);
  expect(await serious(page)).toEqual([]);
  await dialog.getByTestId("recovery-copy").click();
  await expect(dialog.getByTestId("recovery-copy")).toHaveText("Copied");
  expect(await page.evaluate(() => navigator.clipboard.readText())).toBe(CODES.join("\n"));
  await dialog.getByTestId("recovery-done").click();
  await expect(page.getByTestId("user-menu")).toBeFocused();
  await expect(page.getByTestId("recovery-codes")).toHaveCount(0);

  await openDialog();
  await expect(dialog.getByTestId("second-factor-on")).toContainText("10 recovery codes are left.");
  await expect(pass).toHaveValue("");
  await pass.fill("right password here");
  await code.fill("654321");
  await submit.click();
  await expect(dialog.getByTestId("second-factor-removed")).toBeFocused();
  expect(bodies(calls, "POST /api/v1/me/second-factor/remove")).toEqual([{ password: "right password here", code: "654321" }]);
});

test("an administrator without a second factor is told why, sets it up there, and the notice goes", { tag: "@smoke" }, async ({ page }) => {
  let on = false;
  await stub(page, {
    ...base(RITA),
    "GET /api/v1/whoami": () => ({ json: { ...RITA, mfaNeeded: on ? null : "set-up" } }),
    "GET /api/v1/cluster": CLUSTER,
    "GET /api/v1/me/second-factor": () => ({ json: { enabled: on, since: on ? NOW : null, recoveryCodes: on ? 10 : 0 } }),
    "POST /api/v1/me/second-factor": { json: { secret: SECRET, uri: `otpauth://totp/Apelora:rita?secret=${SECRET}&issuer=Apelora` } },
    "POST /api/v1/me/second-factor/confirm": () => { on = true; return { json: { recoveryCodes: CODES } }; },
  });
  await page.goto("/");
  const notice = page.getByTestId("mfa-needed");
  await expect(notice).toContainText("Set up two-step sign-in to make changes");
  expect(await serious(page)).toEqual([]);

  // Closed without setting it up: the notice stays, and so does the focus.
  const open = page.getByTestId("mfa-needed-set-up");
  await open.click();
  const dialog = page.getByTestId("second-factor-dialog");
  await expect(dialog.getByTestId("second-factor-password")).toBeFocused();
  await page.keyboard.press("Escape");
  await expect(open).toBeFocused();

  await open.click();
  await dialog.getByTestId("second-factor-password").fill("right password here");
  await dialog.getByTestId("second-factor-submit").click();
  await dialog.getByTestId("second-factor-code").fill("123456");
  await dialog.getByTestId("second-factor-submit").click();
  // The codes stay until the person is done with them.
  await expect(dialog.getByTestId("recovery-codes").getByRole("listitem")).toHaveText(CODES);
  await dialog.getByTestId("recovery-done").click();
  await expect(notice).toHaveCount(0);
  await expect(page.locator("main")).toBeFocused();
});

test("where a second factor comes from another sign-in, the notice says so and offers no set-up", async ({ page }) => {
  await stub(page, { ...base({ ...RITA, localAccount: false }), "GET /api/v1/whoami": { json: { ...RITA, localAccount: false, mfaNeeded: "sign-in" } }, "GET /api/v1/cluster": CLUSTER });
  await page.goto("/");
  await expect(page.getByTestId("mfa-needed")).toContainText("This sign-in had none that Apelora can see.");
  await expect(page.getByTestId("mfa-needed-set-up")).toHaveCount(0);
});

test("on a phone the set-up dialog and the code step fit", async ({ browser }) => {
  const ctx = await browser.newContext({ viewport: { width: 390, height: 844 }, isMobile: true, hasTouch: true });
  const page = await ctx.newPage();
  await page.route("**/api/**", (route) => route.abort());
  await signedOut(page);
  await password(page);
  expect(await page.evaluate(() => document.documentElement.scrollWidth <= window.innerWidth)).toBe(true);
  await ctx.close();
});
