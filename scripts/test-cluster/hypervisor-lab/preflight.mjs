// SPDX-License-Identifier: AGPL-3.0-only
// Issue #82. No remote access until --check. Never install or change a guest.
import { spawnSync } from "node:child_process";
import console from "node:console";
import { readFileSync } from "node:fs";
import process from "node:process";
import { URL } from "node:url";

const args = process.argv.slice(2);
const check = args.includes("--check");
const twoCards = args.includes("--two-cards");
if (args.length !== Number(check || args.includes("--plan")) + Number(twoCards)) {
  console.error("Usage: node scripts/test-cluster/hypervisor-lab/preflight.mjs [--plan | --check] [--two-cards]");
  process.exit(2);
}

const guests = [
  { host: "hv-plane", cpu: 2, ram: 8, system: 40, data: 0, cards: 1 },
  { host: "hv-restore", cpu: 2, ram: 4, system: 40, data: 0, cards: 1 },
  ...[1, 2, 3, 4].map((n) => ({
    host: "hv-m" + n, cpu: 4, ram: 16, system: 40, data: 100, cards: twoCards ? 2 : 3, kvm: true,
  })),
  { host: "hv-san", cpu: 2, ram: 2, system: 20, data: 100, cards: 1 },
];
const sum = (key) => guests.reduce((total, guest) => total + guest[key], 0);
console.log("Stage 1 guest allocation for Debian 13 x86_64");
console.log(sum("cpu") + " vCPU, " + sum("ram") + " GiB memory, " + (sum("system") + sum("data")) + " GiB disk");
console.log("Host minimum including headroom: 24 threads, 96 GiB memory, 1 TB free disk.");
if (twoCards) console.log("Two-card rehearsal only, storage network unchecked.");
if (!check) {
  for (const g of guests) {
    const disks = g.data ? g.system + " + " + g.data : g.system;
    const network = g.cards === 1 ? "1 NIC" : g.cards + " NICs";
    console.log(g.host, g.cpu + " vCPU,", g.ram + " GiB RAM,", disks + " GiB disk,", network + (g.kvm ? ", KVM" : ""));
  }
  console.log("Plan only. No connections made. Use --check for read-only SSH checks on the designated lab.");
  process.exit(0);
}

const probe = readFileSync(new URL("./guest.sh", import.meta.url), "utf8");
function inspect(g) {
  const result = spawnSync("ssh", [
    "-T", "-S", "none", "-o", "BatchMode=yes", "-o", "ConnectTimeout=8",
    "-o", "StrictHostKeyChecking=yes", "-o", "UpdateHostKeys=no", "-o", "ClearAllForwardings=yes",
    "-o", "ForwardAgent=no", "-o", "ForwardX11=no", "-o", "PermitLocalCommand=no",
    g.host, "bash", "-s",
  ], { input: probe, encoding: "utf8", timeout: 20000, maxBuffer: 16384 });
  if (result.error || result.status === 255) return ["SSH failed, check the alias, host key and login"];
  if (result.status !== 0) return ["guest inventory failed, check guest.sh prerequisites and root disk"];
  const fields = result.stdout.trim().split(" ");
  const [host, os, arch, cpu, memory, system, data, cards, kvm, clock] = fields;
  if (fields.length !== 10 || !fields.slice(3, 8).every((n) => /^\d{1,12}$/.test(n))
    || ![kvm, clock].every((n) => n === "yes" || n === "no")) {
    return ["invalid guest inventory"];
  }
  const failures = [];
  if (host !== g.host) failures.push("wrong hostname");
  if (os !== "debian:13") failures.push("need Debian 13");
  if (arch !== "x86_64") failures.push("need x86_64");
  if (+cpu < g.cpu) failures.push("need " + g.cpu + " vCPU");
  // Linux excludes reserved pages from MemTotal. Check exact allocations in the hypervisor.
  if (+memory < g.ram * 1024 ** 2 * 0.9) failures.push("check memory allocation of " + g.ram + " GiB");
  if (+system < g.system) failures.push("need " + g.system + " GiB system disk");
  if (+data < g.data) failures.push("need " + g.data + " GiB separate disk");
  if (+cards < g.cards) failures.push("need " + g.cards + " NICs");
  if (g.kvm && kvm !== "yes") failures.push("check VMX/SVM and /dev/kvm for KVM");
  if (clock !== "yes") failures.push("clock not synchronized");
  return failures;
}

let passed = 0;
for (const guest of guests) {
  const failures = inspect(guest);
  if (!failures.length) passed++;
  console.log(failures.length ? "FAIL " + guest.host + " " + failures.join(", ") : "OK " + guest.host);
}
console.log(passed + "/" + guests.length + " guest checks passed.");
console.log("Verify host allocations, switch settings, storage paths and power controls separately.");
if (passed !== guests.length) process.exitCode = 1;
