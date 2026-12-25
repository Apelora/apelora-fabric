// SPDX-License-Identifier: AGPL-3.0-only
// Writes the software bill of materials (SBOM) of one release archive: every third-party and own
// package built into it, with version, licence, checksum and what needs what, in CycloneDX 1.6
// JSON, which vulnerability scanners read. From the lock files and what the inventory already
// uses (cargo metadata, npm ls); no extra tools.
// Usage: node scripts/release/sbom.mjs <what> <tag> <output file>
//   <what>: control-plane, deployment-worker, desktop-tunnel, studio, fabric-console or bundle
/* global console, process */
import { createHash } from "node:crypto";
import { Buffer } from "node:buffer";
import { readFileSync, writeFileSync } from "node:fs";
import { join, resolve } from "node:path";
import { pathToFileURL } from "node:url";
import { PROGRAMS, ROOT, cargoComponents, npmComponents } from "./inventory.mjs";

/** What each archive is built from (scripts/release/package.sh and bundle.sh pack them). */
export const ARCHIVES = {
  "control-plane": { crates: ["apelora-control-plane"], apps: [] },
  "deployment-worker": { crates: ["apelora-deployment-worker", "apelora-dns-resolver"], apps: [] },
  "desktop-tunnel": { crates: ["apelora-desktop-tunnel"], apps: [] },
  studio: { crates: [], apps: ["apps/studio"] },
  "fabric-console": { crates: [], apps: ["apps/fabric-console"] },
  bundle: { crates: PROGRAMS, apps: ["apps/studio", "apps/fabric-console"] },
};

const purl = (c) => `pkg:${c.ecosystem}/${c.name.replace(/^@/, "%40")}@${c.version}`;

/** SHA-256 of each crates.io archive, by `name@version` (Cargo.lock). */
export function cargoHashes(lock) {
  const found = new Map();
  for (const block of lock.split("[[package]]").slice(1)) {
    const field = (key) => block.match(new RegExp(`^${key} = "([^"]+)"$`, "m"))?.[1];
    if (field("checksum")) found.set(`${field("name")}@${field("version")}`, { alg: "SHA-256", content: field("checksum") });
  }
  return found;
}

/** SHA-512 of each registry package, by `name@version` (package-lock.json). */
export function npmHashes(lock) {
  const found = new Map();
  for (const [path, p] of Object.entries(lock.packages)) {
    const sha512 = p.integrity?.match(/sha512-([A-Za-z0-9+/=]+)/)?.[1];
    const name = p.name ?? path.split("node_modules/").pop();
    if (sha512) found.set(`${name}@${p.version}`, { alg: "SHA-512", content: Buffer.from(sha512, "base64").toString("hex") });
  }
  return found;
}

/** The document for one archive. `components` as inventory.mjs lists them; `hashes` by ecosystem. */
export function bom({ what, tag, roots, components, hashes, at }) {
  const refs = new Map(components.map((c) => [`${c.ecosystem}:${c.name}@${c.version}`, purl(c)]));
  const root = `apelora-${what}@${tag}`;
  const own = (c) => c.source === "this repository";
  const doc = {
    $schema: "http://cyclonedx.org/schema/bom-1.6.schema.json",
    bomFormat: "CycloneDX",
    specVersion: "1.6",
    version: 1,
    metadata: {
      timestamp: at,
      component: { type: "application", "bom-ref": root, name: `apelora-${what}`, version: tag, licenses: [{ expression: "AGPL-3.0-only" }] },
    },
    components: components.map((c) => {
      const hash = own(c) ? undefined : hashes[c.ecosystem].get(`${c.name}@${c.version}`);
      // Old crates write "MIT/Apache-2.0" for "either".
      const license = own(c) ? "AGPL-3.0-only" : c.license.replace(/\s*\/\s*/g, " OR ");
      return {
        type: "library",
        "bom-ref": purl(c),
        name: c.name,
        version: c.version,
        ...(hash ? { hashes: [hash] } : {}),
        ...(/^(UNKNOWN|see )/.test(license) ? {} : { licenses: [{ expression: license }] }),
        purl: purl(c),
      };
    }),
    dependencies: [
      { ref: root, dependsOn: components.filter((c) => roots.includes(c.name)).map(purl).sort() },
      ...components.map((c) => ({ ref: purl(c), dependsOn: [...new Set(c.needs.map((n) => refs.get(`${c.ecosystem}:${n}`)).filter(Boolean))].sort() })),
    ],
  };
  // The same parts at the same release give the same number.
  const id = createHash("sha256").update(JSON.stringify([root, doc.components, doc.dependencies])).digest("hex");
  doc.serialNumber = `urn:uuid:${id.slice(0, 8)}-${id.slice(8, 12)}-8${id.slice(13, 16)}-a${id.slice(17, 20)}-${id.slice(20, 32)}`;
  return doc;
}

if (process.argv[1] && import.meta.url === pathToFileURL(resolve(process.argv[1])).href) {
  const [what, tag, out] = process.argv.slice(2);
  const archive = ARCHIVES[what];
  if (!archive || !tag || !out) {
    console.error(`usage: node scripts/release/sbom.mjs <${Object.keys(ARCHIVES).join("|")}> <tag> <output file>`);
    process.exit(2);
  }
  const components = new Map();
  for (const c of [...(archive.crates.length ? cargoComponents(archive.crates) : []), ...archive.apps.flatMap((app) => npmComponents(app))]) {
    const key = purl(c);
    const same = components.get(key);
    if (same) same.needs = [...new Set([...same.needs, ...c.needs])];
    else components.set(key, c);
  }
  const roots = [...archive.crates, ...archive.apps.map((app) => JSON.parse(readFileSync(join(ROOT, app, "package.json"), "utf8")).name)];
  const doc = bom({
    what, tag, roots, components: [...components.values()],
    hashes: {
      cargo: cargoHashes(readFileSync(join(ROOT, "Cargo.lock"), "utf8")),
      npm: npmHashes(JSON.parse(readFileSync(join(ROOT, "package-lock.json"), "utf8"))),
    },
    at: new Date().toISOString().replace(/\.\d+Z$/, "Z"),
  });
  const missing = doc.components.filter((c) => !c.name.startsWith("apelora-") && !c.name.startsWith("@apelora/") && !c.hashes);
  if (doc.components.length === 0 || doc.dependencies[0].dependsOn.length !== roots.length || missing.length > 0) {
    console.error(`sbom: ${what} is incomplete: ${doc.components.length} parts, without a checksum: ${missing.map((c) => c.purl).join(", ") || "none"}`);
    process.exit(1);
  }
  writeFileSync(out, JSON.stringify(doc, null, 2) + "\n");
  console.log(`sbom: ${out}: ${doc.components.length} parts`);
}
