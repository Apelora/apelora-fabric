import { minHeightForPorts } from "./geometry";
import type { ApplicationAssembly, ModuleClass, ModuleInstance, Port } from "./schema";
import type { ClassLookup } from "./validate";

/**
 * Which definition of a custom class a design uses (ADR 0034). A class lives in the browser that
 * made it and is embedded in every design that uses it. When both have one under the same name and
 * version but with other contents, the design keeps its own, under a version made from its contents:
 * opening a design never changes what it deploys.
 */
const CONTENT_VERSION = /-c[0-9a-f]{8}(?:\.\d+)?$/;

/** Whether a class is a design's own copy, kept beside the browser's current definition. */
export const isDesignCopy = (cls: Pick<ModuleClass, "version">): boolean => CONTENT_VERSION.test(cls.version);

function stable(value: unknown): unknown {
  if (Array.isArray(value)) return value.map(stable);
  if (!value || typeof value !== "object") return value;
  return Object.fromEntries(Object.entries(value as Record<string, unknown>).filter(([, v]) => v !== undefined).sort(([x], [y]) => (x < y ? -1 : x > y ? 1 : 0)).map(([k, v]) => [k, stable(v)]));
}

/** What a class says, apart from its version and from where it is kept. */
const contentOf = ({ version: _version, custom: _custom, ...rest }: ModuleClass): string => JSON.stringify(stable(rest));

/** A short, stable mark of a text (FNV-1a). Not a proof of anything: equal marks are compared in full. */
function mark(text: string): string {
  let h = 0x811c9dc5;
  for (let i = 0; i < text.length; i++) h = Math.imul(h ^ text.charCodeAt(i), 0x01000193) >>> 0;
  return h.toString(16).padStart(8, "0");
}

const same = (a: unknown, b: unknown): boolean => JSON.stringify(stable(a)) === JSON.stringify(stable(b));
const keyOf = (r: { name: string; version: string }) => `${r.name}@${r.version}`;

/** The version of a design's own copy of a class, made from its contents. `taken` finds what a version already names. */
export function copyVersion(cls: ModuleClass, taken: (version: string) => ModuleClass | undefined): string {
  const base = `${cls.version.replace(CONTENT_VERSION, "")}-c${mark(contentOf(cls))}`;
  let v = base;
  for (let i = 2, t = taken(v); t && contentOf(t) !== contentOf(cls); t = taken(v)) v = `${base}.${i++}`;
  return v;
}

/**
 * Binds a design to the classes embedded in it. Returns the design, with the references of classes
 * that differ from the known ones moved to a version of their own, and the classes to add to the
 * catalog. A built-in class is never replaced or copied. `current` is the class the catalog lists
 * under a name: a design never brings another one beside it, whatever version it claims.
 */
export function reconcileClasses(a: ApplicationAssembly, known: ClassLookup, current: (name: string) => ModuleClass | undefined = () => undefined): { assembly: ApplicationAssembly; add: ModuleClass[] } {
  const embedded = new Map((a.catalog?.classes ?? []).map((c) => [`${c.id}@${c.version}`, c]));
  if (embedded.size === 0) return { assembly: a, add: [] };
  const version = new Map<string, string>();
  const add = new Map<string, ModuleClass>();
  const settled = new Map<string, ModuleClass>();
  const rebind = (list: ModuleInstance[]): ModuleInstance[] =>
    list.map((m) => { const v = version.get(keyOf(m.classRef)); return v && v !== m.classRef.version ? { ...m, classRef: { ...m.classRef, version: v } } : m; });

  const settle = (key: string, cls: ModuleClass, open: ReadonlySet<string>) => {
    if (version.has(key) || open.has(key)) return;
    // A component is compared after the classes it is made of have their versions.
    for (const m of cls.composition?.modules ?? []) { const k = keyOf(m.classRef); const inner = embedded.get(k); if (inner) settle(k, inner, new Set([...open, key])); }
    const own = cls.composition ? { ...cls, composition: { ...cls.composition, modules: rebind(cls.composition.modules) } } : cls;
    const there = known(cls.id, cls.version);
    if (there && (!there.custom || contentOf(there) === contentOf(own))) { version.set(key, cls.version); settled.set(key, own); return; }
    const copy = there || (!isDesignCopy(cls) && current(cls.id));
    // A version the same file claims for something else is taken too.
    const v = copy ? copyVersion(own, (x) => { const k = `${cls.id}@${x}`; return known(cls.id, x) ?? add.get(k) ?? embedded.get(k); }) : cls.version;
    version.set(key, v);
    const kept = { ...own, version: v, custom: true };
    settled.set(key, kept);
    if (!known(cls.id, v)) add.set(`${cls.id}@${v}`, kept);
  };
  for (const [key, cls] of embedded) settle(key, cls, new Set());

  const moved = [...embedded.values()].some((c) => version.get(`${c.id}@${c.version}`) !== c.version);
  if (!moved) return { assembly: a, add: [...add.values()] };
  return { assembly: { ...a, spec: { ...a.spec, modules: rebind(a.spec.modules) }, catalog: { classes: [...settled.values()] } }, add: [...add.values()] };
}

/** One definition per class, for lists: the browser's own rather than a design's copy of it. */
export function currentClasses(list: readonly ModuleClass[]): ModuleClass[] {
  const out = new Map<string, ModuleClass>();
  for (const c of list) { const seen = out.get(c.id); if (!seen || (isDesignCopy(seen) && !isDesignCopy(c))) out.set(c.id, c); }
  return [...out.values()];
}

/** The ports of a module after its class changed: what somebody changed on the module itself stays. */
function portsAfter(mine: readonly Port[], was: readonly Port[], now: readonly Port[]): Port[] {
  const by = (list: readonly Port[], id: string) => list.find((p) => p.id === id);
  const kept = now.flatMap((p) => {
    const [m, w] = [by(mine, p.id), by(was, p.id)];
    if (!m) return w ? [] : [{ ...p }];
    return [w && !same(m, w) ? m : { ...p }];
  });
  // Ports added on the module, and changed ones the class no longer has.
  return [...kept, ...mine.filter((m) => !by(now, m.id) && !same(m, by(was, m.id)))];
}

/**
 * Moves modules of the class `was` to its definition `now`: `only` names the modules, else all of
 * them. Ports, size and settings follow the class where the module had not changed them. A cable to
 * a port that is gone goes with it.
 */
export function adoptClass(a: ApplicationAssembly, was: ModuleClass, now: ModuleClass, only?: readonly string[]): ApplicationAssembly {
  const mine = (m: ModuleInstance) => m.classRef.name === was.id && m.classRef.version === was.version && (!only || only.includes(m.id));
  const gone = new Set<string>();
  const heights = new Map<string, number>();
  const modules = a.spec.modules.map((m) => {
    if (!mine(m)) return m;
    const ports = portsAfter(m.ports, was.ports, now.ports);
    for (const p of m.ports) if (!ports.some((q) => q.id === p.id)) gone.add(`${m.id}/${p.id}`);
    heights.set(m.id, minHeightForPorts(ports));
    const { config, ...rest } = m;
    const left = Object.entries(config ?? {}).filter(([id]) => now.properties?.some((p) => p.id === id));
    return {
      ...rest,
      classRef: { name: now.id, version: now.version },
      ports,
      ...(same(m.resources, was.resources) ? { resources: { ...now.resources } } : {}),
      ...(left.length ? { config: Object.fromEntries(left) } : {}),
    };
  });
  if (heights.size === 0) return a;
  const there = (e: { moduleId: string; portId: string }) => !gone.has(`${e.moduleId}/${e.portId}`);
  return {
    ...a,
    spec: {
      ...a.spec,
      modules,
      connections: a.spec.connections.filter((c) => there(c.source) && there(c.target)),
      ...(a.spec.links ? { links: a.spec.links.filter((l) => there(l.endpoint)) } : {}),
    },
    editor: { ...a.editor, nodes: a.editor.nodes.map((n) => { const h = heights.get(n.id); return h !== undefined && n.height < h ? { ...n, height: h } : n; }) },
  };
}
