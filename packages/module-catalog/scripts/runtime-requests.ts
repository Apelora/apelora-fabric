// Prints the create-instance request for every catalog runtime and every image-selecting
// setting, as JSON, for the real Incus test (`catalog_runtimes_run` in
// services/deployment-worker/tests/real_incus.rs). A class whose runtime applies settings is
// also created with values other than its defaults, and `check` (a shell command run in the
// instance, exit status 0 once it is right) proves the software took them.
// A class whose setting picks the image is checked for every option.
import { instanceRequestFor, type ModuleInstance } from "@apelora/assembly-model";
import { MODULE_CLASSES } from "../src/classes";

type Config = NonNullable<ModuleInstance["config"]>;
const CHECKS: Record<string, { config: Config; check: string | ((config: Config) => string) }> = {
  // 256 MiB is 268435456 bytes.
  valkey: {
    config: { maxmemory: 256, eviction: "noeviction", "append-only": true },
    check: "[ \"$(valkey-cli config get maxmemory | tail -n 1)\" = 268435456 ] && [ \"$(valkey-cli config get maxmemory-policy | tail -n 1)\" = noeviction ] && [ \"$(valkey-cli config get appendonly | tail -n 1)\" = yes ] && [ \"$(valkey-cli config get protected-mode | tail -n 1)\" = no ]",
  },
  // Asked over the network, where the image wants the password: the one in the secret file opens the
  // database that the settings name, another one does not, and only the database's user may read it.
  postgresql: {
    config: { database: "shop", "max-connections": 250 },
    check: (config) => `ip=$(awk '/32 host LOCAL/ { print at } { at = $2 }' /proc/net/fib_trie | grep -v '^127' | head -n 1); ask() { PGPASSWORD="$1" psql -h "$ip" -U postgres -d "$2" -Atc 'show max_connections'; }; [ -n "$ip" ] || exit 1; f=/etc/apelora/secrets/postgres-password; [ "$(stat -c '%a %u:%g' $f)" = '400 999:999' ] && [ "$(ask "$(cat $f)" ${config.database ?? "app"})" = ${config["max-connections"] ?? 100} ] && ! ask wrong ${config.database ?? "app"} 2>/dev/null`,
  },
  "uptime-kuma": { config: {}, check: "curl -s -o /dev/null -f http://127.0.0.1:3001/" },
  "blackbox-exporter": { config: {}, check: "wget -qO- 'http://127.0.0.1:9115/probe?target=127.0.0.1:9115&module=tcp_connect' | grep -q '^probe_success 1'" },
  // 128 MiB is 134217728 bytes. The image has bash but no client, so it asks over the cache protocol itself.
  memcached: {
    config: { "memory-mb": 128, "max-conn": 512 },
    check: `bash -c 'exec 3<>/dev/tcp/127.0.0.1/11211 && printf "stats settings\\r\\nquit\\r\\n" >&3 && s=$(cat <&3) && echo "$s" | grep -q "STAT maxbytes 134217728" && echo "$s" | grep -q "STAT maxconns 512"'`,
  },
  // Retention as asked, and its own configuration scrapes itself successfully.
  prometheus: {
    config: { "retention-days": 30 },
    check: "wget -qO- http://127.0.0.1:9090/api/v1/status/flags | grep -q '\"storage.tsdb.retention.time\":\"30d\"' && wget -qO- 'http://127.0.0.1:9090/api/v1/query?query=up' | grep -q '\"value\":\\[[0-9.]*,\"1\"\\]'",
  },
  // Ready, and gossip with other instances is off.
  alertmanager: { config: {}, check: "wget -qO- http://127.0.0.1:9093/-/ready && wget -qO- http://127.0.0.1:9093/api/v2/status | grep -q '\"cluster\":{\"peers\":\\[\\],\"status\":\"disabled\"}'" },
  // Healthy, with JetStream on and storing on the volume.
  nats: { config: { jetstream: true }, check: "wget -qO- http://127.0.0.1:8222/healthz | grep -q '\"status\":\"ok\"' && wget -qO- http://127.0.0.1:8222/jsz | grep -q '\"store_dir\": \"/data/jetstream\"'" },
};

// The release the version setting chose is the one running.
const release = (v: string) =>
  v === "tumbleweed" ? "grep -q '^ID=\"opensuse-tumbleweed\"' /etc/os-release" : `grep -Eq '^VERSION_ID="?${v.replaceAll(".", "\\.")}([."]|$)' /etc/os-release`;
for (const id of ["debian", "ubuntu", "alpine", "rocky", "almalinux", "fedora", "opensuse"]) CHECKS[id] = { config: {}, check: (config) => release(String(config.version)) };

const out = [];
for (const c of MODULE_CLASSES) {
  const rt = c.runtime;
  if (!rt) continue;
  const settings = rt.imageBy ? Object.keys(rt.imageBy.images).map((v) => ({ [rt.imageBy!.property]: v })) : [{}];
  const extra = CHECKS[c.id];
  for (const config of extra ? [{ ...settings[0], ...extra.config }, ...settings.slice(1)] : settings) {
    const r = instanceRequestFor(c, { config }, { project: "PROJECT", name: "NAME" });
    if (!r.ok) throw new Error(r.error);
    out.push({ class: c.id, config, request: r.request, ...(extra ? { check: typeof extra.check === "function" ? extra.check(config) : extra.check } : {}) });
  }
}
console.log(JSON.stringify(out, null, 2));
