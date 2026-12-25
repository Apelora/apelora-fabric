import { useMemo } from "react";
import { encode } from "uqr";

/** A QR code drawn as one path. Dark on white in every theme, with the four empty squares around it that cameras need. */
export function QrCode({ text, label }: { text: string; label: string }) {
  const { size, path } = useMemo(() => {
    const qr = encode(text, { ecc: "M", border: 4 });
    return { size: qr.size, path: qr.data.flatMap((row, y) => row.map((dark, x) => (dark ? `M${x} ${y}h1v1h-1z` : ""))).join("") };
  }, [text]);
  return (
    <svg role="img" aria-label={label} viewBox={`0 0 ${size} ${size}`} className="size-44 shrink-0 rounded-box border border-base-300 bg-white" shapeRendering="crispEdges" data-testid="qr-code">
      <path d={path} className="fill-black" />
    </svg>
  );
}
