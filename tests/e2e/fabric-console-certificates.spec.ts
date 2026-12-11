import AxeBuilder from "@axe-core/playwright";
import { expect, test, type Page, type Route } from "@playwright/test";

import type { CertificateStatus } from "@apelora/api-client";

import { system } from "./servers-fixtures";

// Administration → System → Certificates against a stubbed control plane: every certificate
// Apelora uses or trusts, what needs attention first, a refused web certificate reload, and the
// old Servers → Certificates address leading here. MOCK VERIFIED.

const NOW = "2026-12-10T12:00:00Z";
const health = { status: "ok", service: "control-plane", version: "0.1.0", apiVersion: "v1", provider: "incus", auth: "tokens", incus: { connected: true }, checkedAt: NOW };
const reader = { name: "sam", role: null, permissions: ["read-inventory"], capabilities: [], platformPermissions: [], roles: [], deployProjects: [] };

const cert = (c: Partial<CertificateStatus> & Pick<CertificateStatus, "certificate" | "title">): CertificateStatus => ({
  usedFor: "", setting: null, subject: `CN=${c.certificate}`, issuer: "CN=Example Issuing CA", names: [], sha256: "ab".repeat(32),
  expiresAt: "2027-03-01T00:00:00Z", daysLeft: 80, state: "ok", note: null, ...c,
});

const CERTS: CertificateStatus[] = [
  cert({
    certificate: "web", title: "Web and API certificate", usedFor: "HTTPS for the API, the Console and the Studio, served by the control plane itself.",
    setting: "APELORA_TLS_CERT", subject: "CN=apelora.example.org", names: ["apelora.example.org"],
    note: "A new file was refused at 2026-12-10T11:58:00Z: APELORA_TLS_CERT (/etc/apelora/tls/api.crt): the certificate expired on 2026-12-01. The certificate shown is still in use.",
  }),
  cert({ certificate: "deploy", title: "Incus deploy identity", usedFor: "The client certificate Apelora signs in to Incus with.", setting: "APELORA_INCUS_CLIENT_CERT", subject: "CN=apelora-deploy", issuer: "CN=apelora-deploy", expiresAt: "2026-12-22T00:00:00Z", daysLeft: 12, state: "expiring" }),
  cert({ certificate: "server", title: "Incus server certificate", usedFor: "Presented by Incus in the latest handshake (CA mode).", setting: "APELORA_INCUS_TRUST", subject: "CN=incus-1", names: ["incus-1.example.org", "192.0.2.11"], expiresAt: "2027-12-10T00:00:00Z", daysLeft: 365 }),
  cert({ certificate: "ca-bundle-0123456789ab", title: "Trusted authority (trust bundle)", setting: "APELORA_CA_BUNDLE", subject: "CN=Example Root CA", issuer: "CN=Example Root CA", expiresAt: "2036-12-10T00:00:00Z", daysLeft: 3652 }),
  cert({ certificate: "sector-dc2", title: "Sector dc2: Incus certificates", setting: "APELORA_SECTOR_DC2_CLIENT_CERT", subject: "", issuer: "", sha256: "", expiresAt: "", daysLeft: 0, state: "unreadable", note: "APELORA_SECTOR_DC2_CLIENT_CERT is not set on the control plane" }),
  cert({ certificate: "maas-ca", title: "MAAS authority", setting: "APELORA_MAAS_CA", subject: "CN=MAAS CA", issuer: "CN=MAAS CA", expiresAt: "2026-12-07T00:00:00Z", daysLeft: -3, state: "expired" }),
];

/** `certificates`: the list, or a function giving the list at the time of each request. */
async function stub(page: Page, certificates: CertificateStatus[] | (() => CertificateStatus[])) {
  const current = () => (typeof certificates === "function" ? certificates() : certificates);
  await page.route("**/api/**", async (route: Route) => {
    const path = new URL(route.request().url()).pathname;
    const json = path === "/api/v1/health" ? health : path === "/api/v1/whoami" ? reader : path === "/api/v1/system" ? system(current()) : null;
    if (!json) return route.abort();
    await new Promise((res) => setTimeout(res, 60));
    return route.fulfill({ json });
  });
}

const serious = async (page: Page) => {
  const r = await new AxeBuilder({ page }).include('[data-testid="system"]').withTags(["wcag2a", "wcag2aa"]).analyze();
  return r.violations.filter((v) => v.impact === "serious" || v.impact === "critical").map((v) => `${v.id}: ${v.nodes.map((n) => n.target).join(" ")}`);
};

test.beforeEach(async ({ page }) => {
  await page.emulateMedia({ reducedMotion: "reduce" });
});

test("every certificate with subject, issuer and use; what needs attention comes first", { tag: "@smoke" }, async ({ page }) => {
  await stub(page, CERTS);
  await page.goto("/#/administration");
  const list = page.getByTestId("certificates");
  await expect(list.getByRole("heading", { name: "Certificates (6)" })).toBeVisible();
  const rows = list.getByTestId("certificate-row");
  await expect(rows).toHaveCount(6);
  // Unreadable, then the soonest to expire.
  await expect(rows.nth(0)).toContainText("Sector dc2: Incus certificates");
  await expect(rows.nth(0)).toContainText("Could not be read");
  await expect(rows.nth(0)).toContainText("APELORA_SECTOR_DC2_CLIENT_CERT is not set");
  await expect(rows.nth(1)).toContainText("MAAS authority");
  await expect(rows.nth(1)).toContainText("Expired");
  await expect(rows.nth(2)).toContainText("Incus deploy identity");
  await expect(rows.nth(2)).toContainText("12 days left · renew it soon");
  await expect(rows.nth(2).getByTestId("certificate-issuer")).toHaveText("Self-signed");
  await expect(rows.nth(3)).toContainText("Web and API certificate");
  await expect(rows.nth(3).getByTestId("certificate-subject")).toHaveText("CN=apelora.example.org");
  await expect(rows.nth(3).getByTestId("certificate-note")).toContainText("A new file was refused");
  await expect(rows.nth(3)).toContainText("APELORA_TLS_CERT");
  await expect(rows.nth(4)).toContainText("incus-1.example.org, 192.0.2.11");
  await expect(rows.nth(4).getByTestId("certificate-issuer")).toHaveText("CN=Example Issuing CA");
  await expect(rows.nth(5)).toContainText("Trusted authority (trust bundle)");
  await expect(rows.nth(5)).toHaveAttribute("data-state", "ok");
  // Expired, expiring, unreadable and the refused reload.
  await expect(page.getByTestId("certificates-due")).toContainText("4 certificates need attention");
  await expect(page.getByTestId("certificates-due")).not.toContainText("docs/");
  await expect(page.getByTestId("certificates-due").getByRole("link", { name: /How to renew a certificate/ })).toHaveAttribute("href", /\/docs\/runbooks\/certificates\/$/);
  expect(await serious(page)).toEqual([]);
});

test("all well: no notice; a mock control plane has none; the old Servers address leads here", async ({ page }) => {
  let certificates = CERTS.filter((c) => c.state === "ok" && !c.note);
  await stub(page, () => certificates);
  await page.goto("/#/servers/certificates");
  await expect(page).toHaveURL(/#\/administration$/);
  await expect(page.getByTestId("certificate-row")).toHaveCount(2);
  await expect(page.getByTestId("certificates-due")).toHaveCount(0);
  certificates = [];
  await page.reload();
  await expect(page.getByText("No certificates: the control plane uses mock data and serves plain HTTP.")).toBeVisible();
});

test("on a phone the list fits the screen", async ({ page }) => {
  await page.setViewportSize({ width: 390, height: 844 });
  await stub(page, CERTS);
  await page.goto("/#/administration");
  await expect(page.getByTestId("certificate-row")).toHaveCount(6);
  const overflow = await page.getByTestId("certificates").evaluate((el) => el.scrollWidth - el.clientWidth);
  expect(overflow).toBeLessThanOrEqual(0);
});
