import { cableColor, cableOutline } from "./cables";

/** A recessed RJ45 socket. Keep the notch and contacts legible at nine flow units. */
export function Jack({ kind, className = "" }: { kind: "input" | "output"; className?: string }) {
  return (
    <svg className={`apl-jack ${className}`} data-kind={kind} viewBox="0 0 9 9" aria-hidden="true" focusable="false">
      <rect width="9" height="9" rx="1.5" fill="currentColor" />
      <path d="M1 3H3V1.5H6V3H8V8H1Z" fill="var(--color-base-100)" />
      <path d="M2.5 5.5V8M4.5 5.5V8M6.5 5.5V8" stroke="currentColor" />
    </svg>
  );
}

/** One boot joins the wire to the socket, mirrored at the output end. */
export function PlugHead({ side, type, count, color }: { side: "input" | "output"; type: string; count: number; color?: string | undefined }) {
  const fill = color ?? cableColor(type);
  const edge = cableOutline(fill);
  return (
    <>
      <svg className="apl-plug" data-side={side} data-testid="plug-head" data-type={type} viewBox="0 0 15 9" aria-hidden="true" focusable="false">
        <path d="M0 3H2L4 1.5H7V7.5H4L2 6H0Z" fill={edge} />
        <rect x="5.5" y=".5" width="9" height="8" rx="1.5" fill={fill} stroke={edge} />
        <path d="M8 1V8" stroke={edge} />
        <path d="M10 2.5H13M10 4.5H13M10 6.5H13" stroke="var(--color-base-100)" />
      </svg>
      {count > 1 && <span className="apl-plug-count" data-side={side} data-testid="plug-count" aria-label={`${count} cables`}>×{count}</span>}
    </>
  );
}
