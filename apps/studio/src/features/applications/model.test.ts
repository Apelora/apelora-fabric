import { expect, test } from "vitest";

import { DESIGN_LABEL, NEEDS_ATTENTION, RUNTIME_LABEL, environmentLabel, eventLabel, healthLine, keepEnvironment, outcomeLabel, replicaLine, type AppView, type EnvChoice } from "./model";

const denied = { allowed: false };
const actions = { archive: denied, secrets: denied, design: denied, deploy: denied, migrate: denied, restart: denied, shutdown: denied, start: denied, stop: denied };
const project = { id: "p", name: "Shop", organizationId: "o", organizationSlug: "o", slug: "shop" };

function app(status: AppView["deployment"]["status"], replicas: { desired: number; healthy: number }): AppView {
  return {
    id: "a1",
    actions,
    archived: false,
    createdAt: "2026-01-01T00:00:00Z",
    description: "",
    icon: "generic-box",
    name: "shop",
    project,
    updatedAt: "2026-01-01T00:00:00Z",
    design: { hasUnpublishedChanges: false, status: "draft", validationErrors: 0 },
    deployment: {
      modules: 1,
      observedAt: "2026-01-01T00:00:00Z",
      images: [], replicas: { desired: replicas.desired, healthy: replicas.healthy, running: replicas.healthy, unhealthy: 0 },
      source: "none",
      stale: false,
      status,
    },
  };
}

test("healthLine names the statuses people read on a card", () => {
  expect(healthLine(app("not-deployed", { desired: 2, healthy: 0 }))).toBe("Not deployed");
  expect(healthLine(app("unknown", { desired: 2, healthy: 0 }))).toBe("Unknown");
  expect(healthLine(app("stopped", { desired: 2, healthy: 0 }))).toBe("Not running");
  expect(healthLine(app("running", { desired: 0, healthy: 0 }))).toBe("—");
  expect(healthLine(app("running", { desired: 2, healthy: 2 }))).toBe("2/2 healthy");
  expect(healthLine(app("degraded", { desired: 2, healthy: 1 }))).toBe("1/2 healthy");
});

test("environmentLabel names an environment once and adds its kind only where it says more", () => {
  expect(environmentLabel({ name: "Default", kind: "other" })).toBe("Default");
  expect(environmentLabel({ name: "production", kind: "production" })).toBe("production");
  expect(environmentLabel({ name: "Staging", kind: "staging" })).toBe("Staging");
  expect(environmentLabel({ name: "Live", kind: "production" })).toBe("Live (production)");
});

test("replicaLine adds the replica count only where the status badge does not already say it", () => {
  for (const s of ["not-deployed", "unknown", "stopped"] as const) expect(replicaLine(app(s, { desired: 2, healthy: 0 }))).toBeNull();
  expect(replicaLine(app("running", { desired: 0, healthy: 0 }))).toBeNull();
  expect(replicaLine(app("degraded", { desired: 3, healthy: 2 }))).toBe("2/3 healthy");
});

test("needs-attention and labels keep the words people read", () => {
  expect([...NEEDS_ATTENTION].sort()).toEqual(["degraded", "failed"]);
  expect(RUNTIME_LABEL.running).toBe("Running");
  expect(RUNTIME_LABEL.degraded).toBe("Degraded");
  expect(RUNTIME_LABEL.failed).toBe("Failed");
  expect(RUNTIME_LABEL["not-deployed"]).toBe("Not deployed");
  expect(DESIGN_LABEL.draft).toBe("Draft");
  expect(DESIGN_LABEL.validated).toBe("Validated");
  expect(DESIGN_LABEL.published).toBe("Published");
});

test("an environment choice is kept only while the new list still offers it", () => {
  const env = (id: string): EnvChoice => ({ id, label: `acme / Shop · ${id}`, project: "Shop", organization: "acme", kind: "other" });
  const api = [env("0b6a3c1e-0000-4000-8000-000000000001"), env("0b6a3c1e-0000-4000-8000-000000000002")];
  // The browser-only choice made before the control plane answered is not carried into its list (2026-12-11, ui-e2e.sh step 4).
  expect(keepEnvironment("local", api)).toBe(api[0]!.id);
  expect(keepEnvironment("", api)).toBe(api[0]!.id);
  expect(keepEnvironment(api[1]!.id, api)).toBe(api[1]!.id);
  expect(keepEnvironment(api[1]!.id, [api[0]!])).toBe(api[0]!.id);
  expect(keepEnvironment("local", [])).toBe("");
});

test("eventLabel and outcomeLabel name an application's events in words", () => {
  expect(eventLabel("application.deploy.requested")).toBe("Deployment requested");
  expect(eventLabel("application.stop.requested")).toBe("Stop requested");
  expect(eventLabel("application.volume.snapshot.delete")).toBe("Volume snapshot delete");
  expect(eventLabel("role.assign")).toBe("Role assign");
  expect(outcomeLabel("success")).toBe("Succeeded");
  expect(outcomeLabel("denied")).toBe("Denied");
  expect(outcomeLabel("odd")).toBe("odd");
});
