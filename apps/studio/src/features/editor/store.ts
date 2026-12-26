import { create } from "zustand";
import { allClasses, lookupClass, sampleCommerceStack } from "@apelora/module-catalog";
import { useCustomCatalog } from "../catalog/customCatalog";
import {
  addModule, addPort, adoptClass, attachNew, connect, setPlatform, tidyLayout, type PlatformId, pruneCableStyles, setCableColor, reconnect, addShape, duplicateShape, moveShapes, orderShape, removeShapes, resizeShape, updateShape, zoneAround, shapeContents, type Shape, type ShapeKind, alignNodes, groupModules, ungroupModule, type ExposeChoice, cableToTag, removeTag, renameTag, tagPort, tagToCable, untagPort, resetConfig, setConfig, type ConfigValue, disconnectModule, disconnectPort, extractSubset, insertSubset, type AlignMode, type Subset, DENSITY_SIZE, findFreeSpot, createEmptyAssembly, disconnect, movePort, moveNodes, removeModules, removePort,
  renameModule, resetNodeSize, resizeNode, setBudget, setDensity, setInternet, setLiveMigration, setReadiness, setReplicas, setResources, setVolumes, updatePort, validateAssembly,
  type ApplicationAssembly, type Density, type Diagnostic, type Endpoint, type InternetAccess, type ModuleClass, type PortDirection, type PortType, type ResourceBudget, type Resources, type Port, type Readiness, type Volume,
} from "@apelora/assembly-model";

export interface Toast { id: number; kind: "info" | "success" | "warning" | "error"; text: string }
interface Selection { nodes: string[]; edges: string[]; shapes?: string[] }

export type MenuTarget =
  | { kind: "node"; id: string }
  | { kind: "sessions"; id: string }
  | { kind: "port"; nodeId: string; portId: string }
  | { kind: "edge"; id: string }
  | { kind: "shape"; id: string }
  | { kind: "pane"; flow: { x: number; y: number } };
export type PropsTarget =
  | { kind: "module"; id: string; tab?: "general" | "config" | "ports" | "issues" }
  | { kind: "cable"; id: string }
  | { kind: "tag"; id: string }
  | { kind: "assembly" }
  | { kind: "shape"; id: string; tab?: "style" | "label" | "layout" };

export type DialogId = "templates" | "snapshots" | "help" | "find" | "compose" | "share";
export interface DragFrom { moduleId: string; portId: string; direction: PortDirection; type: PortType; reconnecting?: string }

export interface MenuState { x: number; y: number; target: MenuTarget; keyboard?: boolean }

const MAX_HISTORY = 100;
let toastSeq = 1;

export interface StudioState {
  assembly: ApplicationAssembly;
  past: ApplicationAssembly[];
  future: ApplicationAssembly[];
  gestureStart: ApplicationAssembly | null;
  selection: Selection;
  toasts: Toast[];
  /** Incremented whenever the viewport should refit (new/import/sample). */
  fitNonce: number;
  showGrid: boolean;
  showLabels: boolean;
  cableStyle: "line" | "cable";
  routing: "curved" | "angled";
  showCategory: boolean;
  snap: boolean;
  importErrors: string[] | null;
  menu: MenuState | null;
  clipboard: Subset | null;
  selectedTag: string | null;
  hoverTag: string | null;
  groupDialog: string[] | null;
  tool: "select" | "pan";
  minimap: boolean;
  dialog: DialogId | null;
  /** The terminal a cable is being dragged from; compatible ports light up while it is set. */
  dragFrom: DragFrom | null;
  /** Alignment guides (flow coordinates) shown while dragging a module. */
  guides: { x: number[]; y: number[] };
  propsWin: PropsTarget | null;
  propsPos: { x: number; y: number } | null;

  addShapeAt: (kind: ShapeKind, center?: { x: number; y: number }, cascade?: boolean) => string;
  wrapInZone: (kind: ShapeKind) => void;
  editShape: (id: string, patch: Partial<Omit<Shape, "id">>) => void;
  /** Sets a cable's colour, or with `null` returns it to its protocol colour. */
  setCableColorAction: (connectionId: string, color: string | null) => void;
  moveShapesTransient: (moves: Map<string, { x: number; y: number }>) => void;
  resizeShapeTransient: (id: string, rect: { width: number; height: number; x?: number; y?: number }) => void;
  deleteShapes: (ids: string[]) => void;
  duplicateShapeAction: (id: string) => void;
  orderShapeAction: (id: string, to: "front" | "back") => void;
  carry: { shapeId: string; ids: string[] } | null;
  beginCarry: (shapeId: string) => void;
  endCarry: () => void;
  selectShape: (id: string) => void;
  setTool: (t: "select" | "pan") => void;
  setMinimap: (v: boolean) => void;
  setDialog: (d: DialogId | null) => void;
  setDragFrom: (d: DragFrom | null) => void;
  setGuides: (g: { x: number[]; y: number[] }) => void;
  tidy: () => void;
  nudge: (dx: number, dy: number) => void;
  addConnected: (end: Endpoint, classId: string, portId: string) => void;
  setTarget: (id: PlatformId) => void;
  setBudget: (patch: Partial<Record<keyof ResourceBudget, number | undefined>>) => void;
  openProps: (t: PropsTarget) => void;
  closeProps: () => void;
  setPropsTab: (tab: string) => void;
  setPropsPos: (p: { x: number; y: number }) => void;
  openGroupDialog: () => void;
  closeGroupDialog: () => void;
  groupSelection: (name: string, exposes: ExposeChoice[]) => boolean;
  ungroupSelection: (id?: string) => void;
  selectTag: (name: string | null) => void;
  setHoverTag: (name: string | null) => void;
  tagPortTo: (e: Endpoint, name: string) => boolean;
  untagPortAction: (e: Endpoint) => void;
  cableToTagAction: (connectionId: string) => void;
  tagToCableAction: (name: string) => void;
  removeTagAction: (name: string) => void;
  renameTagAction: (from: string, to: string) => boolean;
  openMenu: (m: MenuState) => void;
  closeMenu: () => void;
  selectAll: () => void;
  copySelection: () => void;
  pasteAt: (flow?: { x: number; y: number }) => void;
  duplicateSelection: () => void;
  disconnectPortCables: (id: string, portId: string) => void;
  disconnectAllCables: (id: string) => void;
  align: (mode: AlignMode) => void;
  setCfg: (id: string, key: string, value: ConfigValue | undefined) => void;
  resetCfg: (id: string) => void;

  toast: (kind: Toast["kind"], text: string) => void;
  dismissToast: (id: number) => void;
  setSelection: (s: Partial<Selection>) => void;
  selectNode: (id: string) => void;

  commit: (next: ApplicationAssembly) => void;
  beginGesture: () => void;
  transient: (next: ApplicationAssembly) => void;
  endGesture: () => void;
  undo: () => void;
  redo: () => void;
  replace: (next: ApplicationAssembly, opts?: { resetHistory?: boolean; fit?: boolean }) => void;

  addFromCatalog: (classId: string, pos: { x: number; y: number }, opts?: { avoidOverlap?: boolean }) => string | null;
  deleteElements: (nodeIds: string[], edgeIds: string[]) => void;
  moveTransient: (moves: Map<string, { x: number; y: number }>) => void;
  resizeTransient: (id: string, size: { width: number; height: number }, pos?: { x: number; y: number }) => void;
  resetSize: (id: string) => void;
  connectPorts: (s: Endpoint, t: Endpoint) => boolean;
  reconnectCable: (id: string, s: Endpoint, t: Endpoint) => void;
  rename: (id: string, name: string) => void;
  setRes: (id: string, r: Partial<Resources>) => void;
  setReplicaCount: (id: string, n: number) => void;
  setInternetAccess: (id: string, level: InternetAccess) => void;
  /** A module's volumes; `undefined` goes back to its class's. */
  setModuleVolumes: (id: string, volumes: Volume[] | undefined) => void;
  /** Moves the modules of a custom class (all, or the ones named) to another definition of it. */
  followClass: (was: ModuleClass, now: ModuleClass, only?: readonly string[]) => void;
  /** A VM module keeps running when it is moved. */
  setModuleLiveMigration: (id: string, on: boolean) => void;
  setModuleReadiness: (id: string, readiness: Readiness | undefined) => void;
  addPortTo: (id: string, direction: PortDirection, type?: PortType) => void;
  editPort: (id: string, portId: string, patch: Partial<Pick<Port, "name" | "type" | "optional" | "multiplicity" | "number">>) => void;
  deletePort: (id: string, portId: string) => void;
  shiftPort: (id: string, portId: string, delta: -1 | 1) => void;
  changeDensity: (d: Density) => void;
  renameAssembly: (name: string) => void;
  setShowGrid: (v: boolean) => void;
  setShowLabels: (v: boolean) => void;
  setCableStyle: (v: "line" | "cable") => void;
  setRouting: (v: "curved" | "angled") => void;
  setShowCategory: (v: boolean) => void;
  setSnap: (v: boolean) => void;
  setImportErrors: (e: string[] | null) => void;
}

const prune = (a: ApplicationAssembly, s: Selection): Selection => ({
  nodes: s.nodes.filter((id) => a.spec.modules.some((x) => x.id === id)),
  edges: s.edges.filter((id) => a.spec.connections.some((c) => c.id === id)),
  shapes: (s.shapes ?? []).filter((id) => (a.editor.shapes ?? []).some((x) => x.id === id)),
});

export function createStudioStore(initial: ApplicationAssembly, view: Partial<Pick<StudioState, "showGrid" | "showLabels" | "cableStyle" | "routing" | "showCategory" | "snap" | "minimap">> = {}) {
  return create<StudioState>()((set, get) => {
    let lastKey = "";
    let lastAt = 0;
    /** Consecutive edits with the same key within 800 ms (typing, slider drags) become one undo step. */
    const commitCoalesced = (key: string, nextRaw: ApplicationAssembly) => {
      const next = pruneCableStyles(nextRaw);
      const { assembly, past, selection } = get();
      if (next === assembly) return;
      const now = Date.now();
      const merge = key === lastKey && now - lastAt < 800 && past.length > 0;
      lastKey = key; lastAt = now;
      set({ assembly: next, past: merge ? past : [...past, assembly].slice(-MAX_HISTORY), future: [], selection: prune(next, selection) });
    };
    const commit = (nextRaw: ApplicationAssembly) => {
      const next = pruneCableStyles(nextRaw);
      lastKey = "";
      const { assembly, past, selection } = get();
      if (next === assembly) return;
      set({ assembly: next, past: [...past, assembly].slice(-MAX_HISTORY), future: [], selection: prune(next, selection) });
    };
    return {
      assembly: initial,
      past: [],
      future: [],
      gestureStart: null,
      selection: { nodes: [], edges: [] },
      toasts: [],
      fitNonce: 0,
      showGrid: view.showGrid ?? true,
      showLabels: view.showLabels ?? true,
      cableStyle: view.cableStyle ?? "line",
      routing: view.routing ?? "curved",
      showCategory: view.showCategory ?? true,
      snap: view.snap ?? false,
      minimap: view.minimap ?? false,
      dialog: null,
      dragFrom: null,
      guides: { x: [], y: [] },
      importErrors: null,
      menu: null,
      clipboard: null,
      selectedTag: null,
      hoverTag: null,
      groupDialog: null,
      tool: "select",
      carry: null,
      propsWin: null,
      propsPos: null,

      setTool: (t) => set({ tool: t }),
      setMinimap: (v) => set({ minimap: v }),
      setDialog: (d) => set({ dialog: d, menu: null }),
      setDragFrom: (d) => set({ dragFrom: d }),
      setGuides: (g) => { const c = get().guides; if (c.x.join() !== g.x.join() || c.y.join() !== g.y.join()) set({ guides: g }); },
      nudge: (dx, dy) => {
        const { assembly, selection } = get();
        const nodeMoves = new Map(assembly.editor.nodes.filter((n) => selection.nodes.includes(n.id)).map((n) => [n.id, { x: n.x + dx, y: n.y + dy }] as const));
        const shapeMoves = new Map((assembly.editor.shapes ?? []).filter((x) => (selection.shapes ?? []).includes(x.id) && !x.locked).map((x) => [x.id, { x: x.x + dx, y: x.y + dy }] as const));
        if (!nodeMoves.size && !shapeMoves.size) return;
        commitCoalesced("nudge", moveShapes(moveNodes(assembly, nodeMoves), shapeMoves));
      },
      tidy: () => {
        const { assembly, selection } = get();
        if (assembly.spec.modules.length < 2) { get().toast("info", "Add at least two modules to tidy the layout."); return; }
        const only = selection.nodes.length > 1 ? selection.nodes : undefined;
        const next = tidyLayout(assembly, only);
        if (next === assembly) return;
        commit(next);
        set((s) => ({ fitNonce: s.fitNonce + 1 }));
        get().toast("info", only ? `Tidied ${only.length} selected modules. Undo restores the old layout.` : "Layout tidied left to right along the cables. Undo restores the old layout.");
      },
      addConnected: (end, classId, portId) => {
        const cls = allClasses().find((c) => c.id === classId);
        if (!cls) return;
        const r = attachNew(get().assembly, end, cls, portId);
        if ("error" in r) { get().toast("warning", r.error); return; }
        commit(r.assembly);
        set({ selection: { nodes: [r.id], edges: [] }, selectedTag: null });
      },
      setTarget: (id) => commit(setPlatform(get().assembly, id)),
      setBudget: (patch) => commit(setBudget(get().assembly, patch)),
      addShapeAt: (kind, center, cascade) => {
        const a = get().assembly;
        const w = kind === "note" ? 190 : kind === "triangle" ? 260 : 300;
        const h = kind === "note" ? 120 : kind === "triangle" ? 220 : 200;
        const base = center ?? { x: 300, y: 220 };
        // Zones added from the toolbar fan out so they never sit exactly on top of each other.
        const off = cascade ? (a.editor.shapes?.length ?? 0) % 8 * 28 : 0;
        const c = { x: base.x + off, y: base.y + off };
        const r = addShape(a, kind, { x: c.x - w / 2, y: c.y - h / 2, width: w, height: h });
        commit(r.assembly);
        set({ selection: { nodes: [], edges: [], shapes: [r.id] }, selectedTag: null });
        if (kind === "note") get().openProps({ kind: "shape", id: r.id, tab: "label" });
        return r.id;
      },
      wrapInZone: (kind) => {
        const { assembly, selection } = get();
        const r = zoneAround(assembly, selection.nodes, kind);
        if (!r) { get().toast("info", "Select at least one module to wrap in a zone."); return; }
        commit(r.assembly);
        set({ selection: { nodes: [], edges: [], shapes: [r.id] } });
        get().openProps({ kind: "shape", id: r.id, tab: "label" });
      },
      setCableColorAction: (connectionId, color) => commit(setCableColor(get().assembly, connectionId, color)),
      editShape: (id, patch) => commitCoalesced(`shape:${id}:${Object.keys(patch).join(",")}`, updateShape(get().assembly, id, patch)),
      moveShapesTransient: (moves) => set({ assembly: moveShapes(get().assembly, moves) }),
      resizeShapeTransient: (id, rect) => set({ assembly: resizeShape(get().assembly, id, rect) }),
      deleteShapes: (ids) => commit(removeShapes(get().assembly, ids)),
      duplicateShapeAction: (id) => { const r = duplicateShape(get().assembly, id); if (!r) return; commit(r.assembly); set({ selection: { nodes: [], edges: [], shapes: [r.id] } }); },
      orderShapeAction: (id, to) => commit(orderShape(get().assembly, id, to)),
      beginCarry: (shapeId) => set({ carry: { shapeId, ids: shapeContents(get().assembly, shapeId) } }),
      endCarry: () => set({ carry: null }),
      selectShape: (id) => set({ selection: { nodes: [], edges: [], shapes: [id] }, selectedTag: null }),
      openProps: (t) => set({ propsWin: t, menu: null }),
      closeProps: () => set({ propsWin: null }),
      setPropsTab: (tab) => { const w = get().propsWin; if (w && (w.kind === "module" || w.kind === "shape")) set({ propsWin: { ...w, tab } as PropsTarget }); },
      setPropsPos: (p) => set({ propsPos: p }),

      openGroupDialog: () => {
        const ids = get().selection.nodes;
        if (ids.length < 2) { get().toast("info", "Select at least two modules to make a component."); return; }
        set({ groupDialog: ids });
      },
      closeGroupDialog: () => set({ groupDialog: null }),
      groupSelection: (name, exposes) => {
        const ids = get().groupDialog ?? get().selection.nodes;
        const r = groupModules(get().assembly, ids, name, exposes, new Set(allClasses().map((c) => c.id)));
        if (!r.ok) { get().toast("warning", r.errors[0] ?? "Could not create the component."); return false; }
        useCustomCatalog.getState().save(r.cls);
        commit(r.assembly);
        set({ groupDialog: null, selection: { nodes: [r.instanceId], edges: [] }, selectedTag: null });
        get().toast(r.dropped ? "warning" : "success", `Created component “${r.cls.displayName}” from ${ids.length} modules.${r.dropped ? ` ${r.dropped} cable${r.dropped > 1 ? "s" : ""} to terminals that were not exposed ${r.dropped > 1 ? "were" : "was"} removed; undo to restore.` : ""} It is in the catalog under Custom.`);
        return true;
      },
      ungroupSelection: (id) => {
        const target = id ?? get().selection.nodes[0];
        const app = get().assembly.spec.modules.find((x) => x.id === target);
        const cls = app ? lookupClass(app.classRef.name, app.classRef.version) : undefined;
        if (!app || !cls?.composition) { get().toast("info", "Select a component to ungroup it."); return; }
        const r = ungroupModule(get().assembly, app.id, cls);
        if ("error" in r) { get().toast("warning", r.error); return; }
        commit(r.assembly);
        set({ selection: { nodes: r.ids, edges: [] } });
      },

      selectTag: (name) => set({ selectedTag: name, selection: name ? { nodes: [], edges: [] } : get().selection }),
      setHoverTag: (name) => set({ hoverTag: name }),
      tagPortTo: (e, name) => {
        const r = tagPort(get().assembly, e, name);
        if ("error" in r) { get().toast("warning", `${r.error.message}${r.error.hint ? ` ${r.error.hint}` : ""}`); return false; }
        commit(r.assembly);
        return true;
      },
      untagPortAction: (e) => commit(untagPort(get().assembly, e)),
      cableToTagAction: (id) => {
        const r = cableToTag(get().assembly, id);
        if ("error" in r) { get().toast("warning", `${r.error.message}${r.error.hint ? ` ${r.error.hint}` : ""}`); return; }
        commit(r.assembly);
        set({ selectedTag: r.tag, selection: { nodes: [], edges: [] } });
        get().toast("info", `Cable replaced by link tag “${r.tag}”. Select the tag to convert it back.`);
      },
      tagToCableAction: (name) => {
        const r = tagToCable(get().assembly, name);
        if ("error" in r) { get().toast("warning", `${r.error.message}${r.error.hint ? ` ${r.error.hint}` : ""}`); return; }
        commit(r.assembly);
        set({ selectedTag: null });
      },
      removeTagAction: (name) => { commit(removeTag(get().assembly, name)); set({ selectedTag: null }); },
      renameTagAction: (from, to) => {
        const r = renameTag(get().assembly, from, to);
        if ("error" in r) { get().toast("warning", `${r.error.message}${r.error.hint ? ` ${r.error.hint}` : ""}`); return false; }
        commit(r.assembly);
        set({ selectedTag: to });
        return true;
      },

      openMenu: (m) => {
        const { selection } = get();
        // Right-clicking something outside the current selection selects it first.
        if (m.target.kind === "shape") {
          if (!(selection.shapes ?? []).includes(m.target.id)) set({ selection: { nodes: [], edges: [], shapes: [m.target.id] } });
        } else if (m.target.kind === "node" || m.target.kind === "port") {
          const id = m.target.kind === "node" ? m.target.id : m.target.nodeId;
          if (!selection.nodes.includes(id)) set({ selection: { nodes: [id], edges: [] } });
        } else if (m.target.kind === "edge" && !selection.edges.includes(m.target.id)) set({ selection: { nodes: [], edges: [m.target.id] } });
        set({ menu: m });
      },
      closeMenu: () => set({ menu: null }),
      selectAll: () => set({ selection: { nodes: get().assembly.spec.modules.map((a) => a.id), edges: [] } }),
      copySelection: () => {
        const { assembly, selection } = get();
        if (!selection.nodes.length) return;
        set({ clipboard: extractSubset(assembly, selection.nodes) });
        get().toast("info", `Copied ${selection.nodes.length} module${selection.nodes.length > 1 ? "s" : ""}. Paste with Ctrl+V.`);
      },
      pasteAt: (flow) => {
        const { clipboard, assembly } = get();
        if (!clipboard || !clipboard.nodes.length) return;
        const minX = Math.min(...clipboard.nodes.map((n) => n.x));
        const minY = Math.min(...clipboard.nodes.map((n) => n.y));
        const delta = flow ? { x: flow.x - minX, y: flow.y - minY } : { x: 32, y: 32 };
        const r = insertSubset(assembly, clipboard, delta);
        commit(r.assembly);
        set({ selection: { nodes: r.ids, edges: [] } });
      },
      duplicateSelection: () => {
        const { assembly, selection } = get();
        if (!selection.nodes.length) return;
        const r = insertSubset(assembly, extractSubset(assembly, selection.nodes), { x: 32, y: 32 });
        commit(r.assembly);
        set({ selection: { nodes: r.ids, edges: [] } });
      },
      disconnectPortCables: (id, portId) => commit(disconnectPort(get().assembly, id, portId)),
      disconnectAllCables: (id) => commit(disconnectModule(get().assembly, id)),
      align: (mode) => commit(alignNodes(get().assembly, get().selection.nodes, mode)),
      setCfg: (id, key, value) => commit(setConfig(get().assembly, id, key, value)),
      resetCfg: (id) => commit(resetConfig(get().assembly, id)),

      toast: (kind, text) => {
        const id = toastSeq++;
        set((s) => ({ toasts: [...s.toasts.slice(-3), { id, kind, text }] }));
        setTimeout(() => get().dismissToast(id), kind === "error" ? 7000 : 4000);
      },
      dismissToast: (id) => set((s) => ({ toasts: s.toasts.filter((t) => t.id !== id) })),
      setSelection: (s) => set((st) => ({ selection: { ...st.selection, ...s }, selectedTag: null })),
      selectNode: (id) => set({ selection: { nodes: [id], edges: [], shapes: [] }, selectedTag: null }),

      commit,
      beginGesture: () => set({ gestureStart: get().assembly }),
      transient: (next) => set({ assembly: next }),
      endGesture: () => {
        const { gestureStart, assembly, past } = get();
        if (gestureStart && gestureStart !== assembly) set({ past: [...past, gestureStart].slice(-MAX_HISTORY), future: [] });
        set({ gestureStart: null });
      },
      undo: () => {
        const { past, future, assembly, selection } = get();
        const prev = past[past.length - 1];
        if (!prev) return;
        set({ assembly: prev, past: past.slice(0, -1), future: [assembly, ...future], selection: prune(prev, selection) });
      },
      redo: () => {
        const { past, future, assembly, selection } = get();
        const next = future[0];
        if (!next) return;
        set({ assembly: next, past: [...past, assembly], future: future.slice(1), selection: prune(next, selection) });
      },
      replace: (next, opts = {}) => {
        if (opts.resetHistory) set({ assembly: next, past: [], future: [], selection: { nodes: [], edges: [] } });
        else commit(next);
        if (opts.fit !== false) set((s) => ({ fitNonce: s.fitNonce + 1 }));
      },

      addFromCatalog: (classId, pos, opts) => {
        const cls = allClasses().find((c) => c.id === classId);
        if (!cls) return null;
        const { assembly } = get();
        const at = opts?.avoidOverlap ? findFreeSpot(assembly, pos, DENSITY_SIZE[assembly.editor.density]) : pos;
        const r = addModule(assembly, cls, at);
        commit(r.assembly);
        set({ selection: { nodes: [r.id], edges: [] } });
        return r.id;
      },
      deleteElements: (nodeIds, edgeIds) => {
        let a = get().assembly;
        const shapeIds = nodeIds.filter((id) => id.startsWith("shape-"));
        nodeIds = nodeIds.filter((id) => !id.startsWith("shape-"));
        if (shapeIds.length) a = removeShapes(a, shapeIds);
        if (edgeIds.length) a = disconnect(a, edgeIds);
        if (nodeIds.length) a = removeModules(a, nodeIds);
        commit(a);
      },
      moveTransient: (moves) => set({ assembly: moveNodes(get().assembly, moves) }),
      resizeTransient: (id, size, pos) => set({ assembly: resizeNode(get().assembly, id, size, pos) }),
      resetSize: (id) => commit(resetNodeSize(get().assembly, id)),
      connectPorts: (s, t) => {
        const r = connect(get().assembly, s, t);
        if ("error" in r) {
          get().toast("warning", `${r.error.message}${r.error.hint ? ` ${r.error.hint}` : ""}`);
          return false;
        }
        commit(r.assembly);
        return true;
      },
      reconnectCable: (id, s, t) => {
        const r = reconnect(get().assembly, id, s, t);
        if ("error" in r) { get().toast("warning", `${r.error.message}${r.error.hint ? ` ${r.error.hint}` : ""}`); return; }
        commit(r.assembly);
      },
      rename: (id, name) => commit(renameModule(get().assembly, id, name)),
      setRes: (id, r) => commit(setResources(get().assembly, id, r)),
      setReplicaCount: (id, n) => commit(setReplicas(get().assembly, id, n)),
      setInternetAccess: (id, level) => commit(setInternet(get().assembly, id, level)),
      followClass: (was, now, only) => { const next = adoptClass(get().assembly, was, now, only); if (next !== get().assembly) commit(next); },
      setModuleVolumes: (id, volumes) => commit(setVolumes(get().assembly, id, volumes)),
      setModuleLiveMigration: (id, on) => commit(setLiveMigration(get().assembly, id, on)),
      setModuleReadiness: (id, readiness) => commit(setReadiness(get().assembly, id, readiness)),
      addPortTo: (id, direction, type) => commit(addPort(get().assembly, id, direction, type).assembly),
      editPort: (id, portId, patch) => commit(updatePort(get().assembly, id, portId, patch)),
      deletePort: (id, portId) => {
        const a = get().assembly;
        const attached = a.spec.connections.filter((c) => (c.source.moduleId === id && c.source.portId === portId) || (c.target.moduleId === id && c.target.portId === portId)).length;
        commit(removePort(a, id, portId));
        if (attached) get().toast("info", `Port removed together with ${attached} connection${attached > 1 ? "s" : ""}. Undo to restore.`);
      },
      shiftPort: (id, portId, delta) => commit(movePort(get().assembly, id, portId, delta)),
      changeDensity: (d) => commit(setDensity(get().assembly, d)),
      renameAssembly: (name) => {
        const a = get().assembly;
        const n = name.trim().slice(0, 80);
        if (n && n !== a.metadata.name) commit({ ...a, metadata: { ...a.metadata, name: n } });
      },
      setShowGrid: (v) => set({ showGrid: v }),
      setShowLabels: (v) => set({ showLabels: v }),
      setCableStyle: (v) => set({ cableStyle: v }),
      setRouting: (v) => set({ routing: v }),
      setShowCategory: (v) => set({ showCategory: v }),
      setSnap: (v) => set({ snap: v }),
      setImportErrors: (e) => set({ importErrors: e }),
    };
  });
}

export type StudioStore = ReturnType<typeof createStudioStore>;

export function diagnosticsFor(a: ApplicationAssembly): Diagnostic[] {
  return validateAssembly(a, lookupClass);
}

export { createEmptyAssembly, sampleCommerceStack };
