import { useEffect, useState } from "react";

/**
 * The sign-in page's illustration: servers on a grid, connected along the grid lines, with traffic
 * travelling between them and now and then a module moving from one server to another.
 * Decorative (hidden from assistive technology); still when the person asks for reduced motion.
 * Flat theme colours only: no gradients, masks or glows (the style contract in the
 * studio-design-system skill).
 */

type P = readonly [number, number];

const NODES: P[] = [
  [120, 160], [280, 120], [440, 200], [200, 320], [360, 320], [520, 360], [120, 440], [280, 480], [440, 480],
];

// Routes run along the grid lines between servers: [points, seconds per trip, start offset].
const ROUTES: [P[], number, number][] = [
  [[[120, 160], [120, 120], [280, 120]], 2.8, 0],
  [[[280, 120], [440, 120], [440, 200]], 3.2, 0.8],
  [[[440, 200], [440, 320], [360, 320]], 2.6, 1.6],
  [[[200, 320], [360, 320]], 2.2, 0.4],
  [[[120, 160], [120, 320], [200, 320]], 3, 2.2],
  [[[360, 320], [520, 320], [520, 360]], 2.4, 1.1],
  [[[200, 320], [200, 440], [120, 440]], 2.6, 2.8],
  [[[280, 480], [440, 480]], 2.2, 0.2],
  [[[360, 320], [360, 480], [440, 480]], 3.4, 1.9],
  [[[120, 440], [120, 480], [280, 480]], 2.8, 3.1],
];
// The module that moves between two servers (and back).
const MOVE: P[] = [[280, 120], [280, 240], [200, 240], [200, 320]];

// One theme colour per server, as literal class names so Tailwind sees them.
const TONES = [
  { fill: "fill-info", stroke: "stroke-info" },
  { fill: "fill-success", stroke: "stroke-success" },
  { fill: "fill-secondary", stroke: "stroke-secondary" },
  { fill: "fill-accent", stroke: "stroke-accent" },
] as const;
const toneAt = ([x, y]: P) => TONES[Math.max(0, NODES.findIndex(([nx, ny]) => nx === x && ny === y)) % TONES.length]!;

const d = (pts: P[]) => pts.map(([x, y], i) => `${i ? "L" : "M"}${x} ${y}`).join(" ");

function useReducedMotion() {
  const query = "(prefers-reduced-motion: reduce)";
  const [reduce, setReduce] = useState(() => typeof window !== "undefined" && !!window.matchMedia?.(query).matches);
  useEffect(() => {
    const m = window.matchMedia?.(query);
    if (!m) return;
    const on = () => setReduce(m.matches);
    m.addEventListener("change", on);
    return () => m.removeEventListener("change", on);
  }, []);
  return reduce;
}

export function SignInArt() {
  const still = useReducedMotion();
  return (
    <svg viewBox="0 -60 640 720" preserveAspectRatio="xMidYMid slice" className="h-full w-full" aria-hidden="true" focusable="false" data-testid="sign-in-art">
      <defs>
        <pattern id="apl-grid" width="40" height="40" patternUnits="userSpaceOnUse">
          <path d="M40 0H0V40" fill="none" className="stroke-base-content/5" strokeWidth="1" />
        </pattern>
      </defs>

      <rect y="-60" width="640" height="720" fill="url(#apl-grid)" />
      {ROUTES.map(([pts]) => (
        <path key={d(pts)} d={d(pts)} fill="none" className="stroke-base-content/15" strokeWidth="1.75" strokeLinecap="round" strokeLinejoin="round" />
      ))}

      {!still && ROUTES.map(([pts, dur, begin]) => (
        <circle key={`p-${d(pts)}`} r="3" className={toneAt(pts[0]!).fill} opacity="0">
          <animateMotion dur={`${dur}s`} begin={`${begin}s`} repeatCount="indefinite" path={d(pts)} />
          <animate attributeName="opacity" dur={`${dur}s`} begin={`${begin}s`} repeatCount="indefinite" values="0;0.9;0.9;0" keyTimes="0;0.1;0.85;1" />
        </circle>
      ))}

      {NODES.map((n, i) => {
        const tone = toneAt(n);
        return (
          <g key={`${n[0]}-${n[1]}`} transform={`translate(${n[0]} ${n[1]})`}>
            {!still && (
              <rect x="-12" y="-12" width="24" height="24" rx="7" fill="none" className={tone.stroke} strokeWidth="1.5" opacity="0">
                <animate attributeName="opacity" values="0.4;0" dur="2.6s" begin={`${(i * 0.7) % 3}s`} repeatCount="indefinite" />
                <animateTransform attributeName="transform" type="scale" values="1;1.9" dur="2.6s" begin={`${(i * 0.7) % 3}s`} repeatCount="indefinite" />
              </rect>
            )}
            <rect x="-12" y="-12" width="24" height="24" rx="7" className="fill-base-100 stroke-base-content/25" strokeWidth="1.5" />
            <rect x="-4" y="-4" width="8" height="8" rx="2.5" className={tone.fill} />
          </g>
        );
      })}

      {!still && (
        <rect x="-7" y="-7" width="14" height="14" rx="4" className="fill-base-100 stroke-primary" strokeWidth="2">
          <animateMotion dur="9s" repeatCount="indefinite" path={d(MOVE)} keyPoints="0;0;1;1;0" keyTimes="0;0.3;0.5;0.8;1" calcMode="spline" keySplines="0 0 1 1;0.65 0 0.35 1;0 0 1 1;0.65 0 0.35 1" />
        </rect>
      )}
    </svg>
  );
}
