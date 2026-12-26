import { allClasses, lookupClass } from "@apelora/module-catalog";
import { DENSITY_SIZE, PORT_TYPES, SHAPE_PALETTE, cableColorOf, STROKE_STYLES, linkCount, shapeContents, suggestAttachments, tagNames, tagNet, tagOf, type AlignMode, type ShapeKind } from "@apelora/assembly-model";
import { draftFromClass, draftFromPorts, useCustomCatalog } from "../catalog/customCatalog";
import { catalogTree } from "../catalog/groups";
import type { MenuTarget, StudioStore } from "./store";
import { ms } from "./motion";
import { sessionMenuItems } from "../sessions/menu";

export type MenuItem =
  | { type: "header"; label: string }
  | { type: "separator" }
  | { type: "item"; id: string; label: string; shortcut?: string; checked?: boolean; disabled?: boolean; hint?: string; danger?: boolean; run?: () => void; children?: MenuItem[] };

export interface MenuModel { title: string; items: MenuItem[] }

export interface RfActions {
  fitView: (o?: { nodes?: { id: string }[]; padding?: number; maxZoom?: number; duration?: number }) => void;
}

const item = (id: string, label: string, run: () => void, o: Partial<Extract<MenuItem, { type: "item" }>> = {}): MenuItem => ({ type: "item", id, label, run, ...o });
const sep: MenuItem = { type: "separator" };
/** Entries for a deployed application's instances, set apart from the design actions; nothing when there are none. */
const withSeparator = (items: MenuItem[]): MenuItem[] => (items.length ? [sep, { type: "header", label: "Instance access" }, ...items, sep] : []);

/** Focuses a field in the inspector once React has rendered the selection. */
function focusField(selector: string) {
  requestAnimationFrame(() => requestAnimationFrame(() => {
    const el = document.querySelector<HTMLInputElement | HTMLSelectElement>(selector);
    el?.focus();
    if (el && "select" in el && typeof el.select === "function") el.select();
  }));
}
/** Opens the properties window on a tab and focuses a field once React has rendered it. */
export function openPropsAndFocus(api: StudioStore, tab: "general" | "config" | "ports", selector: string, id?: string) {
  const st = api.getState();
  const target = id ?? st.selection.nodes[0];
  if (!target) return;
  st.openProps({ kind: "module", id: target, tab });
  focusField(selector);
}
export const renameSelected = (api: StudioStore) => openPropsAndFocus(api, "general", "[data-testid=instance-name]");

const SHAPE_KINDS_MENU: { kind: ShapeKind; label: string }[] = [{ kind: "rect", label: "Square" }, { kind: "ellipse", label: "Circle" }, { kind: "rounded", label: "Rounded square" }, { kind: "triangle", label: "Triangle" }];
const ADD_MENU_KINDS: { kind: ShapeKind; label: string }[] = [...SHAPE_KINDS_MENU, { kind: "note", label: "Sticky note" }];

export function buildMenu(api: StudioStore, target: MenuTarget, rf: RfActions): MenuModel {
  const s = () => api.getState();
  const a = s().assembly;
  const sel = s().selection;

  if (target.kind === "sessions") {
    const name = a.spec.modules.find((m) => m.id === target.id)?.name;
    return { title: `Instance access · ${name ?? target.id}`, items: sessionMenuItems(target.id) };
  }

  if (target.kind === "node") {
    const multi = sel.nodes.length > 1 && sel.nodes.includes(target.id);
    if (multi) {
      const ids = sel.nodes;
      const align = (m: AlignMode) => () => s().align(m);
      return {
        title: `${ids.length} modules selected`,
        items: [
          item("duplicate", "Duplicate", () => s().duplicateSelection(), { shortcut: "Ctrl+D" }),
          item("copy", "Copy", () => s().copySelection(), { shortcut: "Ctrl+C" }),
          item("align", "Align", () => undefined, {
            children: [
              item("align-left", "Left edges", align("left")), item("align-right", "Right edges", align("right")),
              item("align-top", "Top edges", align("top")), item("align-bottom", "Bottom edges", align("bottom")),
              item("align-cx", "Centre horizontally", align("center-x")), item("align-cy", "Centre vertically", align("center-y")),
            ],
          }),
          item("wrap", "Wrap in zone", () => undefined, { children: SHAPE_KINDS_MENU.map((k) => item(`wrap-${k.kind}`, k.label, () => s().wrapInZone(k.kind))) }),
          item("tidy", "Tidy selected", () => s().tidy(), { shortcut: "Shift+T" }),
          item("group", "Group into component…", () => s().openGroupDialog(), { shortcut: "Ctrl+G" }),
          item("zoom", "Zoom to selection", () => rf.fitView({ nodes: ids.map((id) => ({ id })), padding: 0.5, maxZoom: 1.4, duration: ms(250) })),
          sep,
          item("delete", `Delete ${ids.length} modules`, () => s().deleteElements(ids, []), { shortcut: "Del", danger: true }),
        ],
      };
    }
    const app = a.spec.modules.find((x) => x.id === target.id);
    if (!app) return { title: "", items: [] };
    const cls = lookupClass(app.classRef.name, app.classRef.version);
    const layout = a.editor.nodes.find((n) => n.id === app.id);
    const cables = a.spec.connections.filter((c) => c.source.moduleId === app.id || c.target.moduleId === app.id).length;
    const hasProps = (cls?.properties?.length ?? 0) > 0;
    const overrides = Object.keys(app.config ?? {}).length;
    return {
      title: `${app.name} · ${cls?.displayName ?? app.classRef.name}`,
      items: [
        item("properties", "Properties…", () => s().openProps({ kind: "module", id: app.id }), { shortcut: "Enter" }),
        ...withSeparator(sessionMenuItems(app.id)),
        item("rename", "Rename…", () => renameSelected(api), { shortcut: "F2" }),
        item("configure", "Configure…", () => openPropsAndFocus(api, "config", "[data-testid=config-form] input, [data-testid=config-form] select", app.id), { disabled: !hasProps }),
        item("reset-config", overrides ? `Reset configuration (${overrides} changed)` : "Reset configuration", () => s().resetCfg(app.id), { disabled: overrides === 0 }),
        item("duplicate", "Duplicate", () => s().duplicateSelection(), { shortcut: "Ctrl+D" }),
        item("copy", "Copy", () => s().copySelection(), { shortcut: "Ctrl+C" }),
        sep,
        item("add-port", "Add port", () => undefined, {
          children: [item("add-input", "Input port (left)", () => s().addPortTo(app.id, "input")), item("add-output", "Output port (right)", () => s().addPortTo(app.id, "output"))],
        }),
        item("reset-size", "Reset size", () => s().resetSize(app.id), { disabled: !layout?.custom }),
        item("disconnect", cables ? `Unplug all cables (${cables})` : "Unplug all cables", () => s().disconnectAllCables(app.id), { disabled: cables === 0 }),
        item("zoom", "Zoom to module", () => rf.fitView({ nodes: [{ id: app.id }], padding: 0.8, maxZoom: 1.5, duration: ms(250) })),
        sep,
        ...(cls?.composition ? [item("ungroup", "Ungroup component", () => s().ungroupSelection(app.id), { shortcut: "Ctrl+Shift+G" })] : []),
        item("save-class", "Save as custom module…", () => useCustomCatalog.getState().openDesigner(draftFromPorts(app.name, app.ports, app.resources, cls?.iconAssetPath ?? "generic-box", cls, app.config, app.volumes)), { disabled: !!cls?.composition }),
        ...(cls?.custom && !cls.composition ? [item("edit-class", "Edit module class…", () => useCustomCatalog.getState().openDesigner(draftFromClass(cls, true)))] : []),
        sep,
        item("delete", "Delete", () => s().deleteElements([app.id], []), { shortcut: "Del", danger: true }),
      ],
    };
  }

  if (target.kind === "port") {
    const app = a.spec.modules.find((x) => x.id === target.nodeId);
    const port = app?.ports.find((p) => p.id === target.portId);
    if (!app || !port) return { title: "", items: [] };
    const side = app.ports.filter((p) => p.direction === port.direction);
    const idx = side.findIndex((p) => p.id === port.id);
    const cables = a.spec.connections.filter((c) => (c.source.moduleId === app.id && c.source.portId === port.id) || (c.target.moduleId === app.id && c.target.portId === port.id)).length;
    const end = { moduleId: app.id, portId: port.id };
    const full = port.multiplicity === "one" && linkCount(a, end) >= 1;
    const suggestions = port.type === "network" ? [] : suggestAttachments(a, end, allClasses());
    const shown = suggestions.slice(0, 24);
    return {
      title: `${app.name} · ${port.name} (${port.type})`,
      items: [
        item("add-connected", port.direction === "output" ? "Add module that connects here" : "Add module that feeds this", () => undefined, {
          disabled: full || suggestions.length === 0,
          children: [
            ...(shown.some((x) => x.exact) ? [{ type: "header" as const, label: `Speaks ${port.type}` }] : []),
            ...shown.flatMap((x, i) => [
              ...(i > 0 && shown[i - 1]!.exact && !x.exact ? [{ type: "header" as const, label: "Compatible" }] : []),
              item(`connect-${x.cls.id}`, `${x.cls.displayName} · ${x.port.name}`, () => s().addConnected(end, x.cls.id, x.port.id)),
            ]),
            ...(suggestions.length > shown.length ? [item("connect-more", `${suggestions.length - shown.length} more in the catalog…`, () => undefined, { disabled: true })] : []),
          ],
        }),
        sep,
        item("rename-port", "Rename port…", () => openPropsAndFocus(api, "ports", `[data-testid=port-row][data-port-id="${port.id}"] input`, app.id)),
        item("type", "Protocol type", () => undefined, { children: PORT_TYPES.map((t) => item(`type-${t}`, t, () => s().editPort(app.id, port.id, { type: t }), { checked: port.type === t })) }),
        item("link-tag", tagOf(a, { moduleId: app.id, portId: port.id }) ? `Link by name (${tagOf(a, { moduleId: app.id, portId: port.id })!.tag})` : "Link by name", () => undefined, {
          children: [
            ...tagNames(a).map((n) => item(`tag-${n}`, n, () => void s().tagPortTo({ moduleId: app.id, portId: port.id }, n), { checked: tagOf(a, { moduleId: app.id, portId: port.id })?.tag === n })),
            item("tag-new", "New tag…", () => openPropsAndFocus(api, "ports", `[data-testid=port-row][data-port-id="${port.id}"] [data-testid=port-tag]`, app.id)),
          ],
        }),
        ...(tagOf(a, { moduleId: app.id, portId: port.id }) ? [
          item("tag-remove", "Remove link tag", () => s().untagPortAction({ moduleId: app.id, portId: port.id })),
          item("tag-select", "Select linked modules", () => { const t = tagOf(a, { moduleId: app.id, portId: port.id })!.tag; s().setSelection({ nodes: [...new Set(tagNet(a, t).map((l) => l.endpoint.moduleId))], edges: [] }); }),
        ] : []),
        item("multi", "Allow several cables", () => s().editPort(app.id, port.id, { multiplicity: port.multiplicity === "many" ? "one" : "many" }), { checked: port.multiplicity === "many" }),
        item("required", "Required", () => s().editPort(app.id, port.id, { optional: !port.optional }), { checked: !port.optional }),
        sep,
        item("unplug", cables ? `Unplug cables (${cables})` : "Unplug cables", () => s().disconnectPortCables(app.id, port.id), { disabled: cables === 0 }),
        item("up", "Move up", () => s().shiftPort(app.id, port.id, -1), { disabled: idx <= 0 }),
        item("down", "Move down", () => s().shiftPort(app.id, port.id, 1), { disabled: idx === side.length - 1 }),
        sep,
        item("delete-port", "Delete port", () => s().deletePort(app.id, port.id), { danger: true, disabled: port.id === "net" }),
      ],
    };
  }

  if (target.kind === "edge") {
    const c = a.spec.connections.find((x) => x.id === target.id);
    if (!c) return { title: "", items: [] };
    const sa = a.spec.modules.find((x) => x.id === c.source.moduleId);
    const ta = a.spec.modules.find((x) => x.id === c.target.moduleId);
    const sp = sa?.ports.find((p) => p.id === c.source.portId);
    const tp = ta?.ports.find((p) => p.id === c.target.portId);
    return {
      title: `${sa?.name}.${sp?.name} → ${ta?.name}.${tp?.name}`,
      items: [
        { type: "header", label: `${sp?.type ?? ""} cable` },
        item("properties", "Properties…", () => s().openProps({ kind: "cable", id: c.id })),
        item("cable-colour", "Cable colour", () => undefined, {
          children: [
            item("cable-colour-protocol", "Protocol colour", () => s().setCableColorAction(c.id, null), { checked: !cableColorOf(a, c.id) }),
            ...SHAPE_PALETTE.map((p) => item(`cable-colour-${p.name.toLowerCase()}`, p.name, () => s().setCableColorAction(c.id, p.color), { checked: cableColorOf(a, c.id) === p.color })),
          ],
        }),
        item("to-tag", "Convert to link tag", () => s().cableToTagAction(c.id)),
        item("select-source", `Select ${sa?.name ?? "source"}`, () => s().selectNode(c.source.moduleId)),
        item("select-target", `Select ${ta?.name ?? "target"}`, () => s().selectNode(c.target.moduleId)),
        sep,
        item("delete", "Unplug cable", () => s().deleteElements([], [c.id]), { shortcut: "Del", danger: true }),
      ],
    };
  }

  if (target.kind === "shape") {
    const sh = (a.editor.shapes ?? []).find((x) => x.id === target.id);
    if (!sh) return { title: "", items: [] };
    if (sh.kind === "note") {
      const colours = [["Yellow", "#fde68a", "#d97706"], ["Green", "#bbf7d0", "#16a34a"], ["Blue", "#bfdbfe", "#2563eb"], ["Pink", "#fbcfe8", "#db2777"], ["Gray", "#e5e7eb", "#6b7280"]] as const;
      return {
        title: "Sticky note",
        items: [
          item("rename", "Edit text…", () => { s().openProps({ kind: "shape", id: sh.id, tab: "label" }); focusField("[data-testid=note-text]"); }),
          item("note-colour", "Colour", () => undefined, { children: colours.map(([n, fill, stroke]) => item(`note-${n.toLowerCase()}`, n, () => s().editShape(sh.id, { fill, stroke }), { checked: sh.fill.toLowerCase() === fill })) }),
          item("duplicate", "Duplicate", () => s().duplicateShapeAction(sh.id)),
          item("lock", sh.locked ? "Unlock" : "Lock position and size", () => s().editShape(sh.id, { locked: !sh.locked }), { checked: sh.locked }),
          sep,
          item("delete", "Delete", () => s().deleteShapes([sh.id]), { shortcut: "Del", danger: true }),
        ],
      };
    }
    const inside = shapeContents(a, sh.id).length;
    const quick = (key: "fill" | "stroke") => SHAPE_PALETTE.map((p) => item(`${key}-${p.name.toLowerCase()}`, p.name, () => s().editShape(sh.id, key === "fill" ? { fill: p.color, stroke: p.color } : { stroke: p.color }), { checked: sh[key].toLowerCase() === p.color }));
    return {
      title: `${sh.label || "Zone"} · ${sh.kind}`,
      items: [
        item("properties", "Edit shape…", () => s().openProps({ kind: "shape", id: sh.id }), { shortcut: "Enter" }),
        item("rename", "Edit label…", () => { s().openProps({ kind: "shape", id: sh.id, tab: "label" }); focusField("[data-testid=shape-label-input]"); }),
        item("shape-kind", "Shape", () => undefined, { children: SHAPE_KINDS_MENU.map((k) => item(`kind-${k.kind}`, k.label, () => s().editShape(sh.id, { kind: k.kind, ...(k.kind === "rounded" && sh.radius === 0 ? { radius: 18 } : {}) }), { checked: sh.kind === k.kind })) }),
        item("fill", "Colour (fill and border)", () => undefined, { children: quick("fill") }),
        item("border-colour", "Border colour", () => undefined, { children: quick("stroke") }),
        item("border-style", "Border style", () => undefined, { children: STROKE_STYLES.map((st) => item(`style-${st}`, st[0]!.toUpperCase() + st.slice(1), () => s().editShape(sh.id, { strokeStyle: st }), { checked: sh.strokeStyle === st })) }),
        sep,
        item("select-contents", inside ? `Select modules inside (${inside})` : "Select modules inside", () => s().setSelection({ nodes: shapeContents(a, sh.id), edges: [], shapes: [] }), { disabled: inside === 0 }),
        item("front", "Bring forward", () => s().orderShapeAction(sh.id, "front")),
        item("back", "Send back", () => s().orderShapeAction(sh.id, "back")),
        item("duplicate", "Duplicate", () => s().duplicateShapeAction(sh.id)),
        item("lock", sh.locked ? "Unlock" : "Lock position and size", () => s().editShape(sh.id, { locked: !sh.locked }), { checked: sh.locked }),
        sep,
        item("delete", "Delete", () => s().deleteShapes([sh.id]), { shortcut: "Del", danger: true }),
      ],
    };
  }

  // pane
  const flow = target.flow;
  const size = DENSITY_SIZE[a.editor.density];
  // Add module › category › (subcategory headings) modules: the same grouping as the catalog panel.
  const addItem = (c: { id: string; displayName: string }) => item(`add-${c.id}`, c.displayName, () => void s().addFromCatalog(c.id, { x: flow.x - size.width / 2, y: flow.y - size.height / 2 }));
  const add: MenuItem[] = catalogTree(allClasses()).filter((g) => g.count > 0).map((g) => item(`add-cat-${g.cat.toLowerCase().replace(/[^a-z0-9]+/g, "-")}`, g.cat, () => undefined, {
    children: [...g.loose.map(addItem), ...g.subs.flatMap((sub) => [{ type: "header" as const, label: sub.name }, ...sub.items.map(addItem)])],
  }));
  return {
    title: "Canvas",
    items: [
      item("add", "Add module", () => undefined, { children: add }),
      item("add-shape", "Add zone or note", () => undefined, { children: ADD_MENU_KINDS.map((k) => item(`shape-${k.kind}`, k.label, () => void s().addShapeAt(k.kind, flow))) }),
      item("paste", "Paste", () => s().pasteAt(flow), { shortcut: "Ctrl+V", disabled: !s().clipboard }),
      item("select-all", "Select all", () => s().selectAll(), { shortcut: "Ctrl+A", disabled: a.spec.modules.length === 0 }),
      sep,
      item("undo", "Undo", () => s().undo(), { shortcut: "Ctrl+Z", disabled: s().past.length === 0 }),
      item("redo", "Redo", () => s().redo(), { shortcut: "Ctrl+Shift+Z", disabled: s().future.length === 0 }),
      sep,
      item("assembly-props", "Assembly properties…", () => s().openProps({ kind: "assembly" })),
      item("tidy", "Tidy layout", () => s().tidy(), { shortcut: "Shift+T", disabled: a.spec.modules.length < 2 }),
      item("find", "Find…", () => s().setDialog("find"), { shortcut: "Ctrl+K" }),
      item("fit", "Fit to view", () => rf.fitView({ padding: 0.2, maxZoom: 1.2, duration: ms(250) }), { shortcut: "F" }),
      item("grid", "Dotted grid", () => s().setShowGrid(!s().showGrid), { checked: s().showGrid }),
      item("labels", "Port and link labels", () => s().setShowLabels(!s().showLabels), { checked: s().showLabels }),
      item("routing", "Right-angle cables", () => s().setRouting(s().routing === "angled" ? "curved" : "angled"), { checked: s().routing === "angled" }),
      item("category", "Category colours", () => s().setShowCategory(!s().showCategory), { checked: s().showCategory }),
      item("minimap", "Overview map", () => s().setMinimap(!s().minimap), { checked: s().minimap }),
      item("cable", "Thick patch-cable look", () => s().setCableStyle(s().cableStyle === "line" ? "cable" : "line"), { checked: s().cableStyle === "cable" }),
    ],
  };
}
