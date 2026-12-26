// SPDX-License-Identifier: AGPL-3.0-only
/**
 * One application with every deployable module of the catalog, wired as people would use them.
 * Prints the body of a deployment, built by the same functions as the Studio's Deploy dialog.
 *   npx tsx scripts/test-cluster/module-uses/design.ts <incus project>
 */
import {
  addModule, addPort, compileNetwork, connect, createEmptyAssembly, deploymentModules, publishedPorts, renameModule,
  setConfig, setInternet, setReplicas, updatePort, type ApplicationAssembly, type PortType,
} from "@apelora/assembly-model";
import { MODULE_CLASSES, lookupClass } from "../../../packages/module-catalog/src/classes";

const APP = "module-uses";
/** Systems that install a web server from their own packages and serve it on a port added to the module. */
const SYSTEMS = ["ubuntu", "alpine", "rocky", "almalinux", "fedora", "opensuse", "linux-base"];

let a: ApplicationAssembly = createEmptyAssembly(APP);
const ids: Record<string, string> = {};
const place = (name: string, cls: string) => {
  const r = addModule(a, lookupClass(cls, "1.0.0")!, { x: (Object.keys(ids).length % 6) * 220, y: Math.floor(Object.keys(ids).length / 6) * 160 });
  a = renameModule(r.assembly, r.id, name);
  ids[name] = r.id;
};
const port = (name: string, direction: "input" | "output", type: PortType, number?: number): string => {
  const r = addPort(a, ids[name]!, direction, type);
  a = updatePort(r.assembly, ids[name]!, r.portId, { multiplicity: "many", optional: true, ...(number ? { number } : {}) });
  return r.portId;
};
const cable = (from: string, fromPort: string, to: string, toPort: string) => {
  const r = connect(a, { moduleId: ids[from]!, portId: fromPort }, { moduleId: ids[to]!, portId: toPort });
  if ("error" in r) throw new Error(`${from}.${fromPort} to ${to}.${toPort}: ${r.error.message}`);
  a = r.assembly;
};

place("edge", "gateway"); place("balancer", "nginx"); place("web", "nginx"); place("status", "uptime-kuma");
place("metrics", "prometheus"); place("alerts", "alertmanager"); place("probe", "blackbox-exporter");
place("cache", "valkey"); place("store", "memcached"); place("bus", "nats"); place("db", "postgresql");
place("desk", "debian"); place("names", "resolver");
for (const s of SYSTEMS) place(s, s);

a = setReplicas(a, ids.web!, 2);
a = setConfig(a, ids.cache!, "append-only", true);
a = setConfig(a, ids.metrics!, "scrape-interval", 5);
a = setConfig(a, ids.alerts!, "group-wait-s", 1);
for (const s of ["desk", ...SYSTEMS]) a = setInternet(a, ids[s]!, "web");

// From outside: the balancer on its usual port and on an added one, the status page and the metrics.
cable("edge", "lan", "balancer", "http");
cable("edge", "lan", "balancer", port("balancer", "input", "http", 8080));
cable("edge", "lan", "status", "ui");
cable("edge", "lan", "metrics", "api");
cable("balancer", "upstream", "web", "http");
// Metrics and alerts: two modules that serve metrics, one that does not, and a receiver on the desk.
cable("alerts", "mon", "metrics", "scrape");
cable("probe", "mon", "metrics", "scrape");
cable("cache", "mon", "metrics", "scrape");
cable("metrics", "alerts", "alerts", "api");
cable("alerts", "notify", "desk", port("desk", "input", "http", 9000));
cable("probe", "probe", "web", "http");
// The desk uses every service through ports added to it.
cable("desk", port("desk", "output", "redis"), "cache", "in");
cable("desk", port("desk", "output", "memcached"), "store", "mc");
cable("desk", port("desk", "output", "nats"), "bus", "in");
cable("desk", port("desk", "output", "postgres"), "db", "postgres");
const http = port("desk", "output", "http");
cable("desk", http, "probe", port("probe", "input", "http", 9115));
for (const s of SYSTEMS) cable("desk", http, s, port(s, "input", "http", 8080));

const project = process.argv[2] ?? "apelora";
const { deployable } = deploymentModules(a, lookupClass, project);
const missing = MODULE_CLASSES.filter((c) => c.runtime && !a.spec.modules.some((m) => m.classRef.name === c.id)).map((c) => c.id);
if (missing.length) throw new Error(`the design leaves out deployable modules: ${missing.join(", ")}`);
const network = compileNetwork(a, APP, lookupClass);
const runs = new Set(deployable.map((d) => d.module));
console.log(JSON.stringify({
  ids,
  body: {
    project,
    document: a,
    modules: deployable.map((d) => ({ module: d.module, spec: d.spec, replicas: d.replicas, availability: d.availability, internet: d.internet, guestOs: d.guestOs, readiness: d.readiness, ...(d.dnsResolver ? { dnsResolver: true } : {}) })),
    connections: network.intents.filter((i) => runs.has(i.from) && runs.has(i.to)).map((i) => ({ from: i.from, to: i.to, transport: i.transport, port: i.number })),
    published: publishedPorts(network, new Set([ids.edge!]), runs),
    removeMissing: true,
    confirmDisruption: true,
  },
}));
