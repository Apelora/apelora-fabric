import { create } from "zustand";
import { allClasses, lookupClass, setCustomClasses } from "@apelora/module-catalog";
import { ModuleClassSchema, SUBCATEGORIES, copyVersion, effectiveValue, isDesignCopy, migrateLegacyKeys, reconcileClasses, slug, validateProperty, type ApplicationAssembly, type ModuleClass, type ConfigValue, type Port, type Property, type Volume } from "@apelora/assembly-model";

import { emptyImage, imageDraftOf, runtimeErrors, runtimeFromDraft, type DraftImage, type PinnedImage } from "./imageDraft";

const KEY = "apelora.studio.catalog.v1";

export interface DraftPort { /** Of a port the module had already: cables and start scripts name it, so a new name does not change it. */ id?: string; key: string; /** The network interface every module has; cannot be removed or retyped. */ locked?: boolean; name: string; direction: Port["direction"]; type: Port["type"]; optional: boolean; multiplicity: Port["multiplicity"]; description: string; /** The number the program listens on, as typed; empty means the usual one of the type. */ number: string }
export interface DraftProp { key: string; /** Stable id kept when editing, so saved configuration values keep matching. */ id?: string; label: string; type: Property["type"]; default: string; required: boolean; group: string; description: string; options: string; min: string; max: string; supply?: Property["supply"] }

export interface Draft {
  /** Set when editing an existing custom class. */
  editingId?: string;
  /** The definition being edited, so the open design's modules can follow the change. */
  was?: ModuleClass;
  /** What a catalog module runs, kept as it is in a copy of it; `null` when `image` says what runs. */
  kept: Pick<ModuleClass, "runtime" | "metrics" | "architectures"> | null;
  /** What the module runs: an image of one's own, or nothing. */
  image: DraftImage;
  role?: ModuleClass["role"];
  name: string;
  category: ModuleClass["category"];
  /** Where it sits inside its category in the catalog menu; none for Custom. */
  subcategory?: string;
  summary: string;
  icon: string;
  cpu: number;
  memoryMiB: number;
  ports: DraftPort[];
  properties: DraftProp[];
}

function load(): ModuleClass[] {
  try {
    const raw = JSON.parse(localStorage.getItem(KEY) ?? "[]") as unknown;
    if (!Array.isArray(raw)) return [];
    return raw.flatMap((c) => { const r = ModuleClassSchema.safeParse(migrateLegacyKeys(c)); return r.success ? [{ ...r.data, custom: true }] : []; });
  } catch { return []; }
}
const persist = (list: ModuleClass[]) => { try { localStorage.setItem(KEY, JSON.stringify(list)); } catch { /* storage unavailable */ } };

interface CatalogState {
  classes: ModuleClass[];
  draft: Draft | null;
  openDesigner: (d: Draft) => void;
  closeDesigner: () => void;
  save: (c: ModuleClass) => void;
  remove: (id: string) => void;
  /** Registers classes embedded in an imported file that this browser does not know yet. Returns how many were added. */
  addMissing: (list: readonly ModuleClass[]) => number;
  /** Binds a design to the classes embedded in it: unknown ones are added, and one that differs from this browser's stays the design's own (ADR 0034). */
  bind: (a: ApplicationAssembly) => { assembly: ApplicationAssembly; added: number };
}

const initial = load();
setCustomClasses(initial);

export const useCustomCatalog = create<CatalogState>()((set, get) => ({
  classes: initial,
  draft: null,
  openDesigner: (draft) => set({ draft }),
  closeDesigner: () => set({ draft: null }),
  save: (c) => {
    // In its place: the first definition of a name is the one the catalog lists.
    const [now, saved] = [get().classes, { ...c, custom: true }];
    const there = now.some((x) => x.id === c.id && x.version === c.version);
    const next = there ? now.map((x) => (x.id === c.id && x.version === c.version ? saved : x)) : [...now, saved];
    setCustomClasses(next); persist(next); set({ classes: next });
  },
  remove: (id) => { const next = get().classes.filter((x) => x.id !== id); setCustomClasses(next); persist(next); set({ classes: next }); },
  addMissing: (list) => {
    const fresh = list.filter((c) => !lookupClass(c.id, c.version));
    if (!fresh.length) return 0;
    const next = [...get().classes, ...fresh.map((c) => ({ ...c, custom: true }))];
    setCustomClasses(next); persist(next); set({ classes: next });
    return fresh.length;
  },
  bind: (a) => {
    const r = reconcileClasses(a, lookupClass, listed);
    return { assembly: r.assembly, added: get().addMissing(r.add) };
  },
}));

/** The definition the catalog lists under a name. */
const listed = (id: string) => allClasses().find((c) => c.id === id);

export const GENERIC_NAME_HINT = "e.g. cache-node";

let keySeq = 1;
export const newPortKey = () => `p${keySeq++}`;
export const newPropKey = () => `c${keySeq++}`;

export function emptyProp(): DraftProp {
  return { key: newPropKey(), label: "", type: "string", default: "", required: false, group: "", description: "", options: "", min: "", max: "" };
}

function toDraftProps(list: readonly Property[] | undefined, config?: Readonly<Record<string, ConfigValue>>): DraftProp[] {
  return (list ?? []).map((p) => ({
    key: newPropKey(), id: p.id, label: p.label, type: p.type, default: String(effectiveValue(p, config) ?? ""), required: p.required,
    group: p.group ?? "", description: p.description ?? "", options: (p.options ?? []).join(", "), min: p.min === undefined ? "" : String(p.min), max: p.max === undefined ? "" : String(p.max), ...(p.supply ? { supply: p.supply } : {}),
  }));
}

const NIC_DESCRIPTION = "Network interface (NIC). Plug into a network or a network module; unplugged, it joins the default network.";
export const nicDraft = (): DraftPort => ({ key: newPortKey(), locked: true, name: "net", direction: "input", type: "network", optional: true, multiplicity: "one", description: NIC_DESCRIPTION, number: "" });

const toDraftPorts = (list: readonly Port[]): DraftPort[] => list.map((p) => ({
  key: newPortKey(), id: p.id, ...(p.id === "net" && p.direction === "input" ? { locked: true } : {}), name: p.name, direction: p.direction, type: p.type,
  optional: p.optional, multiplicity: p.multiplicity, description: p.description ?? "", number: p.number === undefined ? "" : String(p.number),
}));

/** What the module of a class runs, for the designer: its own image, or what a catalog class runs. */
function runsOf(c: ModuleClass | undefined, properties: readonly DraftProp[]): Pick<Draft, "kept" | "image"> {
  if (!c?.runtime) return { kept: null, image: emptyImage() };
  const image = imageDraftOf(c, (id) => properties.find((p) => p.id === id)?.key);
  return image ? { kept: null, image } : { kept: { runtime: c.runtime, ...(c.metrics ? { metrics: c.metrics } : {}), architectures: c.architectures }, image: emptyImage() };
}

export function emptyDraft(): Draft {
  return {
    name: "", category: "Custom", summary: "", icon: "generic-box", cpu: 1, memoryMiB: 512,
    ports: [
      { key: newPortKey(), name: "in", direction: "input", type: "tcp", optional: false, multiplicity: "many", description: "", number: "" },
      { key: newPortKey(), name: "out", direction: "output", type: "tcp", optional: true, multiplicity: "many", description: "", number: "" },
      nicDraft(),
    ],
    properties: [], kept: null, image: emptyImage(),
  };
}

export function draftFromClass(c: ModuleClass, editing: boolean): Draft {
  const properties = toDraftProps(c.properties);
  return {
    ...(editing ? { editingId: c.id, was: c } : {}),
    name: editing ? c.displayName : `${c.displayName} (custom)`,
    category: editing ? c.category : "Custom",
    ...(editing && c.subcategory ? { subcategory: c.subcategory } : {}),
    summary: c.summary,
    icon: c.iconAssetPath,
    cpu: c.resources.cpu,
    memoryMiB: c.resources.memoryMiB,
    ports: toDraftPorts(c.ports),
    properties,
    ...runsOf(c, properties),
    ...(c.role ? { role: c.role } : {}),
  };
}

/** A draft from a module as it stands in a design: its ports, settings and size, and what its class runs. */
export function draftFromPorts(name: string, ports: readonly Port[], res: { cpu: number; memoryMiB: number }, icon: string, cls?: ModuleClass, config?: Readonly<Record<string, ConfigValue>>, volumes?: Volume[]): Draft {
  const properties = toDraftProps(cls?.properties, config);
  const runs = cls?.runtime && volumes ? { ...cls, runtime: { ...cls.runtime, volumes } } : cls;
  return {
    name: `${name}-class`, category: "Custom", summary: "", icon, cpu: res.cpu, memoryMiB: res.memoryMiB,
    ports: toDraftPorts(ports),
    properties,
    ...runsOf(runs, properties),
    ...(cls?.role ? { role: cls.role } : {}),
  };
}

/** Whether a port is one a program listens on, so a number means something: an input, or metrics that are read. */
export const hasNumber = (p: Pick<Port, "direction" | "type">): boolean => (p.type === "metrics" ? p.direction === "output" : p.direction === "input" && p.type !== "network");

/** An edited class keeps its version. A design's copy stays the design's own when the catalog lists another definition, which is not touched. */
function versionAfter({ was }: Pick<Draft, "was">, cls: ModuleClass): string {
  if (!was) return cls.version;
  if (!isDesignCopy(was)) return was.version;
  const own = listed(was.id);
  return own && !isDesignCopy(own) ? copyVersion(cls, (v) => lookupClass(cls.id, v)) : cls.version;
}

/** The class with another build of its image, and everything else as it was. */
export function withBuild(cls: ModuleClass, { image, architectures }: PinnedImage): ModuleClass {
  if (cls.runtime?.kind !== "incus-oci-container") return cls;
  const next = { ...cls, architectures, runtime: { ...cls.runtime, image } };
  return { ...next, version: versionAfter({ was: cls }, next) };
}

/** Builds and validates a class from a draft. A new port's id comes from its name; one the module had keeps its own. */
export function classFromDraft(d: Draft): { ok: true; cls: ModuleClass } | { ok: false; errors: string[] } {
  const errors: string[] = [];
  const name = d.name.trim();
  if (!name) errors.push("Give the module a name.");
  const names = new Set<string>();
  const ids = new Set(d.ports.flatMap((p) => p.id ?? []));
  const ports: Port[] = d.ports.map((p) => {
    const n = p.name.trim();
    if (!n) errors.push("Every port needs a name.");
    if (names.has(`${p.direction}:${n.toLowerCase()}`)) errors.push(`Two ${p.direction} ports are both called "${n}".`);
    names.add(`${p.direction}:${n.toLowerCase()}`);
    let id = p.id ?? slug(n || "port");
    let i = 2;
    while (!p.id && ids.has(id)) id = `${slug(n || "port")}-${i++}`;
    ids.add(id);
    const typed = p.number.trim();
    const number = typed === "" ? undefined : Number(typed);
    if (number !== undefined && (!Number.isInteger(number) || number < 1 || number > 65535)) errors.push(`Port "${n || "port"}": the number must be between 1 and 65535.`);
    return { id, name: n || "port", direction: p.direction, type: p.type, optional: p.optional, multiplicity: p.multiplicity, ...(number !== undefined && hasNumber(p) ? { number } : {}), ...(p.description.trim() ? { description: p.description.trim().slice(0, 160) } : {}) };
  });
  if (!ports.some((p) => p.id === "net")) ports.push({ id: "net", name: "net", direction: "input", type: "network", optional: true, multiplicity: "one", description: NIC_DESCRIPTION });
  if (ports.length > 24) errors.push("At most 24 ports are supported.");
  const propIds = new Set<string>();
  const properties: Property[] = d.properties.map((p) => {
    const label = p.label.trim();
    if (!label) errors.push("Every configuration field needs a label.");
    const base = p.id ?? slug(label || "field");
    let id = base;
    let i = 2;
    while (propIds.has(id)) id = `${base}-${i++}`;
    propIds.add(id);
    const options = p.type === "enum" ? p.options.split(",").map((o) => o.trim()).filter(Boolean) : undefined;
    if (p.type === "enum" && (!options || options.length < 2)) errors.push(`"${label || "field"}": list at least two options, separated by commas.`);
    const num = (v: string) => (v.trim() === "" ? undefined : Number(v));
    const min = p.type === "int" ? num(p.min) : undefined;
    const max = p.type === "int" ? num(p.max) : undefined;
    if ((min !== undefined && !Number.isFinite(min)) || (max !== undefined && !Number.isFinite(max))) errors.push(`"${label || "field"}": min and max must be numbers.`);
    if (min !== undefined && max !== undefined && min > max) errors.push(`"${label || "field"}": min is greater than max.`);
    let def: ConfigValue | undefined;
    const raw = p.default.trim();
    if (raw !== "") def = p.type === "int" ? Number(raw) : p.type === "bool" ? raw === "true" : raw;
    const built: Property = { id, label: label || "field", type: p.type, required: p.required, ...(def !== undefined ? { default: def } : {}), ...(p.group.trim() ? { group: p.group.trim().slice(0, 32) } : {}), ...(p.description.trim() ? { description: p.description.trim().slice(0, 160) } : {}), ...(options ? { options } : {}), ...(min !== undefined && Number.isFinite(min) ? { min } : {}), ...(max !== undefined && Number.isFinite(max) ? { max } : {}), ...(p.supply ? { supply: p.supply } : {}) };
    if (def !== undefined || p.required) { const bad = validateProperty(built, def); if (bad && label) errors.push(`"${label}" default: ${bad.message}`); }
    return built;
  });
  let runs: Partial<ModuleClass> = {};
  if (d.kept) {
    runs = d.kept;
    // Without its field, the module lists no packages.
    const rt = d.kept.runtime;
    if (rt && rt.kind !== "incus-oci-container" && rt.packages !== undefined && !properties.some((p) => p.id === rt.packages && p.type === "string")) runs = { ...d.kept, runtime: { ...rt, packages: undefined } };
  }
  else if (d.image.image.trim()) {
    // A secret the program reads is asked for at the deployment, where a value can be generated.
    properties.forEach((p, i) => { if (p.type === "secret") properties[i] = { ...p, supply: "deploy", default: p.default ?? p.id }; });
    const r = runtimeFromDraft(d.image, d.properties.map((p, i) => ({ key: p.key, prop: properties[i]! })));
    if (r.ok) runs = { runtime: r.runtime, architectures: r.architectures };
    else errors.push(...r.errors);
  }
  if (!(d.cpu >= 1)) errors.push("vCPU must be at least 1.");
  if (!(d.memoryMiB >= 64)) errors.push("Memory must be at least 64 MiB.");
  if (errors.length) return { ok: false, errors };

  let id = d.editingId ?? `custom-${slug(name)}`;
  if (!d.editingId) { let i = 2; const base = id; while (allClasses().some((c) => c.id === id)) id = `${base}-${i++}`; }
  const r = ModuleClassSchema.safeParse({
    id, version: "1.0.0", displayName: name.slice(0, 48), category: d.category, ...(d.subcategory && SUBCATEGORIES[d.category].includes(d.subcategory) ? { subcategory: d.subcategory } : {}), summary: d.summary.trim().slice(0, 200), iconAssetPath: d.icon,
    runtimeImage: { ref: null }, architectures: ["x86_64", "aarch64"], ...runs, ...(d.role ? { role: d.role } : {}), ports, resources: { cpu: d.cpu, memoryMiB: d.memoryMiB }, ...(properties.length ? { properties } : {}), custom: true,
  });
  const wrong = r.success ? runtimeErrors(r.data) : [];
  if (wrong.length) return { ok: false, errors: wrong };
  return r.success ? { ok: true, cls: { ...r.data, version: versionAfter(d, r.data) } } : { ok: false, errors: r.error.issues.slice(0, 5).map((i) => `${i.path.join(".")}: ${i.message}`) };
}
