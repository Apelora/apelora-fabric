import { execFileSync } from "node:child_process";
import { chmodSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { describe, expect, it } from "vitest";
import { NGINX_START } from "./nginxStart";

/** Runs the start script as a module does, with a stand-in for `nginx`, and returns the configuration it wrote. */
function written(environment: Record<string, string>): string {
  const dir = mkdtempSync(join(tmpdir(), "nginx-start-"));
  try {
    writeFileSync(join(dir, "resolv.conf"), "nameserver 10.77.0.1\nsearch shop.internal\n");
    writeFileSync(join(dir, "nginx"), "#!/bin/sh\n");
    chmodSync(join(dir, "nginx"), 0o755);
    const script = NGINX_START.replaceAll("/etc/resolv.conf", join(dir, "resolv.conf")).replaceAll("/etc/nginx/nginx.conf", join(dir, "nginx.conf"));
    execFileSync("sh", ["-c", script], { env: { PATH: `${dir}:/usr/bin:/bin`, ...environment } });
    return readFileSync(join(dir, "nginx.conf"), "utf8");
  } finally {
    rmSync(dir, { recursive: true });
  }
}
const upstream = (conf: string) => conf.match(/upstream cabled \{([^}]*)\}/)?.[1]?.replace(/\s+/g, " ").trim();

// Every test starts shells, and a busy computer can need seconds for that.
describe("NGINX's start script", { timeout: 30_000 }, () => {
  it("never sets the only module behind it aside: its name can have two addresses, and one failure on each would answer 502 for ten seconds", () => {
    expect(upstream(written({ NGINX_UPSTREAMS: "STATUS:3001", STATUS: "status-01" }))).toContain("server status-01.shop.internal:3001 resolve max_fails=0;");
    expect(upstream(written({ NGINX_UPSTREAMS: "WEB:80", WEB: "198.18.100.1" }))).toContain("server 198.18.100.1:80 max_fails=0;");
  });

  it("sets one of several modules aside when it fails, so requests go to the others", () => {
    const up = upstream(written({ NGINX_UPSTREAMS: "ONE:80 TWO:3001", ONE: "198.18.100.1", TWO: "status-01", NGINX_BALANCING: "least-conn" }));
    expect(up).toMatch(/^zone cabled 64k; least_conn; server 198\.18\.100\.1:80; server status-01\.shop\.internal:3001 resolve; keepalive /);
    expect(up).not.toContain("max_fails");
  });

  it("closes an idle connection before the module behind it does", () => {
    // Programs close one after 2 seconds (Gunicorn) or 5 (Node, Apache). A request sent at that moment is lost.
    expect(upstream(written({ NGINX_UPSTREAMS: "WEB:80", WEB: "198.18.100.1" }))).toMatch(/keepalive 32; keepalive_timeout 1s;$/);
  });

  it("gives up on a module that does not answer after three seconds, not after NGINX's own sixty", () => {
    // A server that lost its power refuses nothing: the first request to a module on it would wait for a minute.
    expect(written({ NGINX_UPSTREAMS: "ONE:80 TWO:80", ONE: "198.18.100.1", TWO: "198.18.100.2" })).toContain("proxy_connect_timeout 3s;");
  });

  it("answers with its own page when nothing is cabled to it", () => {
    const conf = written({});
    expect(upstream(conf)).toBeUndefined();
    expect(conf).toContain("root /usr/share/nginx/html;");
  });
});
