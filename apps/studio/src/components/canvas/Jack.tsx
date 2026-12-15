import { cableColor, cableOutline } from "./cables";

/** A free port: a hollow ring, nine flow units across. The handle around it is the 18-unit pointer target. */
export function Jack({ kind, className = "" }: { kind: "input" | "output"; className?: string }) {
  return (
    <svg className={`apl-jack ${className}`} data-kind={kind} viewBox="0 0 9 9" aria-hidden="true" focusable="false">
      <circle cx="4.5" cy="4.5" r="3.75" fill="var(--color-base-100)" stroke="currentColor" strokeWidth="1.5" />
    </svg>
  );
}

/**
 * A connected port: the ring takes the cable's colour and gains a centre dot, so a connected port
 * differs from a free one by shape as well as by colour. Several cables on one port show a count.
 */
export function CableEnd({ side, type, count, color }: { side: "input" | "output"; type: string; count: number; color?: string | undefined }) {
  const fill = color ?? cableColor(type);
  return (
    <>
      <svg className="apl-cable-end" data-side={side} data-testid="cable-end" data-type={type} viewBox="0 0 9 9" aria-hidden="true" focusable="false">
        <circle cx="4.5" cy="4.5" r="3.75" fill="var(--color-base-100)" stroke={cableOutline(fill)} strokeWidth="1.5" />
        <circle data-part="dot" cx="4.5" cy="4.5" r="1.75" fill={fill} />
      </svg>
      {count > 1 && <span className="apl-cable-count" data-side={side} data-testid="cable-count" aria-label={`${count} cables`}>×{count}</span>}
    </>
  );
}
