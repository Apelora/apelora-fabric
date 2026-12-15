import type { ModuleRole } from "@apelora/assembly-model";

/**
 * What kind of software each built-in class is (`MODULE_ROLES`), which decides the connections it
 * may open (docs/design/connection-rules.md). A class not listed has no role and is checked by its
 * ports alone.
 *
 * - `proxy`: accepts traffic and forwards it. NGINX and Apache httpd as shipped here serve files
 *   and proxy; the application behind them opens the database connection, not they.
 * - `runtime`: runs code someone else writes, which opens the connections its ports say. IIS is
 *   here because it hosts the site's ASP.NET application in its own worker processes.
 */
export const ROLES: Readonly<Record<string, ModuleRole>> = {
  gateway: "proxy",
  haproxy: "proxy",
  traefik: "proxy",
  envoy: "proxy",
  varnish: "proxy",
  caddy: "proxy",
  nginx: "proxy",
  apache: "proxy",
  nodejs: "runtime",
  python: "runtime",
  go: "runtime",
  openjdk: "runtime",
  php: "runtime",
  tomcat: "runtime",
  dotnet: "runtime",
  iis: "runtime",
};
