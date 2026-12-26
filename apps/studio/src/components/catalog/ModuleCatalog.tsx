import { useCallback, useId, useMemo, useRef, useState, type ReactNode } from "react";
import { useReactFlow } from "@xyflow/react";
import { MODULE_CLASSES, logoUrl } from "@apelora/module-catalog";
import { categoryColor } from "../../features/editor/categories";
import { draftFromClass, emptyDraft, useCustomCatalog } from "../../features/catalog/customCatalog";
import { whatRuns } from "../../features/catalog/runs";
import { catalogTree, isOpen, searchCatalog, setAll, type CategoryGroup } from "../../features/catalog/groups";
import { DENSITY_SIZE, currentClasses, type ModuleClass } from "@apelora/assembly-model";
import { useStudioApi } from "../../features/editor/context";
import { loadCatalogOpen, loadCatalogRuns, saveCatalogOpen, saveCatalogRuns } from "../../features/editor/persistence";
import { readCatalog } from "../../features/applications/transfer";
import { catalogFile, saveText } from "../../features/export/file";
import { canvasBridge, CATALOG_MIME } from "../../features/editor/bridge";
import { IconChevron, IconDown, IconDownload, IconPencil, IconPlus, IconSearch, IconUp, IconUpload } from "../icons";

function Tile({ cls, onAdd, onEdit }: { cls: ModuleClass; onAdd: (c: ModuleClass) => void; onEdit: (c: ModuleClass, editing: boolean) => void }) {
  const url = logoUrl(cls.iconAssetPath);
  const drawn = whatRuns(cls) === "design";
  return (
    <div className="group relative min-w-0" style={{ ["--apl-cat" as string]: categoryColor(cls.category) }}>
    <button
      type="button"
      draggable
      data-testid="catalog-tile"
      data-class-id={cls.id}
      data-runs={whatRuns(cls)}
      aria-label={`Add ${cls.displayName}${drawn ? ", design only" : ""}`}
      title={`${cls.displayName} — ${cls.summary}\n${drawn ? "Design only: you can draw it, but not deploy it yet.\n" : ""}Drag onto the canvas, or click to add.`}
      onDragStart={(e) => { e.dataTransfer.setData(CATALOG_MIME, cls.id); e.dataTransfer.effectAllowed = "copy"; }}
      onClick={() => onAdd(cls)}
      className="apl-tile-accent flex h-18 w-full cursor-grab flex-col items-center justify-center gap-1 rounded-box border border-base-300 bg-base-100 p-1 text-xs data-[runs=design]:border-dashed data-[runs=design]:border-base-content/40 leading-tight transition-colors active:bg-base-200 focus-visible:outline-2 focus-visible:outline-offset-1 focus-visible:outline-base-content active:cursor-grabbing"
    >
      {url ? <img src={url} alt="" width={28} height={28} className="apl-logo size-7" draggable={false} /> : <span className="size-7 rounded bg-base-300" />}
      <span className="line-clamp-2 w-full overflow-hidden text-ellipsis text-center font-medium">{cls.displayName}</span>
    </button>
    {!cls.composition && <button
      type="button"
      className="btn btn-ghost btn-xs btn-square absolute right-0 top-0 size-6 bg-base-100 opacity-0 group-focus-within:opacity-100 group-hover:opacity-100 [@media(hover:none)]:opacity-100"
      aria-label={cls.custom ? `Edit ${cls.displayName}` : `Customize a copy of ${cls.displayName}`}
      title={cls.custom ? "Edit this custom module" : "Make an editable custom copy"}
      data-testid="tile-edit"
      onClick={() => onEdit(cls, !!cls.custom)}
    ><IconPencil size={13} /></button>}
    </div>
  );
}

function Tiles({ items, onAdd, onEdit }: { items: readonly ModuleClass[]; onAdd: (c: ModuleClass) => void; onEdit: (c: ModuleClass, editing: boolean) => void }) {
  return <div className="apl-catalog-grid grid grid-cols-2 gap-2 pb-2 pt-1">{items.map((c) => <Tile key={`${c.id}@${c.version}`} cls={c} onAdd={onAdd} onEdit={onEdit} />)}</div>;
}

const Chevron = ({ open }: { open: boolean }) => (
  <span className={`inline-flex shrink-0 text-base-content/70 transition-transform ${open ? "rotate-90" : ""}`} aria-hidden="true"><IconChevron size={12} /></span>
);

/** A disclosure header: a heading that holds the button which opens and closes its group. */
function Disclosure({ level, open, controls, onToggle, label, count, testId, children }: {
  level: 1 | 2; open: boolean; controls: string; onToggle: () => void; label: string; count: number; testId: string; children?: ReactNode;
}) {
  const Heading = level === 1 ? "h2" : "h3";
  const look = level === 1
    ? "min-h-7 gap-2 py-1 text-xs font-semibold aria-expanded:bg-base-200"
    : "min-h-7 gap-1 py-1 text-xs text-base-content/75";
  return (
    <Heading className={level === 1 ? "m-0" : "m-0 ml-4"}>
      <button
        type="button"
        aria-expanded={open}
        aria-controls={controls}
        data-testid={testId}
        onClick={onToggle}
        className={`flex w-full items-center rounded px-1 text-left hover:bg-base-200 focus-visible:outline-2 focus-visible:-outline-offset-2 focus-visible:outline-base-content ${look}`}
      >
        {children}
        <span className="min-w-0 flex-1 break-words leading-snug">{label}</span>
        <span className="flex shrink-0 items-center gap-1">
          <span className="text-xs font-normal tabular-nums text-base-content/70" aria-label={`${count} module${count === 1 ? "" : "s"}`}>{count}</span>
          <Chevron open={open} />
        </span>
      </button>
    </Heading>
  );
}

function CustomActions({ count }: { count: number }) {
  const api = useStudioApi();
  const input = useRef<HTMLInputElement>(null);
  return (
    <div className="mb-1 flex items-center gap-1">
      <button type="button" className="btn btn-xs min-w-0 flex-1 px-1" data-testid="new-module" onClick={() => useCustomCatalog.getState().openDesigner(emptyDraft())}><IconPlus size={12} />Create module…</button>
      <div className="flex gap-1">
        <button type="button" className="btn btn-xs btn-ghost btn-square" aria-label="Export custom modules" title="Export custom modules" data-testid="catalog-export" disabled={count === 0} onClick={() => { const file = catalogFile(currentClasses(useCustomCatalog.getState().classes)); saveText(file.name, file.text); }}><IconDownload size={14} /></button>
        <button type="button" className="btn btn-xs btn-ghost btn-square" aria-label="Import custom modules" title="Import custom modules" data-testid="catalog-import" onClick={() => input.current?.click()}><IconUpload size={14} /></button>
      </div>
      <input ref={input} type="file" accept="application/json,.json" hidden data-testid="catalog-import-input" onChange={(e) => {
        const f = e.target.files?.[0];
        e.target.value = "";
        if (!f) return;
        void readCatalog(f).then((r) => {
          if (!r.ok) { api.getState().setImportErrors(r.errors); return; }
          api.getState().toast("success", r.added === 0 ? "Those modules are already in this catalog." : `Imported ${r.added} custom module${r.added === 1 ? "" : "s"}.`);
        });
      }} />
    </div>
  );
}

export function ModuleCatalog() {
  const api = useStudioApi();
  const { screenToFlowPosition } = useReactFlow();
  const uid = useId();
  const search = useRef<HTMLInputElement>(null);
  const list = useRef<HTMLDivElement>(null);
  const clearSearch = () => { setQuery(""); search.current?.focus(); };
  const [query, setQuery] = useState("");
  const [open, setOpen] = useState<Record<string, boolean>>(loadCatalogOpen);
  const searching = query.trim().length > 0;

  const saved = useCustomCatalog((s) => s.classes);
  const custom = useMemo(() => currentClasses([...MODULE_CLASSES, ...saved]).filter((c) => c.custom), [saved]);
  const [runsOnly, setRunsOnly] = useState(loadCatalogRuns);
  const every = useMemo(() => [...MODULE_CLASSES, ...custom], [custom]);
  const running = useMemo(() => every.filter((c) => whatRuns(c) !== "design"), [every]);
  const all = runsOnly ? running : every;
  const tree = useMemo(() => catalogTree(all), [all]);
  const results = useMemo(() => searchCatalog(all, query), [all, query]);
  const matches = results.reduce((n, g) => n + g.items.length, 0);

  const remember = useCallback((next: Record<string, boolean>) => { setOpen(next); saveCatalogOpen(next); }, []);
  const toggle = (key: string) => remember({ ...open, [key]: !isOpen(open, tree, key) });
  const panelId = (key: string) => `${uid}-${key.replace(/[^A-Za-z0-9]+/g, "-")}`;

  const add = (cls: ModuleClass) => {
    const el = canvasBridge.el;
    const size = DENSITY_SIZE[api.getState().assembly.editor.density];
    const r = el?.getBoundingClientRect();
    const p = r ? screenToFlowPosition({ x: r.left + r.width / 2, y: r.top + r.height / 2 }) : { x: 120, y: 120 };
    api.getState().addFromCatalog(cls.id, { x: p.x - size.width / 2, y: p.y - size.height / 2 }, { avoidOverlap: true });
  };
  const edit = (k: ModuleClass, editing: boolean) => useCustomCatalog.getState().openDesigner(draftFromClass(k, editing));

  const category = (g: CategoryGroup) => {
    const catOpen = isOpen(open, tree, g.key);
    const id = panelId(g.key);
    return (
      <section key={g.key} className="mb-1" data-testid="catalog-section" data-category={g.cat} data-open={catOpen}>
        <Disclosure level={1} open={catOpen} controls={id} onToggle={() => toggle(g.key)} label={g.cat} count={g.count} testId="catalog-category">
          <span className="size-2 shrink-0 rounded-full" style={{ background: categoryColor(g.cat) }} aria-hidden="true" />
        </Disclosure>
        {catOpen && (
          <div id={id} role="group" aria-label={g.cat} className="pb-1">
            {g.cat === "Custom" && g.loose.length === 0 && (
              <div className="apl-catalog-grid px-1 py-2 text-xs leading-snug text-base-content/70" data-testid="custom-empty">
                Group modules with Ctrl+G to reuse them here.
              </div>
            )}
            {g.loose.length > 0 && <Tiles items={g.loose} onAdd={add} onEdit={edit} />}
            {g.subs.map((s) => {
              const subOpen = isOpen(open, tree, s.key);
              const sid = panelId(s.key);
              return (
                <div key={s.key} data-testid="catalog-subsection" data-subcategory={s.name} data-open={subOpen}>
                  <Disclosure level={2} open={subOpen} controls={sid} onToggle={() => toggle(s.key)} label={s.name} count={s.items.length} testId="catalog-subcategory" />
                  {subOpen && <div id={sid} role="group" aria-label={`${g.cat}: ${s.name}`}><Tiles items={s.items} onAdd={add} onEdit={edit} /></div>}
                </div>
              );
            })}
            {g.cat === "Custom" && <CustomActions count={custom.length} />}
          </div>
        )}
      </section>
    );
  };

  return (
    <aside className="flex w-44 shrink-0 flex-col border-r border-base-300 bg-base-100 max-md:hidden lg:w-50" aria-label="Module catalog" data-testid="catalog"
      onKeyDown={(e) => {
        if (e.key === "Escape" && query) { e.preventDefault(); e.stopPropagation(); clearSearch(); }
      }}
    >
      <div className="flex flex-col gap-2 border-b border-base-300 p-2">
        <div className="flex items-center gap-1">
          <span className="pl-1 text-sm font-semibold">Catalog</span>
          <span className="mr-auto text-xs tabular-nums text-base-content/70" data-testid="catalog-count" aria-live="polite">
            {searching ? `${matches} of ${all.length}` : <>{all.length}<span className="sr-only"> modules</span></>}
          </span>
          <button type="button" className="btn btn-ghost btn-xs btn-square" aria-label="Collapse all categories" title="Collapse all categories" data-testid="catalog-collapse-all" disabled={searching} onClick={() => remember(setAll(tree, false))}><IconUp /></button>
          <button type="button" className="btn btn-ghost btn-xs btn-square" aria-label="Expand all categories" title="Expand all categories" data-testid="catalog-expand-all" disabled={searching} onClick={() => remember(setAll(tree, true))}><IconDown /></button>
        </div>
        <label className="input input-sm flex h-7 w-full items-center gap-2">
          <IconSearch size={14} />
          <input ref={search} type="search" value={query} onChange={(e) => setQuery(e.target.value)} placeholder="Search modules" aria-label="Search modules" data-testid="catalog-search" className="min-w-0 grow"
            onKeyDown={(e) => {
              if (e.key === "ArrowDown" && matches) {
                e.preventDefault();
                list.current?.querySelector<HTMLButtonElement>("[data-testid=catalog-tile]")?.focus();
              }
            }}
          />
        </label>
        <label className="flex min-h-6 cursor-pointer items-center gap-2 px-1 text-xs">
          <input type="checkbox" className="checkbox checkbox-xs" checked={runsOnly} data-testid="catalog-runs-only" aria-describedby={runsOnly ? undefined : `${uid}-runs`}
            onChange={(e) => { setRunsOnly(e.currentTarget.checked); saveCatalogRuns(e.currentTarget.checked); }} />
          <span className="flex-1">Ready to deploy</span>
          <span className="tabular-nums text-base-content/70">{running.length}</span>
        </label>
        {!runsOnly && <p id={`${uid}-runs`} className="px-1 text-xs leading-snug text-base-content/70">A dashed tile can only be drawn for now.</p>}
      </div>
      {/* No right padding: the scrollbar's 8 px gutter is the right inset, so labels keep their width. */}
      <div ref={list} className="scroll-cue min-h-0 flex-1 overflow-y-auto py-2 pl-2" data-testid="catalog-list">
        {searching && results.length === 0 && (
          <div className="px-1 py-4 text-xs text-base-content/70" data-testid="catalog-no-match">
            <p>{runsOnly ? "No module that is ready to deploy matches" : "No modules match"} “{query.trim()}”.</p>
            {runsOnly && <button type="button" className="link mr-3 mt-1 min-h-6" onClick={() => { setRunsOnly(false); saveCatalogRuns(false); search.current?.focus(); }}>Search all modules</button>}
            <button type="button" className="link mt-1 min-h-6" onClick={clearSearch}>Clear search</button>
          </div>
        )}
        {searching && results.map((r) => (
          <section key={r.path} className="mb-1" data-testid="catalog-result-group" data-path={r.path} data-category={r.cat} aria-label={r.path}>
            <h2 className="m-0 flex items-baseline gap-2 px-1 py-1 text-xs font-medium leading-tight text-base-content/75">
              <span className="size-2 shrink-0 rounded-full" style={{ background: categoryColor(r.cat) }} aria-hidden="true" />
              <span className="min-w-0 break-words">{r.path}</span>
            </h2>
            <Tiles items={r.items} onAdd={add} onEdit={edit} />
          </section>
        ))}
        {!searching && tree.map(category)}
      </div>
    </aside>
  );
}
