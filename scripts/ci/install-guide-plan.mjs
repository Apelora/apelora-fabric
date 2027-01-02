// SPDX-License-Identifier: AGPL-3.0-only
// What scripts/ci/install-guide.mjs does with each shell block of the installation guides: run
// it on one of the two machines, or skip it and say why. A block without a step fails
// scripts/ci/guide-blocks.test.mjs, so a changed guide changes this plan too.
//
// on:     "member" (the Incus server), "host" (the Apelora host, a clean Debian 13 machine) or
//         "database" (the machine that runs PostgreSQL: the Apelora host, or a third machine when
//         the test runs with LAYOUT=another-server)
// only:   "another-server" or "upgrade": skipped in the other layouts of the test
// values: the guide's example values and what this test uses instead ({name} is filled in at run time)
// release: the block names a release; the test puts the newest published one there
// good:   what the guide says a good answer looks like
// secret: the output holds a credential and is never printed
// again:  typed once more, after 30 s, when the output shows this; only for blocks that may run twice
// otherwise: what the guide says to do instead when the output shows `when`
// older:  typed instead in the layout "upgrade", which starts from an earlier release
// before, then: a function of install-guide.mjs that runs before or after the block

const trial = "a trial with one server uses the page's shortcut for one database";
const oldRelease = "only for releases up to v0.1.0-alpha.12";
/** No connection, or an answer 5xx: the download did not happen, and says nothing about the guide. */
export const NETWORK = /curl: \((?:6|7|28|35|52|56)\) .*|curl: \(22\) .*error: 5\d\d/;

// CI machines share addresses, so GitHub's limit is often used up, and some cannot reach its API at all. The guide says what to do then.
const NO_API = /error: 403|Failed to connect to api\.github\.com/;
const byHand = (tag) => `TAG={${tag}}\nARCH=$(uname -m)\necho "$TAG $ARCH"`;
const tagByHand = { when: NO_API, code: byHand("newest"), why: "GitHub's API does not answer this machine, so the tag is set by hand, as the guide says" };
const tagged = /^v\d+\.\d+\.\d+\S* (x86_64|aarch64)$/m;

export const PLAN = [
  {
    guide: "docs/guides/ovn-networking.md",
    steps: [
      { section: "How the parts fit", starts: "SERVER_IP=", on: "member", values: { "SERVER_IP=10.0.10.11": "SERVER_IP={member}", "DB1=10.0.10.11": "DB1={member}" } },
      { section: "1. Install the packages", starts: "apt-get install -y ovn-central ovn-host", on: "member" },
      { section: "1. Install the packages", starts: "apt-get install -y ovn-host", skip: "there is no other server" },
      { section: "7. Connect Incus to the northbound databases", starts: 'scp "$PKI/ca.crt"', skip: trial },
      { section: "7. Connect Incus to the northbound databases", starts: "# on that member", skip: trial },
      { section: "7. Connect Incus to the northbound databases", starts: "ovn-nbctl set-connection ptcp", on: "member" },
      { section: "8. The uplink network", starts: "cat >/etc/netplan/61-apelora-uplink.yaml", skip: "the machine has one card and uses the trial bridge" },
      { section: "8. The uplink network", starts: "UPLINK=uplink", skip: "the machine has one card and uses the trial bridge" },
      { section: "8. The uplink network", starts: "for m in $(incus cluster list", skip: "the cluster was formed with incusbr0" },
      { section: "8. The uplink network", starts: "UPLINK=incusbr0", on: "member" },
      { section: "8. The uplink network", starts: 'incus network set "$UPLINK" ipv6.routes', skip: "optional" },
      { section: "9. Check that it works", starts: "incus network create ovn-check", on: "member", values: { "--target srv2": "" }, good: [/3 packets transmitted, 3 received[\s\S]*3 packets transmitted, 3 received/] },
    ],
  },
  {
    guide: "docs/guides/apelora-project.md",
    steps: [
      { section: "", starts: "PROJECT=apelora", on: "member", values: { "UPLINK=uplink ": "UPLINK=incusbr0 ", "SERVICE_RANGE=10.0.20.160/28": "SERVICE_RANGE=198.18.100.0/28" } },
      { section: "1. Create the project", starts: 'incus project create "$PROJECT"', on: "member" },
      { section: "1. Create the project", starts: 'incus project show "$PROJECT"', on: "member", good: [/restricted: "true"/, /network: apelora-default/, /pool: local/] },
      { section: "2. Keep replicas apart (placement)", starts: "TAG=", on: "member", release: true, good: [/\S/] },
      { section: "3. Make the two client certificates", starts: "DIR=/root/apelora-incus", on: "host", good: [/Version: 3 \(0x2\)/, /Public-Key: \(384 bit\)/, /TLS Web Client Authentication/] },
      { section: "4. Trust them", starts: "scp /root/apelora-incus/deploy.crt", skip: "the test copies the two certificates itself", copy: "certificates" },
      { section: "4. Trust them", starts: "# on that member", on: "member", good: [/apelora-admin\s*│\s*client\s*│\s*NO/, /apelora-deploy\s*│\s*client\s*│\s*YES\s*│\s*apelora/] },
      { section: "5. Collect what Apelora needs", starts: "scp root@10.0.10.11", skip: "the test copies the cluster's certificate itself", copy: "cluster" },
      { section: "5. Collect what Apelora needs", starts: "openssl x509 -in /root/apelora-incus/cluster.crt", on: "host", good: [/^DNS:\S+$/m] },
      { section: "Check that it works", starts: "cd /root/apelora-incus", on: "host", values: { "10.0.10.11": "{member}" }, good: [/"metadata":\["\/1\.0\/projects\/apelora"\]/, /"auth":"trusted"/] },
    ],
  },
  {
    guide: "docs/guides/installing-apelora.md",
    steps: [
      { section: "1. Prepare the host", starts: "apt-get update", on: "host" },
      { section: "1. Prepare the host", starts: "useradd --system", on: "host", good: [/uid=\d+\(apelora\) gid=\d+\(apelora\) groups=\d+\(apelora\)/] },
      { section: "1. Prepare the host", starts: "install -d", on: "host" },
      { section: "2. PostgreSQL", starts: "apt-get update && apt-get install -y postgresql", on: "database", good: [/^active$/m, /127\.0\.0\.1:5432/] },
      { section: "2. PostgreSQL", starts: "DB_NAME=apelora", on: "database", good: [/CREATE ROLE\s+CREATE ROLE\s+CREATE DATABASE/] },
      { section: "2. PostgreSQL", starts: 'PGPASSWORD="$DB_OWNER_PASSWORD"', on: "database", good: [/^\s*apelora\s*$/m, /apelora_service \| PostgreSQL 17/] },
      { section: "2. PostgreSQL", starts: "install -d -m 0750 -o postgres", on: "database", only: "another-server", before: "databaseCertificate" },
      { section: "2. PostgreSQL", starts: "DB_ADDRESS=10.0.10.20", on: "database", only: "another-server", values: { "DB_ADDRESS=10.0.10.20": "DB_ADDRESS={database}" } },
      { section: "2. PostgreSQL", starts: "APELORA_ADDRESS=10.0.10.5", on: "database", only: "another-server", values: { "APELORA_ADDRESS=10.0.10.5": "APELORA_ADDRESS={host}" } },
      { section: "2. PostgreSQL", starts: "systemctl restart postgresql", on: "database", only: "another-server", good: [/^active$/m, /127\.0\.0\.1:5432/, /{database}:5432/] },
      { section: "2. PostgreSQL", starts: "printf '%s\\n' \"$DB_OWNER_PASSWORD\"", on: "database", only: "another-server", secret: "passwords" },
      { section: "2. PostgreSQL", starts: "install -m 0644 -o root -g root /root/db-ca.crt", on: "host", only: "another-server" },
      { section: "2. PostgreSQL", starts: "DB_HOST=db.example.internal", on: "host", only: "another-server", input: "passwords" },
      { section: "2. PostgreSQL", starts: "apt-get install -y postgresql-client", on: "host", only: "another-server", good: [/^\s*apelora\s*\| t\s*\| TLSv1\.[23]/m, /^\s*apelora_service\s*\| t\s*\| TLSv1\.[23]/m] },
      { section: "2. PostgreSQL", starts: "jq -rn --arg p", on: "host", good: [/^p%40ss%3Aw%2Frd$/m] },
      {
        section: "3. Get the programs", starts: "TAG=$(curl", on: "host", again: NETWORK, good: [tagged],
        otherwise: tagByHand, older: byHand("previous"),
      },
      { section: "3. Get the programs", starts: "mkdir -p /root/apelora-$TAG", on: "host", again: NETWORK },
      { section: "3. Get the programs", starts: "sha256sum --check", on: "host", good: [/^(\S+\.tar\.gz: OK\s*){5}$/m] },
      { section: "3. Get the programs", starts: "for f in *.tar.gz; do gh attestation", skip: "Debian's gh is too old; the test checks the archives on the other machine, as the guide allows", copy: "attestations" },
      { section: "3. Get the programs", starts: "tar -xzf apelora-control-plane", on: "host", good: [/apelora-control-plane {tag}/, /apelora-deployment-worker {tag}/, /apelora-dns/] },
      { section: "3. Get the programs", starts: "tar -xzf apelora-install-files", on: "host", good: [/(-rw-r--r--[\s\S]*){5}/] },
      { section: "3. Get the programs", starts: "RAW=", skip: oldRelease },
      { section: "4. Put the Incus credentials on the host", starts: "cd /root/apelora-incus", on: "host", good: [/(-rw-r-----\s+1 root apelora[\s\S]*){5}/] },
      { section: "4. Put the Incus credentials on the host", starts: "[ -s /etc/apelora/secret.key ]", on: "host", good: [/^root:apelora 640 45 bytes$/m] },
      {
        section: "5. Configure", starts: "DB_HOST=${DB_HOST:-127.0.0.1}", on: "host",
        values: { "INCUS_URL=https://10.0.10.11:8443,https://10.0.10.12:8443,https://10.0.10.13:8443": "INCUS_URL=https://{member}:8443", "UPLINK=uplink SERVICE_RANGE=10.0.20.160/28": "UPLINK=incusbr0 SERVICE_RANGE=198.18.100.0/28" },
        good: [/apelora\.env:10$/m, /control-plane\.env:7$/m, /migrate\.env:2$/m],
      },
      { section: "5. Configure", starts: "grep -q control-plane.env", on: "host", good: [/\/etc\/apelora\/apelora\.env[\s\S]*\/etc\/apelora\/control-plane\.env/] },
      { section: "5. Configure", starts: "mkdir -p /etc/systemd/system/apelora-deployment-worker.service.d", on: "host" },
      { section: "6. Create the tables and start the services", starts: "bash -c 'set -a; . /etc/apelora/migrate.env", on: "host", good: [/^Applied \d+ migration\(s\), 1 to \d+\./m, /^New installation:/m, /^Granted the services' privileges to apelora_service/m] },
      { section: "6. Create the tables and start the services", starts: "systemctl daemon-reload", on: "host", good: [/^active\s+active$/m, /"status":"ok"/, /"provider":"incus"/, /"auth":"tokens"/] },
      { section: "6. Create the tables and start the services", starts: "curl -fsS http://127.0.0.1:8080/api/v1/ready", on: "host", good: [/(\{"status":"ready"\}\s*){2}/] },
      { section: "7. Serve the Studio and the Console", starts: "apt-get install -y nginx", on: "host" },
      { section: "7. Serve the Studio and the Console", starts: "STUDIO_HOST=", on: "host", good: [/server_name\s+studio\.example\.internal/, /server_name\s+console\.example\.internal/] },
      { section: "7. Serve the Studio and the Console", starts: "for h in", on: "host" },
      { section: "7. Serve the Studio and the Console", starts: "ln -sfn", on: "host", good: [/test is successful/], then: "names" },
      // The guide's own words for a self-signed trial certificate: "or -k".
      { section: "7. Serve the Studio and the Console", starts: 'curl -fsS "https://$CONSOLE_HOST/api/v1/health"', on: "host", values: { "curl -fsS": "curl -fsS -k" }, good: [/"connected":true/, /^200$/m] },
      { section: "8. Create the first administrator and sign in", starts: "bash -c 'set -a; . /etc/apelora/apelora.env", on: "host", secret: "token" },
      { section: "9. Run preflight", starts: "read -rs -p 'Token: ' TOKEN", on: "host", values: { "curl -fsS": "curl -fsS -k" }, input: "token", good: [/^(pass|warn)$/m], bad: [/^fail\t/m] },
      { section: "10. Deploy a first application", starts: "incus list --project apelora", on: "member", before: "tutorial", good: [/hello-web-nginx-01\s*│\s*RUNNING/, /hello-web-nginx-01-r2\s*│\s*RUNNING/] },
      { section: "10. Deploy a first application", starts: "bash -c 'set -a; . /etc/apelora/apelora.env", on: "host", before: "tidy", values: { "885518ca-5144-40ac-b357-d5fc3073757d": "{tokenId}" }, good: [/^Revoked token /m] },
      { section: "Uninstalling", starts: "systemctl disable --now apelora-upgrade.timer", on: "host", only: "upgrade" },
      { section: "Uninstalling", starts: "systemctl disable --now apelora-deployment-worker", on: "host", before: "uninstall" },
      { section: "Uninstalling", starts: "sudo -u postgres psql", on: "database", good: [/DROP DATABASE\s+DROP ROLE\s+DROP ROLE/] },
      { section: "Uninstalling", starts: "incus config trust remove", on: "member", values: { "<fingerprint of apelora-deploy>": "{deployId}", "<fingerprint of apelora-admin>": "{adminId}" }, then: "gone" },
    ],
  },
];

const command = "the upgrade command does this";
/** The command's own ways of saying that GitHub's API did not answer. Its downloads come from github.com and do not need it. */
const NO_LIST = /cannot read the list of releases from api\.github\.com/;
const NO_PROOF = /no build attestation is published for/;
const carried = (what) => ({ when: new RegExp(`${NO_LIST.source}|${NO_PROOF.source}`), before: "carry", code: `apelora-upgrade ${what} {newest} --from /root/carried`, why: "GitHub's API does not answer this machine, so the release and its attestations are carried in" });
const applied = { section: "Upgrade now", starts: "apelora-upgrade apply", on: "host", otherwise: carried("apply"), good: [/done: {newest} runs/] };

/**
 * The layout "upgrade": from an earlier release to the newest with the upgrade command,
 * back with it, back with a restore of the database, and to the newest again (issue #17). It runs
 * while the first application does.
 */
export const UPGRADE = [
  {
    guide: "docs/runbooks/apelora-database-backup.md",
    steps: [
      { section: "3. Set up the backup host", starts: "install -d -m 0700", on: "host" },
      { section: "3. Set up the backup host", starts: "DATABASE_URL=", skip: "only for the nightly backup: the upgrade command signs in as the database's owner" },
      { section: "3. Set up the backup host", starts: "set -a; . /etc/apelora/db-backup.env", skip: "the upgrade makes the backup" },
      { section: "3. Set up the backup host", starts: "chown apelora:apelora", skip: command },
    ],
  },
  {
    guide: "docs/guides/installing-apelora.md",
    steps: [
      { section: "3. Get the programs", starts: "TAG=$(curl", on: "host", before: "newest", again: NETWORK, good: [tagged], otherwise: tagByHand },
      { section: "3. Get the programs", starts: "mkdir -p /root/apelora-$TAG", on: "host", again: NETWORK },
      { section: "3. Get the programs", starts: "sha256sum --check", on: "host", good: [/^(\S+\.tar\.gz: OK\s*){5}$/m] },
      { section: "3. Get the programs", starts: "for f in *.tar.gz; do gh attestation", skip: "the host has no GitHub CLI yet; the test checks the archives on the other machine", copy: "attestations" },
      { section: "3. Get the programs", starts: "tar -xzf apelora-control-plane", skip: command },
      { section: "3. Get the programs", starts: "tar -xzf apelora-install-files", skip: "the upgrade page unpacks this archive itself" },
      { section: "3. Get the programs", starts: "RAW=", skip: oldRelease },
    ],
  },
  {
    guide: "docs/runbooks/upgrade-apelora.md",
    steps: [
      { section: "Set it up once", starts: "cd /root/apelora-$TAG", on: "host" },
      { section: "Set it up once", starts: "install -d -m 0755 /etc/apt/keyrings", on: "host", good: [/gh version (?:2\.(?:49|[5-9]\d|\d{3,})|[3-9]|\d{2,})\./] },
      { section: "Set it up once", starts: "apelora-upgrade status", on: "host", good: [/installed: {previous}; running: \S+; channel: \w+; trust: attestation/] },
      { section: "Upgrade now", starts: "apelora-upgrade check", on: "host", good: [/{newest} is available; {previous} is installed/], otherwise: { when: NO_LIST, skip: "GitHub's API does not answer this machine" } },
      { section: "Upgrade now", starts: "apelora-upgrade plan", on: "host", otherwise: carried("plan"), good: [/from {previous} to {newest}/, /database: [1-9]\d* change\(s\)/, /nothing was changed/] },
      { ...applied, before: "stopwatch", then: "upgraded" },
      { section: "Let the host do it every night", starts: "SRC=", on: "host", good: [/apelora-upgrade\.timer/] },
      { section: "Go back", starts: "apelora-upgrade rollback", on: "host", before: "stopwatch", good: [/done: {previous} runs/], then: "rolledBack" },
    ],
  },
  {
    guide: "docs/runbooks/offline-update.md",
    steps: [
      { section: "Before you start", starts: "VERSION=", on: "host", values: { "VERSION=v0.1.0-alpha.13": "VERSION={newest}", "/srv/apelora-backups/apelora-before-$VERSION.dump": "{backup}" } },
      { section: "7. Roll back (only if the check fails)", starts: "systemctl stop apelora-deployment-worker", on: "host", before: "stopwatch" },
      { section: "7. Roll back (only if the check fails)", starts: 'pg_restore --list "$BACKUP"', on: "host", good: [/^readable$/m], bad: [/^(?:psql|pg_restore): error/m] },
      { section: "7. Roll back (only if the check fails)", starts: "APPLY=1 ROLLBACK=1", skip: "apelora-upgrade rollback has put the files back already" },
    ],
  },
  {
    guide: "docs/runbooks/offline-update.md",
    steps: [
      { section: "5. Upgrade the tables, then start the control plane and the worker", starts: "/usr/local/bin/apelora-control-plane migrate", skip: "the restored tables are the ones this release had" },
      { section: "5. Upgrade the tables, then start the control plane and the worker", starts: "systemctl start apelora-control-plane", on: "host" },
      { section: "5. Upgrade the tables, then start the control plane and the worker", starts: "systemctl start apelora-deployment-worker", on: "host", then: "restored" },
    ],
  },
  {
    guide: "docs/runbooks/upgrade-apelora.md",
    steps: [
      { section: "Upgrade now", starts: "apelora-upgrade check", skip: "done above" },
      { section: "Upgrade now", starts: "apelora-upgrade plan", skip: "done above" },
      { ...applied, before: "stopwatch", then: "upgradedAgain" },
    ],
  },
];
