import { API_VERSION, ASSEMBLY_KIND, LAYOUT_VERSION } from "./constants";
import { DENSITY_SIZE, effectiveSize, minHeightForPorts } from "./geometry";
import { explainConnection } from "./validate";
import { MAX_REPLICAS } from "./schema";
import type { InternetAccess, Readiness, Volume } from "./schema";
import type { ModuleClass, ApplicationAssembly, ModuleInstance, ConfigValue, Connection, Density, Endpoint, Port, PortDirection, PortType } from "./schema";

function dropLinks(a: ApplicationAssembly, pred: (l: NonNullable<ApplicationAssembly["spec"]["links"]>[number]) => boolean): ApplicationAssembly["spec"]["links"] {
  const next = (a.spec.links ?? []).filter((l) => !pred(l));
  return next.length ? next : undefined;
}

/** Lowercase letters and digits from the platform's cryptographic generator (identifiers, not secrets). */
export function randomUid(length = 8): string {
  const bytes = new Uint8Array(length);
  globalThis.crypto.getRandomValues(bytes);
  return Array.from(bytes, (b) => "0123456789abcdefghijklmnopqrstuvwxyz"[b % 36]).join("");
}

/** Removes leading and trailing hyphens (a loop, so long inputs cannot make it backtrack). */
export function trimHyphens(s: string): string {
  let start = 0;
  let end = s.length;
  while (start < end && s[start] === "-") start++;
  while (end > start && s[end - 1] === "-") end--;
  return s.slice(start, end);
}

export function slug(input: string): string {
  const s = trimHyphens(input.toLowerCase().replace(/[^a-z0-9]+/g, "-"));
  return /^[a-z]/.test(s) ? s.slice(0, 40) : `x-${s}`.slice(0, 40);
}

export function uniqueId(base: string, taken: ReadonlySet<string>): string {
  let n = 1;
  let id = `${base}-${String(n).padStart(2, "0")}`;
  while (taken.has(id)) id = `${base}-${String(++n).padStart(2, "0")}`;
  return id;
}

export function createEmptyAssembly(name = "untitled-assembly"): ApplicationAssembly {
  return {
    apiVersion: API_VERSION,
    kind: ASSEMBLY_KIND,
    metadata: { name, uid: `assembly-${randomUid()}` },
    spec: { modules: [], connections: [] },
    editor: { layoutVersion: LAYOUT_VERSION, density: "compact", nodes: [] },
  };
}

export function createInstance(cls: ModuleClass, assembly: ApplicationAssembly): ModuleInstance {
  const taken = new Set(assembly.spec.modules.map((a) => a.id));
  const id = uniqueId(cls.id, taken);
  return {
    id,
    name: id,
    classRef: { name: cls.id, version: cls.version },
    resources: { ...cls.resources },
    ports: cls.ports.map((p) => ({ ...p })),
  };
}

export function addModule(a: ApplicationAssembly, cls: ModuleClass, pos: { x: number; y: number }): { assembly: ApplicationAssembly; id: string } {
  const inst = createInstance(cls, a);
  const size = effectiveSize({ ...DENSITY_SIZE[a.editor.density], custom: false }, inst.ports, a.editor.density);
  return {
    id: inst.id,
    assembly: {
      ...a,
      spec: { ...a.spec, modules: [...a.spec.modules, inst] },
      editor: { ...a.editor, nodes: [...a.editor.nodes, { id: inst.id, x: Math.round(pos.x), y: Math.round(pos.y), width: size.width, height: size.height, custom: false }] },
    },
  };
}

export function removeModules(a: ApplicationAssembly, ids: readonly string[]): ApplicationAssembly {
  const gone = new Set(ids);
  return {
    ...a,
    spec: {
      ...a.spec,
      modules: a.spec.modules.filter((x) => !gone.has(x.id)),
      connections: a.spec.connections.filter((c) => !gone.has(c.source.moduleId) && !gone.has(c.target.moduleId)),
      links: dropLinks(a, (l) => gone.has(l.endpoint.moduleId)),
    },
    editor: { ...a.editor, nodes: a.editor.nodes.filter((n) => !gone.has(n.id)) },
  };
}

export function moveNodes(a: ApplicationAssembly, moves: ReadonlyMap<string, { x: number; y: number }>): ApplicationAssembly {
  return { ...a, editor: { ...a.editor, nodes: a.editor.nodes.map((n) => { const m = moves.get(n.id); return m ? { ...n, x: Math.round(m.x), y: Math.round(m.y) } : n; }) } };
}

export function resizeNode(a: ApplicationAssembly, id: string, size: { width: number; height: number }, pos?: { x: number; y: number }): ApplicationAssembly {
  const inst = a.spec.modules.find((x) => x.id === id);
  const minH = inst ? minHeightForPorts(inst.ports) : 96;
  return {
    ...a,
    editor: {
      ...a.editor,
      nodes: a.editor.nodes.map((n) =>
        n.id === id ? { ...n, x: pos ? Math.round(pos.x) : n.x, y: pos ? Math.round(pos.y) : n.y, width: Math.max(128, Math.round(size.width)), height: Math.max(minH, Math.round(size.height)), custom: true } : n,
      ),
    },
  };
}

export function resetNodeSize(a: ApplicationAssembly, id: string): ApplicationAssembly {
  return { ...a, editor: { ...a.editor, nodes: a.editor.nodes.map((n) => (n.id === id ? { ...n, custom: false } : n)) } };
}

export function setDensity(a: ApplicationAssembly, density: Density): ApplicationAssembly {
  const from = DENSITY_SIZE[a.editor.density];
  const size = DENSITY_SIZE[density];
  const fx = size.width / from.width;
  const fy = size.height / from.height;
  return {
    ...a,
    editor: {
      ...a.editor,
      density,
      shapes: a.editor.shapes?.map((sh) => ({ ...sh, x: Math.round(sh.x * fx), y: Math.round(sh.y * fy), width: Math.round(sh.width * fx), height: Math.round(sh.height * fy) })),
      // Positions scale with the preset so spacing between nodes is preserved. Nodes without a manual
      // size follow the preset; manually resized nodes keep their size.
      nodes: a.editor.nodes.map((n) => ({
        ...n,
        x: Math.round(n.x * fx),
        y: Math.round(n.y * fy),
        ...(n.custom ? {} : { width: size.width, height: size.height }),
      })),
    },
  };
}

function updateModule(a: ApplicationAssembly, id: string, f: (x: ModuleInstance) => ModuleInstance): ApplicationAssembly {
  return { ...a, spec: { ...a.spec, modules: a.spec.modules.map((x) => (x.id === id ? f(x) : x)) } };
}

export function renameModule(a: ApplicationAssembly, id: string, name: string): ApplicationAssembly {
  return updateModule(a, id, (x) => ({ ...x, name: name.trim().slice(0, 48) || x.name }));
}

export function setResources(a: ApplicationAssembly, id: string, r: Partial<ModuleInstance["resources"]>): ApplicationAssembly {
  return updateModule(a, id, (x) => ({ ...x, resources: { ...x.resources, ...r } }));
}

/** Sets what a module may reach outside the application (`none` is stored as absent). */
export function setInternet(a: ApplicationAssembly, id: string, level: InternetAccess): ApplicationAssembly {
  return updateModule(a, id, ({ internet: _old, ...x }) => (level === "none" ? x : { ...x, internet: level }));
}

/** Sets a module's volumes; `undefined` goes back to its class's. */
export function setVolumes(a: ApplicationAssembly, id: string, volumes: Volume[] | undefined): ApplicationAssembly {
  return updateModule(a, id, ({ volumes: _old, ...x }) => (volumes ? { ...x, volumes } : x));
}

/** Sets a module's application-level readiness check; `undefined` goes back to its class's. */
export function setReadiness(a: ApplicationAssembly, id: string, readiness: Readiness | undefined): ApplicationAssembly {
  return updateModule(a, id, ({ readiness: _old, ...x }) => (readiness ? { ...x, readiness } : x));
}

/** Turns live migration on or off for a (VM) module; off is stored as absent. */
export function setLiveMigration(a: ApplicationAssembly, id: string, on: boolean): ApplicationAssembly {
  return updateModule(a, id, ({ liveMigration: _old, ...x }) => (on ? { ...x, liveMigration: true } : x));
}

/** Sets how many instances a module runs (1–9; 1 is stored as absent). */
export function setReplicas(a: ApplicationAssembly, id: string, n: number): ApplicationAssembly {
  const replicas = Math.min(MAX_REPLICAS, Math.max(1, Math.round(n)));
  return updateModule(a, id, ({ replicas: _old, ...x }) => (replicas === 1 ? x : { ...x, replicas }));
}

function growToFit(a: ApplicationAssembly, id: string): ApplicationAssembly {
  const inst = a.spec.modules.find((x) => x.id === id);
  if (!inst) return a;
  const minH = minHeightForPorts(inst.ports);
  return { ...a, editor: { ...a.editor, nodes: a.editor.nodes.map((n) => (n.id === id && n.height < minH ? { ...n, height: minH } : n)) } };
}

export function addPort(a: ApplicationAssembly, moduleId: string, direction: PortDirection, type: PortType = "tcp"): { assembly: ApplicationAssembly; portId: string } {
  const inst = a.spec.modules.find((x) => x.id === moduleId);
  const taken = new Set(inst?.ports.map((p) => p.id));
  const base = direction === "input" ? "in" : "out";
  let n = 1;
  while (taken.has(`${base}-${n}`)) n++;
  const portId = `${base}-${n}`;
  const port: Port = { id: portId, name: `${direction === "input" ? "Input" : "Output"} ${n}`, direction, type, optional: true, multiplicity: "many" };
  return { portId, assembly: growToFit(updateModule(a, moduleId, (x) => ({ ...x, ports: [...x.ports, port] })), moduleId) };
}

export function updatePort(a: ApplicationAssembly, moduleId: string, portId: string, patch: Partial<Pick<Port, "name" | "type" | "optional" | "multiplicity" | "number">>): ApplicationAssembly {
  return updateModule(a, moduleId, (x) => ({ ...x, ports: x.ports.map((p) => (p.id === portId ? { ...p, ...patch, name: (patch.name ?? p.name).slice(0, 48) || p.name } : p)) }));
}

/** Removes a port and every connection attached to it. */
export function removePort(a: ApplicationAssembly, moduleId: string, portId: string): ApplicationAssembly {
  const next = updateModule(a, moduleId, (x) => ({ ...x, ports: x.ports.filter((p) => p.id !== portId) }));
  return {
    ...next,
    spec: { ...next.spec, links: dropLinks(next, (l) => l.endpoint.moduleId === moduleId && l.endpoint.portId === portId), connections: next.spec.connections.filter((c) => !((c.source.moduleId === moduleId && c.source.portId === portId) || (c.target.moduleId === moduleId && c.target.portId === portId))) },
  };
}

/** Reorders ports within one side; connections follow because they reference stable port ids. */
export function movePort(a: ApplicationAssembly, moduleId: string, portId: string, delta: -1 | 1): ApplicationAssembly {
  return updateModule(a, moduleId, (x) => {
    const p = x.ports.find((q) => q.id === portId);
    if (!p) return x;
    const side = x.ports.filter((q) => q.direction === p.direction);
    const i = side.findIndex((q) => q.id === portId);
    const j = i + delta;
    if (j < 0 || j >= side.length) return x;
    const reordered = [...side];
    [reordered[i], reordered[j]] = [reordered[j]!, reordered[i]!];
    let k = 0;
    return { ...x, ports: x.ports.map((q) => (q.direction === p.direction ? reordered[k++]! : q)) };
  });
}

export function connect(a: ApplicationAssembly, source: Endpoint, target: Endpoint): { assembly: ApplicationAssembly } | { error: { code: string; message: string; hint?: string } } {
  const error = explainConnection(a, source, target);
  if (error) return { error };
  const taken = new Set(a.spec.connections.map((c) => c.id));
  let n = a.spec.connections.length + 1;
  while (taken.has(`conn-${String(n).padStart(2, "0")}`)) n++;
  const conn: Connection = { id: `conn-${String(n).padStart(2, "0")}`, source, target };
  return { assembly: { ...a, spec: { ...a.spec, connections: [...a.spec.connections, conn] } } };
}

export function disconnect(a: ApplicationAssembly, ids: readonly string[]): ApplicationAssembly {
  const gone = new Set(ids);
  return { ...a, spec: { ...a.spec, connections: a.spec.connections.filter((c) => !gone.has(c.id)) } };
}

/**
 * Nudges a desired position diagonally until the new node would not overlap an existing one.
 * Used for click-to-add; drag-and-drop always lands exactly where the user dropped.
 */
export function findFreeSpot(a: ApplicationAssembly, pos: { x: number; y: number }, size: { width: number; height: number }, gap = 16): { x: number; y: number } {
  const hits = (x: number, y: number) =>
    a.editor.nodes.some((n) => x < n.x + n.width + gap && x + size.width + gap > n.x && y < n.y + n.height + gap && y + size.height + gap > n.y);
  // Beside what is there, in rows and columns, nearest first: tiles added one after another stay
  // next to each other and in view, with room for a cable between them.
  const [dx, dy] = [size.width + 72, size.height + 40];
  const spots: { x: number; y: number }[] = [];
  for (let r = -8; r <= 8; r++) for (let c = -8; c <= 8; c++) spots.push({ x: pos.x + c * dx, y: pos.y + r * dy });
  const far = (s: { x: number; y: number }) => Math.hypot(s.x - pos.x, s.y - pos.y);
  // Of two as near, the one to the right or below: designs are read that way.
  spots.sort((p, q) => far(p) - far(q) || q.x - p.x || q.y - p.y);
  return spots.find((s) => !hits(s.x, s.y)) ?? pos;
}

/** Moves one end (or both) of an existing connection to different ports, keeping its id. */
export function reconnect(a: ApplicationAssembly, connectionId: string, source: Endpoint, target: Endpoint): { assembly: ApplicationAssembly } | { error: { code: string; message: string; hint?: string } } {
  if (!a.spec.connections.some((c) => c.id === connectionId)) return { error: { code: "connection-missing", message: "That connection no longer exists." } };
  const error = explainConnection(a, source, target, connectionId);
  if (error) return { error };
  return { assembly: { ...a, spec: { ...a.spec, connections: a.spec.connections.map((c) => (c.id === connectionId ? { ...c, source, target } : c)) } } };
}

/** Removes every cable attached to one port. */
export function disconnectPort(a: ApplicationAssembly, moduleId: string, portId: string): ApplicationAssembly {
  return { ...a, spec: { ...a.spec, links: dropLinks(a, (l) => l.endpoint.moduleId === moduleId && l.endpoint.portId === portId), connections: a.spec.connections.filter((c) => !((c.source.moduleId === moduleId && c.source.portId === portId) || (c.target.moduleId === moduleId && c.target.portId === portId))) } };
}

/** Removes every cable attached to a module. */
export function disconnectModule(a: ApplicationAssembly, moduleId: string): ApplicationAssembly {
  return { ...a, spec: { ...a.spec, links: dropLinks(a, (l) => l.endpoint.moduleId === moduleId), connections: a.spec.connections.filter((c) => c.source.moduleId !== moduleId && c.target.moduleId !== moduleId) } };
}

/** A copyable slice of an assembly: modules, their layout and the cables between them. */
export interface Subset {
  modules: ModuleInstance[];
  nodes: ApplicationAssembly["editor"]["nodes"];
  connections: Connection[];
}

export function extractSubset(a: ApplicationAssembly, ids: readonly string[]): Subset {
  const keep = new Set(ids);
  return {
    modules: a.spec.modules.filter((x) => keep.has(x.id)),
    nodes: a.editor.nodes.filter((n) => keep.has(n.id)),
    connections: a.spec.connections.filter((c) => keep.has(c.source.moduleId) && keep.has(c.target.moduleId)),
  };
}

/** Inserts a copied subset with fresh ids, offset by `delta`. Only cables between the copied modules are kept. */
export function insertSubset(a: ApplicationAssembly, s: Subset, delta: { x: number; y: number }): { assembly: ApplicationAssembly; ids: string[] } {
  const taken = new Set(a.spec.modules.map((x) => x.id));
  const idMap = new Map<string, string>();
  for (const x of s.modules) {
    const id = uniqueId(x.classRef.name, taken);
    taken.add(id);
    idMap.set(x.id, id);
  }
  const connTaken = new Set(a.spec.connections.map((c) => c.id));
  let n = a.spec.connections.length;
  const conns: Connection[] = s.connections.map((c) => {
    let id: string;
    do id = `conn-${String(++n).padStart(2, "0")}`; while (connTaken.has(id));
    connTaken.add(id);
    return { id, source: { ...c.source, moduleId: idMap.get(c.source.moduleId)! }, target: { ...c.target, moduleId: idMap.get(c.target.moduleId)! } };
  });
  return {
    ids: [...idMap.values()],
    assembly: {
      ...a,
      spec: {
        ...a.spec,
        modules: [...a.spec.modules, ...s.modules.map((x) => ({ ...x, id: idMap.get(x.id)!, name: idMap.get(x.id)!, ports: x.ports.map((p) => ({ ...p })), resources: { ...x.resources } }))],
        connections: [...a.spec.connections, ...conns],
      },
      editor: { ...a.editor, nodes: [...a.editor.nodes, ...s.nodes.map((nd) => ({ ...nd, id: idMap.get(nd.id)!, x: Math.round(nd.x + delta.x), y: Math.round(nd.y + delta.y) }))] },
    },
  };
}

export type AlignMode = "left" | "right" | "top" | "bottom" | "center-x" | "center-y";

export function alignNodes(a: ApplicationAssembly, ids: readonly string[], mode: AlignMode): ApplicationAssembly {
  const sel = a.editor.nodes.filter((n) => ids.includes(n.id));
  if (sel.length < 2) return a;
  const minX = Math.min(...sel.map((n) => n.x));
  const maxR = Math.max(...sel.map((n) => n.x + n.width));
  const minY = Math.min(...sel.map((n) => n.y));
  const maxB = Math.max(...sel.map((n) => n.y + n.height));
  return {
    ...a,
    editor: {
      ...a.editor,
      nodes: a.editor.nodes.map((n) => {
        if (!ids.includes(n.id)) return n;
        switch (mode) {
          case "left": return { ...n, x: minX };
          case "right": return { ...n, x: maxR - n.width };
          case "top": return { ...n, y: minY };
          case "bottom": return { ...n, y: maxB - n.height };
          case "center-x": return { ...n, x: Math.round((minX + maxR) / 2 - n.width / 2) };
          case "center-y": return { ...n, y: Math.round((minY + maxB) / 2 - n.height / 2) };
        }
      }),
    },
  };
}

/** Sets one configuration override; `undefined` removes it so the class default applies again. */
export function setConfig(a: ApplicationAssembly, moduleId: string, key: string, value: ConfigValue | undefined): ApplicationAssembly {
  return updateModule(a, moduleId, (x) => {
    const next = { ...(x.config ?? {}) };
    if (value === undefined) delete next[key];
    else next[key] = value;
    const { config: _old, ...rest } = x;
    void _old;
    return Object.keys(next).length ? { ...rest, config: next } : rest;
  });
}

export function resetConfig(a: ApplicationAssembly, moduleId: string): ApplicationAssembly {
  return updateModule(a, moduleId, (x) => { const { config: _old, ...rest } = x; void _old; return rest; });
}

/**
 * Brings older assemblies up to date: any module whose class defines a `net` interface but whose instance
 * lacks it gets one. Returns the same object when nothing changed.
 */
export function ensureNics(a: ApplicationAssembly, lookup: (name: string, version: string) => ModuleClass | undefined): ApplicationAssembly {
  let changed = false;
  const modules = a.spec.modules.map((x) => {
    if (x.ports.some((p) => p.id === "net")) return x;
    const nic = lookup(x.classRef.name, x.classRef.version)?.ports.find((p) => p.id === "net");
    if (!nic) return x;
    changed = true;
    return { ...x, ports: [...x.ports, { ...nic }] };
  });
  if (!changed) return a;
  return growAll({ ...a, spec: { ...a.spec, modules } });
}

function growAll(a: ApplicationAssembly): ApplicationAssembly {
  return { ...a, editor: { ...a.editor, nodes: a.editor.nodes.map((n) => { const inst = a.spec.modules.find((x) => x.id === n.id); const min = inst ? minHeightForPorts(inst.ports) : 0; return n.height < min ? { ...n, height: min } : n; }) } };
}
