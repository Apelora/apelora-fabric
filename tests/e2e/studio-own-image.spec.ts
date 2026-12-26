// SPDX-License-Identifier: AGPL-3.0-only
import { readFileSync } from "node:fs";
import AxeBuilder from "@axe-core/playwright";
import { expect, test, type Page } from "@playwright/test";

import { assemblyState, expectTargets, open, openDeploy, openProps, waitForDialogTransitions } from "./helpers";

// A module that runs an image of one's own (ADR 0034). Evidence: MOCK VERIFIED (the control
// plane's lookup is answered by the test; the browser backend).

const digest = (d: string) => `sha256:${d.repeat(64)}`;
const answer = (d: string, tag: string) => ({ server: "https://ghcr.io", alias: `acme/shop@${digest(d)}`, tag, architectures: ["aarch64", "x86_64"], user: "1000", command: ["/shop", "serve"], ports: [{ number: 8080, transport: "tcp" }, { number: 9090, transport: "tcp" }], volumes: ["/data"], environment: ["PATH"] });

/** Answers lookups by tag: 1.4 and 1.5 exist. */
async function registry(page: Page): Promise<string[]> {
  const asked: string[] = [];
  await page.route("**/api/v1/images/lookup?*", (route) => {
    const q = new URL(route.request().url()).searchParams;
    asked.push(`${q.get("server")} ${q.get("alias")}`);
    if (q.get("alias") === "acme/shop:1.4") return route.fulfill({ json: answer("a", "1.4") });
    if (q.get("alias") === "acme/shop:1.5") return route.fulfill({ json: answer("b", "1.5") });
    return route.fulfill({ status: 404, json: { error: { code: "image_not_found", message: "the registry has no such image, or it needs a sign-in" } } });
  });
  return asked;
}

async function shop(page: Page) {
  await page.getByTestId("new-module").click();
  await page.getByTestId("designer-name").fill("Shop");
  await page.getByTestId("image-name").fill("ghcr.io/acme/shop:1.4");
  await page.getByTestId("image-name").press("Enter");
  await page.getByTestId("image-use-facts").click();
}
const tile = (page: Page) => page.locator("[data-testid=catalog-tile][data-class-id=custom-shop]");
const placed = async (page: Page) => (await assemblyState(page)).spec.modules.find((m) => m.classRef.name === "custom-shop")!;

test.describe("a module that runs an image of one's own", () => {
  test("name, look up, set and place it", { tag: "@smoke" }, async ({ page }) => {
    const asked = await registry(page);
    await open(page);
    await page.getByTestId("new-module").click();
    const designer = page.getByTestId("designer");
    await page.getByTestId("designer-name").fill("Shop");

    // Nothing to set before there is an image; a wrong name and a missing image say so beside the field.
    await expect(page.getByTestId("image-command")).toHaveCount(0);
    await page.getByTestId("image-name").fill("ghcr.io/acme/Shop");
    await page.getByTestId("image-lookup").click();
    await expect(page.getByTestId("image-error")).toContainText("lowercase");
    await page.getByTestId("image-name").fill("ghcr.io/acme/shop:9");
    await expect(page.getByTestId("image-error")).toHaveCount(0);
    await page.getByTestId("designer-save").click();
    await expect(page.getByTestId("designer-errors")).toContainText("choose Look up");
    await page.getByTestId("image-lookup").click();
    await expect(page.getByTestId("image-error")).toContainText("no such image");

    await page.getByTestId("image-name").fill("ghcr.io/acme/shop:1.4");
    await page.getByTestId("image-name").press("Enter");
    await expect(page.getByTestId("image-pinned")).toContainText("sha256:aaaaaaaaaaaa, for ARM64 and x86-64");
    await expect(page.getByTestId("image-says")).toHaveText("The image listens on 8080 and 9090 and keeps data in /data.");
    expect(asked).toEqual(["https://ghcr.io acme/shop:9", "https://ghcr.io acme/shop:1.4"]);

    await page.getByTestId("image-use-facts").click();
    await expect(page.getByTestId("image-use-facts")).toHaveCount(0);
    await expect(page.getByTestId("image-volume").getByLabel("Folder of data")).toHaveValue("/data");
    await expect(page.getByTestId("image-user")).toHaveValue("1000");
    await expect(page.getByTestId("image-several")).toHaveCount(0); // it keeps data
    await page.getByTestId("image-add-variable").click();
    await page.getByLabel("Variable name").fill("LOG_LEVEL");
    await page.getByLabel("Value of LOG_LEVEL").fill("info");

    await page.getByTestId("designer-tab-config").click();
    await page.getByTestId("designer-add-prop").click();
    await page.getByTestId("designer-prop").getByLabel("Field label").fill("Admin password");
    await page.getByTestId("designer-prop").getByLabel("Field type").selectOption("secret");
    await page.getByTestId("designer-tab-image").click();
    const secret = page.getByTestId("image-secret");
    await expect(secret).toContainText("/etc/apelora/secrets/admin-password");
    await secret.getByRole("textbox").fill("ADMIN_PASSWORD_FILE");

    await page.getByTestId("designer-tab-ports").click();
    await expect(page.getByLabel("Port number of http", { exact: true })).toHaveValue("8080");
    await expect(page.getByLabel("Port number of tcp-9090")).toHaveValue("9090");
    await page.getByTestId("designer-tab-image").click();
    await expectTargets(designer);
    const axe = await new AxeBuilder({ page }).include("[data-testid=designer]").withTags(["wcag2a", "wcag2aa"]).analyze();
    expect(axe.violations.map((v) => `${v.id}: ${v.nodes[0]?.html}`)).toEqual([]);
    expect(await designer.locator(".scroll-cue").evaluate((e) => e.scrollWidth - e.clientWidth)).toBe(0);

    await page.getByTestId("designer-save").click();
    await tile(page).click();
    const m = await placed(page);
    expect(m.ports.filter((p) => p.number).map((p) => [p.type, p.number])).toEqual([["http", 8080], ["tcp", 9090]]);
    await openProps(page, m.id);
    await expect(page.getByTestId("module-image")).toHaveText("ghcr.io/acme/shop:1.4");
    await expect(page.getByTestId("design-only")).toHaveCount(0);
    await expect(page.getByTestId("volume-path")).toHaveValue("/data");
  });

  test("a newer image reaches the modules in the open design", async ({ page }) => {
    await registry(page);
    await open(page);
    await shop(page);
    await page.getByTestId("designer-save").click();
    await tile(page).click();
    await tile(page).hover();
    await page.getByRole("button", { name: "Edit Shop" }).click();
    await expect(page.getByTestId("image-name")).toHaveValue("ghcr.io/acme/shop:1.4");
    await expect(page.getByTestId("image-pinned")).toContainText("sha256:aaaaaaaaaaaa");
    await page.getByTestId("image-name").fill("ghcr.io/acme/shop:1.5");
    await expect(page.getByTestId("image-pinned")).toHaveCount(0); // the pin belongs to the name
    await page.getByTestId("image-lookup").click();
    await expect(page.getByTestId("image-pinned")).toContainText("sha256:bbbbbbbbbbbb");
    await page.getByTestId("designer-tab-ports").click();
    await page.getByLabel("Port number of http", { exact: true }).fill("8181");
    await page.getByTestId("designer-save").click();
    const m = await placed(page);
    expect(m.ports.find((p) => p.type === "http")?.number).toBe(8181);
    await openProps(page, m.id);
    await expect(page.getByTestId("module-image")).toHaveText("ghcr.io/acme/shop:1.5");
  });

  test("says that the tag has a newer build, and takes it in one step", async ({ page }) => {
    let build = "a";
    let answers: "yes" | "refuses" | "offline" = "yes";
    let asked = 0;
    await page.route("**/api/v1/images/lookup?*", (route) => {
      asked += 1;
      if (answers === "offline") return route.abort();
      if (answers === "refuses") return route.fulfill({ status: 502, json: { error: { code: "registry_unreachable", message: "ghcr.io did not answer" } } });
      return route.fulfill({ json: answer(build, "1.4") });
    });
    await open(page);
    await shop(page);
    await page.getByTestId("designer-save").click();
    await tile(page).click();
    const m = await placed(page);
    const row = page.getByTestId("module-build");
    const reopen = async () => { await page.keyboard.press("Escape"); await expect(page.getByTestId("module-image")).toHaveCount(0); await openProps(page, m.id); await expect(page.getByTestId("module-image")).toBeVisible(); };

    // Nobody to ask: nothing to say. A registry that does not answer is named, and asked again next time.
    answers = "offline";
    await openProps(page, m.id);
    await expect(page.getByTestId("module-image")).toHaveText("ghcr.io/acme/shop:1.4");
    await expect(row).toHaveCount(0);
    answers = "refuses";
    await reopen();
    await expect(row).toHaveText("Not checked. ghcr.io did not answer");

    answers = "yes"; build = "c";
    await reopen();
    await expect(row).toContainText("A newer 1.4 is available.");
    expect(await page.getByTestId("take-build").evaluate((b) => (b as HTMLElement).offsetHeight)).toBeGreaterThanOrEqual(24);
    // The window fades in: its colours count once it is open.
    await waitForDialogTransitions(page.getByTestId("inspector"));
    const { violations } = await new AxeBuilder({ page }).include("[data-testid=inspector]").analyze();
    expect(violations).toEqual([]);
    await page.getByTestId("take-build").click();
    await expect(page.getByTestId("toast").last()).toContainText("Shop has the newer build. It runs after you publish and deploy.");
    await expect(row).toHaveText("Newest of 1.4");
    await expect(page.getByTestId("module-image")).toHaveAttribute("title", `acme/shop@${digest("c")}`);

    // The answer is kept for a while: opening the window again asks nobody.
    const before = asked;
    await reopen();
    await expect(row).toHaveText("Newest of 1.4");
    expect(asked).toBe(before);
  });

  test("the deploy dialog says that a newer build exists and deploys the version as it is", async ({ page }) => {
    let build = "a";
    await page.route("**/api/**", (route) => {
      const path = new URL(route.request().url()).pathname;
      if (path === "/api/v1/images/lookup") return route.fulfill({ json: answer(build, "1.4") });
      if (path === "/api/v1/health") return route.fulfill({ json: { status: "ok", service: "control-plane", apiVersion: "v1", provider: "incus", auth: "tokens", incus: { connected: true }, checkedAt: "2026-10-20T00:00:00Z" } });
      if (path === "/api/v1/whoami") return route.fulfill({ json: { name: "alex", role: "operator", permissions: ["read-inventory", "design-applications", "deploy"], deployProjects: ["apelora"] } });
      return route.abort();
    });
    await open(page);
    await shop(page);
    await page.getByTestId("designer-save").click();
    await tile(page).click();
    build = "c";
    await openDeploy(page);
    const dialog = page.getByTestId("deploy-dialog");
    await expect(dialog.getByTestId("deploy-newer-build")).toHaveText("A newer 1.4 is available"); // one: the catalog's own images say nothing
    await expect(dialog.getByTestId("deploy-deployable").filter({ hasText: "Shop" })).toContainText(digest("a"));
    await expect(dialog.getByTestId("deploy-preview")).toBeEnabled();
  });

  test("a design keeps the image it was saved with, and offers the catalog's", async ({ page }) => {
    await registry(page);
    await open(page);
    await shop(page);
    await page.getByTestId("designer-save").click();
    await tile(page).click();
    const dl = page.waitForEvent("download");
    await page.getByTestId("export").click();
    const old = readFileSync((await (await dl).path())!, "utf8");

    await tile(page).hover();
    await page.getByRole("button", { name: "Edit Shop" }).click();
    await page.getByTestId("image-name").fill("ghcr.io/acme/shop:1.5");
    await page.getByTestId("image-lookup").click();
    await expect(page.getByTestId("image-pinned")).toBeVisible();
    await page.getByTestId("designer-save").click();

    await page.getByTestId("import-input").setInputFiles({ name: "old.json", mimeType: "application/json", buffer: Buffer.from(old) });
    await expect(page.getByTestId("toast").last()).toContainText("Imported");
    const m = await placed(page);
    expect(m.classRef.version).toMatch(/^1\.0\.0-c[0-9a-f]{8}$/);
    await expect(tile(page)).toHaveCount(1);
    await openProps(page, m.id);
    await expect(page.getByTestId("module-image")).toHaveText("ghcr.io/acme/shop:1.4");
    await page.getByTestId("use-current-class").click();
    await expect(page.getByTestId("module-image")).toHaveText("ghcr.io/acme/shop:1.5");
    await expect(page.getByTestId("class-differs")).toHaveCount(0);
    await page.getByTestId("undo").click();
    await expect(page.getByTestId("module-image")).toHaveText("ghcr.io/acme/shop:1.4");
  });

  test("a copy of a catalog module runs what the original runs, or an image of one's own", async ({ page }) => {
    const asked = await registry(page);
    await open(page);
    await openProps(page, "nginx-01");
    await page.getByTestId("save-as-class").click();
    await page.getByTestId("designer-name").fill("Our web");
    await expect(page.getByTestId("designer-image")).toContainText("runs the same as the catalog module");
    await page.getByTestId("designer-save").click();
    await page.locator("[data-testid=catalog-tile][data-class-id=custom-our-web]").click();
    const m = (await assemblyState(page)).spec.modules.find((x) => x.classRef.name === "custom-our-web")!;
    await openProps(page, m.id);
    await expect(page.getByTestId("design-only")).toHaveCount(0);
    await expect(page.getByTestId("module-image")).toContainText("nginx:");
    await expect(page.getByTestId("module-build")).toHaveCount(0); // its number is not a tag anybody looked up
    await page.getByTestId("save-as-class").click();
    await page.getByTestId("image-own").click();
    await expect(page.getByTestId("image-name")).toHaveValue("");
    expect(asked).toEqual([]);
  });
});
