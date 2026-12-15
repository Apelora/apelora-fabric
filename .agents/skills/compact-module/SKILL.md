---
name: compact-module
description: Build or change the Apelora module node — 128×96 compact card, 24px header, centered 30px logo, left inputs/right outputs, automatic height growth, resizing, density presets. Use when touching the node component, handle layout, or node sizing rules.
---

# Compact module node

Source: `apps/studio/src/components/canvas/ModuleNode.tsx`, geometry in `packages/assembly-model/src/geometry.ts`.

## Geometry (flow units, independent of zoom)

`NODE = {width 128, height 96, header 24, logo 30, portPitch 18}`; marker 9, hit area 18.
- `minModuleHeight(i, o) = max(96, 60 + 18·max(1,i,o))`; port centre `y = 42 + 18·index`.
- Density: compact 128×96, comfortable 152×112, expanded 178×150. Manually resized nodes (`custom`) keep their size; others follow the preset. Heights never go below the port minimum.
- Adding ports grows **only that node's height**, never its width or other nodes.

## Rules

1. Logo centered. Each port shows a short text label beside its ring (`Jack` in `Jack.tsx`), truncated to the space beside the logo (`--apl-node-w`); the full name/type/description is in the tooltip and `aria-label`. Labels are toggleable (`Aa`). Use short, lowercase catalog port names (`in`, `db`, `mon`).
2. Handle ids are port ids. After any port or size change `useUpdateNodeInternals(id)` must run (the node does this from a signature of ports and size).
3. Provide `measured` size on derived nodes so React Flow's fit/bounds are correct in controlled mode.
4. Resizing uses `NodeResizeControl` bottom-right with `minWidth 128`, `minHeight = minHeightForPorts`; begin/end call `beginGesture/endGesture` so it is one undo step.
5. Never use CSS zoom; zoom is the viewport transform.

## Acceptance

Playwright specs "compact nodes are 128×96…", "adding 3–8 ports grows only the affected node", and "moving, resizing and density changes keep edges anchored" pass. Edge anchoring is checked numerically against handle bounding boxes (±1.5 flow px).

## Cables and plugs

Ports are hollow rings (`Jack` in `Jack.tsx`, 9 flow units across); a connected port renders a `CableEnd` inside the handle (above the cable): the ring in the cable's darker outline colour with a centre dot in the cable colour (`cables.ts`), so connected and free differ by shape as well as colour. The cable (`CableEdge.tsx`) runs between the outer edges of the two rings (`sourceX`/`targetX` as React Flow gives them) and has no arrowhead: outputs right, inputs left give the direction. The `net` port's link light (`.apl-nic-led`) is the centre of its ring. The exported image (`features/export/image.ts`) draws the same rings. Multi-link ports show `×N`; single-link ports reject a second cable. Edge re-plugging uses React Flow's `edgesReconnectable`/`onReconnect` with `explainConnection(..., ignoreConnectionId)`. Anchoring tests (`expectEdgesAnchored`) assume the cable ends at the ring's outer edge. Per-cable colour overrides live in `editor.cables` (layout, never `spec`), are set with `setCableColor` and cleaned by `pruneCableStyles` on every store commit; `CableEdge` uses `data.color` before the protocol colour, and the error colour always wins for invalid cables.
