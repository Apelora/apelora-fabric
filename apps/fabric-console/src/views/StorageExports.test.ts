import { expect, test } from "vitest";

import type { VolumeExportItem } from "@apelora/api-client";

import { approvalAsk, exportFileName, exportPlace, needsApproval, retainedUntilFor } from "./StorageExports";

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
  const message = "application.operate on shop/shop-db-01-data/backups/bk-1/export needs another person's approval: create a request (POST /api/v1/approvals), have an approver grant it, then repeat this call with the header Apelora-Approval: <approval id>";
  expect(approvalAsk(message)).toEqual({ permission: "application.operate", target: "shop/shop-db-01-data/backups/bk-1/export" });
  expect(approvalAsk("something else went wrong")).toBeNull();
});
