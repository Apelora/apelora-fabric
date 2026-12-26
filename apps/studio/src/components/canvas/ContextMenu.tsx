import { useEffect, useLayoutEffect, useRef, useState } from "react";
import { useReactFlow } from "@xyflow/react";
import { useStudio, useStudioApi } from "../../features/editor/context";
import { buildMenu, type MenuItem } from "../../features/editor/menus";
import { useSessions } from "../../features/sessions/sessions";
import { IconCheck, IconChevron, IconFile, IconTerminal } from "../icons";

function Panel({ items, level, title, pos, onRun, onClose, autoFocus }: {
  items: MenuItem[]; level: number; title?: string; pos: { x: number; y: number }; onRun: () => void; onClose: (all: boolean) => void; autoFocus: boolean;
}) {
  const ref = useRef<HTMLUListElement>(null);
  const [sub, setSub] = useState<string | null>(null);
  const [placed, setPlaced] = useState(pos);

  useLayoutEffect(() => {
    const el = ref.current;
    if (!el) return;
    const { offsetWidth: width, offsetHeight: height } = el;
    const pad = 8;
    const parent = el.parentElement?.closest("ul");
    const x = parent && pos.x + width + pad > window.innerWidth ? parent.getBoundingClientRect().left - width + 2 : pos.x;
    setPlaced({ x: Math.max(pad, Math.min(x, window.innerWidth - width - pad)), y: Math.max(pad, Math.min(pos.y, window.innerHeight - height - pad)) });
  }, [pos.x, pos.y, items.length]);

  useEffect(() => {
    if (!autoFocus) return;
    const panel = ref.current;
    (panel?.querySelector<HTMLButtonElement>("[role^=menuitem]:not(:disabled)") ?? panel)?.focus();
  }, [autoFocus]);

  const buttons = () => [...(ref.current?.querySelectorAll<HTMLButtonElement>(":scope > li > [role^=menuitem]:not(:disabled)") ?? [])];
  const onKeyDown = (e: React.KeyboardEvent) => {
    e.stopPropagation();
    const list = buttons();
    const i = list.indexOf(document.activeElement as HTMLButtonElement);
    if (e.key === "Tab") { onClose(true); return; }
    if (e.key === "ArrowDown") { e.preventDefault(); list[(i + 1) % list.length]?.focus(); }
    else if (e.key === "ArrowUp") { e.preventDefault(); list[(i - 1 + list.length) % list.length]?.focus(); }
    else if (e.key === "Home") { e.preventDefault(); list[0]?.focus(); }
    else if (e.key === "End") { e.preventDefault(); list[list.length - 1]?.focus(); }
    else if (e.key === "ArrowLeft" && level > 0) { e.preventDefault(); onClose(false); }
    else if (e.key === "Escape") { e.preventDefault(); onClose(level === 0); }
  };

  return (
    <ul
      ref={ref}
      role="menu"
      tabIndex={-1}
      aria-label={title}
      data-testid={level === 0 ? "context-menu" : "context-submenu"}
      onKeyDown={onKeyDown}
      className="menu scroll-cue fixed m-0! z-60 max-h-[80vh] w-64 max-w-[calc(100vw-16px)] flex-nowrap overflow-y-auto overscroll-contain rounded-box border border-base-300 bg-base-100 p-1 text-xs shadow-sm"
      style={{ left: placed.x, top: placed.y }}
      onContextMenu={(e) => e.preventDefault()}
    >
      {title && level === 0 && <li className="menu-title truncate px-2 py-1 text-xs font-semibold text-base-content" role="presentation">{title}</li>}
      {items.map((it, i) => {
        if (it.type === "separator") return <li key={`s${i}`} role="separator" className="my-1 h-px bg-base-300 p-0" />;
        if (it.type === "header") return <li key={`h${i}`} role="presentation" className="menu-title px-2 pb-1 pt-2 text-xs text-base-content/70">{it.label}</li>;
        const hasSub = !!it.children;
        const open = sub === it.id;
        const files = it.id.startsWith("files-");
        const session = files || it.id.startsWith("session-");
        return (
          <li key={it.id} role="none" className="relative" onMouseEnter={() => setSub(hasSub ? it.id : null)}>
            <button
              type="button"
              role={it.checked !== undefined ? "menuitemcheckbox" : "menuitem"}
              aria-checked={it.checked}
              aria-haspopup={hasSub ? "menu" : undefined}
              aria-expanded={hasSub ? open : undefined}
              disabled={it.disabled}
              data-testid={`menu-${it.id}`}
              tabIndex={-1}
              className={`flex min-h-7 w-full items-center gap-2 px-2 py-1 focus-visible:outline-2 focus-visible:-outline-offset-2 ${it.danger ? "text-error" : ""}`}
              // A submenu opens on hover and on click; a click never closes it (the pointer has
              // usually opened it on the way, so toggling would close it again).
              onClick={() => { if (hasSub) { setSub(it.id); return; } onRun(); it.run?.(); }}
              onKeyDown={(e) => { if (hasSub && (e.key === "ArrowRight" || e.key === "Enter" || e.key === " ")) { e.preventDefault(); e.stopPropagation(); setSub(it.id); } }}
            >
              <span className="inline-flex w-3 justify-center">{it.checked ? <IconCheck size={12} /> : session && level === 0 ? (files ? <IconFile size={14} /> : <IconTerminal size={14} />) : null}</span>
              <span className="flex min-w-0 flex-1 flex-col text-left">
                <span className={session ? "whitespace-normal wrap-anywhere font-medium text-base-content/80" : "truncate"}>{it.label}</span>
                {it.hint && <span className="whitespace-normal wrap-anywhere text-xs text-base-content/75" data-testid={`menu-${it.id}-hint`}>{it.hint}</span>}
              </span>
              {it.shortcut && <kbd className="kbd kbd-xs">{it.shortcut}</kbd>}
              {hasSub && <IconChevron size={12} />}
            </button>
            {hasSub && open && it.children && (
              <Panel
                items={it.children}
                level={level + 1}
                title={it.label}
                pos={{ x: placed.x + (ref.current?.offsetWidth ?? 256) - 2, y: (ref.current?.querySelector(`[data-testid="menu-${it.id}"]`)?.getBoundingClientRect().top ?? placed.y) - 4 }}
                onRun={onRun}
                onClose={(all) => {
                  if (all) onClose(true);
                  else {
                    ref.current?.querySelector<HTMLButtonElement>(':scope > li > [aria-expanded="true"]')?.focus();
                    setSub(null);
                  }
                }}
                autoFocus
              />
            )}
          </li>
        );
      })}
    </ul>
  );
}

export function ContextMenu() {
  const api = useStudioApi();
  const menu = useStudio((s) => s.menu);
  const rf = useReactFlow();
  // Access may arrive or be revoked while the menu is open.
  useSessions((s) => menu ? s.access : null);
  const model = menu ? buildMenu(api, menu.target, { fitView: (o) => void rf.fitView(o) }) : null;
  const opener = useRef<HTMLElement | null>(null);
  useLayoutEffect(() => {
    opener.current = document.activeElement instanceof HTMLElement ? document.activeElement : null;
  }, [menu]);
  const dismiss = () => {
    api.getState().closeMenu();
    opener.current?.focus({ preventScroll: true });
  };
  const rootRef = useRef<HTMLDivElement>(null);

  useEffect(() => {
    if (!menu) return;
    if (!model?.items.length) { api.getState().closeMenu(); return; }
    document.body.dataset.menu = "open";
    const close = () => api.getState().closeMenu();
    const outside = (e: PointerEvent | WheelEvent) => { if (!rootRef.current?.contains(e.target as Node)) close(); };
    window.addEventListener("pointerdown", outside, true);
    window.addEventListener("resize", close);
    window.addEventListener("blur", close);
    window.addEventListener("wheel", outside, { passive: true });
    return () => {
      delete document.body.dataset.menu;
      window.removeEventListener("pointerdown", outside, true);
      window.removeEventListener("resize", close);
      window.removeEventListener("blur", close);
      window.removeEventListener("wheel", outside);
    };
  }, [menu, api, model?.items.length]);

  if (!menu || !model || model.items.length === 0) return null;
  return (
    <div ref={rootRef}>
      <Panel items={model.items} title={model.title} level={0} pos={{ x: menu.x, y: menu.y }} autoFocus onRun={dismiss} onClose={dismiss} />
    </div>
  );
}
