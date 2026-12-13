import { expect, test } from "vitest";

import type { ApprovalDto, VolumeExportItem } from "@apelora/api-client";

import { approvalAsk, approvalMissing, approvedId, exportFileName, exportPlace, latestRequest, needsApproval, retainedUntilFor, usableRequest } from "./StorageExports";

const item = (over: Partial<VolumeExportItem> = {}): VolumeExportItem => ({
  id: "0f1e2d3c-0000-4000-8000-000000000001",
  backup: "shop-db-01-data-bk-20261212120000",
  backupTakenAt: "2026-12-12T12:00:00Z",
  exportedAt: "2026-12-12T12:05:00Z",
  target: "directory",
  file: "shop/shop-db-01-data/shop-db-01-data-bk-20261212120000.0f1e2d3c.tar.gz.age",
  archiveBytes: 4096,
  archiveSha256: "a".repeat(64),
  encryptedBytes: 4300,
  encryptedSha256: "b".repeat(64),
  recipients: ["age1example"],
  scheduled: false,
  ...over,
});

test("the name to type is the file's last part", () => {
  expect(exportFileName(item())).toBe("shop-db-01-data-bk-20261212120000.0f1e2d3c.tar.gz.age");
  expect(exportFileName(item({ file: "plain.tar.gz.age" }))).toBe("plain.tar.gz.age");
});

test("where an export is says the directory, or the bucket and until when it is kept", () => {
  expect(exportPlace(item())).toBe("In the export directory");
  expect(exportPlace(item({ prunedAt: "2026-12-20T00:00:00Z" }))).toMatch(/^Removed from the export directory /);
  const kept = exportPlace(item({ target: "object-store", bucket: "apelora-exports", retainUntil: "2027-03-12T12:05:00Z" }));
  expect(kept).toMatch(/^In bucket apelora-exports, write-once until /);
  expect(exportPlace(item({ target: "object-store", bucket: null }))).toBe("In the object store");
});

test("a new export to an object store is kept until about now plus the retention", () => {
  const now = Date.parse("2026-12-12T12:00:00Z");
  expect(retainedUntilFor(90, now)).toBe(new Date(Date.parse("2027-03-12T12:00:00Z")).toLocaleDateString());
  expect(retainedUntilFor(undefined, now)).toBeNull();
  expect(retainedUntilFor(null, now)).toBeNull();
});

test("only the server's approval refusal asks for an approval id", () => {
  expect(needsApproval({ code: "approval_required" })).toBe(true);
  expect(needsApproval({ code: "forbidden" })).toBe(false);
  expect(needsApproval(new Error("approval_required"))).toBe(false);
  expect(needsApproval(null)).toBe(false);
});

test("the approval to request is read from the server's refusal", () => {
  const message = "volume.export on volume:shop/shop-db-01-data/bk-1 needs another person's approval: create a request (POST /api/v1/approvals), have an approver grant it, then repeat this call with the header Apelora-Approval: <approval id>";
  expect(approvalAsk(message)).toEqual({ permission: "volume.export", target: "volume:shop/shop-db-01-data/bk-1" });
  expect(approvalAsk("something else went wrong")).toBeNull();
});

const NOW = Date.parse("2026-12-12T12:00:00Z");
const request = (over: Partial<ApprovalDto> = {}): ApprovalDto => ({
  id: "11111111-1111-4111-8111-111111111111", action: "volume.export", target: "volume:shop/shop-db-01-data/bk-1",
  requester: "user:alex", approver: null, state: "pending", reason: "drill", createdAt: "2026-12-12T11:50:00Z", expiresAt: "2026-12-12T12:20:00Z",
  ...over,
});

test("the step uses the caller's own newest request for exactly that action and target", () => {
  const older = request({ id: "a", createdAt: "2026-12-12T11:00:00Z", state: "rejected" });
  const newer = request({ id: "b" });
  const someoneElse = request({ id: "c", requester: "user:sam", createdAt: "2026-12-12T11:59:00Z" });
  const importOfIt = request({ id: "d", action: "volume.import", createdAt: "2026-12-12T11:58:00Z" });
  const otherBackup = request({ id: "e", target: "volume:shop/shop-db-01-data/bk-2", createdAt: "2026-12-12T11:57:00Z" });
  const items = [older, newer, someoneElse, importOfIt, otherBackup];
  expect(latestRequest(items, "volume.export", "volume:shop/shop-db-01-data/bk-1", "user:alex")?.id).toBe("b");
  expect(latestRequest(items, "volume.export", "volume:shop/shop-db-01-data/bk-9", "user:alex")).toBeNull();
});

test("only an approved request that has not expired is sent, and the step says what is missing", () => {
  expect(approvedId(request({ state: "approved" }), NOW)).toBe("11111111-1111-4111-8111-111111111111");
  expect(approvedId(request({ state: "approved", expiresAt: "2026-12-12T11:59:00Z" }), NOW)).toBeNull();
  expect(approvedId(request(), NOW)).toBeNull();
  expect(approvedId(null, NOW)).toBeNull();
  expect(usableRequest(request({ state: "consumed" }), NOW)).toBe(false);
  expect(usableRequest(request(), NOW)).toBe(true);

  expect(approvalMissing(false, null, NOW)).toBeNull();
  expect(approvalMissing(true, null, NOW)).toBe("Request an approval first.");
  expect(approvalMissing(true, request(), NOW)).toBe("Wait until another person approves the request.");
  expect(approvalMissing(true, request({ state: "rejected" }), NOW)).toBe("Request an approval first.");
  expect(approvalMissing(true, request({ state: "approved" }), NOW)).toBeNull();
});
