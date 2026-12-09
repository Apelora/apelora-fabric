---
name: react-flow-interactions
description: Implement or debug React Flow (@xyflow/react v13) behavior in Studio — controlled nodes/edges, drag-and-drop from the catalog with screenToFlowPosition, connecting with validation, delete, selection, undo gestures, fit and zoom. Use for any canvas interaction work.
---

# React Flow interactions

Source: `apps/studio/src/components/canvas/AssemblyWorkspace.tsx`. Check the current API in `node_modules/@xyflow/react/dist/index.d.ts` and `node_modules/@xyflow/system/dist/index.d.ts` (or Context7/reactflow.dev) before relying on memory; v13 renamed and split several v12 APIs.

## Architecture

- Nodes/edges are **derived** from the zustand store (`useMemo`) and passed controlled. `onNodesChange`/`onEdgesChange` translate position, dimension (resize) and select changes into store actions; they ignore measurement-only dimension changes.
- v13 hands those callbacks a `NodeChangeset`/`EdgeChangeset` (from `@xyflow/system`), not an array: iterate it with `for…of` (changes come grouped per element, in order), look up one element's changes with `getForNode(id)`/`getForEdge(id)`, or `toArray()`. `applyNodeChanges(nodes, changeset)` takes the nodes first (v12 took the changes first).
- There is no `useStore` in v13: read React Flow state through the split stores, e.g. `useViewportStore((s) => s.transform[2])` for the zoom readout (re-renders on zoom only, unlike `useViewport()`).
- Deletion goes through `onDelete` (one history entry), not individual remove changes.
- Drags and resizes are transient: `onNodeDragStart` → `beginGesture`, `onNodeDragStop` → `endGesture` (one undo step, none if nothing changed).
- Catalog drop: `screenToFlowPosition({x: clientX, y: clientY})`, minus half the default node size so the node centres under the cursor. Payload is only the class id (MIME `application/x-apelora-class`). Click-add uses the canvas centre and `findFreeSpot`.
- Connections: `connectionMode=Loose`, then `orient()` swaps an input→output drag into output→input; `isValidConnection` calls `explainConnection`; `onConnectEnd` shows the reason when a drop on a handle is rejected.
- Initial/after-import fit uses `fitView` with retry/`measured` so bounds are right; shortcuts: `+`, `-`, `f`, Ctrl+Z/Ctrl+Shift+Z/Ctrl+Y.

## Pitfalls seen here

- v13 defaults differ from v12 where we depend on them, so `AssemblyWorkspace` pins them: `forceColorMode="light"` (v13 otherwise follows the system scheme and paints a dark background layer over the canvas on the winter/night themes), `elevateEdgesOnSelect={false}` (v13 raises a selected cable above the modules). React Flow's CSS is in `@layer xyflow`, so our unlayered rules win, and the pane cursor sits on `.react-flow__pane::before`: style both. Guarded in `tests/e2e/studio.spec.ts`.
- Controlled nodes without `measured` break `fitView` (only some nodes counted).
- Handles must be sized to the marker (9px) for edges to attach at the marker; widen only the hit area with a pseudo-element. Do not override the handle `transform`.
- Hover/focus styling must not use `transform` on handles.

## Acceptance

Specs for drag/drop at several zooms and after panning, connections (valid, wrong direction, type mismatch, duplicate), delete/undo/redo, and zoom shortcuts pass.
