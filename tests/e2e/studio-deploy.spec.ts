import { test, type Page, type Request } from "@playwright/test";
import { assemblyState, catalogTile, expect, open, openDeploy, openProps } from "./helpers";

// Deploying from the Studio, against a stubbed control plane: the Studio must only deploy
// modules that have a runtime, show the server's plan before changing anything, follow the
// jobs, and overlay live state without touching the design.
const now = "2026-10-20T00:00:00Z";
const health = { status: "ok", service: "control-plane", apiVersion: "v1", provider: "incus", auth: "tokens", incus: { connected: true }, checkedAt: "2026-10-20T00:00:00Z" };
const operator = { name: "alex", role: "operator", permissions: ["read-inventory", "design-applications", "deploy"], deployProjects: ["apelora"] };
const item = (module: string, action: string, reason = "not deployed yet") => ({ module, instance: `commerce-stack-${module}`, action, reason });
const secret = (name: string, version: number) => ({ name, version, createdAt: now, updatedAt: now, updatedBy: "user:alex", updatedByName: "Alex" });
const job = (id: string, status: string) => ({ id, kind: "instance.create", status, attempts: 1, maxAttempts: 5, lastError: null, incusOperation: null, request: {}, createdAt: now, updatedAt: now });

async function stub(page: Page, routes: Record<string, (req: Request) => { status?: number; json?: unknown }>) {
  await page.route("**/api/**", async (route) => {
    const req = route.request();
    const handler = routes[`${req.method()} ${new URL(req.url()).pathname}`];
    if (!handler) return route.abort();
    const r = handler(req);
    return route.fulfill({ status: r.status ?? 200, json: r.json });
  });
}

test.describe("deploying from the Studio", () => {
  test("without a control plane the list explains why nothing can be deployed", async ({ page }) => {
    await page.route("**/api/**", (route) => route.abort());
    await page.addInitScript(() => { if (!sessionStorage.getItem("__seeded")) { localStorage.clear(); localStorage.setItem("apelora.studio.tour.v1", "1"); sessionStorage.setItem("__seeded", "1"); } });
    await page.goto("/studio/applications");
    const deploy = page.locator("[data-testid=app-card][data-app=commerce-stack]").getByTestId("action-deploy");
    await expect(deploy).toBeDisabled();
    await expect(deploy.locator("xpath=..")).toHaveAttribute("title", /needs a control plane/i);
    // The canvas offers no way to deploy: deploying is done from the list.
    await page.goto("/");
    await page.waitForSelector("[data-testid=module-node]");
    await expect(page.getByTestId("deploy-open")).toHaveCount(0);
  });

  test("plan, approve, follow the jobs and see live state per module", { tag: "@smoke" }, async ({ page }) => {
    let deployed: { body: Record<string, unknown>; key: string | undefined } | null = null;
    let planBody: unknown = null;
    let done = false;
    let drafts = 0;
    let made = 0;
    await page.route("**/api/v1/applications/commerce-stack/draft", (route) => { if (route.request().method() !== "GET") drafts += 1; return route.fallback(); });
    await stub(page, {
      "GET /api/v1/health": () => ({ json: health }),
      "GET /api/v1/whoami": () => ({ json: operator }),
      "GET /api/v1/applications/commerce-stack/secrets": () => ({ json: { configured: true, items: made ? [secret("db-password", made)] : [] } }),
      "POST /api/v1/applications/commerce-stack/secrets/db-password/generate": (req) => { made += 1; expect(req.postDataJSON()).toEqual({ replace: false }); return { json: secret("db-password", made) }; },
      "POST /api/v1/applications/commerce-stack/plan": (req) => {
        planBody = req.postDataJSON();
        return { json: { items: [item("nginx-01", "create"), { ...item("nginx-01", "create"), instance: "commerce-stack-nginx-01-r2", replica: 2 }, item("nginx-02", "create")], warnings: ["single points of failure: nginx-02 runs as one instance"] } };
      },
      "POST /api/v1/applications/commerce-stack/deployments": (req) => {
        deployed = { body: req.postDataJSON() as Record<string, unknown>, key: req.headers()["idempotency-key"] };
        return { status: 202, json: { application: "commerce-stack", revision: 1, plan: { items: [item("nginx-01", "create"), item("nginx-02", "create")], warnings: [] },
          jobs: [{ module: "nginx-01", instance: "commerce-stack-nginx-01", action: "create", jobId: "j1" }, { module: "nginx-02", instance: "commerce-stack-nginx-02", action: "create", jobId: "j2" }] } };
      },
      "GET /api/v1/jobs/j1": () => { done = true; return { json: job("j1", "succeeded") }; },
      "GET /api/v1/jobs/j2": () => ({ json: job("j2", "succeeded") }),
      "GET /api/v1/applications/commerce-stack/status": () => ({ json: { source: { provider: "incus", observedAt: now }, items: done ? [
        { module: "nginx-01", instance: "commerce-stack-nginx-01", project: "apelora", status: "Running", location: "node-1" },
        { module: "nginx-01", instance: "commerce-stack-nginx-01-r2", project: "apelora", status: "Stopped", location: "node-2" },
        { module: "nginx-02", instance: "commerce-stack-nginx-02", project: "apelora", status: "Running", location: "node-2", health: { health: "unhealthy", since: now, detail: "port check failing" } },
      ] : [], services: done ? [{ module: "nginx-01", project: "apelora", address: "198.18.100.1" }] : [] } }),
    });
    await open(page);
    // Two replicas of nginx-01: nginx is stateless, so the Properties window offers replicas.
    await openProps(page, "nginx-01");
    await expect(page.getByTestId("availability")).toContainText("recreated automatically");
    await page.getByTestId("replicas").fill("2");
    await page.getByTestId("replicas").press("Enter");
    await page.getByTestId("internet-access").selectOption("web");
    await page.keyboard.press("Escape");
    // Saving is debounced: take the reference copy once the edit is stored.
    await expect.poll(() => page.evaluate(() => localStorage.getItem("apelora.studio.v1") ?? "")).toContain("replicas");
    await openDeploy(page);
    const dialog = page.getByTestId("deploy-dialog");
    await expect(dialog.getByTestId("deploy-app")).toHaveText("commerce-stack");
    await expect(dialog.getByTestId("deploy-deployable")).toHaveCount(3);
    await expect(dialog.getByTestId("deploy-design-only")).toHaveCount(3);
    await expect(dialog.getByTestId("deploy-network-module"), "a gateway does its work without an instance").toContainText("Opens the ports it is cabled to");
    await expect(dialog.getByTestId("deploy-design-only").first()).toContainText("Design only");
    // The row already names the module: the reason does not repeat it.
    for (const row of await dialog.getByTestId("deploy-design-only").all()) await expect(row).not.toContainText("is design-only");
    await expect(dialog.getByTestId("deploy-replicas")).toHaveText("× 2 replicas");
    await expect(dialog.getByTestId("deploy-resources").first()).toHaveText("1 CPU · 512 MiB each");

    // The database cannot start without its password: the design names it, and one press makes it.
    const password = dialog.getByTestId("deploy-secret");
    await expect(password).toContainText("db-password");
    await expect(password).toContainText("for postgresql-01");
    await expect(password).toContainText("Not set");
    await dialog.getByTestId("deploy-preview").click();
    await expect(dialog.getByTestId("deploy-error")).toContainText("Set the secret db-password first: postgresql-01");
    await expect(password.getByRole("button", { name: "Generate db-password" })).toBeFocused();
    expect(planBody).toBeNull();
    await page.keyboard.press("Enter");
    await expect(password).toHaveAttribute("data-set", "true");
    await expect(password.getByRole("button")).toHaveCount(0);

    await dialog.getByTestId("deploy-preview").click();
    await expect.poll(() => planBody).not.toBeNull();
    expect((planBody as { modules: { module: string; replicas: number; availability: string; internet: string }[] }).modules.map((a) => [a.module, a.replicas, a.availability, a.internet]))
      .toEqual([["nginx-01", 2, "stateless", "web"], ["nginx-02", 1, "stateless", "none"], ["postgresql-01", 1, "stateful", "none"]]);
    expect((planBody as { connections: unknown[] }).connections, "only cables between deployed modules").toEqual([]);
    expect((planBody as { modules: { spec: { config: Record<string, string> } }[] }).modules[0]!.spec.config, "resources as Incus limits")
      .toMatchObject({ "limits.cpu": "1", "limits.memory": "512MiB", "environment.SETUP_SERVER_NAME": "_", "environment.SECRET_CERT_SECRET": "nginx-tls" });
    const database = (planBody as { modules: { spec: { secrets?: unknown; config: Record<string, string> } }[] }).modules[2]!.spec;
    expect(database.secrets).toEqual([{ secret: "db-password", file: "postgres-password", uid: 999, gid: 999 }]);
    expect(database.config["environment.POSTGRES_PASSWORD_FILE"]).toBe("/etc/apelora/secrets/postgres-password");
    await expect(dialog.getByTestId("plan-row")).toHaveCount(3);
    await expect(dialog).toContainText("single points of failure: nginx-02");
    await expect(dialog.getByTestId("deploy-apply")).toHaveText("Deploy 3 changes");
    await dialog.getByTestId("network-rules").locator("summary").click();
    await expect(dialog.getByTestId("network-rule")).toHaveCount(7);
    await expect(dialog.getByTestId("network-rules")).toContainText("nodejs-01 → postgresql-01.commerce-stack.internal · postgres 5432/tcp");
    await expect(dialog.getByTestId("network-rules")).toContainText("$APELORA_SERVICE_POSTGRESQL_01");
    await expect(dialog.getByTestId("network-rules")).toContainText("everything else between the application's instances is rejected");

    await dialog.getByTestId("deploy-apply").click();
    await expect(dialog.getByTestId("deploy-job")).toHaveCount(2);
    await expect(dialog.getByTestId("deploy-job").first()).toContainText("succeeded");
    expect(deployed!.key).toBeTruthy();
    expect(deployed!.body).toMatchObject({ project: "apelora", removeMissing: false, document: { apiVersion: "fabric.apelora/v1alpha1", metadata: { name: "commerce-stack" } } });
    // With only the home sector (here: no answer about sectors) nothing about sectors is shown or sent.
    expect(deployed!.body.sector).toBeUndefined();
    await expect(dialog.getByTestId("deploy-sector")).toHaveCount(0);
    await dialog.getByTestId("deploy-done").click();
    // The application's canvas overlays what runs, without changing the design.
    await page.locator("[data-testid=app-card][data-app=commerce-stack]").getByTestId("app-open").click();
    await page.getByTestId("tab-designer").click();
    await page.waitForSelector("[data-testid=module-node]");

    const liveOf = (id: string) => page.locator(`[data-node-id="${id}"] [data-testid=live-status]`);
    // One of nginx-01's two replicas is down: degraded, with every replica and the service address listed.
    await expect(liveOf("nginx-01")).toHaveAttribute("data-state", "Degraded");
    await expect(liveOf("nginx-01")).toHaveAttribute("title", /commerce-stack-nginx-01-r2: Stopped on node-2[\s\S]*Service address 198\.18\.100\.1/);
    // nginx-02 runs but fails its port check: not serving.
    await expect(liveOf("nginx-02")).toHaveAttribute("data-state", "Unhealthy");
    await expect(liveOf("nginx-02")).toHaveAttribute("title", /commerce-stack-nginx-02: Running, failing its port check on node-2/);
    // Design only: no deployment ever runs it, so it has no state to show.
    await expect(liveOf("nodejs-01")).toHaveCount(0);
    // Each state has its own shape, so colour is never the only signal, and its name is on the mark.
    await expect(liveOf("nginx-01")).toHaveAttribute("data-shape", "triangle");
    await expect(liveOf("nginx-02")).toHaveAttribute("data-shape", "diamond");
    await expect(page.locator(`[data-node-id="nginx-02"]`).getByRole("img", { name: /failing its port check/ })).toBeVisible();
    await expect(page.getByTestId("mock-badge")).toHaveText("Live · 2 running");
    await expect(page.getByTestId("mock-badge")).not.toContainText("Incus");
    await page.waitForTimeout(1500);
    expect(drafts, "the overlay never changes the design: no draft was saved").toBe(0);
  });

  test("secrets on the Settings tab: added with one's own value, replaced, and removed with the name typed; no value is shown", async ({ page }) => {
    let items: ReturnType<typeof secret>[] = [secret("db-password", 1)];
    const sent: unknown[] = [];
    const ok = { allowed: true, reason: null };
    const info = {
      name: "shop", description: "", icon: "generic-box", archived: false, createdAt: now, updatedAt: now, latestRevision: 1,
      project: { id: "p1", name: "Shop", organizationId: "o1", organizationSlug: "acme", slug: "shop" },
      environment: { id: "e1", name: "production", slug: "production", kind: "production", incusProject: "apelora" },
      actions: { start: ok, restart: ok, stop: ok },
      design: { status: "published", draftVersion: 1, publishedVersion: 1, hasUnpublishedChanges: false, validationErrors: 0, updatedAt: now },
      deployment: { status: "not-deployed", modules: 0, images: [], replicas: { desired: 0, healthy: 0, running: 0, unhealthy: 0 }, observedAt: now, stale: false, source: "incus", lastActivityAt: now, deployedVersion: null, operation: null },
    };
    await page.addInitScript(() => { localStorage.setItem("apelora.studio.tour.v1", "1"); sessionStorage.setItem("apelora.apiToken", "apl_test_token_for_stub"); });
    await stub(page, {
      "GET /api/v1/health": () => ({ json: health }),
      "GET /api/v1/whoami": () => ({ json: operator }),
      "GET /api/v1/applications/shop": () => ({ json: { application: info, modules: [], operations: [], versions: [] } }),
      "GET /api/v1/applications/shop/secrets": () => ({ json: { configured: true, items } }),
      "PUT /api/v1/applications/shop/secrets/s3-key": (req) => { sent.push(req.postDataJSON()); items = [...items, secret("s3-key", 1)]; return { json: secret("s3-key", 1) }; },
      "POST /api/v1/applications/shop/secrets/db-password/generate": (req) => { sent.push(req.postDataJSON()); items = items.map((i) => (i.name === "db-password" ? secret(i.name, 2) : i)); return { json: secret("db-password", 2) }; },
      "DELETE /api/v1/applications/shop/secrets/db-password": (req) => { sent.push(new URL(req.url()).searchParams.get("confirm")); items = items.filter((i) => i.name !== "db-password"); return { status: 200, json: {} }; },
    });
    await page.goto("/studio/applications/shop/settings");
    // The buttons beside it never squeeze the application's name down to its first letter.
    await expect(page.getByTestId("workspace-name")).toHaveText("shop");
    expect(await page.getByTestId("workspace-name").evaluate((h) => h.scrollWidth <= h.clientWidth)).toBe(true);
    const box = page.getByTestId("app-secrets");
    const row = (name: string) => box.locator(`[data-secret="${name}"]`);
    await expect(row("db-password")).toContainText("Version 1 · set by Alex");

    await box.getByTestId("secret-add").click();
    await box.getByTestId("secret-name").fill("Team/Key");
    await expect(box.getByTestId("secret-generate")).toHaveCount(0);
    await box.getByTestId("secret-name").fill("s3-key");
    await box.getByTestId("secret-enter").click();
    await expect(box.getByTestId("secret-value")).toHaveAttribute("type", "password");
    await box.getByTestId("secret-value").press("Enter");
    await expect(box.getByTestId("secret-error")).toHaveText("Enter a value.");
    await box.getByTestId("secret-value").fill("correct horse");
    await box.getByTestId("secret-value").press("Enter");
    await expect(row("s3-key")).toBeVisible();
    await expect(page.locator("body")).not.toContainText("correct horse");

    await row("db-password").getByTestId("secret-replace").click();
    await expect(row("db-password")).toContainText("change it inside the database too");
    await row("db-password").getByTestId("secret-generate").click();
    await expect(row("db-password")).toContainText("Version 2");

    await row("db-password").getByTestId("secret-remove").click();
    await expect(row("db-password").getByTestId("secret-remove-confirm")).toBeDisabled();
    await row("db-password").getByTestId("secret-confirm").fill("db-password");
    await row("db-password").getByTestId("secret-remove-confirm").click();
    await expect(row("db-password")).toHaveCount(0);
    expect(sent).toEqual([{ value: "correct horse" }, { replace: true }, "db-password"]);
  });

  test("a deployed application's canvas shows live state when opened later, not only after deploying", async ({ page }) => {
    let polled = 0;
    let pages = 0;
    const ok = { allowed: true, reason: null };
    const info = {
      name: "shop", description: "", icon: "generic-box", archived: false, createdAt: now, updatedAt: now, latestRevision: 1,
      project: { id: "p1", name: "Shop", organizationId: "o1", organizationSlug: "acme", slug: "shop" },
      environment: { id: "e1", name: "production", slug: "production", kind: "production", incusProject: "apelora" },
      actions: { start: ok, restart: ok, stop: ok },
      design: { status: "published", draftVersion: 1, publishedVersion: 1, hasUnpublishedChanges: false, validationErrors: 0, updatedAt: now },
      deployment: { status: "running", modules: 1, images: [], replicas: { desired: 2, healthy: 2, running: 2, unhealthy: 0 }, observedAt: now, stale: false, source: "incus", lastActivityAt: now, deployedVersion: 1, operation: null },
    };
    await page.addInitScript(() => { localStorage.setItem("apelora.studio.tour.v1", "1"); sessionStorage.setItem("apelora.apiToken", "apl_test_token_for_stub"); });
    await page.goto("/");
    await page.waitForSelector("[data-testid=module-node]");
    const doc = await assemblyState(page);
    await stub(page, {
      "GET /api/v1/health": () => ({ json: health }),
      "GET /api/v1/whoami": () => ({ json: operator }),
      "GET /api/v1/applications/shop": () => ({ json: { application: info, modules: [], operations: [], versions: [{ revision: 1, published: true, label: null, draftVersion: 1, createdBy: "alex", createdAt: now }] } }),
      "GET /api/v1/applications/shop/draft": () => ({ json: { document: doc, version: 1, updatedAt: now, updatedBy: "alex", validationErrors: [] } }),
      "GET /api/v1/applications/shop/status": () => { polled += 1; return { json: { source: { provider: "incus", observedAt: now }, items: [
        { module: "nginx-01", instance: "shop-nginx-01", project: "apelora", status: "Running", location: "node-1" },
        { module: "nginx-01", instance: "shop-nginx-01-r2", project: "apelora", status: "Running", location: "node-2" },
      ], services: [{ module: "nginx-01", project: "apelora", address: "198.18.100.1" }], trafficBlocked: "Traffic cannot move to replacement replicas: Incus refuses load balancer changes while cluster member node-3 is unreachable." } }; },
      "GET /api/v1/instances/apelora/shop-nginx-01": () => { pages += 1; return { json: { instance: { addresses: [
        { address: "127.0.0.1", family: "inet", interface: "lo", netmask: "8", scope: "local" },
        { address: "10.20.0.5", family: "inet", interface: "eth0", netmask: "24", scope: "global" },
        { address: "fe80::1", family: "inet6", interface: "eth0", netmask: "64", scope: "link" },
        { address: "fd42::5", family: "inet6", interface: "eth0", netmask: "64", scope: "global" },
      ] } } }; },
      "GET /api/v1/instances/apelora/shop-nginx-01-r2": () => { pages += 1; return { status: 502, json: { error: { code: "incus_unavailable", message: "Incus did not answer" } } }; },
    });
    await page.goto("/studio/applications/shop/designer");
    await page.waitForSelector("[data-testid=module-node]");
    const live = page.locator(`[data-node-id="nginx-01"] [data-testid=live-status]`);
    await expect(live).toHaveAttribute("data-state", "Running");
    await expect(live).toHaveAttribute("data-shape", "circle");
    // A module that could run and does not: an empty ring.
    const idle = page.locator(`[data-node-id="nginx-02"] [data-testid=live-status]`);
    await expect(idle).toHaveAttribute("data-state", "absent");
    await expect(idle).toHaveAttribute("data-shape", "ring");
    await expect(live).toHaveAttribute("title", /shop-nginx-01-r2: Running on node-2[\s\S]*Service address 198\.18\.100\.1/);
    await expect(page.getByTestId("mock-badge")).toHaveText("Live · 2 running");
    await expect(page.getByTestId("traffic-blocked")).toHaveAttribute("title", /while cluster member node-3 is unreachable/);
    // Addresses are read when the module's properties open: global ones only, and a failed read says so.
    expect(pages).toBe(0);
    await page.locator(`[data-node-id="nginx-01"]`).click();
    await page.keyboard.press("Enter");
    const replica = (name: string) => page.locator(`[data-testid=running-instance][data-instance="${name}"]`);
    await expect(replica("shop-nginx-01")).toContainText("Running on node-1");
    await expect(replica("shop-nginx-01").getByTestId("instance-addresses")).toHaveText("10.20.0.5, fd42::5");
    await expect(replica("shop-nginx-01-r2").getByTestId("instance-addresses")).toHaveText(/Addresses not read: .*Incus did not answer/);
    await expect(page.getByTestId("running-service")).toContainText("198.18.100.1");
    // Polling the status again does not read them again while nothing changed.
    const read = pages;
    const polledBefore = polled;
    await expect.poll(() => polled, { timeout: 12_000 }).toBeGreaterThan(polledBefore);
    expect(pages).toBe(read);
    // Leaving the canvas stops asking for the state.
    await page.goto("/studio/applications");
    const after = polled;
    await page.waitForTimeout(6000);
    expect(polled).toBe(after);
  });

  test("a conflict blocks deploying and nothing is sent", async ({ page }) => {
    let deployCalls = 0;
    await stub(page, {
      "GET /api/v1/health": () => ({ json: health }),
      "GET /api/v1/whoami": () => ({ json: operator }),
      "POST /api/v1/applications/commerce-stack/plan": () => ({ json: { items: [item("nginx-01", "conflict", "an instance with this name exists and was not created by Apelora"), item("nginx-02", "create")], warnings: [] } }),
      "POST /api/v1/applications/commerce-stack/deployments": () => { deployCalls += 1; return { status: 409, json: { error: { code: "plan_conflict", message: "nothing was deployed" } } }; },
    });
    await open(page);
    await openDeploy(page);
    await page.getByTestId("deploy-preview").click();
    await expect(page.getByTestId("deploy-conflicts")).toContainText("Resolve the conflicts first");
    await expect(page.getByTestId("plan-row").first()).toContainText("not created by Apelora");
    await expect(page.getByTestId("deploy-apply")).toBeDisabled();
    expect(deployCalls).toBe(0);
  });

  test("a sector that admits the project can be chosen, and the plan and the deployment name it", { tag: "@smoke" }, async ({ page }) => {
    let planBody: Record<string, unknown> | null = null;
    let deployBody: Record<string, unknown> | null = null;
    let asked: string | null = null;
    await stub(page, {
      "GET /api/v1/health": () => ({ json: health }),
      "GET /api/v1/whoami": () => ({ json: operator }),
      "GET /api/v1/applications/commerce-stack/sectors": (req) => {
        asked = new URL(req.url()).searchParams.get("project");
        return { json: { current: "default", fixed: false, items: [{ name: "default", site: "default", home: true }, { name: "rack-b1", site: "site-b", home: false }] } };
      },
      "POST /api/v1/applications/commerce-stack/plan": (req) => {
        planBody = req.postDataJSON() as Record<string, unknown>;
        return { json: { items: [item("nginx-01", "create"), item("nginx-02", "create")], warnings: [] } };
      },
      "POST /api/v1/applications/commerce-stack/deployments": (req) => {
        deployBody = req.postDataJSON() as Record<string, unknown>;
        return { status: 202, json: { application: "commerce-stack", revision: 1, plan: { items: [], warnings: [] }, sector: "rack-b1", jobs: [] } };
      },
      "GET /api/v1/applications/commerce-stack/status": () => ({ json: { source: { provider: "incus", observedAt: now }, items: [], services: [] } }),
    });
    await open(page);
    await openDeploy(page);
    const dialog = page.getByTestId("deploy-dialog");
    const sector = dialog.getByTestId("deploy-sector");
    await expect(sector).toHaveValue("default");
    await expect(sector).toBeEnabled();
    expect(asked).toBe("apelora");
    await sector.selectOption("rack-b1");
    await dialog.getByTestId("deploy-preview").click();
    expect(planBody).toMatchObject({ project: "apelora", sector: "rack-b1" });
    await expect(dialog.getByTestId("deploy-review-sector")).toHaveText("rack-b1");
    await dialog.getByTestId("deploy-apply").click();
    await expect(dialog.getByTestId("deploy-progress")).toBeVisible();
    expect(deployBody).toMatchObject({ project: "apelora", sector: "rack-b1" });
  });

  test("an application deployed in a sector stays there: the choice is shown but fixed", async ({ page }) => {
    let planBody: Record<string, unknown> | null = null;
    await stub(page, {
      "GET /api/v1/health": () => ({ json: health }),
      "GET /api/v1/whoami": () => ({ json: operator }),
      "GET /api/v1/applications/commerce-stack/sectors": () => ({ json: { current: "rack-b1", fixed: true, items: [{ name: "rack-b1", site: "site-b", home: false }] } }),
      "POST /api/v1/applications/commerce-stack/plan": (req) => { planBody = req.postDataJSON() as Record<string, unknown>; return { json: { items: [item("nginx-01", "keep", "already deployed (Running)")], warnings: [] } }; },
    });
    await open(page);
    await openDeploy(page);
    const sector = page.getByTestId("deploy-sector");
    await expect(sector).toHaveValue("rack-b1");
    await expect(sector).toBeDisabled();
    await expect(page.getByTestId("deploy-dialog")).toContainText("Stays where it was first deployed.");
    await page.getByTestId("deploy-preview").click();
    expect(planBody).toMatchObject({ sector: "rack-b1" });
    // Nothing changes in the cluster: the button says what pressing it does.
    await expect(page.getByTestId("deploy-apply")).toHaveText(/^Record version \d+ as deployed$/);
  });

  test("a changed CPU or memory size is shown as a resize in place and counts as a change", async ({ page }) => {
    await stub(page, {
      "GET /api/v1/health": () => ({ json: health }),
      "GET /api/v1/whoami": () => ({ json: operator }),
      "POST /api/v1/applications/commerce-stack/plan": () => ({ json: { items: [
        { ...item("nginx-01", "resize", "limits.cpu 1 → 2, limits.memory 512MiB → 1GiB"), changes: [{ key: "limits.cpu", from: "1", to: "2" }, { key: "limits.memory", from: "512MiB", to: "1GiB" }] },
        { ...item("nginx-02", "keep", "already deployed (Running); keeps its previous storage (a change of a module's volumes is not applied to a running instance: move its data to a new module)"), outdated: ["storage"] },
      ], warnings: ["commerce-stack-nginx-02 keeps the volumes it was created with: deploying does not change a running instance's volumes; move the data to a new module to apply the design"] } }),
    });
    await open(page);
    await openDeploy(page);
    await page.getByTestId("deploy-preview").click();
    const rows = page.getByTestId("plan-row");
    await expect(rows).toHaveCount(2);
    await expect(rows.first()).toHaveAttribute("data-action", "resize");
    await expect(rows.first()).toContainText("Resize");
    await expect(rows.first()).toContainText("limits.cpu 1 → 2");
    await expect(page.getByTestId("deploy-apply")).toHaveText("Deploy 1 change");
    // A running instance whose volumes the design changed is kept and says so; it is not counted as a change.
    await expect(rows.nth(1)).toHaveAttribute("data-outdated", "storage");
    await expect(rows.nth(1)).toContainText("Keep · outdated");
    await expect(rows.nth(1)).toContainText("keeps its previous storage");
    await expect(page.getByTestId("deploy-dialog")).toContainText("deploying does not change a running instance's volumes");
  });

  test("extra packages are checked where they are typed, shown before the deployment and installed as one change", async ({ page }) => {
    let planBody: { modules: { module: string; internet: string; spec: { packages?: string[] } }[] } | null = null;
    await stub(page, {
      "GET /api/v1/health": () => ({ json: health }),
      "GET /api/v1/whoami": () => ({ json: operator }),
      "GET /api/v1/applications/commerce-stack/secrets": () => ({ json: { configured: true, items: [secret("db-password", 1)] } }),
      "POST /api/v1/applications/commerce-stack/plan": (req) => { planBody = req.postDataJSON(); return { json: { items: [item("debian-01", "install", "installs htop (Running)")], warnings: [] } }; },
    });
    await open(page);
    await (await catalogTile(page, "debian")).dragTo(page.getByTestId("canvas"), { targetPosition: { x: 300, y: 560 } });
    await openProps(page, "debian-01", "config");
    // So few settings are all in view: nothing to open first.
    const list = page.getByTestId("cfg-packages");
    await list.fill("htop;reboot");
    await list.press("Enter");
    await expect(page.getByTestId("cfg-error")).toContainText('"htop;reboot" is not a package name');
    await list.fill("htop curl");
    await list.press("Enter");
    await expect(page.getByTestId("cfg-error")).toHaveCount(0);
    // Only the host name is still kept in the design.
    await expect(page.getByTestId("cfg-applied-summary")).toContainText("3 of 4 settings change the running module");
    await expect(page.getByTestId("cfg-packages-offline")).toContainText("Set it to Web and DNS on the General tab.");
    await page.getByTestId("props-tab-general").click();
    await page.getByTestId("internet-access").selectOption("web");
    await page.getByTestId("props-tab-config").click();
    await expect(page.getByTestId("cfg-packages-offline")).toHaveCount(0);
    await page.keyboard.press("Escape");
    await expect.poll(() => page.evaluate(() => localStorage.getItem("apelora.studio.v1") ?? "")).toContain("htop curl");
    await openDeploy(page);
    await expect(page.getByTestId("deploy-packages")).toHaveText("Installs htop, curl");
    await page.getByTestId("deploy-preview").click();
    const row = page.getByTestId("plan-row");
    await expect(row).toContainText("Install packages");
    await expect(row).toContainText("installs htop (Running)");
    await expect(page.getByTestId("deploy-apply")).toHaveText("Deploy 1 change");
    expect(planBody!.modules.find((m) => m.module === "debian-01")).toMatchObject({ internet: "web", spec: { packages: ["htop", "curl"] } });
  });

  test("a secret a Linux module names is asked for, and the change reads as a restart under the name people gave", async ({ page }) => {
    let sent: { modules: { module: string; spec: { secrets?: unknown } }[] } | null = null;
    const update = { ...item("debian-01", "rebuild", "its secrets are not up to date (Running). It is stopped, given the current ones and started again; its disk, volumes and address are kept"), outdated: ["secrets"] };
    await stub(page, {
      "GET /api/v1/health": () => ({ json: health }),
      "GET /api/v1/whoami": () => ({ json: operator }),
      "GET /api/v1/applications/commerce-stack/secrets": () => ({ json: { configured: true, items: [secret("db-password", 1), secret("api-key", 1)] } }),
      "POST /api/v1/applications/commerce-stack/plan": (req) => { sent = req.postDataJSON(); return { json: { items: [update], warnings: ["single points of failure: debian-01 runs as one instance"] } }; },
    });
    await open(page);
    await (await catalogTile(page, "debian")).dragTo(page.getByTestId("canvas"), { targetPosition: { x: 300, y: 560 } });
    await openProps(page, "debian-01", "config");
    const names = page.getByTestId("cfg-secrets");
    await names.fill("Hunter2!");
    await names.press("Enter");
    await expect(page.getByTestId("cfg-error")).toContainText("Never enter the secret itself");
    await expect(page.getByTestId("cfg-error")).not.toContainText("Hunter2");
    await names.fill("api-key");
    await names.press("Enter");
    await expect(page.getByTestId("cfg-error")).toHaveCount(0);
    await page.getByTestId("props-tab-general").click();
    await page.getByTestId("instance-name").fill("shop");
    await page.getByTestId("instance-name").press("Enter");
    await page.keyboard.press("Escape");
    await expect.poll(() => page.evaluate(() => localStorage.getItem("apelora.studio.v1") ?? "")).toContain('shop\\"');
    await openDeploy(page);
    await expect(page.getByTestId("deploy-secret").filter({ hasText: "api-key" })).toContainText("for shop");
    await page.getByTestId("deploy-preview").click();
    const row = page.getByTestId("plan-row");
    await expect(row.locator("td").first()).toHaveText("shop");
    await expect(row).toContainText("Update and restart");
    await expect(row).toContainText("its disk, volumes and address are kept");
    await expect(page.getByTestId("deploy-dialog")).toContainText("single points of failure: shop runs as one instance");
    await expect(page.getByTestId("deploy-dialog")).toContainText("Stop shop while it is updated");
    expect(sent!.modules.find((m) => m.module === "debian-01")!.spec.secrets).toEqual([{ secret: "api-key", file: "api-key", uid: 0, gid: 0 }]);
  });

  test("an outdated stateless replica is replaced by a rolling update the dialog follows to the end", async ({ page }) => {
    let polls = 0;
    const op = (state: string, stepsDone: number) => ({ id: "o1", application: "commerce-stack", kind: "update", state, requestedBy: "alex", confirmedDisruption: false,
      createdAt: now, startedAt: now, finishedAt: state === "running" ? null : now, error: null, stepsDone, stepsTotal: 8, phases: [] });
    const replace = { ...item("nginx-01", "replace", "its image is not up to date (Running): a new replica with the design's replaces it, healthy before this one is removed"), outdated: ["image"] };
    await stub(page, {
      "GET /api/v1/health": () => ({ json: health }),
      "GET /api/v1/whoami": () => ({ json: operator }),
      "POST /api/v1/applications/commerce-stack/plan": () => ({ json: { items: [replace, { ...replace, instance: "commerce-stack-nginx-01-r2", replica: 2 }, item("nginx-02", "keep", "already deployed (Running)")], warnings: [] } }),
      "POST /api/v1/applications/commerce-stack/deployments": () => ({ status: 202, json: { application: "commerce-stack", revision: 2, operation: "o1", jobs: [],
        plan: { items: [replace, { ...replace, instance: "commerce-stack-nginx-01-r2", replica: 2 }, item("nginx-02", "keep", "already deployed (Running)")], warnings: [] } } }),
      "GET /api/v1/applications/commerce-stack/operations/o1": () => { polls += 1; return { json: polls < 2 ? op("running", 4) : op("succeeded", 8) }; },
      "GET /api/v1/applications/commerce-stack/status": () => ({ json: { source: { provider: "incus", observedAt: now }, items: [], services: [] } }),
    });
    await open(page);
    await openDeploy(page);
    await page.getByTestId("deploy-preview").click();
    const rows = page.getByTestId("plan-row");
    // Replacing is the change itself, not an outdated instance that is kept.
    await expect(rows.first()).toHaveAttribute("data-action", "replace");
    await expect(rows.first()).toContainText("Replace");
    await expect(rows.first()).not.toContainText("outdated");
    await expect(page.getByTestId("deploy-apply")).toHaveText("Deploy 2 changes");
    await page.getByTestId("deploy-apply").click();
    const update = page.getByTestId("deploy-update");
    await expect(update).toHaveAttribute("data-state", "succeeded");
    await expect(update).toHaveText("2 replicas replaced, each healthy before the one it replaced was removed.");
    await expect(page.getByTestId("deploy-progress")).not.toContainText("Nothing to change");
  });

  test("rebuilding a stateful module needs its downtime confirmed, and the confirmation is sent", async ({ page }) => {
    let sent: Record<string, unknown> | null = null;
    const rebuild = { ...item("nginx-02", "rebuild", "its image is not up to date (Running). It is stopped, rebuilt from the design's image and started again; its volumes and address are kept, everything else on its disk is replaced"), outdated: ["image"] };
    const plan = { items: [item("nginx-01", "keep", "already deployed (Running)"), rebuild], warnings: ["commerce-stack-nginx-02 is stopped while rebuilt with the design's image and settings; data on volumes is kept. Deploying needs confirmDisruption"] };
    await stub(page, {
      "GET /api/v1/health": () => ({ json: health }),
      "GET /api/v1/whoami": () => ({ json: operator }),
      "POST /api/v1/applications/commerce-stack/plan": () => ({ json: plan }),
      "POST /api/v1/applications/commerce-stack/deployments": (req) => {
        sent = req.postDataJSON() as Record<string, unknown>;
        return { status: 202, json: { application: "commerce-stack", revision: 2, operation: "o2", jobs: [], plan } };
      },
      "GET /api/v1/applications/commerce-stack/operations/o2": () => ({ json: { id: "o2", application: "commerce-stack", kind: "update", state: "succeeded", requestedBy: "alex", confirmedDisruption: true,
        createdAt: now, startedAt: now, finishedAt: now, error: null, stepsDone: 1, stepsTotal: 1, phases: [] } }),
      "GET /api/v1/applications/commerce-stack/status": () => ({ json: { source: { provider: "incus", observedAt: now }, items: [], services: [] } }),
    });
    await open(page);
    await openDeploy(page);
    await page.getByTestId("deploy-preview").click();
    const row = page.getByTestId("plan-row").nth(1);
    await expect(row).toHaveAttribute("data-action", "rebuild");
    await expect(row).toContainText("Rebuild");
    await expect(row).not.toContainText("outdated");
    const apply = page.getByTestId("deploy-apply");
    await expect(apply).toHaveText("Deploy 1 change");
    // Not until the person says the module may be down.
    await expect(apply).toBeDisabled();
    const confirm = page.getByTestId("deploy-confirm-disruption");
    await expect(confirm.locator("xpath=..")).toContainText("Stop nginx-02 while it is rebuilt");
    await confirm.check();
    await apply.click();
    await expect(page.getByTestId("deploy-update")).toHaveText("1 instance rebuilt.");
    expect(sent!.confirmDisruption).toBe(true);
  });

  test("the review shows quota use, and a deployment over quota cannot be applied", async ({ page }) => {
    let deployCalls = 0;
    const GIB = 1024 ** 3;
    const quota = { allowed: false, adding: { instances: 2, cpu: 2, memoryBytes: GIB, diskBytes: 0 }, scopes: [
      { kind: "project", id: "p", name: "Shop", dimensions: [
        { dimension: "instances", used: 9, adding: 2, limit: 10, exceeded: true },
        { dimension: "memory", used: 4 * GIB, adding: GIB, limit: 8 * GIB, exceeded: false },
      ] },
    ] };
    await stub(page, {
      "GET /api/v1/health": () => ({ json: health }),
      "GET /api/v1/whoami": () => ({ json: operator }),
      "POST /api/v1/applications/commerce-stack/plan": () => ({ json: { items: [item("nginx-01", "create"), item("nginx-02", "create")], warnings: ["over quota, applying would be refused: project Shop: 9 instances in use, this adds 2, quota 10"], quota } }),
      "POST /api/v1/applications/commerce-stack/deployments": () => { deployCalls += 1; return { status: 409, json: { error: { code: "quota_exceeded", message: "nothing was deployed" } } }; },
    });
    await open(page);
    await openDeploy(page);
    await page.getByTestId("deploy-preview").click();
    const rows = page.getByTestId("deploy-quota-row");
    await expect(rows).toHaveCount(2);
    await expect(rows.nth(0)).toContainText("Instances of project Shop");
    await expect(rows.nth(0)).toContainText("11 of 10 (over quota)");
    await expect(rows.nth(1)).toContainText("5 GiB of 8 GiB");
    await expect(page.getByTestId("deploy-over-quota")).toContainText("Over quota: nothing is deployed.");
    await expect(page.getByTestId("deploy-apply")).toBeDisabled();
    expect(deployCalls).toBe(0);
  });

  test("asks to sign in again when the control plane stops accepting the token, and keeps it for the tab only", async ({ page }) => {
    const good = "apl_" + "c".repeat(64);
    let expired = false;
    await stub(page, {
      "GET /api/v1/health": () => ({ json: health }),
      // The list signs in with the saved token; the deploy review then finds it expired.
      "GET /api/v1/whoami": (req) => (!expired || req.headers()["authorization"] === `Bearer ${good}` ? { json: operator } : { status: 401, json: { error: { code: "unauthenticated", message: "an API token is required" } } }),
    });
    await open(page);
    await openDeploy(page, { stopAt: "list" });
    expired = true;
    await page.locator("[data-testid=app-card][data-app=commerce-stack]").getByTestId("action-deploy").click();
    await page.getByTestId("deploy-version-continue").click();
    // Asked once, on top of the review, which then goes on by itself.
    const again = page.getByRole("dialog", { name: "Your session has ended" });
    await expect(page.getByTestId("deploy-sign-in")).toHaveCount(0);
    await again.getByLabel("Access token").fill(good);
    await again.getByRole("button", { name: "Sign in" }).click();
    await expect(again).toHaveCount(0);
    await expect(page.getByTestId("deploy-preview")).toBeVisible();
    expect(await page.evaluate(() => [sessionStorage.getItem("apelora.apiToken"), localStorage.getItem("apelora.apiToken")])).toEqual([good, null]);
  });
});
