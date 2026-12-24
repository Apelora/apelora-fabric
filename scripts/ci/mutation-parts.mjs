// SPDX-License-Identifier: AGPL-3.0-only
// The weekly TypeScript mutation run is split into parts (.github/workflows/mutation.yml), each
// with its own list of files. This checks that the parts together are exactly the files in
// stryker.config.mjs, each once, so a file added to the configuration is not silently left out
// of the weekly run. Run from the repository root: node scripts/ci/mutation-parts.mjs
/* global console, process */
import { existsSync, readFileSync } from "node:fs";
import config from "../../stryker.config.mjs";

const workflow = readFileSync(".github/workflows/mutation.yml", "utf8");
const parts = [...workflow.matchAll(/^\s+files:\s*(\S+)\s*$/gm)].map((m) => m[1].split(","));
const inParts = parts.flat();
const problems = [];
if (parts.length === 0) problems.push("no `files:` lines found in the workflow's matrix");
for (const f of new Set(inParts)) {
  if (inParts.filter((x) => x === f).length > 1) problems.push(`${f} is in more than one part`);
  if (!config.mutate.includes(f)) problems.push(`${f} is in a part but not in stryker.config.mjs`);
  if (!existsSync(f)) problems.push(`${f} does not exist`);
}
for (const f of config.mutate) if (!inParts.includes(f)) problems.push(`${f} is in stryker.config.mjs but in no part`);

if (problems.length) {
  console.error(problems.map((p) => `mutation parts: ${p}`).join("\n"));
  process.exit(1);
}
console.log(`mutation parts: ${parts.length} parts cover the ${config.mutate.length} files in stryker.config.mjs, each once`);
