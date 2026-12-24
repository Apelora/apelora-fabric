// SPDX-License-Identifier: AGPL-3.0-only
// Exercise the guest check with local stand-ins. Never contact Lima, a server or GitHub.
import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { env } from "node:process";
import test from "node:test";

test("the install check refuses failed units, wrong releases and broken proxy responses", (t) => {
  const dir = mkdtempSync(join(tmpdir(), "apelora-check-"));
  t.after(() => rmSync(dir, { recursive: true, force: true }));
  function stub(name, script) {
    writeFileSync(join(dir, name), "#!/bin/bash\n" + script + "\n", { mode: 0o700 });
  }
  stub("limactl", `case $1 in
    shell) shift; while [[ $# -gt 0 && $1 != bash ]]; do shift; done; exec "$@" ;;
    *) exit 20 ;;
  esac`);
  stub("systemctl", `case "$*" in
    is-active*) [[ $FAULT != inactive || $* != *worker* ]] ;;
    *MainPID*) echo 123 ;;
    *ProtectHome*) echo yes ;;
    *) exit 21 ;;
  esac`);
  stub("runuser", 'echo "$(basename "$4") 0.1.0-alpha.22"');
  stub("ps", 'if [[ $FAULT == account ]]; then echo root; else echo apelora; fi');
  stub("cmp", '[[ $FAULT != stale ]]');
  stub("curl", `[[ $* == *--cacert* && $* != *" -k "* ]] || exit 22
    case "$*" in
      *health*)
        case $FAULT in
          disconnected) echo '{"status":"ok","provider":"incus","version":"0.1.0-alpha.22","incus":{"connected":false}}' ;;
          version) echo '{"status":"ok","provider":"incus","version":"0.1.0-alpha.21","incus":{"connected":true}}' ;;
          *) echo '{"status":"ok","provider":"incus","version":"0.1.0-alpha.22","incus":{"connected":true}}' ;;
        esac ;;
      *console*) [[ $FAULT != proxy ]] || exit 22; echo '<title>Apelora Fabric Console</title>' ;;
      *studio*) echo '<title>Apelora Studio</title>' ;;
      *) exit 23 ;;
    esac`);
  const run = (fault) => spawnSync("bash", ["scripts/test-cluster/install-units.sh", "--check"], {
    encoding: "utf8",
    env: { PATH: dir + ":" + env.PATH, HOME: dir, APELORA_INSTALL_TAG: "v0.1.0-alpha.22", FAULT: fault },
  });
  const healthy = run("");
  assert.equal(healthy.status, 0, healthy.stderr);
  assert.match(healthy.stdout, /console.example.internal/);
  for (const fault of ["inactive", "account", "stale", "disconnected", "version", "proxy"]) {
    const result = run(fault);
    assert.equal(result.status, 1, fault + ": " + result.stderr);
  }
});
