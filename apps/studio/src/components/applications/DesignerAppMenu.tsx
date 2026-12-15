import { useEffect, useId, useRef, useState } from "react";

import type { AppView } from "../../features/applications/model";
import { IconChevron, IconSpinner, IconUpload } from "../icons";
import { RuntimeBadge } from "./common";
import { useDeployCommand } from "./DeployAction";
import { useLifecycleCommands, type LifecycleCommand } from "./LifecycleActions";
import { MigrateDialog } from "./MigrateDialog";

interface Item {
  id: string;
  label: string;
  icon: React.ReactNode;
  disabled: boolean;
  /** Shown under the label when the item cannot be used, so the reason is there without a pointer. */
  reason: string | null;
  danger?: boolean;
  choose: () => void;
}

/**
 * The application's state and what can be done with it, in the Designer's header: deploy a
 * published version, Start, Restart, Shut down, Migrate and, last and apart, Stop. They are the same
 * commands as on the application's page (`useLifecycleCommands`, `useDeployCommand`), in one menu so
 * that Publish stays the header's one primary button. An item that cannot be used now stays in the
 * menu, disabled, with the reason under it.
 */
/** The menu's width in pixels: Tailwind's w-64. */
const MENU_WIDTH = 256;

export function DesignerAppMenu({ app }: { app: AppView }) {
  const lc = useLifecycleCommands(app);
  const deploy = useDeployCommand(app);
  const [open, setOpen] = useState(false);
  // The menu opens under the button, flush with its right edge; on a narrow screen where that
  // would run past the left edge, it lines up with the button's left edge instead.
  const [alignLeft, setAlignLeft] = useState(false);
  const button = useRef<HTMLButtonElement>(null);
  const menu = useRef<HTMLDivElement>(null);
  const menuId = useId();

  const openMenu = () => {
    const r = button.current?.getBoundingClientRect();
    setAlignLeft(!!r && r.right - MENU_WIDTH < 8);
    setOpen(true);
  };
  const close = (focusButton: boolean) => {
    setOpen(false);
    if (focusButton) button.current?.focus();
  };

  // Opening moves focus into the menu; a click outside closes it and leaves focus where it went.
  useEffect(() => {
    if (!open) return;
    menu.current?.querySelector<HTMLButtonElement>("[role=menuitem]")?.focus();
    const outside = (e: PointerEvent) => {
      if (!menu.current?.contains(e.target as Node) && !button.current?.contains(e.target as Node)) setOpen(false);
    };
    document.addEventListener("pointerdown", outside);
    return () => document.removeEventListener("pointerdown", outside);
  }, [open]);

  const fromCommand = (c: LifecycleCommand): Item => ({
    id: c.kind,
    label: c.label,
    icon: c.running ? <span className="animate-spin"><IconSpinner size={14} /></span> : <c.icon size={14} />,
    disabled: c.disabled,
    reason: c.disabled ? c.reason : null,
    danger: c.danger,
    choose: () => void lc.choose(c.kind),
  });
  const byKind = (k: LifecycleCommand["kind"]) => fromCommand(lc.commands.find((c) => c.kind === k)!);
  const groups: Item[][] = [
    [{ id: "deploy", label: "Deploy…", icon: deploy.busy ? <span className="animate-spin"><IconSpinner size={14} /></span> : <IconUpload size={14} />, disabled: !!deploy.reason || deploy.busy, reason: deploy.reason, choose: deploy.open }],
    [byKind("start"), byKind("restart"), byKind("shutdown"), byKind("migrate")],
    [byKind("stop")],
  ];

  const onKeyDown = (e: React.KeyboardEvent) => {
    const items = [...(menu.current?.querySelectorAll<HTMLButtonElement>("[role=menuitem]") ?? [])];
    const at = items.indexOf(document.activeElement as HTMLButtonElement);
    const go = (i: number) => { e.preventDefault(); items[(i + items.length) % items.length]?.focus(); };
    if (e.key === "ArrowDown") go(at + 1);
    else if (e.key === "ArrowUp") go(at - 1);
    else if (e.key === "Home") go(0);
    else if (e.key === "End") go(items.length - 1);
    else if (e.key === "Escape") { e.preventDefault(); close(true); }
    else if (e.key === "Tab") setOpen(false);
  };

  return (
    <div className="flex items-center gap-2" data-testid="designer-app-controls">
      <RuntimeBadge app={app} />
      <div className="relative">
        <button
          ref={button}
          type="button"
          className="btn btn-sm"
          aria-haspopup="menu"
          aria-expanded={open}
          aria-controls={open ? menuId : undefined}
          data-testid="designer-app-menu"
          data-busy={lc.busy}
          onClick={() => (open ? setOpen(false) : openMenu())}
          onKeyDown={(e) => { if (e.key === "ArrowDown" && !open) { e.preventDefault(); openMenu(); } }}
        >
          {lc.busy && <span className="animate-spin"><IconSpinner size={14} /></span>}
          Application
          <span className="inline-flex rotate-90" aria-hidden="true"><IconChevron size={14} /></span>
        </button>
        {lc.busyReason && <span className="sr-only" role="status" data-testid="designer-app-progress">{lc.busyReason}</span>}
        {open && (
          <div
            ref={menu}
            id={menuId}
            role="menu"
            aria-label={`Run ${app.name}`}
            className={`absolute ${alignLeft ? "left-0" : "right-0"} z-30 mt-1 w-64 rounded-box border border-base-300 bg-base-100 p-1 shadow-sm`}
            onKeyDown={onKeyDown}
            data-testid="designer-app-menu-list"
          >
            {groups.map((g, gi) => (
              <div key={gi} role="group" className={gi > 0 ? "mt-1 border-t border-base-300 pt-1" : ""}>
                {g.map((it) => {
                  const reasonId = `${menuId}-${it.id}-why`;
                  return (
                    <button
                      key={it.id}
                      type="button"
                      role="menuitem"
                      tabIndex={-1}
                      aria-disabled={it.disabled}
                      aria-describedby={it.reason ? reasonId : undefined}
                      data-testid={`designer-action-${it.id}`}
                      className={`flex w-full min-h-11 pointer-fine:min-h-8 items-start gap-2 rounded-field px-2 py-1.5 text-left text-sm outline-none focus:bg-base-200 focus-visible:outline-2 focus-visible:-outline-offset-2 focus-visible:outline-primary ${it.disabled ? "cursor-not-allowed text-base-content/50" : `hover:bg-base-200 ${it.danger ? "text-error" : ""}`}`}
                      onClick={() => { if (it.disabled) return; close(false); it.choose(); }}
                    >
                      <span className="mt-0.5 shrink-0">{it.icon}</span>
                      <span className="min-w-0">
                        <span className="block">{it.label}</span>
                        {it.reason && <span id={reasonId} className="block text-xs text-base-content/70">{it.reason}</span>}
                      </span>
                    </button>
                  );
                })}
              </div>
            ))}
          </div>
        )}
      </div>
      {lc.migrating && <MigrateDialog app={app} onClose={lc.endMigrating} />}
      {deploy.dialog}
    </div>
  );
}
