import { useEffect, useRef, useState } from "react";
import { useReactFlow } from "@xyflow/react";
import { useStudio, useStudioApi } from "../../features/editor/context";
import { canvasBridge } from "../../features/editor/bridge";
import { IconCircle, IconLayout, IconMap, IconNote, IconRounded, IconSquare, IconTriangle, IconCursor, IconFit, IconFocus, IconGrid, IconHand, IconMagnet, IconMinus, IconPlus } from "../icons";
import { ms } from "../../features/editor/motion";

/**
 * The design's name. It reads as a label; double-click it (or press Enter or F2 while it has focus)
 * to edit. Enter or leaving the field saves, Escape keeps the old name. An application's name is
 * fixed, because its instances are named after it, so there double-click explains that instead.
 */
function NameLabel({ name, renamable, onRename, onFixed }: { name: string; renamable: boolean; onRename: (n: string) => void; onFixed: () => void }) {
  const [editing, setEditing] = useState(false);
  const input = useRef<HTMLInputElement>(null);
  const label = useRef<HTMLButtonElement>(null);
  const cancelled = useRef(false);
  useEffect(() => { if (editing) { input.current?.focus(); input.current?.select(); } }, [editing]);
  const start = () => { if (renamable) { cancelled.current = false; setEditing(true); } else onFixed(); };
  const finish = (save: boolean) => {
    setEditing(false);
    if (save) onRename(input.current?.value ?? name);
    requestAnimationFrame(() => label.current?.focus());
  };
  if (editing) {
    return (
      <input
        ref={input}
        defaultValue={name}
        aria-label="Name"
        data-testid="assembly-name-input"
        maxLength={80}
        className="input input-xs h-6 w-48 min-w-0 flex-1 text-xs font-medium sm:flex-none"
        onBlur={() => { if (!cancelled.current) finish(true); }}
        onKeyDown={(e) => {
          if (e.key === "Enter") { e.preventDefault(); finish(true); }
          else if (e.key === "Escape") { e.preventDefault(); cancelled.current = true; finish(false); }
        }}
      />
    );
  }
  return (
    <button
      ref={label}
      type="button"
      data-testid="assembly-name"
      title={renamable ? "Double-click to rename" : "An application's name cannot change: its instances are named after it"}
      className="h-6 max-w-48 min-w-0 flex-1 cursor-text truncate rounded px-2 text-left text-xs font-medium hover:bg-base-200 sm:flex-none"
      onDoubleClick={start}
      onKeyDown={(e) => { if (e.key === "Enter" || e.key === "F2") { e.preventDefault(); start(); } }}
    >{name}</button>
  );
}

export function CanvasStrip({ zoom, renamable = true }: { zoom: number; renamable?: boolean }) {
  const api = useStudioApi();
  const name = useStudio((s) => s.assembly.metadata.name);
  const showGrid = useStudio((s) => s.showGrid);
  const snap = useStudio((s) => s.snap);
  const showLabels = useStudio((s) => s.showLabels);
  const cableStyle = useStudio((s) => s.cableStyle);
  const routing = useStudio((s) => s.routing);
  const tool = useStudio((s) => s.tool);
  const minimap = useStudio((s) => s.minimap);
  // Count modules and zones; cables (which the selection box also picks up) only count when nothing else is selected.
  const nSel = useStudio((s) => { const n = s.selection.nodes.length + (s.selection.shapes?.length ?? 0); return n > 0 ? n : s.selection.edges.length; });
  const selected = useStudio((s) => s.selection.nodes);
  const { zoomIn, zoomOut, fitView, screenToFlowPosition } = useReactFlow();

  return (
    <div className="apl-canvas-strip flex h-9 shrink-0 items-center gap-3 px-3">
      <div className="flex items-center gap-1.5" aria-hidden="true">
        <span className="size-2.5 rounded-full bg-base-content/15" /><span className="size-2.5 rounded-full bg-base-content/15" /><span className="size-2.5 rounded-full bg-base-content/15" />
      </div>
      <div className="join" role="group" aria-label="Tool">
        <button className={`btn btn-xs join-item ${tool === "select" ? "btn-active" : ""}`} aria-pressed={tool === "select"} title="Select tool (V): click, or drag a box to select several. Hold Space to pan." aria-label="Select tool" data-testid="tool-select" onClick={() => api.getState().setTool("select")}><IconCursor size={14} /></button>
        <button className={`btn btn-xs join-item ${tool === "pan" ? "btn-active" : ""}`} aria-pressed={tool === "pan"} title="Pan tool (H): drag to move the view" aria-label="Pan tool" data-testid="tool-pan" onClick={() => api.getState().setTool("pan")}><IconHand size={14} /></button>
      </div>
      <NameLabel name={name} renamable={renamable} onRename={(n) => api.getState().renameAssembly(n)} onFixed={() => api.getState().toast("info", "An application's name cannot be changed: its instances are named after it. Create a new application to use another name.")} />
      {nSel > 0 && <span className="hidden text-[11px] text-base-content/75 md:inline" data-testid="selection-info" aria-live="polite">{nSel} selected</span>}
      <div className="dropdown" data-testid="shapes-dropdown">
        <button tabIndex={0} className="btn btn-xs" aria-label="Add zone or shape" title="Add a zone: a labelled shape behind modules" data-testid="shapes-button"><IconSquare size={14} /><span className="hidden sm:inline">Zones</span></button>
        <ul tabIndex={0} className="menu dropdown-content z-30 mt-1 w-44 rounded-box border border-base-300 bg-base-100 p-1 text-xs shadow-sm">
          {([["rect", "Square", IconSquare], ["ellipse", "Circle", IconCircle], ["rounded", "Rounded square", IconRounded], ["triangle", "Triangle", IconTriangle], ["note", "Sticky note", IconNote]] as const).map(([k, label, I]) => (
            <li key={k}><button type="button" data-testid={`add-shape-${k}`} onClick={() => { const el = canvasBridge.el; const r = el?.getBoundingClientRect(); const c = r ? screenToFlowPosition({ x: r.left + r.width / 2, y: r.top + r.height / 2 }) : undefined; api.getState().addShapeAt(k, c, true); (document.activeElement as HTMLElement | null)?.blur(); }}><I size={14} />{label}</button></li>
          ))}
          <li className="menu-title px-2 pt-1 text-[10px] text-base-content/70" role="presentation">Select modules first, then right-click → Wrap in zone</li>
        </ul>
      </div>
      <button type="button" className="btn btn-xs" title="Tidy layout: arrange left to right along the cables (Shift+T)" aria-label="Tidy layout" data-testid="tidy" onClick={() => api.getState().tidy()}><IconLayout size={14} /><span className="hidden lg:inline">Tidy</span></button>
      <div className="ml-auto flex items-center gap-1.5">
        <div className="join" role="group" aria-label="Canvas options">
          <button className={`btn btn-xs join-item ${showGrid ? "btn-active" : ""}`} aria-pressed={showGrid} title="Toggle grid" aria-label="Toggle grid" onClick={() => api.getState().setShowGrid(!showGrid)}><IconGrid size={14} /></button>
          <button className={`btn btn-xs join-item ${showLabels ? "btn-active" : ""}`} aria-pressed={showLabels} title="Show port and link labels" aria-label="Port and link labels" data-testid="toggle-labels" onClick={() => api.getState().setShowLabels(!showLabels)}><span className="text-[10px] font-semibold leading-none">Aa</span></button>
          <button className={`btn btn-xs join-item ${cableStyle === "cable" ? "btn-active" : ""}`} aria-pressed={cableStyle === "cable"} title={cableStyle === "line" ? "Switch to thick patch-cable look" : "Switch to thin line look"} aria-label="Cable style" data-testid="toggle-cable-style" onClick={() => api.getState().setCableStyle(cableStyle === "line" ? "cable" : "line")}><svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth={cableStyle === "cable" ? 4 : 1.6} strokeLinecap="round" aria-hidden="true"><path d="M3 18C9 18 9 6 15 6h6" /></svg></button>
          <button className={`btn btn-xs join-item ${routing === "angled" ? "btn-active" : ""}`} aria-pressed={routing === "angled"} title={routing === "angled" ? "Switch to curved cables" : "Switch to right-angle cables"} aria-label="Cable routing" data-testid="toggle-routing" onClick={() => api.getState().setRouting(routing === "angled" ? "curved" : "angled")}><svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true"><path d={routing === "angled" ? "M3 18H12V6H21" : "M3 18C9 18 9 6 15 6H21"} /></svg></button>
          <button className={`btn btn-xs join-item ${minimap ? "btn-active" : ""}`} aria-pressed={minimap} title="Overview map" aria-label="Overview map" data-testid="toggle-minimap" onClick={() => api.getState().setMinimap(!minimap)}><IconMap size={14} /></button>
          <button className={`btn btn-xs join-item ${snap ? "btn-active" : ""}`} aria-pressed={snap} title="Snap to grid" aria-label="Snap to grid" onClick={() => api.getState().setSnap(!snap)}><IconMagnet size={14} /></button>
        </div>
        <div className="join" role="group" aria-label="Zoom">
          <button className="btn btn-xs join-item" title="Zoom out (−)" aria-label="Zoom out" onClick={() => void zoomOut({ duration: ms(150) })}><IconMinus size={14} /></button>
          <span className="btn btn-xs join-item pointer-events-none w-12 font-normal tabular-nums" data-testid="zoom-level" aria-live="polite">{Math.round(zoom * 100)}%</span>
          <button className="btn btn-xs join-item" title="Zoom in (+)" aria-label="Zoom in" onClick={() => void zoomIn({ duration: ms(150) })}><IconPlus size={14} /></button>
          <button className="btn btn-xs join-item" title="Fit to view (F)" aria-label="Fit to view" onClick={() => void fitView({ padding: 0.2, maxZoom: 1.2, duration: ms(250) })}><IconFit size={14} /></button>
          <button className="btn btn-xs join-item" title="Zoom to selection" aria-label="Zoom to selection" disabled={selected.length === 0} onClick={() => void fitView({ nodes: selected.map((id) => ({ id })), padding: 0.6, maxZoom: 1.5, duration: ms(250) })}><IconFocus size={14} /></button>
        </div>
      </div>
    </div>
  );
}
