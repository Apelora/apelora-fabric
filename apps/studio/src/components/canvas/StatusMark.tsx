/**
 * A status drawn as a shape and a colour, never colour alone: a filled circle is fine, a triangle
 * needs attention, a diamond is failing, a ring is not there. 9 px, so it fits the 24 px node
 * header; the name is on the mark (role img) and in its tooltip.
 */
export type MarkShape = "circle" | "triangle" | "diamond" | "ring";
export type MarkTone = "success" | "warning" | "error" | "neutral";

const TONE: Record<MarkTone, string> = {
  success: "text-success",
  warning: "text-warning",
  error: "text-error",
  neutral: "text-base-content/60",
};

function Shape({ shape }: { shape: MarkShape }) {
  switch (shape) {
    case "circle": return <circle cx="5" cy="5" r="4" />;
    case "triangle": return <path d="M5 0.8 9.5 9H0.5Z" strokeLinejoin="round" />;
    case "diamond": return <path d="M5 0.5 9.5 5 5 9.5 0.5 5Z" strokeLinejoin="round" />;
    case "ring": return <circle cx="5" cy="5" r="3.6" />;
  }
}

export function StatusMark({ shape, tone, label, testId, state }: { shape: MarkShape; tone: MarkTone; label: string; testId: string; state?: string }) {
  return (
    <span className={`apl-mark inline-flex shrink-0 ${TONE[tone]}`} role="img" aria-label={label} title={label} data-testid={testId} data-state={state} data-shape={shape}>
      <svg viewBox="0 0 10 10" width="9" height="9" aria-hidden="true" focusable="false"><Shape shape={shape} /></svg>
    </span>
  );
}

/** A module's live state (from liveSummary) as a mark. */
export function liveMark(state: string): { shape: MarkShape; tone: MarkTone } {
  if (state === "Running") return { shape: "circle", tone: "success" };
  if (state === "absent") return { shape: "ring", tone: "neutral" };
  if (state === "Unhealthy") return { shape: "diamond", tone: "error" };
  return { shape: "triangle", tone: "warning" };
}
