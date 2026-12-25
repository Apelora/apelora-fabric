import { memo, useEffect, useLayoutEffect, useRef, useState } from "react";
import { createPortal } from "react-dom";
import { Handle, NodeResizeControl, Position, useUpdateNodeInternals, useViewportStore, type Node, type NodeProps } from "@xyflow/react";
import { NODE, explainConnection, portCenterY, portTypesCompatible, type Category, type Port } from "@apelora/assembly-model";
import { categoryColor } from "../../features/editor/categories";
import { liveSummary, useLive } from "../../features/deploy/live";
import { useStudio, useStudioApi } from "../../features/editor/context";
import { StatusMark, liveMark } from "./StatusMark";
import { TagStub } from "./TagStub";
import { useSessions } from "../../features/sessions/sessions";
import { IconTerminal } from "../icons";
import { CableEnd, Jack } from "./Jack";

export type ModuleNodeData = {
  name: string;
  className: string;
  category: Category;
  /** What deploying does with it (features/catalog/runs.ts). */
  runs: "runs" | "network" | "design";
  /** Number of modules inside, when this node is a component. */
  inner: number;
  icon: string | undefined;
  inputs: Port[];
  outputs: Port[];
  width: number;
  height: number;
  minHeight: number;
  status: "ok" | "warning" | "error";
  /** Cables plugged into each port: a shared plug keeps the first protocol colour. */
  links: Record<string, { count: number; type: string; color: string | undefined }>;
  /** Link tags on each port: the tag name, the protocol of its net and how many terminals share it. */
  tags: Record<string, { name: string; type: string; members: number }>;
  [key: string]: unknown;
};
export type ModuleFlowNode = Node<ModuleNodeData, "module">;

/** Render above the flow viewport so a neighbour cannot cover the tip and zoom never shrinks the text. */
function PortTip({ anchor, label, dismiss }: { anchor: HTMLElement; label: string; dismiss: () => void }) {
  const ref = useRef<HTMLDivElement>(null);
  const transform = useViewportStore((s) => s.transform);
  const canvas = anchor.closest("[data-testid=canvas]");
  useLayoutEffect(() => {
    const tip = ref.current;
    if (!tip || !canvas) return;
    const frame = canvas.getBoundingClientRect();
    const port = anchor.getBoundingClientRect();
    const left = port.left + (port.width - tip.offsetWidth) / 2 - frame.left;
    const above = port.top - frame.top - tip.offsetHeight - 8;
    tip.style.left = `${Math.max(8, Math.min(left, frame.width - tip.offsetWidth - 8))}px`;
    tip.style.top = `${above < 8 ? port.bottom - frame.top + 8 : above}px`;
  }, [canvas, anchor, label, transform]);
  useEffect(() => {
    const escape = (e: KeyboardEvent) => { if (e.key === "Escape") dismiss(); };
    window.addEventListener("keydown", escape);
    return () => window.removeEventListener("keydown", escape);
  }, [dismiss]);
  return canvas && createPortal(<div ref={ref} className="apl-port-tip" aria-hidden="true">{label}</div>, canvas);
}

function PortHandle({ nodeId, selected, port, index, side, link, tag }: { nodeId: string; selected: boolean; port: Port; index: number; side: "input" | "output"; link: ModuleNodeData["links"][string] | undefined; tag: { name: string; type: string; members: number } | undefined }) {
  const api = useStudioApi();
  const [anchor, setAnchor] = useState<HTMLElement | null>(null);
  const hot = useStudio((s) => !!tag && (s.hoverTag === tag.name || s.selectedTag === tag.name));
  // While a cable is dragged: ports that can take it light up, the rest dim.
  const drag = useStudio((s): "lit" | "dim" | undefined => {
    const f = s.dragFrom;
    if (!f) return;
    if (f.moduleId === nodeId) return f.portId === port.id ? "lit" : "dim";
    if (port.direction === f.direction) return "dim";
    const here = { moduleId: nodeId, portId: port.id, type: port.type };
    const [source, target] = f.direction === "output" ? [f, here] : [here, f];
    // Skip the full check for incompatible protocols on large canvases.
    if (!portTypesCompatible(source.type, target.type)) return "dim";
    return explainConnection(s.assembly, source, target, f.reconnecting) ? "dim" : "lit";
  });
  const label = `${port.name} (${port.type})${port.optional ? "" : ", required"}, ${side}, ${port.multiplicity === "one" ? "single cable" : "multiple cables"}${link ? `, ${link.count} plugged` : ""}${tag ? `, linked by name “${tag.name}” with ${tag.members - 1} other terminal${tag.members === 2 ? "" : "s"}` : ""}${port.description ? ` — ${port.description}` : ""}`;
  return (
    <Handle
      id={port.id}
      type={side === "input" ? "target" : "source"}
      position={side === "input" ? Position.Left : Position.Right}
      className="apl-handle"
      data-side={side}
      data-kind={side}
      data-port-id={port.id}
      data-drag={drag}
      style={{ top: portCenterY(index) }}
      data-connected={!!(link || tag)}
      role="button"
      tabIndex={selected ? 0 : -1}
      aria-haspopup="menu"
      aria-label={label}
      onMouseEnter={(e) => { if (!e.buttons) setAnchor(e.currentTarget); }}
      onMouseLeave={() => setAnchor(null)}
      onFocus={(e) => { if (e.currentTarget.matches(":focus-visible")) setAnchor(e.currentTarget); }}
      onBlur={() => setAnchor(null)}
      onKeyDown={(e) => {
        if (e.target !== e.currentTarget || !(["Enter", " ", "ContextMenu"].includes(e.key) || (e.shiftKey && e.key === "F10"))) return;
        e.preventDefault();
        e.stopPropagation();
        const r = e.currentTarget.getBoundingClientRect();
        api.getState().openMenu({ x: r.left, y: r.bottom, keyboard: true, target: { kind: "port", nodeId, portId: port.id } });
      }}
      onContextMenu={(e) => { e.preventDefault(); e.stopPropagation(); api.getState().openMenu({ x: e.clientX, y: e.clientY, target: { kind: "port", nodeId, portId: port.id } }); }}
    >
      <Jack kind={side} />
      {(link || tag) && <CableEnd side={side} color={link?.count === 1 ? link.color : undefined} type={link?.type ?? tag!.type} count={link?.count ?? 1} />}
      {port.id === "net" && <span className="apl-nic-led" data-testid="nic-led" data-side={side} data-linked={!!(link || tag)} aria-hidden="true" />}
      {tag && <TagStub side={side} tag={tag} hot={hot} onSelect={() => { api.getState().selectTag(tag.name); api.getState().openProps({ kind: "tag", id: tag.name }); }} onHover={(v) => api.getState().setHoverTag(v ? tag.name : null)} />}
      <span className="apl-port-label" data-testid="port-label" aria-hidden="true">{port.name}</span>
      {anchor && !drag && <PortTip anchor={anchor} label={label} dismiss={() => setAnchor(null)} />}
    </Handle>
  );
}

function ModuleNodeImpl({ id, data, selected }: NodeProps<ModuleFlowNode>) {
  const api = useStudioApi();
  const updateInternals = useUpdateNodeInternals();
  const instances = useLive((s) => (s.application ? (s.byModule[id] ?? null) : undefined));
  const hasAccessMenu = useSessions((s) => !!s.app && !!s.access?.observed && s.access.items.some((i) => i.module === id && i.kinds.length > 0));
  const service = useLive((s) => s.services[id]);
  // Nothing runs for a module that is only drawn: it has no live state, whatever is deployed.
  const live = instances === undefined || (data.runs !== "runs" && !instances) ? undefined : liveSummary(instances ?? undefined, service);
  const signature = `${data.inputs.map((p) => p.id).join(",")}|${data.outputs.map((p) => p.id).join(",")}|${data.width}x${data.height}`;
  useEffect(() => { updateInternals(id); }, [id, signature, updateInternals]);

  return (
    <div
      className="apl-node"
      data-testid="module-node"
      data-node-id={id}
      data-selected={selected ? "true" : "false"}
      data-status={data.status}
      data-component={data.inner > 0}
      data-runs={data.runs}
      style={{ width: data.width, height: data.height, ["--apl-node-w" as string]: `${data.width}px`, ["--apl-cat" as string]: categoryColor(data.category) }}
    >
      <div className="apl-node-header flex items-center gap-1 px-2 text-[11px] font-semibold leading-none" title={`${data.name} · ${data.className}${data.runs === "design" ? " · design only, not deployed" : ""}`}>
        <span className="min-w-0 flex-1 truncate leading-4">{data.name}{data.runs === "design" && <span className="sr-only">, design only</span>}</span>
        {data.inner > 0 && <span className="apl-comp-badge" data-testid="component-badge" title={`Component of ${data.inner} modules`}>▣ {data.inner}</span>}
        {data.status !== "ok" && (
          <StatusMark
            {...(data.status === "error" ? { shape: "diamond", tone: "error", label: "Has errors" } as const : { shape: "triangle", tone: "warning", label: "Has warnings" } as const)}
            testId="design-status"
            state={data.status}
          />
        )}
        {hasAccessMenu && (
          <button type="button" className="nodrag nopan inline-flex size-6 shrink-0 items-center justify-center rounded-field hover:bg-base-content/10 focus-visible:outline-2"
            data-testid="instance-access" aria-label={`Instance access for ${data.name}`} aria-haspopup="menu" title="Instance access"
            onDoubleClick={(e) => e.stopPropagation()}
            onClick={(e) => {
              e.stopPropagation();
              const r = e.currentTarget.getBoundingClientRect();
              api.getState().openMenu({ x: r.left, y: r.bottom, target: { kind: "sessions", id } });
            }}
          ><IconTerminal size={15} /></button>
        )}
        {live !== undefined && <StatusMark {...liveMark(live.state)} label={live.label} testId="live-status" state={live.state} />}
      </div>
      <div className="relative flex items-center justify-center" style={{ height: data.height - NODE.header - 2 }}>
        {data.icon ? <img src={data.icon} alt="" className="apl-logo" width={NODE.logo} height={NODE.logo} style={{ width: NODE.logo, height: NODE.logo }} draggable={false} data-testid="node-logo" /> : <div className="rounded bg-base-300" style={{ width: NODE.logo, height: NODE.logo }} />}
        <span className="apl-node-class" data-testid="node-class">{data.className}</span>
      </div>
      {data.inputs.map((p, i) => <PortHandle key={p.id} nodeId={id} selected={selected} port={p} index={i} side="input" link={data.links[p.id]} tag={data.tags[p.id]} />)}
      {data.outputs.map((p, i) => <PortHandle key={p.id} nodeId={id} selected={selected} port={p} index={i} side="output" link={data.links[p.id]} tag={data.tags[p.id]} />)}
      <NodeResizeControl
        className="apl-resize-control"
        position="bottom-right"
        minWidth={NODE.width}
        minHeight={data.minHeight}
        onResizeStart={() => api.getState().beginGesture()}
        onResizeEnd={() => api.getState().endGesture()}
        aria-label="Resize module"
      >
        <svg className="apl-resize-grip" viewBox="0 0 10 10" aria-hidden="true"><path d="M9 1L1 9M9 5L5 9" stroke="currentColor" strokeWidth="1.2" strokeLinecap="round" fill="none" /></svg>
      </NodeResizeControl>
    </div>
  );
}

export const ModuleNode = memo(ModuleNodeImpl);
