import { Fragment, createContext, useContext, useEffect, useId, useRef, useState, type ReactNode, type RefObject } from "react";

import type { Source } from "@apelora/api-client";

import { needsDatabase, type Load } from "../lib/api";
import { settingDoc } from "../lib/docs";

/** A warning triangle, drawn in the text colour; decorative next to words that say the same. */
export function WarnIcon({ size = 12 }: { size?: number }) {
  return (
    <svg width={size} height={size} viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth={2.25} strokeLinecap="round" strokeLinejoin="round" aria-hidden="true" className="mt-1 shrink-0">
      <path d="M12 3l10 18H2z" /><path d="M12 10v5M12 18h.01" />
    </svg>
  );
}

/**
 * A short warning inside a table cell or a card: an icon and dark text on a pale warning fill, so it
 * reads at AA contrast and does not depend on colour (warning-coloured text on white is under 2:1).
 */
export function WarningText({ children, testId }: { children: ReactNode; testId?: string }) {
  return <span className="mt-1 flex w-fit items-start gap-1 rounded bg-warning/15 px-2 py-1 text-xs text-warning-content" data-testid={testId}><WarnIcon /><span>{children}</span></span>;
}

/** The API's messages are clauses; shown on their own they start with a capital. */
export const sentence = (s: string) => s.charAt(0).toUpperCase() + s.slice(1);

export function StatusRow({ label, tone, value }: { label: string; tone: "ok" | "off" | "pending"; value: string }) {
  const dot = tone === "ok" ? "status-success" : tone === "off" ? "status-error" : "status-neutral";
  return (
    <div className="flex items-center justify-between gap-4 px-4 py-3">
      <span className="text-sm font-medium">{label}</span>
      <span className="flex items-center gap-2 text-sm text-base-content/70">
        <span className={`status ${dot}`} aria-hidden="true" />
        {value}
      </span>
    </div>
  );
}

/** The one wording for data that does not come from a real cluster, in the header, notes and dialogs. */
export const MOCK_LABEL = "Mock · not a real cluster";

/** True while the control plane runs on mock data: the header then says so once for every page. */
export const MockData = createContext(false);

/** The mock label as a badge; dialogs show it because they cover the header's. */
export function MockBadge({ testId }: { testId?: string }) {
  return <span className="badge badge-sm badge-ghost shrink-0 whitespace-nowrap" data-testid={testId}>{MOCK_LABEL}</span>;
}

/** Where a section's data comes from. Mock data is labelled in the header; a section repeats it only if the header does not say so. */
export function SourceNote({ source }: { source: Source }) {
  const mockPage = useContext(MockData);
  const time = new Date(source.observedAt).toLocaleTimeString();
  if (source.provider === "mock" && mockPage) return null;
  return source.provider === "mock" ? (
    <MockBadge testId="source-note" />
  ) : (
    <span className="text-xs text-base-content/70" data-testid="source-note">From Incus · observed {time}</span>
  );
}

export type Tone = "ok" | "warn" | "error" | "info" | "neutral";
const DOT: Record<Tone, string> = { ok: "status-success", warn: "status-warning", error: "status-error", info: "status-info", neutral: "status-neutral" };

/** A short state in words with a coloured dot: the colour never carries the meaning alone. */
export function Badge({ tone = "neutral", children, title, testId }: { tone?: Tone; children: ReactNode; title?: string; testId?: string }) {
  return (
    <span className="badge badge-sm badge-ghost gap-2 whitespace-nowrap" title={title} data-testid={testId}>
      <span className={`status ${DOT[tone]}`} aria-hidden="true" />
      {children}
    </span>
  );
}

const NOTICE_BORDER: Record<Tone, string> = { ok: "border-success/40", warn: "border-warning/50", error: "border-error/40", info: "border-base-300", neutral: "border-base-300" };

/** An inline message. Errors and warnings are announced at once; the rest politely. */
export function Notice({ tone = "info", children, testId, title }: { tone?: Tone; children: ReactNode; testId?: string; title?: string }) {
  return (
    <div role={tone === "error" || tone === "warn" ? "alert" : "status"} className={`flex items-start gap-2 rounded-box border px-4 py-3 text-sm ${NOTICE_BORDER[tone]}`} data-testid={testId}>
      <span className={`status mt-2 shrink-0 ${DOT[tone]}`} aria-hidden="true" />
      <div className="min-w-0 flex flex-col gap-1">
        {title && <strong className="font-semibold">{title}</strong>}
        <div>{children}</div>
      </div>
    </div>
  );
}

export function ErrorPanel({ message, testId, onRetry }: { message: string; testId?: string; onRetry?: () => void }) {
  return (
    <div role="alert" className="flex flex-wrap items-center justify-between gap-3 rounded-box border border-error/40 px-4 py-3 text-sm">
      <span className="text-error" data-testid={testId}>{message}</span>
      {onRetry && <button type="button" className="btn btn-sm btn-ghost" onClick={onRetry}>Try again</button>}
    </div>
  );
}

/** Heading for a section; a view with a single section uses it as the page title (`level` 1). */
export function Heading({ level = 2, hidden = false, children }: { level?: 1 | 2; hidden?: boolean; children: ReactNode }) {
  const size = hidden ? "sr-only" : level === 1 ? "text-lg font-semibold" : "font-semibold";
  return level === 1 ? <h1 className={size}>{children}</h1> : <h2 className={size}>{children}</h2>;
}

/** A titled block whose content appears once its data has loaded. */
export function Section<T>({ title, level, hidden = false, state, testId, onRetry, children }: { title: string; level?: 1 | 2; hidden?: boolean; state: Load<T>; testId: string; onRetry?: () => void; children: (data: T) => ReactNode }) {
  return (
    <section className="flex flex-col gap-2" aria-label={title} data-testid={testId}>
      {state.kind === "loading" && (
        <>
          <Heading level={level} hidden={hidden}>{title}</Heading>
          <p role="status" className="text-sm text-base-content/60" data-testid={`${testId}-loading`}>Loading…</p>
        </>
      )}
      {state.kind === "error" && (
        <>
          <Heading level={level} hidden={hidden}>{title}</Heading>
          {needsDatabase(state) ? (
            <Notice title="Needs a database" testId={`${testId}-needs-database`}>
              This control plane runs without a database, for a quick look only. To use this page, whoever runs Apelora connects it to PostgreSQL. <DocsLink href={settingDoc("DATABASE_URL")}>Connect the database</DocsLink>
            </Notice>
          ) : (
            <ErrorPanel message={state.message} testId={`${testId}-error`} onRetry={onRetry} />
          )}
        </>
      )}
      {state.kind === "ok" && children(state.data)}
    </section>
  );
}

/**
 * A section's title row: its heading (with a count), where the data comes from, and its actions.
 * Under a tab of the same name the title is `hidden`: kept for screen readers, not shown twice.
 */
export function SectionHeader({ title, level, count, source, hidden = false, children }: { title: string; level?: 1 | 2; count?: number; source?: Source; hidden?: boolean; children?: ReactNode }) {
  return (
    <div className={`flex flex-wrap items-center gap-3 ${hidden ? "justify-end" : "justify-between"}`}>
      <Heading level={level} hidden={hidden}>
        {title}
        {count !== undefined && <span className="font-normal text-base-content/70"> ({count})</span>}
      </Heading>
      <div className="flex flex-wrap items-center gap-3">
        {source && <SourceNote source={source} />}
        {children}
      </div>
    </div>
  );
}

/**
 * An identifier ("application.deploy.requested", "apelora/web-01") that may wrap after its dots,
 * slashes, colons and underscores (hyphens already allow it), never inside a word.
 */
export function Ident({ text }: { text: string }) {
  const parts = text.split(/(?<=[./:_])/);
  return <>{parts.map((p, i) => <Fragment key={i}>{i > 0 && <wbr />}{p}</Fragment>)}</>;
}

/** A record's id beside its name, only when it says more than the name does ("Default" and "default" are one). */
export function Slug({ name, slug }: { name: string; slug: string }) {
  return slug.toLowerCase() === name.toLowerCase() ? null : <span className="font-mono text-xs font-normal text-base-content/70">{slug}</span>;
}

/**
 * Whether a box's content is wider than the box (so it scrolls sideways), kept current as either
 * changes size.
 */
export function useOverflowX(ref: RefObject<HTMLElement | null>) {
  const [wide, setWide] = useState(false);
  useEffect(() => {
    const box = ref.current;
    if (!box) return;
    const check = () => setWide(box.scrollWidth > box.clientWidth + 1);
    check();
    const watch = new ResizeObserver(check);
    watch.observe(box);
    if (box.firstElementChild) watch.observe(box.firstElementChild);
    return () => watch.disconnect();
  }, [ref]);
  return wide;
}

/**
 * A table in a bordered box. When the table is wider than the box (phones), the box scrolls
 * sideways on its own and becomes a named region in the tab order, so it can be scrolled with
 * the keyboard and screen readers say what it holds. The name is `label`, or else the name of the
 * section around it. `fixed` gives columns the widths set on their headers, so several tables one
 * above the other line up.
 */
export function TableFrame({ children, fixed, label }: { children: ReactNode; fixed?: boolean; label?: string }) {
  const ref = useRef<HTMLDivElement>(null);
  const wide = useOverflowX(ref);
  const [name, setName] = useState(label);
  useEffect(() => {
    if (!wide || label) return;
    const section = ref.current?.closest("section");
    setName(section?.getAttribute("aria-label") ?? section?.querySelector("h1, h2, h3")?.textContent ?? "Table");
  }, [wide, label]);
  return (
    <div
      ref={ref} className="overflow-x-auto rounded-box border border-base-300"
      {...(wide ? { role: "region", tabIndex: 0, "aria-label": `${label ?? name ?? "Table"} (scrolls sideways)` } : {})}
    >
      <table className={`table table-sm ${fixed ? "table-fixed" : ""}`}>{children}</table>
    </div>
  );
}

/**
 * Dialog buttons, one rule for every Console dialog: dismissing (Cancel, Close) is quiet, the
 * dialog's action is the one filled button, and an action that deletes, stops, revokes or cannot
 * be undone is red instead of dark. Table rows keep their small ghost triggers ("Delete…"); the
 * red filled button is the step that actually does it.
 */
export const DIALOG_BUTTON = {
  cancel: "btn btn-sm btn-ghost",
  confirm: "btn btn-sm btn-primary",
  danger: "btn btn-sm btn-error",
} as const;

/**
 * Confirms an action. Cancel is focused, so Enter right away changes nothing; the action is red
 * when it removes or stops something (`danger`, the default) and dark otherwise. With
 * `typeToConfirm`, the user must type that text first. The contents exist only while it is open.
 */
export function ConfirmDialog({ open, title, body, action, dismiss = "Cancel", typeToConfirm, busy, danger = true, onConfirm, onCancel }: {
  open: boolean; title: string; body: ReactNode; action: string; dismiss?: string; typeToConfirm?: string; busy?: boolean; danger?: boolean;
  onConfirm: () => void; onCancel: () => void;
}) {
  const ref = useRef<HTMLDialogElement>(null);
  const cancelRef = useRef<HTMLButtonElement>(null);
  const inputRef = useRef<HTMLInputElement>(null);
  const [typed, setTyped] = useState("");
  const inputId = useId();
  useEffect(() => {
    const d = ref.current;
    if (!d) return;
    if (open && !d.open) {
      setTyped("");
      d.showModal();
      // The next step: typing the name when asked to, otherwise the safe choice. The modal's
      // opening transition keeps it `visibility: hidden` for a moment, and a hidden button
      // cannot take focus: try again on the next frames until it does.
      const target = typeToConfirm ? inputRef.current : cancelRef.current;
      let frames = 30;
      const focus = () => {
        target?.focus();
        if (target && document.activeElement !== target && d.open && frames-- > 0) requestAnimationFrame(focus);
      };
      focus();
    }
    if (!open && d.open) d.close();
  }, [open, typeToConfirm]);
  const ready = !typeToConfirm || typed === typeToConfirm;
  return (
    <dialog ref={ref} className="modal" aria-labelledby={`${inputId}-title`} onCancel={(e) => { e.preventDefault(); onCancel(); }}>
      {open && <div className="modal-box flex flex-col gap-3" data-testid="confirm-dialog">
        <DialogTitle id={`${inputId}-title`} title={title} />
        <div className="text-sm text-base-content/80">{body}</div>
        {typeToConfirm && (
          <label htmlFor={inputId} className="flex flex-col gap-1 text-sm">
            <span>Type <strong className="font-mono">{typeToConfirm}</strong> to confirm</span>
            <input ref={inputRef} id={inputId} className="input input-sm w-full font-mono" autoComplete="off" spellCheck={false} value={typed} onChange={(e) => setTyped(e.target.value)} data-testid="confirm-input" />
          </label>
        )}
        <div className="modal-action mt-2">
          <button ref={cancelRef} type="button" className={DIALOG_BUTTON.cancel} onClick={onCancel}>{dismiss}</button>
          <button type="button" className={danger ? DIALOG_BUTTON.danger : DIALOG_BUTTON.confirm} disabled={!ready || busy} onClick={onConfirm} data-testid="confirm-action">{action}</button>
        </div>
      </div>}
    </dialog>
  );
}

/** A dialog's title, with the mock label beside it while the data is mock: the dialog covers the header's. */
function DialogTitle({ id, title }: { id: string; title: string }) {
  const mock = useContext(MockData);
  return (
    <div className="flex flex-wrap items-start justify-between gap-x-3 gap-y-1">
      <h3 id={id} className="font-semibold">{title}</h3>
      {mock && <MockBadge testId="dialog-mock" />}
    </div>
  );
}

/** A modal form with its own title; closing it (Escape or Cancel) calls `onClose`. */
export function FormDialog({ open, title, children, onClose, testId, wide }: { open: boolean; title: string; children: ReactNode; onClose: () => void; testId?: string; wide?: boolean }) {
  const ref = useRef<HTMLDialogElement>(null);
  const titleId = useId();
  useEffect(() => {
    const d = ref.current;
    if (!d) return;
    if (open && !d.open) d.showModal();
    if (!open && d.open) d.close();
  }, [open]);
  return (
    <dialog ref={ref} className="modal" aria-labelledby={titleId} onCancel={(e) => { e.preventDefault(); onClose(); }}>
      <div className={`modal-box flex flex-col gap-4 ${wide ? "max-w-3xl" : ""}`} data-testid={testId}>
        <DialogTitle id={titleId} title={title} />
        {children}
      </div>
    </dialog>
  );
}

/**
 * A page of the published documentation (lib/docs.ts). It opens in a new tab, so the Console keeps
 * its place; the screen says what to do, the page says how.
 */
export function DocsLink({ href, children, testId }: { href: string; children: ReactNode; testId?: string }) {
  return (
    <a className="link" href={href} target="_blank" rel="noreferrer" data-testid={testId}>
      {children}<span className="sr-only"> (opens in a new tab)</span>
    </a>
  );
}

/**
 * The detail behind a page's one-sentence intro: steps, lists and reasons, closed until asked for,
 * so the page reads in seconds and nothing needed to act is lost.
 */
export function LearnMore({ summary, children, testId }: { summary: string; children: ReactNode; testId?: string }) {
  return (
    <details className="text-sm" data-testid={testId}>
      <summary className="min-h-6 cursor-pointer sm:w-fit py-1 text-base-content/80">{summary}</summary>
      <div className="mt-2 flex flex-col gap-2">{children}</div>
    </details>
  );
}

/**
 * What a form still needs, said next to its button once the person has tried to send it (validate
 * on submit; nothing is red when a dialog opens, and the button is never disabled without a reason).
 */
export function MissingNote({ items, testId }: { items: string[]; testId?: string }) {
  if (items.length === 0) return null;
  return <p role="alert" className="text-sm text-error" data-testid={testId}>{items.join(" ")}</p>;
}

/**
 * Validate on submit: `check()` says whether anything is missing and, if so, shows the list (in a
 * MissingNote) until it is complete; `reset()` hides it again, for a closed or sent form. Pass one
 * sentence per problem, or a falsy value where there is none.
 */
export function useMissing(problems: (string | false | null | undefined)[]): { items: string[]; check: () => boolean; reset: () => void } {
  const [tried, setTried] = useState(false);
  const all = problems.filter((p): p is string => !!p);
  return { items: tried ? all : [], check: () => { setTried(true); return all.length === 0; }, reset: () => setTried(false) };
}
