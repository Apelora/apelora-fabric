import AxeBuilder from "@axe-core/playwright";
import { test, type Page, type Route } from "@playwright/test";

import { capacity } from "./health-fixtures";
import { catalogTile, expect, open, openProps } from "./helpers";

// The Studio's capacity chip: what the design asks for next to what the cluster has free,
// only when connected to a control plane; otherwise it says capacity is unknown here.

const health = { status: "ok", service: "control-plane", version: "0.1.0", apiVersion: "v1", provider: "incus", auth: "tokens", incus: { connected: true, apiVersion: "1.0", serverVersion: "7.0.1", clustered: true } };
const designer = { name: "dana", role: null, kind: "user", permissions: ["design-applications"], capabilities: ["application.design", "capacity.view"], platformPermissions: [], roles: [], deployProjects: ["apelora"] };
const GIB = 1024 ** 3;

type Reply = { status?: number; json?: unknown };
async function stub(page: Page, routes: Record<string, Reply | (() => Reply)>, seen: string[] = []) {
  await page.route("**/api/**", async (route: Route) => {
    const path = new URL(route.request().url()).pathname;
    seen.push(path);
    const r0 = routes[path];
    const r = typeof r0 === "function" ? r0() : r0;
    if (!r) return route.abort();
    await new Promise((res) => setTimeout(res, 60));
    return route.fulfill({ status: r.status ?? 200, json: r.json });
  });
}
const signedIn = (page: Page) => page.addInitScript(() => sessionStorage.setItem("apelora.apiToken", "apl_test_token_for_stub"));
const chip = (page: Page) => page.getByTestId("capacity-chip");
const panel = (page: Page) => page.getByTestId("capacity-panel");
/** Takes the database out of the sample design, for tests of clusters without room for volumes. */
const withoutDatabase = async (page: Page) => {
  const node = page.locator('[data-testid=module-node][data-node-id="postgresql-01"]');
  await node.click();
  await page.keyboard.press("Delete");
  await expect(node).toHaveCount(0);
};

test("not connected: capacity is unknown in this browser and nothing is asked of the cluster", async ({ page }) => {
  const seen: string[] = [];
  await stub(page, {}, seen);
  await open(page);
  await expect(chip(page)).toHaveText("Capacity: unknown");
  await chip(page).click();
  await expect(panel(page).getByTestId("capacity-local")).toHaveText("Capacity unknown: this browser is not connected to a control plane. Connect to compare the design with the cluster.");
  expect(seen).not.toContain("/api/v1/capacity");
  await page.keyboard.press("Escape");
  await expect(panel(page)).toHaveCount(0);
  await expect(chip(page)).toBeFocused();
});

test("connected: the design fits on one server; servers are numbered, numbers come from the API", { tag: "@smoke" }, async ({ page }) => {
  await signedIn(page);
  await stub(page, { "/api/v1/health": { json: health }, "/api/v1/whoami": { json: designer }, "/api/v1/capacity": { json: capacity() } });
  await open(page);
  await chip(page).click();
  await expect(chip(page)).toHaveText("Capacity: fits on one server");
  await expect(chip(page)).toHaveAttribute("aria-expanded", "true");
  const p = panel(page);
  await expect(p.getByTestId("capacity-verdict")).toHaveText("The design fits on one server.");
  await expect(p).toContainText("From the cluster");
  await expect(p.getByRole("row", { name: /Memory/ })).toContainText("13 GiB of 16 GiB");
  await expect(p.getByRole("row", { name: /vCPU/ })).toContainText("8 threads");
  await expect(p.getByTestId("capacity-servers").locator("li")).toHaveText([/Server 1\s*6 GiB free, 4 threads/, /Server 2\s*7 GiB free, 4 threads/, /Server 3\s*It is Offline/]);
  await expect(p.getByTestId("capacity-scope")).toHaveText("Counts the 3 instances that deploy, from 3 of 7 modules; the other 4 are design-only.");
  await expect(p).toContainText("Root disks are not counted. Nothing is reserved until you deploy.");
  const r = await new AxeBuilder({ page }).include("[data-testid=capacity-panel]").include("[data-testid=capacity-chip]").withTags(["wcag2a", "wcag2aa"]).analyze();
  expect(r.violations.filter((v) => v.impact === "serious" || v.impact === "critical").map((v) => v.id)).toEqual([]);
});

test("connected: too little free memory does not fit and says by how much", async ({ page }) => {
  await signedIn(page);
  const tiny = capacity({
    servers: [{ label: "Server 1", acceptsModules: true, reason: null, architecture: "aarch64", cpuThreads: 2, load: 0.1, memory: { usedBytes: 0.9 * GIB, totalBytes: 1 * GIB }, volumePool: null }],
    totals: { serversAccepting: 1, cpuThreads: 2, memoryFreeBytes: 0.1 * GIB, memoryTotalBytes: 1 * GIB, volumePoolFreeBytes: null },
    volumePool: null,
  });
  await stub(page, { "/api/v1/health": { json: health }, "/api/v1/whoami": { json: designer }, "/api/v1/capacity": { json: tiny } });
  await open(page);
  await withoutDatabase(page);
  await chip(page).click();
  await expect(chip(page)).toHaveText("Capacity: does not fit");
  await expect(panel(page)).toContainText(/Not enough free memory: the design asks for .+, 102 MiB is free\./);
});

test("connected: a module built for one architecture counts only servers of it, and says when there are none", async ({ page }) => {
  // A deployable class declared for aarch64 only, as an imported file can bring one.
  const armOnly = {
    id: "custom-arm-tool", version: "1.0.0", displayName: "Arm tool", category: "Custom", summary: "Runs on aarch64 only.", iconAssetPath: "",
    runtimeImage: { ref: null }, runtime: { kind: "incus-system-container", image: { server: "https://images.linuxcontainers.org", alias: "debian/13" } },
    architectures: ["aarch64"], ports: [{ id: "net", name: "net", direction: "input", type: "network", optional: true, multiplicity: "one" }], resources: { cpu: 1, memoryMiB: 256 }, custom: true,
  };
  await page.addInitScript((cls) => {
    if (sessionStorage.getItem("__seeded")) return;
    localStorage.clear();
    localStorage.setItem("apelora.studio.tour.v1", "1");
    localStorage.setItem("apelora.studio.catalog.v1", JSON.stringify([cls]));
    sessionStorage.setItem("__seeded", "1");
  }, armOnly);
  await signedIn(page);
  const x86 = (label: string) => ({ label, acceptsModules: true, reason: null, architecture: "x86_64", cpuThreads: 8, load: 0.1, memory: { usedBytes: 1 * GIB, totalBytes: 32 * GIB }, volumePool: { usedBytes: 0, totalBytes: 100 * GIB } });
  const totals = { serversAccepting: 2, cpuThreads: 16, memoryFreeBytes: 62 * GIB, memoryTotalBytes: 64 * GIB, volumePoolFreeBytes: 200 * GIB };
  let servers = [x86("Server 1"), x86("Server 2")];
  // Apelora connects to an x86_64 server: the design's NGINX (OCI) runs only there.
  await stub(page, { "/api/v1/health": { json: health }, "/api/v1/whoami": { json: designer }, "/api/v1/capacity": () => ({ json: capacity({ servers, totals, connectedArchitecture: "x86_64" }) }) });
  await page.goto("/");
  await page.waitForSelector("[data-testid=module-node]");
  await (await catalogTile(page, "custom-arm-tool")).click();
  await chip(page).click();
  await expect(chip(page)).toHaveText("Capacity: does not fit");
  const p = panel(page);
  await expect(p.getByTestId("capacity-verdict")).toHaveText("The design does not fit.");
  await expect(p).toContainText("No server runs aarch64, which custom-arm-tool-01 needs.");
  // One architecture in the cluster: the list does not repeat it.
  await expect(p.getByTestId("capacity-servers").locator("li")).toHaveText([/^Server 1\s*31 GiB free, 8 threads$/, /^Server 2\s*31 GiB free, 8 threads$/]);

  // With one aarch64 server, the arm tool goes there and NGINX (OCI) to the x86_64 one, and the panel says only that server counts for the module.
  servers = [x86("Server 1"), { ...x86("Server 2"), architecture: "aarch64" }];
  await chip(page).click();
  await chip(page).click();
  await expect(chip(page)).toHaveText("Capacity: fits across servers");
  await expect(p).toContainText("Only 1 of 2 servers runs aarch64, which custom-arm-tool-01 needs.");
  await expect(p.getByTestId("capacity-servers").locator("li")).toHaveText([/Server 1\s*31 GiB free, 8 threads, x86_64/, /Server 2\s*31 GiB free, 8 threads, aarch64/]);
});

test("connected: an OCI module counts only servers of the architecture Apelora connects to, and is uncertain when that is not known", async ({ page }) => {
  await signedIn(page);
  const srv = (label: string, architecture: string, freeGiB: number) => ({ label, acceptsModules: true, reason: null, architecture, cpuThreads: 8, load: 0.1, memory: { usedBytes: (32 - freeGiB) * GIB, totalBytes: 32 * GIB }, volumePool: null });
  const sums = (freeGiB: number, n = 1) => ({ serversAccepting: n, cpuThreads: 8 * n, memoryFreeBytes: freeGiB * GIB, memoryTotalBytes: 32 * n * GIB, volumePoolFreeBytes: null });
  let x86Free = 31;
  let connectedArchitecture: string | null = "x86_64";
  const report = () => capacity({
    volumePool: null,
    servers: [srv("Server 1", "x86_64", x86Free), srv("Server 2", "aarch64", 31)],
    totals: sums(x86Free + 31, 2),
    architectures: [{ architecture: "x86_64", servers: 1, totals: sums(x86Free) }, { architecture: "aarch64", servers: 1, totals: sums(31) }],
    connectedArchitecture,
  });
  await stub(page, { "/api/v1/health": { json: health }, "/api/v1/whoami": { json: designer }, "/api/v1/capacity": () => ({ json: report() }) });
  await open(page);
  await withoutDatabase(page);
  const p = panel(page);
  const reopen = async () => { await chip(page).click(); await chip(page).click(); };
  await chip(page).click();
  await expect(chip(page)).toHaveText("Capacity: fits on one server");
  // OCI is said in words where it first appears (Better Design review item 26).
  await expect(p).toContainText("Modules from a container registry (OCI) run only on x86_64, the architecture of the server Apelora connects to.");
  await expect(p).toContainText(/Only 1 of 2 servers runs x86_64, which .+ needs?\./);
  await expect(p.getByTestId("capacity-architectures").locator("li")).toHaveText([/^x86_64\s*31 GiB, 8 threads$/, /^aarch64\s*31 GiB, 8 threads$/]);
  // The OCI rule is said once, by the verdict, not again under the architectures.
  await expect(p.getByTestId("capacity-connected")).toHaveCount(0);
  expect((await p.innerText()).match(/\(OCI\) run only/g)).toHaveLength(1);

  // Almost nothing free on the x86_64 server: it does not fit, though the aarch64 one has room.
  x86Free = 0.1;
  await reopen();
  await expect(chip(page)).toHaveText("Capacity: does not fit");
  await expect(p).toContainText(/Not enough free memory on x86_64 servers: .+ needs? .+, 102 MiB is free\./);

  // Not known which architecture Apelora connects to: uncertain, not "fits".
  x86Free = 31;
  connectedArchitecture = null;
  await reopen();
  await expect(chip(page)).toHaveText("Capacity: unknown");
  await expect(p.getByTestId("capacity-verdict")).toHaveText("Whether the design fits is not known.");
  await expect(p).toContainText(/It is not known which architecture the server Apelora connects to runs, and modules from a container registry \(OCI\) run only on that one: whether .+ fits? is uncertain\./);
  expect((await p.innerText()).match(/\(OCI\) run only/g)).toHaveLength(1);
});

test("connected: the panel and the canvas footer count the same design, replicas included, and say what differs", async ({ page }) => {
  // Better Design review item 12: the panel said 1 vCPU asked for while the footer said 10 vCPU,
  // with nothing to say why; and the servers' names were cut to "mock-me…".
  await signedIn(page);
  const member = (n: number, architecture: string) => ({ label: `mock-member-0${n}`, acceptsModules: true, reason: null, architecture, cpuThreads: 8, load: 0.1, memory: { usedBytes: 1 * GIB, totalBytes: 32 * GIB }, volumePool: null });
  const sums = { serversAccepting: 3, cpuThreads: 24, memoryFreeBytes: 93 * GIB, memoryTotalBytes: 96 * GIB, volumePoolFreeBytes: null };
  const report = capacity({
    source: { provider: "mock", observedAt: "2026-10-21T10:00:00Z" }, named: true, volumePool: null,
    servers: [member(1, "x86_64"), member(2, "x86_64"), member(3, "aarch64")], totals: sums, connectedArchitecture: "x86_64",
    architectures: [{ architecture: "x86_64", servers: 2, totals: sums }, { architecture: "aarch64", servers: 1, totals: sums }],
  });
  await stub(page, { "/api/v1/health": { json: health }, "/api/v1/whoami": { json: designer }, "/api/v1/capacity": { json: report } });
  await open(page);
  // nginx-01 runs as three replicas: both the footer and the panel count each one.
  await openProps(page, "nginx-01");
  await page.getByTestId("replicas").fill("3");
  await page.getByTestId("replicas").press("Enter");
  await page.keyboard.press("Escape");
  await expect(page.getByTestId("totals-chip")).toHaveText("7 modules · 10 vCPU · 5.8 GiB");
  await chip(page).click();
  const p = panel(page);
  await expect(p.getByRole("row", { name: /vCPU/ })).toHaveText(/^vCPU\s*6\s*24 threads$/);
  await expect(p.getByTestId("capacity-scope")).toHaveText("Counts the 5 instances that deploy, from 3 of 7 modules; the other 4 are design-only.");
  // Each server's whole name is readable.
  const labels = p.getByTestId("capacity-servers").locator("li > span:first-child");
  await expect(labels).toHaveText(["mock-member-01", "mock-member-02", "mock-member-03"]);
  for (const l of await labels.all()) expect(await l.evaluate((el) => el.scrollWidth <= el.clientWidth)).toBe(true);
});

test("mock data is labelled; a refused permission is explained", async ({ page }) => {
  await signedIn(page);
  let refuse = false;
  await stub(page, {
    "/api/v1/health": { json: health },
    "/api/v1/whoami": { json: designer },
    "/api/v1/capacity": () => (refuse ? { status: 403, json: { error: { code: "forbidden", message: "you may not see the cluster's capacity (capacity.view)" } } } : { json: capacity({ source: { provider: "mock", observedAt: "2026-10-21T10:00:00Z" } }) }),
  });
  await open(page);
  await chip(page).click();
  await expect(chip(page)).toHaveText("Mock · Capacity: fits on one server");
  await expect(panel(page)).toContainText("Mock · not a real cluster");
  await chip(page).click();
  refuse = true;
  await chip(page).click();
  await expect(panel(page).getByTestId("capacity-error")).toHaveText("Your role does not include seeing the cluster's capacity.");
  await expect(chip(page)).toHaveText("Capacity: unknown");
});

test.describe("narrow screen", () => {
  test.use({ viewport: { width: 390, height: 844 }, isMobile: true, hasTouch: true });
  test("the panel stays inside the screen", async ({ page }) => {
    await signedIn(page);
    await stub(page, { "/api/v1/health": { json: health }, "/api/v1/whoami": { json: designer }, "/api/v1/capacity": { json: capacity() } });
    // The canvas itself is not built for phones; the header and this panel are.
    await page.goto("/");
    await chip(page).click();
    await expect(panel(page).getByTestId("capacity-verdict")).toBeVisible();
    const box = (await panel(page).boundingBox())!;
    expect(box.x).toBeGreaterThanOrEqual(0);
    expect(box.x + box.width).toBeLessThanOrEqual(390);
  });
});
