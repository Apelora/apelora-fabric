// SPDX-License-Identifier: AGPL-3.0-only
/**
 * An application of virtual machines only, as measure-vms.py deploys it. Prints the body of a
 * deployment, built by the same functions as the Studio's Deploy dialog.
 *   npx tsx scripts/test-cluster/measure-vms.ts <application> <incus project> <how many>
 */
import { addModule, createEmptyAssembly, deploymentModules, renameModule, setInternet } from "@apelora/assembly-model";
import { lookupClass } from "../../packages/module-catalog/src/classes";

const [app = "vm-size", project = "apelora", count = "10"] = process.argv.slice(2);
let a = createEmptyAssembly(app);
for (let n = 1; n <= Number(count); n++) {
  const r = addModule(a, lookupClass("linux-base", "1.0.0")!, { x: ((n - 1) % 5) * 220, y: Math.floor((n - 1) / 5) * 160 });
  a = setInternet(renameModule(r.assembly, r.id, `vm ${n}`), r.id, "web");
}
const { deployable } = deploymentModules(a, lookupClass, project);
console.log(JSON.stringify({
  project,
  document: a,
  modules: deployable.map((d) => ({ module: d.module, spec: d.spec, replicas: d.replicas, availability: d.availability, internet: d.internet, guestOs: d.guestOs, readiness: d.readiness })),
  connections: [],
  published: [],
  removeMissing: true,
  confirmDisruption: true,
}));
