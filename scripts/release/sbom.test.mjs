// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict";
import { test } from "node:test";
import { bom, cargoHashes, npmHashes } from "./sbom.mjs";

const cargo = cargoHashes('[[package]]\nname = "old"\nversion = "1.0.0"\nsource = "registry"\nchecksum = "ab12"\n\n[[package]]\nname = "apelora-x"\nversion = "0.1.0"\n');
const npm = npmHashes({ packages: { "": {}, "node_modules/a/node_modules/@s/b": { version: "2.0.0", integrity: "sha512-q80=" } } });
const parts = {
  what: "control-plane", tag: "v1.0.0", roots: ["apelora-x"], at: "2026-12-25T00:00:00Z", hashes: { cargo, npm },
  components: [
    { ecosystem: "cargo", name: "apelora-x", version: "0.1.0", license: "UNKNOWN", source: "this repository", needs: ["old@1.0.0", "gone@9.9.9"] },
    { ecosystem: "cargo", name: "old", version: "1.0.0", license: "MIT/Apache-2.0", source: "registry", needs: [] },
    { ecosystem: "npm", name: "@s/b", version: "2.0.0", license: "MIT", source: "registry", needs: [] },
  ],
};

test("each part has the checksum its lock file gives, nested and scoped packages included", () => {
  assert.deepEqual(cargo.get("old@1.0.0"), { alg: "SHA-256", content: "ab12" });
  assert.equal(cargo.has("apelora-x@0.1.0"), false);
  assert.deepEqual(npm.get("@s/b@2.0.0"), { alg: "SHA-512", content: "abcd" });
});

test("the document names every part, its licence as an SPDX expression, and what needs what", () => {
  const doc = bom(parts);
  assert.deepEqual(doc.components.map((c) => c.purl), ["pkg:cargo/apelora-x@0.1.0", "pkg:cargo/old@1.0.0", "pkg:npm/%40s/b@2.0.0"]);
  assert.deepEqual(doc.components.map((c) => c.licenses[0].expression), ["AGPL-3.0-only", "MIT OR Apache-2.0", "MIT"]);
  assert.deepEqual(doc.dependencies[0], { ref: "apelora-control-plane@v1.0.0", dependsOn: ["pkg:cargo/apelora-x@0.1.0"] });
  assert.deepEqual(doc.dependencies[1].dependsOn, ["pkg:cargo/old@1.0.0"], "a part that is not listed is not referred to");
  const refs = new Set(doc.components.map((c) => c["bom-ref"]));
  assert.ok(doc.dependencies.flatMap((d) => d.dependsOn).every((r) => refs.has(r)));
});

test("the same parts give the same serial number at another time, and other parts another one", () => {
  const { serialNumber } = bom(parts);
  assert.match(serialNumber, /^urn:uuid:[0-9a-f]{8}-[0-9a-f]{4}-8[0-9a-f]{3}-a[0-9a-f]{3}-[0-9a-f]{12}$/);
  assert.equal(bom({ ...parts, at: "2027-01-01T00:00:00Z" }).serialNumber, serialNumber);
  assert.notEqual(bom({ ...parts, components: parts.components.slice(0, 2) }).serialNumber, serialNumber);
});
