// SPDX-License-Identifier: AGPL-3.0-only
import { APP_TABS, APP_TAB_LABEL, onLinkClick, paths } from "../../features/router";

/**
 * Below `md` the canvas cannot be used well. This says so first, before the toolbar, and leads to
 * the pages that work on a phone: the Applications list and, in an application's designer, its
 * other pages.
 */
export function NarrowScreenNote({ app }: { app?: string }) {
  const link = "link inline-flex min-h-6 items-center";
  return (
    <section aria-label="Small screen" className="flex flex-col gap-2 border-b border-base-300 bg-base-200 px-4 py-3 text-sm md:hidden" data-testid="narrow-screen">
      <p>
        {app
          ? "The designer needs a wider screen to place and connect modules. On this screen, use the application's other pages."
          : "The canvas needs a wider screen to place and connect modules. On this screen, use the Applications list."}
      </p>
      <nav aria-label={app ? `Pages of ${app}` : "Studio sections"} className="flex flex-wrap gap-x-4 gap-y-1">
        <a href={paths.applications()} onClick={onLinkClick} className={link}>Applications</a>
        {app && APP_TABS.filter((t) => t !== "designer").map((t) => <a key={t} href={paths.application(app, t)} onClick={onLinkClick} className={link}>{APP_TAB_LABEL[t]}</a>)}
      </nav>
    </section>
  );
}
