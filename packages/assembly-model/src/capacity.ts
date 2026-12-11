import type { DeployableModule } from "./runtime";
import { plural } from "./totals";

/**
 * Does a design fit the cluster's free capacity? Pure and advisory
 * (docs/design/health-and-capacity.md): Incus does not reserve CPU or memory for limits, so
 * "fits" means "there is room now", never a promise. Memory and volume space are hard limits;
 * one instance cannot have more vCPUs than a server has threads; more vCPUs in total than
 * threads only means CPU time is shared. Root disks are not counted (image sizes are unknown
 * before deployment). An instance counts only the servers of an architecture it runs on
 * (`runsOn`), as the control plane places it, and an OCI module only those of the architecture
 * of the server Apelora connects to (Incus offers an OCI image for that architecture only).
 */

const MIB = 1024 * 1024;

export interface DemandInstance {
  module: string;
  /** The module's name, e.g. `web`. */
  moduleName: string;
  /** e.g. `web` or `web #2` for the second replica. */
  name: string;
  /** Architectures it runs on, as Incus names them; empty runs on any. */
  architectures: string[];
  /** Its image comes from a container registry (OCI). */
  oci: boolean;
  cpu: number;
  memoryMiB: number;
  /** All of the instance's volumes. */
  volumeMiB: number;
}

export interface CapacityDemand {
  instances: DemandInstance[];
  cpu: number;
  memoryMiB: number;
  volumeMiB: number;
}

/** What the deployable modules ask for: each replica is its own instance. */
export function capacityDemand(deployable: readonly DeployableModule[]): CapacityDemand {
  const instances: DemandInstance[] = [];
  for (const m of deployable) {
    const volumeMiB = m.volumes.reduce((s, v) => s + v.sizeMiB, 0);
    for (let r = 1; r <= Math.max(1, m.replicas); r++) {
      instances.push({ module: m.module, moduleName: m.name, name: m.replicas > 1 ? `${m.name} #${r}` : m.name, architectures: [...m.spec.architectures], oci: m.spec.source.protocol === "oci", cpu: m.resources.cpu, memoryMiB: m.resources.memoryMiB, volumeMiB });
    }
  }
  return {
    instances,
    cpu: instances.reduce((s, i) => s + i.cpu, 0),
    memoryMiB: instances.reduce((s, i) => s + i.memoryMiB, 0),
    volumeMiB: instances.reduce((s, i) => s + i.volumeMiB, 0),
  };
}

/** One server as the control plane reports it (`CapacityServer`), in bytes. */
export interface FitServer {
  label: string;
  /** As Incus names it (`x86_64`, `aarch64`, …). */
  architecture: string;
  acceptsModules: boolean;
  cpuThreads: number | null;
  memoryFreeBytes: number | null;
  /** Free space in the volume pool on this server; `null` when unknown or no pool. */
  volumeFreeBytes: number | null;
}

export type FitVerdict = "nothing-to-run" | "one-server" | "across-servers" | "does-not-fit" | "unknown";

export interface CapacityFit {
  verdict: FitVerdict;
  /** Why it does not fit or is unknown. */
  reasons: string[];
  /** Worth knowing even when it fits (shared CPU, replicas sharing a server). */
  notes: string[];
}

export function formatBytes(bytes: number): string {
  const gib = bytes / (1024 * MIB);
  if (gib >= 1) return `${gib >= 100 ? Math.round(gib) : Number(gib.toFixed(1))} GiB`;
  return `${Math.round(bytes / MIB)} MiB`;
}

/** `web`, `web and db`, `web, db and cache`, `web, db, cache and 2 more`. */
function names(list: readonly string[]): string {
  const shown = list.length > 4 ? [...list.slice(0, 3), `${list.length - 3} more`] : list;
  return shown.length === 1 ? shown[0]! : `${shown.slice(0, -1).join(", ")} and ${shown[shown.length - 1]!}`;
}
const archText = (a: readonly string[]) => a.join(" or ");

/**
 * Can an instance declared for `architectures` run on a server of `architecture`? The control
 * plane's rule (`InstanceSpec::placement_architectures` in `crates/domain`): it is placed only on
 * a member of an architecture it declares, and one that declares none goes anywhere. The Studio
 * declares none for an image pinned by fingerprint (the pinned build decides, and the Studio does
 * not know it), so such a module counts every server.
 */
export function runsOn(architectures: readonly string[], architecture: string): boolean {
  return architectures.length === 0 || architectures.includes(architecture);
}

/** Modules grouped by the architectures they need (only those that need particular ones). */
function architectureNeeds(instances: readonly DemandInstance[]) {
  const groups = new Map<string, { architectures: string[]; modules: Map<string, string>; instances: DemandInstance[] }>();
  for (const i of instances) {
    if (i.architectures.length === 0) continue;
    const key = [...i.architectures].sort().join(" ");
    const g = groups.get(key) ?? { architectures: i.architectures, modules: new Map<string, string>(), instances: [] };
    g.modules.set(i.module, i.moduleName);
    g.instances.push(i);
    groups.set(key, g);
  }
  return [...groups.values()].map((g) => {
    const who = [...g.modules.values()];
    return { ...g, who: names(who), need: who.length === 1 ? "needs" : "need" };
  });
}

export interface FitOptions {
  /** A volume pool is configured. */
  volumePool: boolean;
  /**
   * The volume pool is one pool every server uses, so its free space is one budget (each server
   * reports the same figure) rather than one per server.
   */
  volumePoolShared?: boolean;
  /**
   * The architecture of the server Apelora connects to (`connectedArchitecture` of the capacity
   * report); `null` or absent when not known. On a cluster of one architecture it is that one.
   */
  connectedArchitecture?: string | null;
}

/**
 * Incus offers an OCI image only for the architecture of the server that receives the request
 * (lessons learned, 2026-12-10), so an OCI module runs only on servers of the architecture of the
 * server Apelora connects to, if it is built for that one. When that architecture is not known
 * and the cluster mixes architectures, a design with OCI modules that would otherwise fit is
 * `unknown`, never "fits".
 */
export function capacityFit(demand: CapacityDemand, servers: readonly FitServer[], opts: FitOptions): CapacityFit {
  const oci = demand.instances.filter((i) => i.oci);
  if (oci.length === 0) return fitOn(demand, servers, opts);
  const kinds = new Set(servers.map((s) => s.architecture));
  // On a cluster of one architecture, the server Apelora connects to runs it.
  const connected = opts.connectedArchitecture ?? (kinds.size === 1 ? [...kinds][0]! : null);
  if (connected === null) {
    const ociNames = [...new Set(oci.map((i) => i.moduleName))];
    const uncertain = `It is not known which architecture the server Apelora connects to runs, and modules from a container registry (OCI) run only on that one: whether ${names(ociNames)} ${ociNames.length === 1 ? "fits" : "fit"} is uncertain.`;
    // Counting every server of their architectures is the most room they could have: if the
    // design does not fit even so, it does not fit.
    const f = fitOn(demand, servers, opts);
    if (f.verdict === "does-not-fit" || f.verdict === "unknown") return { ...f, notes: [...f.notes, uncertain] };
    return { verdict: "unknown", reasons: [uncertain], notes: f.notes };
  }
  const wrong = [...new Set(oci.filter((i) => !runsOn(i.architectures, connected)).map((i) => i.moduleName))];
  if (wrong.length > 0) {
    return { verdict: "does-not-fit", reasons: [`${names(wrong)} ${wrong.length === 1 ? "is" : "are"} not built for ${connected}, the architecture of the server Apelora connects to, and modules from a container registry (OCI) run only on that one.`], notes: [] };
  }
  const f = fitOn({ ...demand, instances: demand.instances.map((i) => (i.oci ? { ...i, architectures: [connected] } : i)) }, servers, opts);
  if (kinds.size > 1) f.notes.push(`Modules from a container registry (OCI) run only on ${connected}, the architecture of the server Apelora connects to.`);
  return f;
}

/** The fit with each instance counting the servers of the architectures it lists. */
function fitOn(demand: CapacityDemand, servers: readonly FitServer[], opts: FitOptions): CapacityFit {
  if (demand.instances.length === 0) return { verdict: "nothing-to-run", reasons: [], notes: [] };
  const accepting = servers.filter((s) => s.acceptsModules);
  if (accepting.length === 0) return { verdict: "does-not-fit", reasons: ["No server accepts new modules right now."], notes: [] };
  const usable = accepting.filter((s) => s.cpuThreads !== null && s.memoryFreeBytes !== null);
  if (usable.length === 0) return { verdict: "unknown", reasons: ["The servers' resources could not be read."], notes: [] };
  const needsVolumes = demand.volumeMiB > 0;
  if (needsVolumes && !opts.volumePool) {
    return { verdict: "does-not-fit", reasons: ["The design keeps volumes, and the control plane has no volume pool configured."], notes: [] };
  }

  // A module that runs only on some architectures needs a server of one of them.
  const needs = architectureNeeds(demand.instances);
  const missing: string[] = [];
  let unreadable = true;
  for (const g of needs) {
    const ok = (s: FitServer) => runsOn(g.architectures, s.architecture);
    if (usable.some(ok)) continue;
    const a = archText(g.architectures);
    if (!servers.some(ok)) { missing.push(`No server runs ${a}, which ${g.who} ${g.need}.`); unreadable = false; }
    else if (!accepting.some(ok)) { missing.push(`No ${a} server takes new modules right now; ${g.who} ${g.need} one.`); unreadable = false; }
    else missing.push(`The ${a} servers' resources could not be read; ${g.who} ${g.need} one.`);
  }
  if (missing.length > 0) return { verdict: unreadable ? "unknown" : "does-not-fit", reasons: missing, notes: [] };

  const eligible = (i: DemandInstance) => usable.filter((s) => runsOn(i.architectures, s.architecture));
  /** `aarch64 ` when only some of the servers count for the instance, else nothing. */
  const which = (i: DemandInstance) => (eligible(i).length < usable.length ? `${archText(i.architectures)} ` : "");
  const reasons: string[] = [];
  const notes: string[] = [];
  for (const i of demand.instances) {
    const maxThreads = Math.max(...eligible(i).map((s) => s.cpuThreads!));
    if (i.cpu > maxThreads) reasons.push(`${i.name} asks for ${i.cpu} vCPU; the largest ${which(i)}server has ${maxThreads} threads.`);
  }
  const shared = !!opts.volumePoolShared;
  const freeVolume = (list: readonly FitServer[]) => (shared ? Math.max(0, ...list.map((x) => x.volumeFreeBytes ?? 0)) : list.reduce((s, x) => s + (x.volumeFreeBytes ?? 0), 0));
  let memShort = false;
  let volShort = false;
  for (const g of needs) {
    const on = usable.filter((s) => runsOn(g.architectures, s.architecture));
    if (on.length === usable.length) continue;
    const a = archText(g.architectures);
    notes.push(`Only ${on.length} of ${usable.length} servers ${on.length === 1 ? "runs" : "run"} ${a}, which ${g.who} ${g.need}.`);
    const mem = g.instances.reduce((s, i) => s + i.memoryMiB, 0) * MIB;
    const memOn = on.reduce((s, x) => s + x.memoryFreeBytes!, 0);
    if (mem > memOn) { memShort = true; reasons.push(`Not enough free memory on ${a} servers: ${g.who} ${g.need} ${formatBytes(mem)}, ${formatBytes(memOn)} is free.`); }
    const vol = g.instances.reduce((s, i) => s + i.volumeMiB, 0) * MIB;
    const volOn = freeVolume(on);
    if (vol > 0 && !shared && vol > volOn) { volShort = true; reasons.push(`Not enough volume space on ${a} servers: ${g.who} ${g.need} ${formatBytes(vol)}, ${formatBytes(volOn)} is free.`); }
  }
  // The servers at least one instance can run on.
  const counted = usable.filter((s) => demand.instances.some((i) => runsOn(i.architectures, s.architecture)));
  const memFree = counted.reduce((s, x) => s + x.memoryFreeBytes!, 0);
  if (!memShort && demand.memoryMiB * MIB > memFree) reasons.push(`Not enough free memory: the design asks for ${formatBytes(demand.memoryMiB * MIB)}, ${formatBytes(memFree)} is free.`);
  const volFree = freeVolume(counted);
  if (!volShort && needsVolumes && demand.volumeMiB * MIB > volFree) reasons.push(`Not enough volume space: the design asks for ${formatBytes(demand.volumeMiB * MIB)}, ${formatBytes(volFree)} is free.`);
  const threads = counted.reduce((s, x) => s + x.cpuThreads!, 0);
  if (demand.cpu > threads) notes.push(`The design asks for ${demand.cpu} vCPU on ${plural(threads, "thread")}: CPU time is shared.`);
  if (reasons.length > 0) return { verdict: "does-not-fit", reasons, notes };

  const maxCpu = Math.max(...demand.instances.map((i) => i.cpu));
  const fitsOne = usable.some((s) => demand.instances.every((i) => runsOn(i.architectures, s.architecture)) && maxCpu <= s.cpuThreads! && demand.memoryMiB * MIB <= s.memoryFreeBytes! && (!needsVolumes || demand.volumeMiB * MIB <= (shared ? volFree : (s.volumeFreeBytes ?? 0))));
  if (fitsOne) return { verdict: "one-server", reasons, notes };

  // Instances with the fewest servers to go to first, then the largest, onto the server with the
  // most free memory, preferring servers that hold no other replica of the same module (as
  // Apelora's placement spreads replicas).
  const room = usable.map((s) => ({ s, mem: s.memoryFreeBytes!, vol: s.volumeFreeBytes ?? 0, modules: new Set<string>() }));
  const order = [...demand.instances].sort((a, b) => eligible(a).length - eligible(b).length || b.memoryMiB - a.memoryMiB);
  let sharing = false;
  let sharedVol = volFree;
  for (const i of order) {
    const fits = room.filter((r) => runsOn(i.architectures, r.s.architecture) && i.cpu <= r.s.cpuThreads! && i.memoryMiB * MIB <= r.mem && (!needsVolumes || i.volumeMiB * MIB <= (shared ? sharedVol : r.vol)));
    if (fits.length === 0) {
      return { verdict: "does-not-fit", reasons: [`No single ${which(i)}server has room left for ${i.name} (${formatBytes(i.memoryMiB * MIB)} memory${i.volumeMiB ? `, ${formatBytes(i.volumeMiB * MIB)} volumes` : ""}).`], notes };
    }
    const spread = fits.filter((r) => !r.modules.has(i.module));
    const pick = (spread.length ? spread : fits).reduce((a, b) => (b.mem > a.mem ? b : a));
    if (!spread.length) sharing = true;
    pick.mem -= i.memoryMiB * MIB;
    if (shared) sharedVol -= i.volumeMiB * MIB;
    else pick.vol -= i.volumeMiB * MIB;
    pick.modules.add(i.module);
  }
  if (sharing) notes.push("Some replicas of one module would share a server.");
  return { verdict: "across-servers", reasons, notes };
}
