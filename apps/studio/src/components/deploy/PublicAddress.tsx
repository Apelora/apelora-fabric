// SPDX-License-Identifier: AGPL-3.0-only
import type { NetPort } from "@apelora/api-client";

/** Ports that web pages are usually served on; others are shown to copy, not as a link that may never open. */
const WEB: Readonly<Record<number, "http" | "https">> = { 80: "http", 443: "https", 3000: "http", 3001: "http", 8000: "http", 8080: "http", 8443: "https", 9090: "http", 9093: "http" };

/** The address a browser or another program uses for a published port, and the link where there is one. */
export function publicAddress(address: string, port: NetPort): { text: string; href: string | null } {
  const host = address.includes(":") ? `[${address}]` : address;
  const scheme = port.transport === "tcp" ? WEB[port.port] : undefined;
  if (!scheme) return { text: `${host}:${port.port}${port.transport === "udp" ? " (UDP)" : ""}`, href: null };
  const usual = scheme === "https" ? 443 : 80;
  const url = `${scheme}://${host}${port.port === usual ? "" : `:${port.port}`}`;
  return { text: url, href: url };
}

export function PublicAddress({ address, port }: { address: string; port: NetPort }) {
  const a = publicAddress(address, port);
  if (!a.href) return <span className="select-all font-mono text-xs">{a.text}</span>;
  return <a className="link font-mono text-xs" href={a.href} target="_blank" rel="noreferrer">{a.text}<span className="sr-only"> (opens in a new tab)</span></a>;
}
