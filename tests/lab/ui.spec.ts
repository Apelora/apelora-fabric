import { randomBytes } from "node:crypto";

import { expect, test, type Browser, type Page } from "@playwright/test";

import { adminToken, api, canConnect, consoleUrl, enabled, endSession, inInstance, instanceType, ipv4ByInstance, probe, sh, studioUrl, terminalsInSecondProcess, type AppStatus } from "./lab";

// REAL INCUS TESTED, through the screens: an administrator signs in to the Console, creates a
// local account and gives it a role; that person signs in to the Studio with a password, builds
// applications on the canvas, deploys and operates them. Every claim is checked against the
// cluster itself: where instances run, their addresses, the service address answering from both
// replicas, connections enforced, data kept, service names resolved.
// Run with scripts/test-cluster/ui-e2e.sh (it starts everything and cleans up).

test.skip(!enabled, "real cluster only: bash scripts/test-cluster/ui-e2e.sh");
test.describe.configure({ mode: "serial" });

const viewport = { width: 1440, height: 900 };
const username = "e2e.operator";
const password = `lab ${randomBytes(9).toString("hex")} words`;
const DEPLOY_MS = 6 * 60_000;
let admin: Page;
let studio: Page;

async function newPage(browser: Browser, baseURL: string): Promise<Page> {
  const ctx = await browser.newContext({ baseURL, viewport });
  await ctx.addInitScript(() => localStorage.setItem("apelora.studio.tour.v1", "1"));
  return ctx.newPage();
}

async function waitForStatus(app: string, ok: (s: AppStatus) => boolean, timeout = DEPLOY_MS): Promise<AppStatus> {
  let last: AppStatus | undefined;
  await expect.poll(async () => { last = await api<AppStatus>(`/applications/${app}/status`); return ok(last); }, { timeout, intervals: [3000] }).toBe(true);
  return last!;
}

// --- Studio steps -------------------------------------------------------------------------

async function newApplication(name: string) {
  await studio.goto("/studio/applications");
  await studio.locator("main").getByRole("button", { name: "New application" }).first().click();
  const d = studio.getByTestId("new-application-dialog");
  await d.getByTestId("new-app-name").fill(name);
  await d.getByTestId("from-blank").check();
  await d.getByTestId("new-app-create").click();
  await expect(studio).toHaveURL(new RegExp(`/studio/applications/${name}/designer$`));
  await expect(studio.getByTestId("canvas")).toBeVisible();
}

/** Drags a catalog tile onto the canvas (found with the catalog's search) and returns the new module's id. */
async function place(classId: string, fx: number, fy: number, search = classId): Promise<string> {
  const before = await studio.locator("[data-testid=module-node]").evaluateAll((ns) => ns.map((n) => n.getAttribute("data-node-id")));
  await studio.getByTestId("catalog-search").fill(search);
  const canvas = studio.getByTestId("canvas");
  const box = (await canvas.boundingBox())!;
  await studio.locator(`[data-testid=catalog-tile][data-class-id="${classId}"]`).dragTo(canvas, { targetPosition: { x: box.width * fx, y: box.height * fy } });
  await studio.getByTestId("catalog-search").fill("");
  await expect(studio.locator("[data-testid=module-node]")).toHaveCount(before.length + 1);
  const after = await studio.locator("[data-testid=module-node]").evaluateAll((ns) => ns.map((n) => n.getAttribute("data-node-id")));
  return after.find((id) => !before.includes(id))!;
}

async function properties(id: string, tab?: "ports") {
  await studio.locator(`[data-testid=module-node][data-node-id="${id}"]`).dblclick();
  await expect(studio.getByTestId("props-title")).toBeVisible();
  if (tab) await studio.getByTestId(`props-tab-${tab}`).click();
}

/** Gives a module an HTTP output named `web` (a client calling a web tier) and returns its port id. */
async function addHttpOutput(id: string): Promise<string> {
  await properties(id, "ports");
  const insp = studio.getByTestId("inspector");
  await insp.getByTestId("add-output").click();
  const row = insp.getByTestId("port-row").last();
  await row.locator("select").selectOption("http");
  const name = row.getByRole("textbox").first();
  await name.fill("web");
  await name.press("Enter");
  await studio.keyboard.press("Escape");
  const outputs = await studio.locator(`.react-flow__node[data-id="${id}"] .react-flow__handle.source`).evaluateAll((hs) => hs.map((h) => h.getAttribute("data-port-id")));
  return outputs[outputs.length - 1]!;
}

async function connect(from: string, fromPort: string, to: string, toPort: string) {
  const edges = await studio.locator(".react-flow__edge").count();
  const a = (await studio.locator(`.react-flow__node[data-id="${from}"] .react-flow__handle[data-port-id="${fromPort}"]`).boundingBox())!;
  const b = (await studio.locator(`.react-flow__node[data-id="${to}"] .react-flow__handle[data-port-id="${toPort}"]`).boundingBox())!;
  await studio.mouse.move(a.x + a.width / 2, a.y + a.height / 2);
  await studio.mouse.down();
  await studio.mouse.move((a.x + b.x) / 2, (a.y + b.y) / 2, { steps: 6 });
  await studio.mouse.move(b.x + b.width / 2, b.y + b.height / 2, { steps: 6 });
  await studio.mouse.up();
  await expect(studio.locator(".react-flow__edge")).toHaveCount(edges + 1);
}

async function publish(app: string, label: string) {
  await expect(studio.getByTestId("save-state")).toHaveText("All changes saved");
  await studio.getByRole("button", { name: "Publish version…" }).click();
  await studio.getByTestId("publish-label").fill(label);
  await studio.getByTestId("publish-confirm").click();
  const closed = await studio.getByTestId("publish-confirm").waitFor({ state: "detached", timeout: 30_000 }).then(() => true, () => false);
  if (!closed) throw new Error(`the publish dialog stayed open: ${await studio.getByTestId("publish-confirm").locator("xpath=ancestor::*[@role='dialog' or self::dialog][1]").innerText()}`);
  const detail = await api<{ application: { design: { publishedVersion: number | null } } }>(`/applications/${app}`);
  expect(detail.application.design.publishedVersion, "a version was published").not.toBeNull();
}

/** Deploys the latest version from the Applications list and waits until every job, and an update that rebuilds, succeeded. */
async function deploy(app: string, changes: number, rebuilds = 0) {
  await studio.goto("/studio/applications");
  await studio.locator(`[data-testid=app-card][data-app="${app}"]`).getByTestId("action-deploy").click();
  await studio.getByTestId("deploy-version-continue").click();
  const dialog = studio.getByTestId("deploy-dialog");
  await dialog.getByTestId("deploy-preview").click();
  await expect(dialog.locator('[data-testid=plan-row]:not([data-action=keep])')).toHaveCount(changes);
  await expect(dialog.locator('[data-testid=plan-row][data-action=rebuild]')).toHaveCount(rebuilds);
  if (rebuilds) await dialog.getByTestId("deploy-confirm-disruption").check();
  await expect(dialog.getByTestId("deploy-apply")).toHaveText(`Deploy ${changes} change${changes === 1 ? "" : "s"}`);
  await dialog.getByTestId("deploy-apply").click();
  const jobs = dialog.getByTestId("deploy-job");
  await expect(jobs).toHaveCount(changes - rebuilds);
  if (rebuilds) await expect(dialog.getByTestId("deploy-update")).toHaveAttribute("data-state", "succeeded", { timeout: DEPLOY_MS });
  for (let i = 0; i < changes - rebuilds; i++) await expect(jobs.nth(i)).toContainText("succeeded", { timeout: DEPLOY_MS });
  await dialog.getByTestId("deploy-done").click();
}

/** Stop (confirming the interruption when the server asks), then Start, from the application's card. */
async function stopAndStart(app: string) {
  await studio.goto("/studio/applications");
  const card = studio.locator(`[data-testid=app-card][data-app="${app}"]`);
  await card.getByTestId("action-stop").click();
  await studio.getByTestId("lifecycle-confirm").click();
  // A module with one instance is interrupted: the server asks again, and so does the dialog.
  // (`isVisible` does not wait; the server's answer takes a moment.)
  const again = studio.getByRole("button", { name: "Stop and interrupt service" });
  if (await again.waitFor({ state: "visible", timeout: 10_000 }).then(() => true, () => false)) await again.click();
  await waitForStatus(app, (s) => s.items.length > 0 && s.items.every((i) => i.status === "Stopped"));
  await expect(card.getByTestId("action-start")).toBeEnabled();
  await card.getByTestId("action-start").click();
  const confirmStart = studio.getByTestId("lifecycle-confirm");
  if (await confirmStart.waitFor({ state: "visible", timeout: 3000 }).then(() => true, () => false)) await confirmStart.click();
  await waitForStatus(app, (s) => s.items.length > 0 && s.items.every((i) => i.status === "Running"));
}

// --- The run ------------------------------------------------------------------------------

test.beforeAll(async ({ browser }) => {
  admin = await newPage(browser, consoleUrl);
  studio = await newPage(browser, studioUrl);
});

test("an administrator signs in to the Fabric Console and sees the real cluster", async () => {
  await admin.goto("/");
  await admin.getByLabel("API token").fill(adminToken());
  await admin.getByRole("button", { name: "Sign in" }).click();
  await expect(admin.getByText(/Connected · Incus \d/)).toBeVisible();
  const cluster = await api<{ members: { name: string; status: string }[] }>("/cluster");
  const online = cluster.members.filter((m) => m.status === "Online").length;
  expect(online, "the test needs three online members").toBeGreaterThanOrEqual(3);
  await expect(admin.getByRole("heading", { name: /Cluster members/ })).toContainText(`(${cluster.members.length})`);
});

test("the administrator creates a local account, the person sets a password, and gets a role", async ({ browser }) => {
  await admin.getByRole("link", { name: "Users", exact: true }).click();
  await admin.getByRole("button", { name: "Create local account…" }).click();
  const create = admin.getByRole("dialog");
  await create.getByLabel("Username").fill(username);
  await create.getByLabel("Display name (optional)").fill("E2E Operator");
  await create.getByRole("button", { name: "Create account" }).click();
  const link = await create.getByLabel("Setup link").inputValue();
  await create.getByRole("button", { name: "I have sent it" }).click();

  // The person opens the link in their own browser.
  const person = await newPage(browser, consoleUrl);
  await person.goto(link);
  await person.getByLabel("New password").fill(password);
  await person.getByLabel("Type it again").fill(password);
  await person.getByRole("button", { name: "Set password" }).click();
  await expect(person.getByRole("heading", { name: "Your password is set" })).toBeVisible();
  await person.context().close();

  await admin.getByRole("button", { name: "Assign a role to E2E Operator" }).click();
  const assign = admin.getByRole("dialog");
  await assign.getByLabel("Role").selectOption({ label: "Project Administrator" });
  await assign.getByLabel("Where").selectOption({ label: "Project" });
  await assign.getByLabel("Project").selectOption({ index: 1 });
  await expect(assign).toContainText("application.deploy");
  await assign.getByRole("button", { name: "Save assignment" }).click();
  await expect(admin.locator("main")).toContainText("Project Administrator assigned to E2E Operator");

  await admin.getByRole("link", { name: "Sign-in methods", exact: true }).click();
  await admin.getByRole("button", { name: "Turn on local accounts" }).click();
  await expect(admin.locator("main")).toContainText("1 account can sign in");
});

test("the person signs in to the Studio with their username and password", async () => {
  await studio.goto("/studio/applications");
  await studio.getByTestId("source-chip").click();
  const d = studio.getByTestId("connect-dialog");
  await d.getByTestId("connect-username").fill(username);
  await d.getByTestId("connect-password").fill(password);
  await d.getByTestId("connect-password-submit").click();
  await expect(studio.getByTestId("source-chip")).toContainText(`Control plane · ${username}`);
});

test.describe("a web tier: a client and two NGINX replicas", () => {
  const app = "e2e-web";
  let svc = "";

  test("is built on the canvas, published and deployed", async () => {
    await newApplication(app);
    const client = await place("debian", 0.3, 0.45);
    const web = await place("nginx", 0.75, 0.45);
    await studio.getByRole("button", { name: /Tidy/ }).click();
    const out = await addHttpOutput(client);
    await connect(client, out, web, "http");
    await expect(studio.getByText("No issues")).toBeVisible();
    await properties(web);
    await studio.getByTestId("replicas").fill("2");
    await studio.getByTestId("replicas").press("Enter");
    await studio.keyboard.press("Escape");
    await publish(app, "lab web tier");
    await deploy(app, 3);
    const s = await waitForStatus(app, (x) => x.items.length === 3 && x.items.every((i) => i.status === "Running") && x.services.length === 1);
    const replicas = s.items.filter((i) => i.module === web);
    expect(new Set(replicas.map((r) => r.location)).size, "replicas on different members").toBe(2);
    svc = s.services[0]!.address;
  });

  test("its canvas shows what runs when opened again", async () => {
    await studio.goto(`/studio/applications/${app}/designer`);
    const live = studio.locator(`[data-node-id="nginx-01"] [data-testid=live-status]`);
    await expect(live).toHaveAttribute("data-state", "Running");
    await expect(live).toHaveAttribute("title", new RegExp(`Service address ${svc.replace(/\./g, "\\.")}`));
    await expect(studio.getByTestId("mock-badge")).toHaveText("Live · 3 running");
  });

  test("a new version with another image plans to replace the running replicas, and nothing is deployed", async () => {
    await studio.goto(`/studio/applications/${app}/designer`);
    await properties("nginx-01");
    await studio.getByTestId("props-tab-config").click();
    await studio.locator("[data-testid=cfg-field][data-prop-id=channel] select").selectOption("mainline");
    await studio.keyboard.press("Escape");
    await publish(app, "lab mainline");
    await studio.goto("/studio/applications");
    await studio.locator(`[data-testid=app-card][data-app="${app}"]`).getByTestId("action-deploy").click();
    await studio.getByTestId("deploy-version-continue").click();
    const dialog = studio.getByTestId("deploy-dialog");
    await dialog.getByTestId("deploy-preview").click();
    // What the cluster runs was recorded when each replica was created; the design now asks for another image.
    await expect(dialog.locator("[data-testid=plan-row][data-outdated=image]")).toHaveCount(2);
    // A stateless module is replaced by a rolling update (the demonstration runs one on the lab).
    await expect(dialog.locator("[data-testid=plan-row][data-action=replace]")).toHaveCount(2);
    await expect(dialog).toContainText("healthy before this one is removed");
    await studio.goto("/studio/applications"); // leave without deploying
  });

  test("has addresses, answers on its service address from both replicas, and opens only the drawn connection", async () => {
    const client = `${app}-debian-01`;
    const [r1, r2] = [`${app}-nginx-01`, `${app}-nginx-01-r2`];
    for (const r of [r1, r2]) inInstance(r, `echo ${r} > /usr/share/nginx/html/index.html`);
    const ip = ipv4ByInstance();
    for (const i of [client, r1, r2]) expect(ip[i]?.length, `${i} has an IPv4 address`).toBeGreaterThan(0);
    // The module's properties on the canvas list the same addresses for each replica.
    await studio.goto(`/studio/applications/${app}/designer`);
    await properties("nginx-01");
    for (const r of [r1, r2]) await expect(studio.locator(`[data-testid=running-instance][data-instance="${r}"]`).getByTestId("instance-addresses")).toContainText(ip[r]![0]!);
    await studio.keyboard.press("Escape");
    expect(inInstance(client, "echo $APELORA_SERVICE_NGINX_01").trim()).toBe(svc);
    await expect.poll(() => { const answers = probe(client, svc); return !answers.includes("FAIL") && answers.includes(r1) && answers.includes(r2); }, { timeout: 90_000, intervals: [5000] }).toBe(true);
    expect(canConnect(client, ip[r1]![0]!, 80), "client → web on 80: drawn").toBe(true);
    expect(canConnect(client, ip[r1]![0]!, 443), "client → web on 443: not drawn").toBe(false);
    expect(canConnect(r1, ip[r2]![0]!, 80), "replica → replica: not drawn").toBe(false);
    expect(canConnect(r1, ip[client]![0]!, 22), "web → client: not drawn").toBe(false);
  });

  test("appears in the Fabric Console with its service address and passing port checks", async () => {
    // The worker decides health after its checks agree for a while; the page shows the state when it loads.
    await waitForStatus(app, (s) => s.items.filter((i) => i.module === "nginx-01").every((i) => i.health?.health === "healthy"), 3 * 60_000);
    await admin.getByRole("link", { name: "Applications", exact: true }).click();
    const row = admin.locator("main tr", { hasText: app }).first();
    await expect(row).toContainText("3 of 3 running");
    await expect(row).toContainText(svc);
    await admin.locator("main").getByText("Show details").first().click();
    await expect(admin.locator("main").getByText("Passing")).toHaveCount(2, { timeout: 60_000 });
    await admin.getByRole("link", { name: "Instances", exact: true }).click();
    await expect(admin.locator("main tr", { hasText: `${app}-` })).toHaveCount(3);
  });

  test("stops (asking again for the single client) and starts, and serves again", async () => {
    await stopAndStart(app);
    await expect.poll(() => !probe(`${app}-debian-01`, svc).includes("FAIL"), { timeout: 90_000, intervals: [5000] }).toBe(true);
  });
});

test.describe("data and names: a client with a volume, a web module and the resolver", () => {
  const app = "e2e-data";

  test("keeps the volume's data across a stop and start, and the client resolves the service name", async () => {
    await newApplication(app);
    const client = await place("debian", 0.25, 0.4);
    const web = await place("nginx", 0.7, 0.4);
    await place("resolver", 0.45, 0.75);
    await studio.getByRole("button", { name: /Tidy/ }).click();
    const out = await addHttpOutput(client);
    await connect(client, out, web, "http");
    await properties(client);
    await studio.getByTestId("add-volume").click();
    await expect(studio.getByTestId("volume-row")).toHaveCount(1);
    const path = await studio.getByTestId("volume-row").getByTestId("volume-path").inputValue();
    await studio.keyboard.press("Escape");
    await publish(app, "lab data and names");
    await deploy(app, 3);
    const s = await waitForStatus(app, (x) => x.items.length === 3 && x.items.every((i) => i.status === "Running") && x.services.length > 0);
    const svc = s.services.find((x) => x.module === web)!.address;

    const instance = `${app}-${client}`;
    inInstance(instance, `echo kept-by-apelora > ${path}/proof && sync`);
    // The restart also gives the client the resolver as its name server (it is set at boot).
    await stopAndStart(app);
    expect(inInstance(instance, `cat ${path}/proof`).trim()).toBe("kept-by-apelora");
    await expect.poll(() => inInstance(instance, `getent hosts ${web}.${app}.internal || true`).trim().split(/\s+/)[0], { timeout: 120_000, intervals: [5000] }).toBe(svc);
  });
});

test.describe("an image of one's own (ADR 0034): a public one that runs as an ordinary user and keeps data", () => {
  const app = "e2e-own";
  const image = "quay.io/prometheus/prometheus";
  let id = "";

  /** Names an image in the module designer and pins it; returns the start of its digest. */
  async function pin(tag: string): Promise<string> {
    await studio.getByTestId("image-name").fill(`${image}:${tag}`);
    await studio.getByTestId("image-lookup").click();
    const pinned = studio.getByTestId("image-pinned");
    await expect(pinned).toContainText("sha256:", { timeout: 30_000 });
    return /sha256:[0-9a-f]+/.exec(await pinned.innerText())![0];
  }

  test("is looked up in its registry, designed and deployed; it writes to its volume and answers on its port only", async () => {
    await newApplication(app);
    await studio.getByTestId("new-module").click();
    await studio.getByTestId("designer-name").fill("Own metrics");
    await pin("v3.16.0");
    await expect(studio.getByTestId("image-says")).toContainText("listens on 9090 and keeps data in /prometheus");
    await studio.getByTestId("image-use-facts").click();
    await expect(studio.getByTestId("designer-image")).toContainText("runs as “nobody”");
    await studio.getByTestId("image-user").fill("65534");
    await studio.getByLabel("Size of data in GiB").fill("1");
    await studio.getByTestId("designer-save").click();

    const client = await place("debian", 0.3, 0.45);
    id = await place("custom-own-metrics", 0.75, 0.45, "Own metrics");
    await studio.getByRole("button", { name: /Tidy/ }).click();
    const out = await addHttpOutput(client);
    await connect(client, out, id, "tcp-9090");
    await publish(app, "lab own image");
    await deploy(app, 2);
    const s = await waitForStatus(app, (x) => x.items.length === 2 && x.items.every((i) => i.status === "Running"));
    const [guest, instance] = [`${app}-${client}`, `${app}-${id}`];
    // A module with storage has one instance and no service address: its clients use its name.
    expect(s.services).toEqual([]);
    await expect.poll(() => canConnect(guest, instance, 9090), { timeout: 90_000, intervals: [5000] }).toBe(true);
    const ip = ipv4ByInstance()[instance]![0]!;
    expect(canConnect(guest, ip, 80), "the usual web port, which it does not use").toBe(false);
    // It runs as its own user, which owns the volume it was given empty.
    expect(sh(instance, "stat -c %u:%g /prometheus; ls /prometheus; grep ^Uid /proc/1/status")).toMatch(/^65534:65534\n[^]*wal[^]*Uid:\s+65534/);
    sh(instance, "echo kept-by-apelora > /prometheus/proof");
  });

  test("a newer image replaces it, and its data stays", async () => {
    await studio.goto(`/studio/applications/${app}/designer`);
    await studio.locator(`[data-testid=module-node][data-node-id="${id}"]`).click({ button: "right" });
    await studio.getByTestId("menu-edit-class").click();
    const before = /sha256:[0-9a-f]+/.exec(await studio.getByTestId("image-pinned").innerText())![0];
    expect(await pin("v3.17.0")).not.toBe(before);
    await studio.getByTestId("designer-save").click();
    await publish(app, "lab newer image");
    await deploy(app, 1, 1);
    await waitForStatus(app, (x) => x.items.length === 2 && x.items.every((i) => i.status === "Running"));
    const instance = `${app}-${id}`;
    await expect.poll(() => sh(instance, "prometheus --version 2>&1 | head -1; cat /prometheus/proof"), { timeout: 60_000, intervals: [3000] }).toMatch(/version 3\.17\.0[^]*kept-by-apelora/);
  });
});

test.describe("a virtual machine", () => {
  const app = "e2e-vm";

  test("is deployed from the canvas, runs and gets an address", async () => {
    await newApplication(app);
    const vm = await place("linux-base", 0.5, 0.45);
    await publish(app, "lab virtual machine");
    await deploy(app, 1);
    await waitForStatus(app, (x) => x.items.length === 1 && x.items[0]!.status === "Running", 10 * 60_000);
    const instance = `${app}-${vm}`;
    await expect.poll(() => ipv4ByInstance()[instance]?.length ?? 0, { timeout: 5 * 60_000, intervals: [10_000] }).toBeGreaterThan(0);
    expect(instanceType(instance)).toBe("virtual-machine");
  });
});

test("brokered sessions run as the console user and reach the local Valkey client", async () => {
  const app = "e2e-sessions";
  await newApplication(app);
  const linux = await place("debian", 0.3, 0.45);
  const cache = await place("valkey", 0.7, 0.45);
  await publish(app, "Session checks");
  await deploy(app, 2);
  await waitForStatus(app, (x) => x.items.length === 2 && x.items.every((i) => i.status === "Running"));
  await studio.goto(`/studio/applications/${app}/designer`);
  for (const [id, kind, command, reply] of [
    [linux, "terminal", "id -u", "1000"],
    [cache, "valkey-cli", "PING", "PONG"],
  ] as const) {
    const node = studio.locator(`[data-testid=module-node][data-node-id="${id}"]`);
    await expect(node.getByTestId("instance-access")).toBeAttached();
    await node.click({ button: "right" });
    if (id === linux) await expect(studio.getByText("Open Valkey CLI…")).toHaveCount(0);
    await studio.getByTestId(`menu-session-${kind}-${app}-${id}`).click();
    const dialog = studio.getByTestId("session-dialog");
    await dialog.getByTestId("session-open").click();
    await expect(dialog.getByTestId("session-live")).toBeVisible();
    await expect(dialog.getByTestId("session-terminal")).toContainText(kind === "terminal" ? "$" : "6379");
    await studio.keyboard.type(command);
    await studio.keyboard.press("Enter");
    await expect(dialog.getByTestId("session-terminal")).toContainText(reply);
    // The first process lists what the second one serves, and ends it.
    const open = await api<{ items: { id: string; instance: string }[] }>("/remote-sessions");
    expect(open.items.map((s) => s.instance)).toEqual([`${app}-${id}`]);
    if (id === linux) {
      await endSession(open.items[0]!.id);
      await expect(dialog.getByTestId("session-ended")).toContainText("Ended by an administrator", { timeout: 5_000 });
    } else {
      await dialog.getByTestId("session-end").click();
    }
    await expect.poll(async () => (await api<{ items: unknown[] }>("/remote-sessions")).items.length).toBe(0);
    await dialog.getByTestId("session-close").click();
  }

  expect(terminalsInSecondProcess()).toBe(2);

  // Make both Debian shells unavailable to uid 1000 only in this throwaway guest.
  // A menu that was already open must not be enough to get a ticket.
  const node = studio.locator(`[data-testid=module-node][data-node-id="${linux}"]`);
  const entry = studio.getByTestId(`menu-session-terminal-${app}-${linux}`);
  await node.click({ button: "right" });
  await entry.click();
  const dialog = studio.getByTestId("session-dialog");
  const guest = `${app}-${linux}`;
  expect(guest).toBe("e2e-sessions-debian-01");
  const modes = inInstance(guest, "stat -c %a /bin/bash /bin/dash").trim().split(/\s+/);
  expect(modes).toEqual(["755", "755"]);
  try {
    inInstance(guest, "chmod 700 /bin/bash /bin/dash");
    await dialog.getByTestId("session-open").click();
    await expect(dialog.getByTestId("session-error")).toContainText("no supported shell");
    await dialog.getByRole("button", { name: "Cancel" }).click();
    await node.click({ button: "right" });
    await expect(entry).toBeDisabled();
    await expect(studio.getByTestId(`menu-session-terminal-${guest}-hint`)).toContainText("no supported shell");
  } finally {
    inInstance(guest, "chmod 755 /bin/bash /bin/dash");
  }
});
