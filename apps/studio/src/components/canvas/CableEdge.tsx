import { BaseEdge, EdgeLabelRenderer, getBezierPath, getSmoothStepPath, type Edge, type EdgeProps } from "@xyflow/react";
import { cableColor, cableOutline } from "./cables";

export type CableData = { type: string; label?: string; color?: string; invalid?: boolean; angled?: boolean; [key: string]: unknown };
export type CableFlowEdge = Edge<CableData, "cable">;

/**
 * A cable: coloured by protocol unless the user picked a colour. It runs from the outer edge of an
 * output's ring (always on a module's right) to the outer edge of an input's ring (always on the
 * left), so the sides give the direction and the cable needs no arrowhead.
 */
export function CableEdge({ id, sourceX, sourceY, targetX, targetY, sourcePosition, targetPosition, data }: EdgeProps<CableFlowEdge>) {
  const sx = sourceX;
  const tx = targetX;
  const [path, lx, ly] = data?.angled
    ? getSmoothStepPath({ sourceX: sx, sourceY, sourcePosition, targetX: tx, targetY, targetPosition, borderRadius: 6, offset: 14 })
    : getBezierPath({ sourceX: sx, sourceY, sourcePosition, targetX: tx, targetY, targetPosition });
  const type = data?.type ?? "tcp";
  // An invalid cable is always shown in the error colour, even when the user chose a colour.
  const base = data?.color ?? cableColor(type);
  const color = data?.invalid ? "var(--color-error)" : base;
  return (
    <>
      <path d={path} fill="none" className="apl-cable-outline" style={{ stroke: data?.invalid ? "var(--color-error)" : cableOutline(base) }} />
      <BaseEdge id={id} path={path} pathLength={1} interactionWidth={18} className={`apl-cable ${data?.invalid ? "apl-cable-invalid" : ""}`} style={{ stroke: color }} />
      {data?.label && (
        <EdgeLabelRenderer>
          <div className="apl-link-label nodrag nopan" data-testid="link-label" style={{ transform: `translate(-50%, -50%) translate(${lx}px, ${ly}px)` }}>{data.label}</div>
        </EdgeLabelRenderer>
      )}
    </>
  );
}
