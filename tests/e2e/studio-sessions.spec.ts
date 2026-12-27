import AxeBuilder from "@axe-core/playwright";
import { expect as baseExpect, test, type Page, type Route, type WebSocketRoute } from "@playwright/test";

import { waitForDialogTransitions } from "./helpers";

// The session dialog loads the terminal code on first use; on a cold dev server that compile can
// take longer than the default five seconds, whichever test happens to open it first.
const expect = baseExpect.configure({ timeout: 15_000 });

// Terminal sessions in the Studio, against a stubbed control plane and a stubbed websocket. These
// prove the interface: what is offered and why not, the approval step, how a session is opened,
// typed into and ended. The real broker is covered by the control plane's own tests.

const T = "2026-10-20T00:00:00Z";
// The sample design is read from the Studio itself (the catalog is bundled by Vite, not importable here).
let doc: { spec: { modules: { id: string }[] } };
let MODULE = "";
let INSTANCES: string[] = [];

test.beforeAll(async ({ browser }) => {
  const page = await browser.newPage();
  await page.addInitScript(() => { localStorage.clear(); localStorage.setItem("apelora.studio.tour.v1", "1"); });
  await page.route("**/api/**", (r) => r.abort());
  await page.goto("/");
  await page.waitForSelector("[data-testid=module-node]");
  doc = await page.evaluate(() => JSON.parse(JSON.stringify((window as unknown as { __studio: { getState: () => { assembly: unknown } } }).__studio.getState().assembly)));
  await page.close();
  MODULE = doc.spec.modules[0]!.id;
  INSTANCES = [`shop-${MODULE}`, `shop-${MODULE}-r2`];
});
const project = { id: "p1", name: "Shop", organizationId: "o1", organizationSlug: "acme", slug: "shop" };
const environment = { id: "e1", name: "production", slug: "production", kind: "production", incusProject: "shop-prod" };
const ok = { allowed: true, reason: null };
const no = (reason: string) => ({ allowed: false, reason });

interface Rig {
  /** What the person may do with each instance's terminal. */
  access: Record<string, { allowed: boolean; reason?: string; approvalRequired?: boolean; root?: boolean }>;
  posted: { path: string; body: { kind: string; cols: number; rows: number }; approval: string | null }[];
  approvals: Record<string, unknown>[];
  sockets: { url: string }[];
  /** File copies that were asked for; `file` answers one. */
  copies: { method: string; instance: string; query: string; approval: string | null; body: string | null }[];
  file?: (route: Route) => Promise<void>;
  /** Replies the stub websocket gives. */
  onSocket?: (ws: WebSocketRoute) => void;
}

async function install(page: Page, rig: Rig) {
  await page.addInitScript(() => {
    if (!sessionStorage.getItem("__seeded")) { localStorage.clear(); localStorage.setItem("apelora.studio.tour.v1", "1"); sessionStorage.setItem("__seeded", "1"); }
    sessionStorage.setItem("apelora.apiToken", "eyJhbGciOiJFUzI1NiJ9.e30.stub");
  });
  const app = {
    name: "shop", description: "The shop", icon: "nginx", archived: false, createdAt: T, updatedAt: T, latestRevision: 1, project, environment,
    actions: { start: no("Already running"), restart: no("Nothing is failing"), stop: ok },
    design: { status: "published", draftVersion: 1, publishedVersion: 1, hasUnpublishedChanges: false, validationErrors: 0, updatedAt: T },
    deployment: { status: "running", modules: 1, images: [], replicas: { desired: 2, healthy: 2, running: 2, unhealthy: 0 }, observedAt: T, stale: false, source: "incus", lastActivityAt: T, deployedVersion: 1, operation: null },
  };
  await page.route("**/api/**", async (route: Route) => {
    const req = route.request();
    const p = new URL(req.url()).pathname.replace("/api/v1", "");
    const json = (body: unknown, status = 200) => route.fulfill({ status, json: body });
    const err = (status: number, code: string, message: string) => json({ error: { code, message } }, status);
    if (p === "/health") return json({ status: "ok", service: "control-plane", apiVersion: "v1", provider: "incus", auth: "tokens", incus: { connected: true }, checkedAt: "2026-10-20T00:00:00Z" });
    if (p === "/whoami") return json({ name: "bob", kind: "user", role: null, permissions: [], deployProjects: [], capabilities: [], platformPermissions: [] });
    if (p === "/applications") return json({ items: [app], observedAt: T, stale: false });
    if (p === "/applications/shop") return json({ application: app, modules: [{ module: MODULE, availability: "stateless", replicas: 2, instances: INSTANCES.map((i, n) => ({ instance: i, location: `node-${n + 1}`, status: "Running", unhealthy: false })) }], operations: [], versions: [{ revision: 1, published: true, label: "first", draftVersion: 1, createdBy: "bob", createdAt: T }] });
    if (p === "/applications/shop/draft") return json({ document: doc, version: 1, updatedAt: T, updatedBy: "bob", validationErrors: [] });
    if (p === "/applications/shop/events") return json({ items: [] });
    if (p === "/applications/shop/access") {
      return json({ observed: true, provider: "incus", idleSecs: 900, maxSecs: 3600, fileMaxBytes: 1024 * 1024, items: INSTANCES.map((i) => {
        const a = rig.access[i] ?? { allowed: true };
        return { instance: i, module: MODULE, guestOs: "linux", status: "Running", kinds: [{ kind: "terminal", allowed: a.allowed, reason: a.allowed ? undefined : (a.reason ?? "you do not have instance.console on this application"), approvalRequired: !!a.approvalRequired }, ...(a.root ? [{ kind: "root-terminal", allowed: true, approvalRequired: !!a.approvalRequired }] : [])] };
      }) });
    }
    const open = /^\/applications\/shop\/instances\/([^/]+)\/remote-sessions$/.exec(p);
    if (open && req.method() === "POST") {
      const approval = req.headers()["apelora-approval"] ?? null;
      rig.posted.push({ path: p, body: req.postDataJSON(), approval });
      const a = rig.access[open[1]!] ?? { allowed: true };
      if (a.approvalRequired && !approval) return err(409, "approval_required", "instance.console needs another person's approval");
      return json({ id: "11111111-2222-4333-8444-555555555555", ticket: "t".repeat(64), expiresAt: T, connectPath: "/api/v1/remote-sessions/connect", protocol: "apelora.session.v1", kind: req.postDataJSON().kind, instance: open[1], idleSecs: 900, maxSecs: 3600, provider: "mock" }, 201);
    }
    const file = /^\/applications\/shop\/instances\/([^/]+)\/file$/.exec(p);
    if (file) {
      const url = new URL(req.url());
      rig.copies.push({ method: req.method(), instance: file[1]!, query: url.search, approval: req.headers()["apelora-approval"] ?? null, body: req.postData() });
      if (rig.file) return rig.file(route);
      if (req.method() === "GET") return route.fulfill({ status: 200, contentType: "application/octet-stream", body: "line one\n" });
      return json({ instance: file[1], path: url.searchParams.get("path"), bytes: req.postDataBuffer()?.length ?? 0, sha256: "ab".repeat(32) });
    }
    if (p === "/approvals" && req.method() === "POST") {
      rig.approvals.push(req.postDataJSON());
      return json({ id: "99999999-2222-4333-8444-555555555555", action: "instance.console", target: "x", requester: "user:bob", approver: null, state: "pending", reason: "x", createdAt: T, expiresAt: T }, 201);
    }
    return err(404, "not_found", `unstubbed ${req.method()} ${p}`);
  });
  await page.routeWebSocket(/\/api\/v1\/remote-sessions\/connect/, (ws) => {
    rig.sockets.push({ url: ws.url() });
    if (rig.onSocket) return rig.onSocket(ws);
    ws.send(Buffer.from("MOCK session for shop\r\n$ "));
    let line = "";
    ws.onMessage((m) => {
      if (typeof m === "string") return;
      // Like a shell: show what is typed, run the line on Enter.
      for (const ch of Buffer.from(m).toString()) {
        if (ch !== "\r") { line += ch; ws.send(Buffer.from(ch)); continue; }
        if (line === "exit") { ws.send(JSON.stringify({ type: "closed", reason: "exited" })); ws.close(); return; }
        ws.send(Buffer.from(`\r\nran:${line}\r\n$ `));
        line = "";
      }
    });
  });
}

const rig = (over: Partial<Rig> = {}): Rig => ({ access: {}, posted: [], approvals: [], sockets: [], copies: [], ...over });

test.describe("sessions on the Monitoring page", () => {
  test("each instance offers what the person may open, and says why not", { tag: "@smoke" }, async ({ page }) => {
    const r = rig({ access: { [INSTANCES[0]!]: { allowed: true }, [INSTANCES[1]!]: { allowed: false, reason: "the instance is stopped; start the application first" } } });
    await install(page, r);
    await page.goto("/studio/applications/shop/monitoring");
    const rows = page.getByTestId("replica-row");
    await expect(rows).toHaveCount(2);
    await expect(rows.nth(0).getByTestId("open-terminal")).toBeEnabled();
    await expect(rows.nth(1).getByTestId("open-terminal")).toBeDisabled();
    await expect(rows.nth(1).getByTestId("why-terminal")).toContainText("stopped; start the application first");
  });

  test("an instance in production says approval is needed", async ({ page }) => {
    await install(page, rig({ access: { [INSTANCES[0]!]: { allowed: true, approvalRequired: true } } }));
    await page.goto("/studio/applications/shop/monitoring");
    await expect(page.getByTestId("replica-row").first().getByTestId("open-terminal")).toContainText("needs approval");
  });

  test("opening a session in production asks for approval first, then opens the terminal", async ({ page }) => {
    const r = rig({ access: { [INSTANCES[0]!]: { allowed: true, approvalRequired: true } } });
    await install(page, r);
    await page.goto("/studio/applications/shop/monitoring");
    await page.getByTestId("replica-row").first().getByTestId("open-terminal").click();
    const dialog = page.getByTestId("session-dialog");
    await expect(dialog).toBeVisible();
    await expect(dialog.getByTestId("session-approval")).toBeVisible();
    await expect(dialog.getByTestId("session-open")).toBeDisabled();
    await dialog.getByTestId("approval-reason").fill("investigating a slow query");
    await dialog.getByTestId("approval-request").click();
    await expect(dialog.getByTestId("approval-asked")).toContainText("Once it is approved");
    await expect(dialog.getByTestId("approval-id")).toHaveValue(/^99999999/);
    expect(r.approvals).toEqual([{ action: "instance.console", target: `instance:shop/${INSTANCES[0]}`, reason: "investigating a slow query" }]);
    await dialog.getByTestId("session-open").click();
    await expect(dialog.getByTestId("session-live")).toBeVisible();
    await expect(dialog.getByTestId("session-mock")).toBeVisible();
    expect(r.posted).toHaveLength(1);
    expect(r.posted[0]!.approval).toBe("99999999-2222-4333-8444-555555555555");
    expect(r.posted[0]!.body.kind).toBe("terminal");
    // The ticket is not in the address of the socket.
    expect(r.sockets).toHaveLength(1);
    expect(r.sockets[0]!.url).not.toContain("ticket");
    expect(r.sockets[0]!.url).not.toContain("tttttttt");
    await expect(dialog.getByTestId("session-terminal")).toContainText("MOCK session for shop");
  });

  test("typed input reaches the session and its output is shown; ending it says so", async ({ page }) => {
    const r = rig();
    await install(page, r);
    await page.goto("/studio/applications/shop/monitoring");
    await page.getByTestId("replica-row").first().getByTestId("open-terminal").click();
    const dialog = page.getByTestId("session-dialog");
    await expect(dialog.getByTestId("session-prepare")).toContainText("does not record what you type");
    await dialog.getByTestId("session-open").click();
    await expect(dialog.getByTestId("session-terminal")).toContainText("$");
    await page.keyboard.type("hostname");
    await page.keyboard.press("Enter");
    await expect(dialog.getByTestId("session-terminal")).toContainText("ran:hostname");
    // Escape belongs to the program in the terminal, not to the dialog.
    await page.keyboard.press("Escape");
    await expect(dialog).toBeVisible();
    await dialog.getByTestId("session-end").click();
    await expect(dialog.getByTestId("session-ended")).toContainText("You ended the session");
    await dialog.getByTestId("session-close").click();
    await expect(dialog).toHaveCount(0);
  });

  test("the keyboard leaves a live terminal with Ctrl+Shift+X, which the dialog names; Tab stays with the shell", async ({ page }) => {
    const r = rig();
    await install(page, r);
    await page.goto("/studio/applications/shop/monitoring");
    const opener = page.getByTestId("replica-row").first().getByTestId("open-terminal");
    await opener.click();
    const dialog = page.getByTestId("session-dialog");
    await dialog.getByTestId("session-open").click();
    await expect(dialog.getByTestId("session-live")).toBeVisible();
    await expect(dialog.getByTestId("session-leave-hint")).toContainText("Ctrl+Shift+X");
    const terminal = dialog.getByTestId("session-terminal");
    await expect(terminal).toHaveAttribute("aria-describedby", /.+/);
    // Tab belongs to the shell: it is sent to the session and focus stays in the terminal.
    await page.keyboard.press("Tab");
    await expect.poll(() => page.evaluate(() => !!document.activeElement?.closest("[data-testid=session-terminal]"))).toBe(true);
    await page.keyboard.press("Control+Shift+X");
    await expect(dialog.getByTestId("session-end")).toBeFocused();
    await expect(dialog.getByTestId("session-live")).toBeVisible();
    // Shift+Tab goes back into the terminal, which still takes typing.
    await page.keyboard.press("Shift+Tab");
    await page.keyboard.type("id");
    await page.keyboard.press("Enter");
    await expect(terminal).toContainText(/ran:\s+id/);
    await page.keyboard.press("Control+Shift+X");
    await page.keyboard.press("Enter");
    await expect(dialog.getByTestId("session-ended")).toContainText("You ended the session");
    await dialog.getByTestId("session-close").click();
    await expect(dialog).toHaveCount(0);
    await expect(opener).toBeFocused();
  });

  test("when the control plane ends the session, the reason is given in plain words", async ({ page }) => {
    const r = rig({ onSocket: (ws) => { ws.send(Buffer.from("$ ")); setTimeout(() => { ws.send(JSON.stringify({ type: "closed", reason: "idle" })); ws.close(); }, 200); } });
    await install(page, r);
    await page.goto("/studio/applications/shop/monitoring");
    await page.getByTestId("replica-row").first().getByTestId("open-terminal").click();
    await page.getByTestId("session-open").click();
    await expect(page.getByTestId("session-ended")).toContainText("Ended after 15 minutes without typing");
  });

  test("a refused session shows the server's reason and stays on the first step", async ({ page }) => {
    const r = rig({ access: { [INSTANCES[0]!]: { allowed: true, approvalRequired: true } } });
    await install(page, r);
    await page.goto("/studio/applications/shop/monitoring");
    await page.getByTestId("replica-row").first().getByTestId("open-terminal").click();
    await page.getByTestId("approval-id").fill("00000000-0000-4000-8000-000000000000");
    await page.route("**/api/v1/applications/shop/instances/*/remote-sessions", (route) => route.fulfill({ status: 409, json: { error: { code: "approval_invalid", message: "the request is not approved" } } }));
    await page.getByTestId("session-open").click();
    await expect(page.getByTestId("session-error")).toContainText("the request is not approved");
    await expect(page.getByTestId("session-prepare")).toBeVisible();
    expect(r.sockets).toHaveLength(0);
  });

  test("the session dialogs have no serious accessibility violations", async ({ page }) => {
    await install(page, rig({ access: { [INSTANCES[0]!]: { allowed: true, approvalRequired: true } } }));
    await page.goto("/studio/applications/shop/monitoring");
    await page.getByTestId("replica-row").first().getByTestId("open-terminal").click();
    await expect(page.getByTestId("session-dialog")).toBeVisible();
    await waitForDialogTransitions(page.getByTestId("session-dialog"));
    const results = await new AxeBuilder({ page }).include("[data-testid=session-dialog]").analyze();
    expect(results.violations.filter((v) => v.impact === "serious" || v.impact === "critical")).toEqual([]);
  });
});

test.describe("copying files", () => {
  const settings = { name: "settings.conf", mimeType: "text/plain", buffer: Buffer.from("port = 8080\n") };
  const openFiles = async (page: Page, r: Rig) => {
    await install(page, r);
    await page.goto("/studio/applications/shop/monitoring");
    await page.getByTestId("replica-row").first().getByTestId("copy-file").click();
    const dialog = page.getByTestId("files-dialog");
    await expect(dialog).toBeVisible();
    return dialog;
  };

  test("a file goes into the module at the path that is shown, and one comes back", { tag: "@smoke" }, async ({ page }) => {
    const r = rig();
    const dialog = await openFiles(page, r);
    await expect(dialog).toContainText("at most 1 MiB");
    await dialog.getByTestId("files-file").setInputFiles(settings);
    await expect(dialog.getByTestId("files-path")).toHaveValue("/tmp/settings.conf");
    await dialog.getByTestId("files-copy").click();
    await expect(dialog.getByTestId("files-done")).toHaveText("Copied settings.conf (12 bytes) to /tmp/settings.conf.");
    expect(r.copies[0]).toEqual({ method: "PUT", instance: INSTANCES[0], query: "?path=%2Ftmp%2Fsettings.conf", approval: null, body: "port = 8080\n" });

    await dialog.getByTestId("files-out").check();
    await dialog.getByTestId("files-path").fill("/var/log/app.log");
    const download = page.waitForEvent("download");
    await page.keyboard.press("Enter");
    expect((await download).suggestedFilename()).toBe("app.log");
    await expect(dialog.getByTestId("files-done")).toHaveText("Downloaded app.log (9 bytes).");
    expect(r.copies[1]).toMatchObject({ method: "GET", query: "?path=%2Fvar%2Flog%2Fapp.log" });
    await page.keyboard.press("Escape");
    await expect(dialog).toHaveCount(0);
    await expect(page.getByTestId("replica-row").first().getByTestId("copy-file")).toBeFocused();
  });

  test("what is wrong stands beside its field, and nothing is replaced without asking", async ({ page }) => {
    const exists = (route: Route) => route.fulfill({ status: 409, json: { error: { code: "file_exists", message: "exists" } } });
    const r = rig({ file: exists });
    const dialog = await openFiles(page, r);
    await dialog.getByTestId("files-copy").click();
    await expect(dialog.getByTestId("files-file-problem")).toHaveText("Choose a file from this computer.");
    await expect(dialog.getByTestId("files-file")).toBeFocused();
    await dialog.getByTestId("files-file").setInputFiles({ ...settings, buffer: Buffer.alloc(1024 * 1024 + 1) });
    await dialog.getByTestId("files-copy").click();
    await expect(dialog.getByTestId("files-file-problem")).toContainText("at most 1 MiB");
    await dialog.getByTestId("files-file").setInputFiles(settings);
    await dialog.getByTestId("files-path").fill("etc/settings.conf");
    await dialog.getByTestId("files-copy").click();
    await expect(dialog.getByTestId("files-path-problem")).toContainText("Start the path with /");
    expect(r.copies).toHaveLength(0);
    await dialog.getByTestId("files-path").fill("/srv/settings.conf");
    await dialog.getByTestId("files-copy").click();
    await expect(dialog.getByTestId("files-path-problem")).toContainText("exists already");
    r.file = undefined;
    await dialog.getByTestId("files-replace").check();
    await dialog.getByTestId("files-copy").click();
    await expect(dialog.getByTestId("files-done")).toBeVisible();
    expect(r.copies.map((c) => c.query)).toEqual(["?path=%2Fsrv%2Fsettings.conf", "?path=%2Fsrv%2Fsettings.conf&replace=true"]);
  });

  test("in production another person approves each copy", async ({ page }) => {
    const r = rig({ access: { [INSTANCES[0]!]: { allowed: true, approvalRequired: true } } });
    const dialog = await openFiles(page, r);
    await dialog.getByTestId("files-out").check();
    await dialog.getByTestId("files-path").fill("/var/log/app.log");
    await dialog.getByTestId("files-copy").click();
    await expect(dialog.getByTestId("files-approval-problem")).toContainText("Ask for an approval first");
    expect(r.copies).toHaveLength(0);
    await dialog.getByTestId("approval-reason").fill("the log of last night");
    await page.keyboard.press("Enter");
    await expect(dialog.getByTestId("approval-asked")).toContainText("Once it is approved");
    await expect(dialog.getByTestId("approval-id")).toHaveValue(/^99999999/);
    expect(r.approvals).toEqual([{ action: "instance.console", target: `instance:shop/${INSTANCES[0]}`, reason: "the log of last night" }]);
    expect(r.copies).toHaveLength(0);
    await dialog.getByTestId("files-copy").click();
    await expect(dialog.getByTestId("files-done")).toBeVisible();
    expect(r.copies[0]!.approval).toBe("99999999-2222-4333-8444-555555555555");
    // It is spent: the next copy needs its own.
    await expect(dialog.getByTestId("approval-id")).toHaveValue("");
    await expect(dialog.getByTestId("approval-request")).toBeVisible();
  });

  test("who may be root chooses it for a copy, with an approval of its own", async ({ page }) => {
    const r = rig({ access: { [INSTANCES[0]!]: { allowed: true, approvalRequired: true, root: true } } });
    const dialog = await openFiles(page, r);
    await dialog.getByTestId("files-file").setInputFiles(settings);
    await dialog.getByTestId("files-path").fill("/etc/settings.conf");
    await dialog.getByTestId("approval-id").fill("of-a-terminal");
    await dialog.getByTestId("files-root").check();
    await expect(dialog).toContainText("read its secrets");
    await expect(dialog.getByTestId("approval-id")).toHaveValue("");
    await dialog.getByTestId("approval-reason").fill("set the program up");
    await dialog.getByTestId("approval-request").click();
    await expect(dialog.getByTestId("approval-asked")).toBeVisible();
    await dialog.getByTestId("files-copy").click();
    await expect(dialog.getByTestId("files-done")).toBeVisible();
    expect(r.approvals.map((a) => a.action)).toEqual(["instance.root"]);
    expect(r.copies.map((c) => c.query)).toEqual(["?path=%2Fetc%2Fsettings.conf&asRoot=true"]);
  });

  test("a terminal as root is opened under its own name", async ({ page }) => {
    const r = rig({ access: { [INSTANCES[0]!]: { allowed: true, root: true } } });
    await install(page, r);
    await page.goto("/studio/applications/shop/monitoring");
    await page.getByTestId("replica-row").first().getByTestId("open-root-terminal").click();
    const dialog = page.getByTestId("session-dialog");
    await expect(dialog).toContainText("Terminal as root");
    await expect(dialog.getByTestId("session-prepare")).toContainText("Root can change everything");
    await dialog.getByTestId("session-open").click();
    await expect(dialog.getByTestId("session-live")).toBeVisible();
    expect(r.posted.map((p) => p.body.kind)).toEqual(["root-terminal"]);
    await expect(page.getByTestId("replica-row").nth(1).getByTestId("open-root-terminal")).toHaveCount(0);
  });

  test("a slip keeps the approval, and one that is used up can be asked for again", async ({ page }) => {
    const refuse = (code: string, message: string) => (route: Route) => route.fulfill({ status: 409, json: { error: { code, message } } });
    const r = rig({ access: { [INSTANCES[0]!]: { allowed: true, approvalRequired: true } }, file: refuse("file_unavailable", "the folder of /opt/shop/a does not exist; the approval is still good") });
    const dialog = await openFiles(page, r);
    await dialog.getByTestId("files-out").check();
    await dialog.getByTestId("files-path").fill("/opt/shop/a");
    await dialog.getByTestId("approval-reason").fill("look at a file");
    await dialog.getByTestId("approval-request").click();
    await dialog.getByTestId("files-copy").click();
    await expect(dialog.getByTestId("files-error")).toContainText("the approval is still good");
    await expect(dialog.getByTestId("approval-id")).toHaveValue("99999999-2222-4333-8444-555555555555");
    r.file = refuse("approval_invalid", "the approval has been used already; ask for a new one");
    await dialog.getByTestId("files-copy").click();
    await expect(dialog.getByTestId("files-approval-problem")).toContainText("used already");
    await dialog.getByTestId("approval-again").click();
    await expect(dialog.getByTestId("approval-id")).toHaveValue("");
    await dialog.getByTestId("approval-request").click();
    await expect(dialog.getByTestId("approval-asked")).toBeVisible();
    expect(r.approvals).toHaveLength(2);
  });

  test("a copy can be stopped, and a refusal keeps what was entered", async ({ page }) => {
    const r = rig({ file: () => new Promise(() => {}) });
    const dialog = await openFiles(page, r);
    await dialog.getByTestId("files-file").setInputFiles(settings);
    await dialog.getByTestId("files-copy").click();
    await expect(dialog.getByTestId("files-copy")).toBeDisabled();
    await dialog.getByRole("button", { name: "Stop" }).click();
    await expect(dialog.getByTestId("files-copy")).toBeEnabled();
    await expect(dialog.getByTestId("files-done")).toHaveText("Copy stopped. An unfinished file does not appear in the module.");
    // A small checkbox keeps its corners: a round one reads as a radio button.
    const box = await dialog.getByTestId("files-replace").evaluate((e) => ({ radius: parseFloat(getComputedStyle(e).borderTopLeftRadius), size: e.getBoundingClientRect().width }));
    expect(box.radius).toBeLessThanOrEqual(box.size / 4);
    r.file = (route) => route.fulfill({ status: 409, json: { error: { code: "file_unavailable", message: "the terminal's user may not write there" } } });
    await dialog.getByTestId("files-copy").click();
    await expect(dialog.getByTestId("files-error")).toContainText("may not write there");
    await expect(dialog.getByTestId("files-path")).toHaveValue("/tmp/settings.conf");
  });

  test("it is offered only where a terminal is, and has no serious accessibility violations", async ({ page }) => {
    const r = rig({ access: { [INSTANCES[0]!]: { allowed: true, approvalRequired: true }, [INSTANCES[1]!]: { allowed: false } } });
    const dialog = await openFiles(page, r);
    await expect(page.getByTestId("copy-file")).toHaveCount(1);
    await dialog.getByTestId("files-copy").click();
    await expect(dialog.getByTestId("files-file-problem")).toBeVisible();
    await waitForDialogTransitions(dialog);
    const results = await new AxeBuilder({ page }).include("[data-testid=files-dialog]").analyze();
    expect(results.violations.filter((v) => v.impact === "serious" || v.impact === "critical")).toEqual([]);
  });

  test("the canvas menu copies into the instance that is chosen", async ({ page }) => {
    await install(page, rig());
    await page.goto("/studio/applications/shop/designer");
    await page.waitForSelector("[data-testid=module-node]");
    await page.locator(`[data-testid=module-node][data-node-id="${MODULE}"]`).click({ button: "right" });
    await page.getByRole("menuitem", { name: "Copy a file…" }).click();
    await page.getByTestId(`menu-files-${INSTANCES[1]}`).click();
    await expect(page.getByTestId("files-dialog")).toContainText(INSTANCES[1]!);
  });
});

test.describe("sessions from the canvas menu", () => {
  const rightClickModule = async (page: Page) => {
    await page.goto("/studio/applications/shop/designer");
    await page.waitForSelector("[data-testid=module-node]");
    await page.locator(`[data-testid=module-node][data-node-id="${MODULE}"]`).click({ button: "right" });
    await expect(page.getByTestId("context-menu")).toBeVisible();
  };

  test("Windows access offers PowerShell and keeps desktop handover in the Console", async ({ page }) => {
    const r = rig();
    await install(page, r);
    const instance = INSTANCES[0]!;
    await page.route("**/applications/shop/access", (route) => route.fulfill({ json: {
      observed: true, provider: "mock", idleSecs: 900, maxSecs: 3600,
      items: [{ instance, module: MODULE, status: "Running", guestOs: "windows", kinds: [
        { kind: "powershell", allowed: true, approvalRequired: true },
        { kind: "rdp", allowed: true, approvalRequired: false },
      ] }],
    } }));
    await rightClickModule(page);
    await expect(page.getByTestId("menu-session-terminal")).toHaveCount(0);
    const desktop = page.getByTestId(`menu-session-rdp-${instance}`);
    await expect(desktop).toBeDisabled();
    await expect(desktop).toContainText("Fabric Console");
    const shell = page.getByTestId(`menu-session-powershell-${instance}`);
    await expect(shell).toContainText("needs approval");
    await shell.click();
    await expect(page.getByTestId("session-dialog")).toContainText("PowerShell");
    await expect(page.getByTestId("session-approval")).toBeVisible();
    await expect(page.getByTestId("session-open")).toBeDisabled();
    expect(r.posted).toHaveLength(0);
    await page.keyboard.press("Escape");
    await page.goto("/studio/applications/shop/monitoring");
    await expect(page.getByTestId("open-rdp")).toBeDisabled();
    await expect(page.getByTestId("why-rdp")).toContainText("Fabric Console");
  });

  test("clients are offered only on the replica that has them, even without a shell", async ({ page }) => {
    const r = rig();
    await install(page, r);
    await page.route("**/applications/shop/access", (route) => route.fulfill({ json: {
      observed: true, provider: "incus", idleSecs: 900, maxSecs: 3600,
      items: INSTANCES.map((instance, index) => ({ instance, module: MODULE, status: "Running", guestOs: "linux", kinds: [
        { kind: "terminal", allowed: false, approvalRequired: false, reason: "No supported shell" },
        { kind: index ? "valkey-cli" : "psql", allowed: true, approvalRequired: false },
      ] })),
    } }));
    await rightClickModule(page);
    const menu = page.getByTestId("context-menu");
    await expect(menu).toContainText("Open psql");
    await expect(menu).not.toContainText("MySQL");
    await page.getByTestId(`menu-session-valkey-cli-${INSTANCES[1]}`).click();
    await expect(page.getByTestId("session-dialog")).toContainText("port 6379");
    await page.getByRole("button", { name: "Open Valkey CLI" }).click();
    await expect(page.getByTestId("session-live")).toBeVisible();
    expect(r.posted[0]).toMatchObject({ path: `/applications/shop/instances/${INSTANCES[1]}/remote-sessions`, body: { kind: "valkey-cli" } });
    await page.getByTestId("session-end").click();
    await page.goto("/studio/applications/shop/monitoring");
    await expect(page.getByTestId("open-psql")).toHaveCount(1);
    await expect(page.getByTestId("open-valkey-cli")).toHaveCount(1);
    await expect(page.getByTestId("open-terminal").first()).toBeDisabled();
  });

  test("an open menu picks up late access results and the node shortcut opens the same choices", async ({ page }) => {
    const r = rig();
    await install(page, r);
    let release!: () => void;
    const pending = new Promise<void>((resolve) => { release = resolve; });
    await page.route("**/applications/shop/access", async (route) => { await pending; await route.fallback(); });
    await rightClickModule(page);
    await expect(page.getByTestId("menu-session-terminal")).toHaveCount(0);
    release();
    await expect(page.getByTestId("menu-session-terminal")).toBeVisible({ timeout: 3000 });
    await page.keyboard.press("Escape");
    const shortcut = page.getByTestId("instance-access");
    await expect(shortcut).toHaveCount(1);
    await shortcut.press("Enter");
    await page.getByTestId("menu-session-terminal").press("ArrowRight");
    await expect(page.getByTestId(`menu-session-terminal-${INSTANCES[0]}`)).toBeFocused();
    await page.keyboard.press("ArrowDown");
    await page.keyboard.press("Enter");
    await expect(page.getByTestId("session-dialog")).toContainText(INSTANCES[1]!);
    expect(r.posted).toHaveLength(0);
    await page.keyboard.press("Escape");
    await expect(shortcut).toBeFocused();
  });

  test("a deployed module offers a terminal on each of its instances", async ({ page }) => {
    const r = rig();
    await install(page, r);
    await rightClickModule(page);
    const menu = page.getByTestId("context-menu");
    await expect(menu).toContainText("Instance access");
    await menu.getByTestId("menu-session-terminal").hover();
    await page.getByTestId(`menu-session-terminal-${INSTANCES[1]}`).click();
    await expect(page.getByTestId("session-dialog")).toBeVisible();
    await expect(page.getByTestId("session-dialog")).toContainText(INSTANCES[1]!);
  });

  test("an entry the person may not use is shown disabled with the reason", async ({ page }) => {
    await install(page, rig({ access: { [INSTANCES[0]!]: { allowed: false, reason: "you do not have instance.console on this application" }, [INSTANCES[1]!]: { allowed: false, reason: "you do not have instance.console on this application" } } }));
    await rightClickModule(page);
    await page.getByTestId("menu-session-terminal").hover();
    const entry = page.getByTestId(`menu-session-terminal-${INSTANCES[0]}`);
    await expect(entry).toBeDisabled();
    await expect(page.getByTestId(`menu-session-terminal-${INSTANCES[0]}-hint`)).toContainText("instance.console");
  });

  test("a module with no running instance, and the library canvas, offer no session", async ({ page }) => {
    await page.addInitScript(() => { localStorage.clear(); localStorage.setItem("apelora.studio.tour.v1", "1"); });
    await page.route("**/api/**", (r) => r.abort());
    await page.goto("/");
    await page.waitForSelector("[data-testid=module-node]");
    await page.locator("[data-testid=module-node]").first().click({ button: "right" });
    await expect(page.getByTestId("context-menu")).toBeVisible();
    await expect(page.getByTestId("context-menu")).not.toContainText("terminal");
    await expect(page.getByTestId("context-menu")).not.toContainText("Instance access");
  });
});
