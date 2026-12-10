import { expect, test } from "vitest";

import type { CertificateStatus } from "@apelora/api-client";

import { byUrgency, expiry } from "./Certificates";

const cert = (over: Partial<CertificateStatus>): CertificateStatus => ({
  certificate: "deploy", title: "Incus deploy identity", usedFor: "", setting: null, subject: "CN=deploy", issuer: "CN=deploy",
  names: [], sha256: "", expiresAt: "2026-12-01T00:00:00Z", daysLeft: 90, state: "ok", note: null, ...over,
});

test("expiry names remaining days and points at the runbook once it is close", () => {
  expect(expiry(cert({ daysLeft: 90 }))).toMatch(/90 days left/);
  expect(expiry(cert({ daysLeft: 1 }))).toMatch(/1 day left/);
  expect(expiry(cert({ daysLeft: 12, state: "expiring" }))).toBe(`12 days left · renew it soon`);
  expect(expiry(cert({ daysLeft: -3, state: "expired" }))).toMatch(/^Expired /);
  expect(expiry(cert({ daysLeft: -3, state: "expired" }))).toMatch(/ · renew it$/);
  expect(expiry(cert({ state: "unreadable", expiresAt: "", daysLeft: 0 }))).toBe("Could not be read");
});

test("the list starts with what cannot be read, then the soonest to expire", () => {
  const list = [
    cert({ certificate: "server", daysLeft: 3650 }),
    cert({ certificate: "web", daysLeft: 20, state: "expiring" }),
    cert({ certificate: "sector-b1", state: "unreadable", daysLeft: 0 }),
    cert({ certificate: "deploy", daysLeft: -2, state: "expired" }),
  ];
  expect(byUrgency(list).map((c) => c.certificate)).toEqual(["sector-b1", "deploy", "web", "server"]);
  // The original order is left alone.
  expect(list[0]!.certificate).toBe("server");
});
