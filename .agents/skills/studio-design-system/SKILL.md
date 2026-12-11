---
name: studio-design-system
description: Apply the Apelora Studio visual design contract with Tailwind CSS 4 and daisyUI 5 — white shell, framed light-gray canvas, quiet neutral styling. Use for any change to Studio layout, theming, colors, spacing, or shared UI components.
---

# Studio design system

**Inputs:** the UI change requested. **Read first:** `.claude/skills/daisyui/SKILL.md` (usage + colors) and the component guide for any daisyUI component you use.

## Contract

| Area | Rule |
|---|---|
| Shell | White (`base-100`), near-black text; slim 48px header; small neutral buttons (`btn btn-sm`); exactly one `btn-primary` per toolbar or view: Publish version… in an application's designer, Export in the assembly library, the header's New application on the applications page (cards' and rows' Open and the empty state's button are plain `btn`) |
| Catalog (left) | 160–200px, scrolls independently, two-level collapsible menu (category → subcategory, counts, first category open, state remembered), 2-column compact tiles with logos; sentence-case headers (category semibold with its colour dot, subcategory indented and lighter), no spaced capitals |
| Canvas | Separate framed workspace: `--apl-canvas` `#F7F7F8`, 1px border, 12px radius, at most one soft frame shadow, title strip with three neutral dots, name, zoom. Dotted grid optional and faint |
| Inspector (right) | 210–270px, white, labelled fields |
| Colors | daisyUI semantic tokens only (`base-*`, `neutral`, `error`…). No `dark:` with daisyUI colors. Product logos keep vendor colors. No hard-coded grays for text |
| Themes | `light` (approved baseline, custom neutral primary), `winter`, `night`; set `--noise: 0` |
| Avoid | Gradients (also in SVG: no `linearGradient`, `radialGradient`, masks or glow filters), glassmorphism, big status banners, heavy shadows (popovers, menus and floating windows use `border border-base-300` with at most `shadow-sm`), oversized cards |
| Text contrast | 4.5:1 for text: muted text is `text-base-content/70` at least (`/50` is about 3.3:1 on white, `/60` is borderline), also for `.menu-title` (daisyUI draws it at 40%). Never `text-warning` for text: show a warning as `text-warning-content` on `bg-warning/15` with an icon (Overview's stale note; the Console's `WarningText`). Red is the theme's own `--color-error` (`oklch(53% 0.21 27)`, set in both apps' light theme and the Studio's winter, with `--color-error-content` near white): `text-error` reads 5.9:1 on base-100 and 5.5:1 on base-200, a `btn-error` 5.5:1; never lighten or mix it per app. Tests: the `error colour` tests in `studio.spec.ts` and `fabric-console.spec.ts` (`contrastRatio` in `tests/e2e/helpers.ts`) |
| Disabled buttons | Every disabled `.btn` keeps daisyUI's disabled colour, also a red one: one unlayered rule in each app's `index.css` overrides `text-error` and the like, so a disabled Stop or Delete… never looks available. Do not undo it per button. Tests: the disabled-colour tests in `studio-applications.spec.ts` and `fabric-console-operations.spec.ts` |
| Words on screen | No commands, repository paths, setting names or raw event keys: say what to do and link the published page (`DocsLink` and `DOCS` in `components/chrome/DocsLink.tsx`; the Console's `DocsLink` in `components/ui.tsx` with `DOCS` and `settingDoc` in `lib/docs.ts`), opening in a new tab. A setting name stays where the setting is the subject (Administration → Settings). A page or dialog intro is one sentence; steps, lists and reasons go behind a disclosure (the Console's `LearnMore`) or the docs link. Counts use `plural` from `@apelora/assembly-model`; an acronym is spelled out where a screen first uses it |
| Click targets | 24 px at least: a checkbox or radio and its words are one `<label className="flex min-h-6 items-center …">`; `<summary>` gets `min-h-6 py-1`; small text links (breadcrumbs, "Open alerts") get `inline-flex min-h-6 items-center`. Tests: `expectTargets` in `tests/e2e/helpers.ts` (layout size, so a dialog still scaling in does not count) |
| Status | Never colour alone: `StatusMark` (`components/canvas/StatusMark.tsx`) draws a 9 px shape (circle fine, triangle attention, diamond failing, ring absent) with its name as `role="img"` and tooltip; it fits the 24 px node header |
| Mock label | "Mock · …" until the data is real, in the Console's words: "Mock · not a real cluster" for a control plane on mock data (the applications' header, `AppShell`, from the control plane's health; the designer's live badge; the capacity panel), "Mock · Design only" where nothing is deployed. One label per page |
| Pages | Every page outside the designer sits in `PageShell` (`components/applications/common.tsx`: `max-w-6xl`, `px-4 py-6`, `gap-6`) and has one `h1`, then `h2`, `h3` in order without skipping a level; the designer's `h1` is visually hidden (`Designer of <app>`, `Assembly library: <name>`) |
| Phones (390 px) | No sideways page scroll. A table wider than the screen sits in `ScrollTable`, which becomes a named, focusable region (`role="region"`, `tabIndex=0`) only while it overflows. Below `md` the catalog is hidden and `NarrowScreenNote` (`components/chrome/NarrowScreenNote.tsx`) says the canvas needs a wider screen and links to the Applications list and the application's other pages. Tests: `tests/e2e/studio-phone.spec.ts` |
| Type | Sizes from the scale only: `text-xs` (12 px) is the smallest, never `text-[11px]` or `text-[10px]`. Exempt: what the canvas draws in flow units (module nodes, port, link and tag labels; set by the node contract) and daisyUI's own `btn-xs` and `badge-xs`. Labels inside panels and menus are sentence case `text-xs font-semibold text-base-content/70`, no spaced capitals. The node title has `leading-4`, so its descenders survive every zoom step. Tests: `tests/e2e/studio-scale.spec.ts` |
| Spacing | Hand-set spacing is 4, 8, 12, 16 or 24 px (Tailwind 1, 2, 3, 4, 6; 8 for a list's bullet indent inside a box): no `0.5`, `1.5`, `2.5`, `5` or `7` steps. daisyUI's internals stay as they are (the 6 px gap inside buttons, the 28 px select padding). The designer's `main` inset is `p-4`, like `PageShell`; dialog bodies `p-6`; catalog rows `min-h-7`, one height |
| Scrolling | A list or panel that scrolls inside a box carries `.scroll-cue` (`styles/index.css` of both apps): a stable 8 px gutter and a thumb that stays visible, so a row cut at the edge reads as "more below". It resets `scrollbar-color`, which daisyUI sets on the root and which otherwise switches Chromium's styled scrollbar off (overlay bars that hide again). Where the gutter would cost a label its line, it replaces the box's right padding (the catalog list). Headless Chromium hides scrollbars: a test that measures one launches with `ignoreDefaultArgs: ["--hide-scrollbars"]` |
| Hover | Hover-only looks (the resize grip, a cable's hover outline) sit in `@media (hover: hover)`, so a tap does not leave them on; nothing scales on hover. Port handles keep their own rules |
| Choices and tabs | Custom radio groups (`role="radiogroup"` + `role="radio"` buttons) and tablists use `components/chrome/roving.ts`: `tabStop(i, chosen)` for a roving tabindex and `moveChoice` on the container (arrows, Home, End move and choose). Links that navigate between pages are a `<nav>` with `aria-current="page"`, never `role="tab"` |

## Procedure

1. Use daisyUI classes first, Tailwind utilities second, custom CSS last (`apps/studio/src/styles/index.css`).
2. Use the default component variant unless a variant is required.
3. Keep canvas-specific surfaces on `--apl-canvas*` variables, not on `base-*`.
4. Check light, winter and night; contrast must stay readable.

## Dialogs

Every Studio dialog is a real modal through `useModal` (`components/chrome/useModal.ts`): spread it on `<dialog className="modal modal-open">` and render the component only while the dialog is open (an outer component decides, as `ModuleDesigner` and `ComponentDialog` do). It opens with `showModal()` (the page behind is inert, Tab stays inside), stops every key at the dialog so canvas shortcuts and the properties window never act behind it, closes on Escape unless `{ escape: false }` (the draft conflict needs an answer; a live terminal keeps Escape), and returns focus to the opener. Where one dialog replaces another (loading, then the session; version picker, then the deploy review), the parent calls `useReturnFocus()`. `Modal` is the titled shell built on it. Tests: `tests/e2e/studio-dialogs.spec.ts`.

## Verification / acceptance

- `npm run typecheck && npm run lint && npx playwright test` pass (the visual-contract specs assert catalog/inspector white, canvas `rgb(247,247,248)`, 12px radius, panel widths).
- Screenshot at 1440×900 and 1280×800 reviewed (`SCREENSHOTS=1 npx playwright test tests/e2e/screenshots.spec.ts`).

## Motion

Use the tokens in `styles/index.css` (`--apl-dur-fast/--apl-dur/--apl-dur-slow`, `--apl-ease`) and `features/editor/motion.ts` (`ms()` for programmatic durations). Animate opacity/translate only where geometry is measured (nodes); every animation must collapse under `prefers-reduced-motion`. The full table is in `docs/architecture/STUDIO-UI-SPEC.md`.
