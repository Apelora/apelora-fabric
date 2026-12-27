import type { Runtime } from "@apelora/assembly-model";
import { ALERTMANAGER_START, PROMETHEUS_START } from "./monitoringStart";
import { NGINX_START } from "./nginxStart";

/**
 * How catalog classes run on Incus. Only images that have run on the disposable test cluster
 * are listed (docs/development/TEST-CLUSTER.md); every other class stays design-only until its
 * image has been tried. OCI images are pinned by digest; system images by alias, because
 * public image servers drop old builds (pin a fingerprint from an image server you control).
 */
/**
 * Input ports whose program listens elsewhere than the protocol's usual number, by class and port:
 * cables, published addresses and start scripts use it. HTTP says 80, and few programs mean it.
 */
export const LISTENS: Readonly<Record<string, Readonly<Record<string, number>>>> = {
  "uptime-kuma": { ui: 3001 },
  prometheus: { api: 9090 },
  alertmanager: { api: 9093 },
};

export const RUNTIMES: Readonly<Record<string, Runtime>> = {
  // Official nginx images, multi-architecture index digests resolved on 2026-10-30 (stable 1.30.6 is still the newest stable).
  // Serves files and proxies requests; keeps no data, so replicas are interchangeable. Requests go
  // to the modules cabled to `upstream`, and without such a cable to the image's own page.
  nginx: {
    kind: "incus-oci-container",
    availability: "stateless",
    script: NGINX_START,
    environment: {
      NGINX_UPSTREAMS: "{links.upstream}",
      NGINX_LISTEN: "{listen.http}",
      NGINX_SERVER_NAME: "{server-name}",
      NGINX_WORKERS: "{workers}",
      NGINX_CONNECTIONS: "{worker-connections}",
      NGINX_GZIP: "{gzip:on|off}",
      NGINX_MAX_BODY: "{max-body-mib}",
      NGINX_RATE_LIMIT: "{rate-limit}",
      NGINX_BALANCING: "{lb-method}",
    },
    imageBy: {
      property: "channel",
      images: {
        stable: { registry: "https://docker.io", reference: "library/nginx@sha256:eb1c896deef834f4e056829fd6dadac8305501f16cc71ba65fb252c8d0aa168e", version: "1.30.6" },
        mainline: { registry: "https://docker.io", reference: "library/nginx@sha256:c4d1df1ca40ef8cf932f19853f00eb0f81ffe5becda1256365bbf0a057060ffb", version: "1.31.8" },
      },
    },
  },
  // A Debian 13 virtual machine: moved running between members on the test cluster
  // (docs/design/mobility-and-ha.md).
  "linux-base": {
    kind: "incus-vm",
    packages: "packages",
    image: { server: "https://images.linuxcontainers.org", alias: "debian/13" },
  },
  // Optional (ADR 0004): not added to an application unless the design includes it.
  // The worker installs apelora-dns and points the network's nameservers at this instance.
  resolver: {
    kind: "incus-system-container",
    image: { server: "https://images.linuxcontainers.org", alias: "debian/13" },
  },
  // Multi-architecture index digest resolved on 2026-10-30 (tag 9). Its settings become flags. The
  // image listens on every address with protected mode off and no password (checked on the test
  // cluster): the application network admits only the modules drawn to it. Snapshots and the
  // append-only file go to /data, kept on a volume.
  valkey: {
    kind: "incus-oci-container",
    image: { registry: "https://docker.io", reference: "valkey/valkey@sha256:3add1a336a920ea54770a001ab6feb3da5fceea96a40373a3a2cd469b815f0b7", version: "9.1.3" },
    command: ["docker-entrypoint.sh", "valkey-server", "--maxmemory", "{maxmemory}mb", "--maxmemory-policy", "{eviction}", "--appendonly", "{append-only:yes|no}"],
    volumes: [{ name: "data", sizeMiB: 1024, path: "/data" }],
  },
  // Multi-architecture index digests resolved on 2026-12-25 (tags 15, 16 and 17). The first start
  // makes the database and the password of its user `postgres` from the secret file; later starts
  // read neither. Page checksums are on (before version 18 PostgreSQL leaves them off), so a damaged
  // page is an error when it is read, not something copied into backups unseen. The files are in a directory of their own on the volume, because a new file
  // system can hold `lost+found`, and PostgreSQL wants an empty directory. User and group 999 are
  // the image's `postgres`.
  postgresql: {
    kind: "incus-oci-container",
    availability: "stateful",
    imageBy: {
      property: "version",
      images: {
        "15": { registry: "https://docker.io", reference: "library/postgres@sha256:dc4093953f104054d485ef4829eb20b7e72d7aec8851de75408333d4002f9dcd", version: "15.20" },
        "16": { registry: "https://docker.io", reference: "library/postgres@sha256:8c56a5f8982cf54400049fdfa1887ac6c3894f9a3c2e1c96646a69a7b9751084", version: "16.16" },
        "17": { registry: "https://docker.io", reference: "library/postgres@sha256:00bac32e99d4924150fa2a55aa5ae7ef0cea493b04f9484af55219ca20152a57", version: "17.12" },
      },
    },
    command: ["docker-entrypoint.sh", "postgres", "-c", "max_connections={max-connections}"],
    environment: { POSTGRES_DB: "{database}", POSTGRES_INITDB_ARGS: "--data-checksums", PGDATA: "/var/lib/postgresql/data/pgdata" },
    secrets: { "password-secret": { file: "postgres-password", uid: 999, gid: 999, environment: "POSTGRES_PASSWORD_FILE" } },
    volumes: [{ name: "data", sizeMiB: 10240, path: "/var/lib/postgresql/data" }],
    readiness: { command: ["pg_isready", "-q", "-h", "127.0.0.1", "-U", "postgres"] },
  },
  // Multi-architecture index digest resolved on 2026-10-30 (tag 2). Monitors, status pages and
  // its database live in /app/data; they are set up in its own web UI.
  "uptime-kuma": {
    kind: "incus-oci-container",
    availability: "stateful",
    image: { registry: "https://docker.io", reference: "louislam/uptime-kuma@sha256:20abea8c48a163cf0a7a5d5936ab418e4b742d908704e1f58f6c06e56a9c6b67", version: "2.5.8" },
    volumes: [{ name: "data", sizeMiB: 1024, path: "/app/data" }],
  },
  // Multi-architecture index digest resolved on 2026-10-25. Keeps nothing; the check and its
  // target are chosen per request by whatever asks it (`/probe?module=…&target=…`).
  "blackbox-exporter": {
    kind: "incus-oci-container",
    availability: "stateless",
    image: { registry: "https://docker.io", reference: "prom/blackbox-exporter@sha256:ea1c7aa3ef3f307cd03e85f34abb604478ccb90b567fc690da0cd9776da76b13", version: "0.29.1" },
  },
  debian: {
    kind: "incus-system-container",
    packages: "packages",
    secretNames: "secrets",
    imageBy: {
      property: "version",
      images: {
        "12": { server: "https://images.linuxcontainers.org", alias: "debian/12" },
        "13": { server: "https://images.linuxcontainers.org", alias: "debian/13" },
      },
    },
  },
  // Long-term releases offered by the image server on 2026-12-10 (the interim 26.10 is left out).
  ubuntu: {
    kind: "incus-system-container",
    packages: "packages",
    secretNames: "secrets",
    imageBy: {
      property: "version",
      images: {
        "22.04": { server: "https://images.linuxcontainers.org", alias: "ubuntu/22.04" },
        "24.04": { server: "https://images.linuxcontainers.org", alias: "ubuntu/24.04" },
        "26.04": { server: "https://images.linuxcontainers.org", alias: "ubuntu/26.04" },
      },
    },
  },
  // Releases offered by the image server on 2026-12-10 (3.19 and 3.20 are gone from it; edge is left out).
  alpine: {
    kind: "incus-system-container",
    packages: "packages",
    secretNames: "secrets",
    imageBy: {
      property: "version",
      images: {
        "3.21": { server: "https://images.linuxcontainers.org", alias: "alpine/3.21" },
        "3.22": { server: "https://images.linuxcontainers.org", alias: "alpine/3.22" },
        "3.23": { server: "https://images.linuxcontainers.org", alias: "alpine/3.23" },
        "3.24": { server: "https://images.linuxcontainers.org", alias: "alpine/3.24" },
        "3.25": { server: "https://images.linuxcontainers.org", alias: "alpine/3.25" },
      },
    },
  },
  // Releases offered by the image server on 2026-12-10.
  rocky: {
    kind: "incus-system-container",
    packages: "packages",
    secretNames: "secrets",
    imageBy: {
      property: "version",
      images: {
        "8": { server: "https://images.linuxcontainers.org", alias: "rockylinux/8" },
        "9": { server: "https://images.linuxcontainers.org", alias: "rockylinux/9" },
        "10": { server: "https://images.linuxcontainers.org", alias: "rockylinux/10" },
      },
    },
  },
  // Releases offered by the image server on 2026-12-10.
  almalinux: {
    kind: "incus-system-container",
    packages: "packages",
    secretNames: "secrets",
    imageBy: {
      property: "version",
      images: {
        "8": { server: "https://images.linuxcontainers.org", alias: "almalinux/8" },
        "9": { server: "https://images.linuxcontainers.org", alias: "almalinux/9" },
        "10": { server: "https://images.linuxcontainers.org", alias: "almalinux/10" },
      },
    },
  },
  // Releases offered by the image server on 2026-12-10 (40 to 42 are gone from it).
  fedora: {
    kind: "incus-system-container",
    packages: "packages",
    secretNames: "secrets",
    imageBy: {
      property: "version",
      images: {
        "43": { server: "https://images.linuxcontainers.org", alias: "fedora/43" },
        "44": { server: "https://images.linuxcontainers.org", alias: "fedora/44" },
        "45": { server: "https://images.linuxcontainers.org", alias: "fedora/45" },
      },
    },
  },
  // Leap and Tumbleweed as offered by the image server on 2026-12-10 (Leap 15.6 is gone from it).
  opensuse: {
    kind: "incus-system-container",
    packages: "packages",
    secretNames: "secrets",
    imageBy: {
      property: "version",
      images: {
        "16.0": { server: "https://images.linuxcontainers.org", alias: "opensuse/16.0" },
        "16.1": { server: "https://images.linuxcontainers.org", alias: "opensuse/16.1" },
        "tumbleweed": { server: "https://images.linuxcontainers.org", alias: "opensuse/tumbleweed" },
      },
    },
  },
  // Multi-architecture index digest resolved on 2026-12-10 (tag 1.6). Runs as its own unprivileged
  // user; the memory and connection settings become its -m and -c flags. Keeps nothing, so
  // replicas are interchangeable.
  memcached: {
    kind: "incus-oci-container",
    availability: "stateless",
    image: { registry: "https://docker.io", reference: "library/memcached@sha256:bb8bea16b4cd536df6d0953ee213ab00efcc9a054b3119992a7f57ba13aa91ff", version: "1.6.46" },
    command: ["docker-entrypoint.sh", "memcached", "-m", "{memory-mb}", "-c", "{max-conn}"],
  },
  // Multi-architecture index digest resolved on 2026-12-10 (tag v3.16.0). Its start script writes
  // the scrape targets from the cables of `scrape` and the Alertmanagers from those of `alerts`,
  // with one alert rule: a target that does not answer. The image runs as `nobody`, who owns the volume.
  prometheus: {
    kind: "incus-oci-container",
    image: { registry: "https://docker.io", reference: "prom/prometheus@sha256:e04987641b57704f408e31f6373ba4138ecf27cb4a165d24aabb6c38fddd0f06", version: "3.16.0" },
    script: PROMETHEUS_START,
    environment: { PROMETHEUS_TARGETS: "{links.scrape}", PROMETHEUS_ALERTMANAGERS: "{links.alerts}", PROMETHEUS_INTERVAL: "{scrape-interval}", PROMETHEUS_RETENTION: "{retention-days}" },
    volumes: [{ name: "data", sizeMiB: 10240, path: "/prometheus", owner: { uid: 65534, gid: 65534 } }],
  },
  // Multi-architecture index digest resolved on 2026-12-10 (tag v0.35.1). One instance: gossip
  // with other instances is turned off. Its start script sends alerts to what `notify` is cabled
  // to, as webhooks; e-mail needs addresses the class does not ask for, so that cable only opens the network.
  alertmanager: {
    kind: "incus-oci-container",
    image: { registry: "https://docker.io", reference: "prom/alertmanager@sha256:4e3d029e69c7f61dd53a2b31a3dc427a2b81736cffca185c0854075e07969e36", version: "0.35.1" },
    script: ALERTMANAGER_START,
    environment: { ALERTMANAGER_NOTIFY: "{links.notify}", ALERTMANAGER_WAIT: "{group-wait-s}", ALERTMANAGER_REPEAT: "{repeat-h}" },
    volumes: [{ name: "data", sizeMiB: 256, path: "/alertmanager", owner: { uid: 65534, gid: 65534 } }],
  },
  // Multi-architecture index digest of the Alpine-based image resolved on 2026-12-10 (tag
  // 2.15.3-alpine; the plain image has no shell, so nothing could be checked inside it). Started
  // without the image's configuration file, so no cluster port with its sample password is open;
  // monitoring answers on 8222. JetStream becomes -js and stores its data on a volume.
  nats: {
    kind: "incus-oci-container",
    availability: "stateful",
    image: { registry: "https://docker.io", reference: "library/nats@sha256:558394a23dd3c36f2d3a64b51865fd09908010e80a542cea5e75c2af543ed62a", version: "2.15.3" },
    command: ["docker-entrypoint.sh", "nats-server", "-p", "4222", "-m", "8222", "{jetstream:-js|}", "-sd", "/data"],
    volumes: [{ name: "data", sizeMiB: 1024, path: "/data" }],
  },
};
