// SPDX-License-Identifier: AGPL-3.0-only
/**
 * A web server, a cache and a database, and a Debian system with a cable to each that puts them
 * under load (busy-modules.mjs). Prints the body of a deployment, built by the same functions as
 * the Studio's Deploy dialog.
 *   npx tsx scripts/ci/busy-modules-design.ts <application> <incus project>
 */
import {
  addModule, addPort, compileNetwork, connect, createEmptyAssembly, deploymentModules, setInternet, updatePort, type PortType,
} from "@apelora/assembly-model";
import { lookupClass } from "../../packages/module-catalog/src/classes";

const [app = "size", project = "apelora"] = process.argv.slice(2);
let a = createEmptyAssembly(app);
const place = (cls: string, x: number, y: number): string => {
  const r = addModule(a, lookupClass(cls, "1.0.0")!, { x, y });
  a = r.assembly;
  return r.id;
};
const desk = place("debian", 0, 160);
a = setInternet(a, desk, "web");
const services: [cls: string, type: PortType, port: string][] = [["nginx", "http", "http"], ["valkey", "redis", "in"], ["postgresql", "postgres", "postgres"]];
services.forEach(([cls, type, port], n) => {
  const to = place(cls, 320, n * 160);
  const out = addPort(a, desk, "output", type);
  a = updatePort(out.assembly, desk, out.portId, { multiplicity: "many", optional: true });
  const r = connect(a, { moduleId: desk, portId: out.portId }, { moduleId: to, portId: port });
  if ("error" in r) throw new Error(`debian to ${cls}: ${r.error.message}`);
  a = r.assembly;
});

const { deployable } = deploymentModules(a, lookupClass, project);
const runs = new Set(deployable.map((d) => d.module));
console.log(JSON.stringify({
  project,
  document: a,
  modules: deployable.map((d) => ({ module: d.module, spec: d.spec, replicas: d.replicas, availability: d.availability, internet: d.internet, guestOs: d.guestOs, readiness: d.readiness })),
  connections: compileNetwork(a, app, lookupClass).intents.filter((i) => runs.has(i.from) && runs.has(i.to)).map((i) => ({ from: i.from, to: i.to, transport: i.transport, port: i.number })),
  published: [],
  removeMissing: true,
  confirmDisruption: true,
}));
