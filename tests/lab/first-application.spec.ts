import { readFileSync } from "node:fs";

import { expect, test, type Page } from "@playwright/test";

// The first-application tutorial (docs/guides/first-application.md) on a fresh installation, with
// the names the page uses. scripts/ci/install-guide.mjs runs it after it has installed a published
// release by the guides; the certificates are the guide's self-signed ones.

test.skip(process.env.GUIDE_E2E !== "1", "a fresh installation only: scripts/ci/install-guide.mjs");
test.use({ ignoreHTTPSErrors: true, baseURL: "https://studio.example.internal", trace: "off" });

const app = "hello-web";
const JOBS_MS = 6 * 60_000;
const token = (): string => readFileSync(process.env.GUIDE_TOKEN_FILE ?? "", "utf8").trim();
const card = (page: Page) => page.locator(`[data-testid=app-card][data-app="${app}"]`);

async function signIn(page: Page) {
  await page.addInitScript(() => localStorage.setItem("apelora.studio.tour.v1", "1"));
  await page.goto("/studio/applications");
  await page.getByTestId("source-chip").click();
  const dialog = page.getByTestId("connect-dialog");
  const field = dialog.getByTestId("connect-token");
  const other = dialog.getByRole("button", { name: "Use an access token instead" });
  await expect(field.or(other).first()).toBeVisible();
  if (await other.isVisible()) await other.click();
  await field.fill(token());
  await dialog.getByRole("button", { name: "Connect", exact: true }).click();
  await expect(page.getByTestId("source-chip")).toContainText("Control plane ·");
}

test("the administrator signs in to the Console, then deploys the first application", async ({ page }) => {
  // Install guide, step 8.
  await page.goto("https://console.example.internal/");
  await page.getByLabel("API token").fill(token());
  await page.getByRole("button", { name: "Sign in" }).click();
  await expect(page.getByText(/Connected · Incus \d/)).toBeVisible();

  // Tutorial, steps 1 and 2.
  await signIn(page);
  await page.locator("main").getByRole("button", { name: "New application" }).first().click();
  const create = page.getByTestId("new-application-dialog");
  await create.getByLabel("Name", { exact: true }).fill(app);
  await create.getByTestId("from-blank").check();
  await create.getByRole("button", { name: "Create application" }).click();
  await expect(page.getByTestId("canvas")).toBeVisible();

  // Steps 3 and 4: NGINX, then a gateway in front of it.
  const canvas = page.getByTestId("canvas");
  const box = (await canvas.boundingBox())!;
  for (const [id, x] of [["nginx", 0.65], ["gateway", 0.3]] as const) {
    await page.getByTestId("catalog-search").fill(id);
    await page.locator(`[data-testid=catalog-tile][data-class-id="${id}"]`).dragTo(canvas, { targetPosition: { x: box.width * x, y: box.height * 0.45 } });
    await expect(page.locator(`[data-testid=module-node][data-node-id="${id}-01"]`)).toBeVisible();
  }
  await page.getByTestId("catalog-search").fill("");
  const port = async (node: string, id: string) => {
    const b = (await page.locator(`.react-flow__node[data-id="${node}"] .react-flow__handle[data-port-id="${id}"]`).boundingBox())!;
    return { x: b.x + b.width / 2, y: b.y + b.height / 2 };
  };
  const input = page.locator('.react-flow__node[data-id="nginx-01"] .react-flow__handle.target').first();
  const from = await port("gateway-01", "lan");
  const to = await port("nginx-01", (await input.getAttribute("data-port-id"))!);
  await page.mouse.move(from.x, from.y);
  await page.mouse.down();
  await page.mouse.move((from.x + to.x) / 2, (from.y + to.y) / 2, { steps: 6 });
  await page.mouse.move(to.x, to.y, { steps: 6 });
  await page.mouse.up();
  await expect(page.getByText("No issues")).toBeVisible();

  // Steps 5 and 6.
  await page.locator('[data-testid=module-node][data-node-id="nginx-01"]').dblclick();
  await page.getByTestId("replicas").fill("2");
  await page.getByTestId("replicas").press("Enter");
  await page.keyboard.press("Escape");
  await expect(page.getByTestId("save-state")).toHaveText("All changes saved");
  await page.getByRole("button", { name: "Publish version…" }).click();
  await page.getByTestId("publish-label").fill("first try");
  await page.getByTestId("publish-confirm").click();
  await expect(page.getByTestId("publish-confirm")).toBeHidden();

  // Step 7.
  await page.goto("/studio/applications");
  await card(page).getByRole("button", { name: "Deploy…" }).click();
  await page.getByRole("button", { name: "Review deployment" }).click();
  const deploy = page.getByTestId("deploy-dialog");
  await deploy.getByRole("button", { name: "Preview changes" }).click();
  await expect(deploy.getByTestId("plan-row")).toHaveCount(2);
  await expect(deploy).toContainText("hello-web-nginx-01-r2");
  await deploy.getByRole("button", { name: "Deploy 2 changes" }).click();
  const jobs = deploy.getByTestId("deploy-job");
  await expect(jobs).toHaveCount(2);
  for (const i of [0, 1]) await expect(jobs.nth(i)).toContainText("succeeded", { timeout: JOBS_MS });
  await deploy.getByRole("button", { name: "Close" }).last().click();

  // Step 8.
  await expect(card(page)).toContainText("Running", { timeout: JOBS_MS });
  await page.goto(`/studio/applications/${app}/designer`);
  await expect(page.getByTestId("mock-badge")).toHaveText("Live · 2 running", { timeout: 60_000 });
});

test("the administrator tidies up: shut down, then archive", async ({ page }) => {
  // Tutorial, step 10.
  await signIn(page);
  await card(page).getByRole("button", { name: "Shut down" }).click();
  await page.getByTestId("lifecycle-confirm").click();
  // The application is asked about again when stopping it interrupts its service.
  const again = page.getByRole("button", { name: /interrupt service/ });
  if (await again.waitFor({ state: "visible", timeout: 10_000 }).then(() => true, () => false)) await again.click();
  await expect(card(page)).toContainText("Stopped", { timeout: JOBS_MS });
  await page.goto(`/studio/applications/${app}/settings`);
  await page.getByTestId("archive-app").click();
  await page.getByTestId("archive-confirm").click();
  await page.goto("/studio/applications");
  await expect(card(page)).toHaveCount(0);
});
