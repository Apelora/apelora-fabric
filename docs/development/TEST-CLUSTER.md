# Disposable Incus test cluster

This page is for contributors who need to run Apelora against a real Incus cluster. It explains what the test cluster is, how to create it on a Mac, how to run the drills against it, and how to remove it.

The test cluster is four virtual machines on your workstation, made with Lima. Each one stands in for a physical server and is one member of the Incus cluster:

| Virtual machine | Incus member |
|---|---|
| `apelora-incus` | `apelora-test-1` |
| `apelora-incus-2` | `apelora-test-2` |
| `apelora-incus-3` | `apelora-test-3` |
| `apelora-incus-4` | `apelora-test-4` |

A fifth virtual machine, `apelora-san`, stands in for shared storage (a SAN).

Three rules apply to it:

- It is the **only** Incus that Apelora's tests may change. Never point a test at another cluster.
- It holds nothing of value. Delete it and create it again whenever you need a clean start.
- A result measured on it is labelled **REAL INCUS TESTED**, with the date and the number of members.

The test cluster runs on one workstation, so it cannot show anything that depends on real hardware: disk speed, network latency, the physical network, or fencing a server through its management controller (BMC). [Testing without hardware](../guides/testing-without-hardware.md) lists what a Mac can and cannot test. [Production-like tests](PRODUCTION-LIKE-TESTS.md) describes the tests planned on real servers.

## What it is

| Part | Choice | Why |
|---|---|---|
| Member VMs | [Lima](https://lima-vm.io) (`brew install lima`), Apple Virtualization (`vz`), 4 CPU, 8 GiB, 40 GiB each (`incus-vm.yaml`) | Local, scriptable, deleted with one command; each stands in for a physical server |
| SAN VM | `apelora-san` (`san-vm.yaml`): 2 CPU, 2 GiB, 40 GiB, on the members' `user-v2` network, exporting one iSCSI LUN without authentication | Stands in for a SAN, so the clustered LVM pool can be tried; throwaway only |
| Guest | Debian 13 cloud image, digest-pinned by Lima's template | Kernel 6.12, the Incus 7.0 minimum |
| Incus | The newest 7.x feature release from the `stable` channel of the packaging repository named in Incus's installation guide (the lab runs 7.7); the signing key's fingerprint is checked before use | Our pinned series and channel (`upstream.lock.yaml`) |
| Topology | Four members: three database voters and a standby (the fourth enrolled through Apelora) | Quorum survives the loss of one member; enough members to keep replicas apart |
| Storage pools | `local` (btrfs, 20 GiB loop file per member: root disks and `data-local` volumes), `backup` (dir per member, `backup-pool.sh`: backup copies), `shared` (`lvmcluster` on the SAN VM's LUN, `shared-storage.sh`) | Local pools need no host setup; `shared` holds `data-replicated` volumes and their modules' root disks, which restart on another member after fencing (ADR 0013) |
| Network | `incusbr0` (NAT bridge per member) as the uplink only; module traffic runs on one OVN network per application (`ovn.sh`) | A bridge does not span members; OVN does |
| Project | `apelora`, `restricted=true`, own `default` profile (root disk + `eth0`) | The deploy project Apelora is allowed to change |
| Client identities | ECDSA P-384, X.509 v3, client-auth only, 90 days. `client`: **restricted to the `apelora` project** (control plane and worker). `admin`: unrestricted, control plane only, for join tokens ([ADR 0003](../adr/0003-incus-identities-and-cluster-join.md)) | Least privilege: deployments cannot see or touch anything else |
| Join tokens | `cluster.join_token_expiry=30M` | Short-lived approvals |
| Nested virtualisation | On (Apple M3 or later, macOS 15 or later) | Lets the test cluster run QEMU virtual machines |

No host folders are shared with the VM and no guest ports are forwarded. Each VM has two networks: the host reaches the Incus API on the VM's NAT address (`lima0`), and members talk to each other over Lima's `user-v2` network (`eth0`), because the NAT network isolates VMs from each other (found when the second member could not reach the first).

## Use

```sh
brew install lima                       # once
bash scripts/test-cluster/up.sh         # create or restart; safe to repeat
source ~/.config/apelora/test-cluster/env
```

The `env` file sets `APELORA_INCUS_URL`, the certificate paths (deploy and admin identities), `APELORA_INCUS_TLS_SERVER_NAME` and `APELORA_DEPLOY_PROJECTS`. Give the worker only the deploy identity: unset `APELORA_INCUS_ADMIN_CLIENT_CERT`/`KEY` in its environment. The certificates and the key live in `~/.config/apelora/test-cluster` (mode 0700, files 0600), never in the repository.

Then any of:

```sh
cargo run -p apelora-control-plane            # API against the test cluster
DATABASE_URL=… cargo run -p apelora-deployment-worker
DATABASE_URL=… cargo test -p apelora-deployment-worker --test real_incus -- --ignored --test-threads 1
```

The `real_incus` tests are ignored by default and refuse to run against the mock. They create uniquely named instances (`apl-it-…`) in the deploy project and delete them again. `unowned_instances_are_refused` needs an instance that Apelora did not create:

```sh
limactl shell apelora-incus sudo incus launch images:debian/13 not-apeloras --project apelora
APELORA_TEST_UNOWNED_INSTANCE=not-apeloras cargo test … unowned -- --ignored
limactl shell apelora-incus sudo incus delete --force not-apeloras --project apelora
```

`a_pin_declared_for_another_architecture_is_refused_before_creating` needs the fingerprint of one build of `debian/13`. The test reads the build's architecture, names the other one, and expects the create to be refused with nothing created. Run it once with a build Incus already has (`incus image list --project apelora`) and once with a build of the other architecture, which only the image server knows:

```sh
APELORA_TEST_PINNED_IMAGE=<fingerprint> cargo test -p apelora-deployment-worker --test real_incus -- --ignored a_pin_declared
```

Every catalog runtime (requests generated from the catalog itself):

```sh
npm run -s runtime-requests -w @apelora/module-catalog > /tmp/requests.json
(umask 077; openssl rand -base64 32 >/tmp/apelora-lab-secret.key)   # a key for this run only
export APELORA_SECRET_KEY_FILE=/tmp/apelora-lab-secret.key
APELORA_TEST_CATALOG_REQUESTS=/tmp/requests.json cargo test -p apelora-deployment-worker --test real_incus -- --ignored catalog_runtimes
cargo test -p apelora-deployment-worker --test real_incus -- --ignored a_secret_follows
APELORA_TEST_CATALOG_REQUESTS=/tmp/requests.json cargo test -p apelora-deployment-worker --test real_incus -- --ignored a_busy_database   # needs the backup pool
```

The key file is for the modules that need a secret, such as PostgreSQL. `a_secret_follows` checks a secret's file through a rebuild and after the design no longer asks for it. Delete the key file afterwards.

Add a member (another VM), enrolled through Apelora (runbook: `docs/runbooks/member-join.md`): register and approve the machine, pipe the join token straight into the new VM (`add-member.sh` runs `scripts/enrol/enrol-member.sh` there, which also configures OVN when the cluster uses it and holds the member), then admit it:

```sh
api() { curl -s -H "Authorization: Bearer $APELORA_TOKEN" -H 'Content-Type: application/json' "$@"; }
api -d '{"name":"apelora-test-4"}' http://127.0.0.1:8080/api/v1/machines >/dev/null
api -X POST http://127.0.0.1:8080/api/v1/machines/apelora-test-4/approve | jq -r .token |
  bash scripts/test-cluster/add-member.sh 4
api -X POST http://127.0.0.1:8080/api/v1/machines/apelora-test-4/admit | jq '.checks[] | [.id, .status]'
```

A real MAAS (optional, 6 GiB, for the provisioner adapter; it manages no hardware, its machines are records with manual power; credentials in `~/.config/apelora/test-cluster/maas.env`, TLS with the certificate in `maas-ca.pem`):

```sh
bash scripts/test-cluster/maas.sh up        # VM, MAAS 3.7 (snap), TLS, admin and API key
bash scripts/test-cluster/maas.sh machines  # waits for the boot images, then creates two test machines
bash scripts/test-cluster/maas.sh test      # the adapter's ignored real-API test
source ~/.config/apelora/test-cluster/maas.env   # APELORA_MAAS_URL, _API_KEY, _CA for the control plane
bash scripts/test-cluster/maas.sh down      # delete it
```

Add OVN (optional, after `add-member.sh`) so network intents can be enforced:

```sh
bash scripts/test-cluster/ovn.sh
```

Measured sizing (issue #16; lab VMs, not hardware). Needs OVN. Removes what it deployed:

```sh
APPS=4 MODULES=10 WORKERS=1 bash scripts/test-cluster/measure.sh
```

Figures: [lab sizing](../design/capacity-lab-sizing.md).

It installs the OVN database on the first member and the OVN controller on every member (tunnels over the members' private network), points Incus at it, gives `incusbr0` uplink ranges, and recreates the empty `apelora` project with `features.networks=true` and `restricted.networks.uplinks=incusbr0`, so the restricted deploy identity owns its OVN networks and ACLs. A shared `apelora-default` OVN network backs the project's default profile. Test-only shortcuts: one OVN database (OVN itself not highly available) without TLS on the private network. `bash scripts/test-cluster/ovn-ha.sh` (dry-run; `APPLY=1` to change the lab) converts that to three clustered databases with TLS on the first three members (issue #13). Certificates stay in `~/.config/apelora/test-cluster/ovn-pki` and last 90 days. `bash scripts/test-cluster/ovn-renew.sh` (dry-run; `APPLY=1` to change the lab) replaces them all while the applications run, checks every new connection, and goes back by itself when a step fails. REAL INCUS TESTED: after `APPLY=1`, stopping the leader's `ovn-ovsdb-server-nb/sb` elected another member; existing OVN ACLs were unchanged; a container on `apelora-default` kept pinging the OVN router. Debian's `ovn-central.service` is a dummy oneshot — stop the ovsdb units, not that name alone.

With OVN in place, start the control plane with `APELORA_NETWORK_UPLINK=incusbr0` to enforce application connections. `bash scripts/test-cluster/ipv6.sh` (about a minute after a cold compile, needs port 8080 free) checks enforcement over IPv4 and over the IPv6 subnet Incus gives each application network, and an IPv6 service address from `fd42:198:100::/112` (`ovn.sh` sets `ipv6.routes`; the uplink bridge stays `ipv6.address=none`), then removes what it deployed. REAL INCUS TESTED. `bash scripts/test-cluster/dns.sh` (same port, IPv4 service range) checks that consumers receive `APELORA_SERVICE_NAME_*`, that `network.sync` wrote `dns.domain` and `user.apelora.dns`, and that a client restarted after the optional resolver is up resolves the service name and still resolves the instance name. REAL INCUS TESTED, including the in-application answer: the restarted client resolved the service name to the service address and the instance name still resolved. The script needs `APELORA_API_ADDR` when 8080 is already in use. `bash scripts/test-cluster/metrics.sh` (dry-run; `APPLY=1` to change the lab) trusts a metrics-only certificate and scrapes `/1.0/metrics` on every member. REAL INCUS TESTED. Add `APELORA_VOLUME_POOL=local` to deploy modules with volumes, and `APELORA_BACKUP_POOL=backup` (control plane and worker) for backups after `bash scripts/test-cluster/backup-pool.sh` has created that pool.

**Volume exports:** `bash scripts/test-cluster/export-drill.sh` (plan; `run` to do it; needs `DATABASE_URL` of a scratch PostgreSQL and `age`) backs a volume up, exports the backup encrypted, shows another key cannot open it, imports it and restores it (ADR 0028). It allows Incus backups in the deploy project and removes everything else it made. `export-drill.sh plan|run object-store` does the same through an S3-compatible object store with object lock that you provide (`APELORA_EXPORT_STORE_*`, `APELORA_EXPORT_RETAIN_DAYS=1`; a disposable store on a loopback address, never a rented one), and shows the store refusing to delete or change the export; its objects stay until their retention ends.

**An object store over https, on this machine** (ADR 0028 amendment 2), for `export-drill.sh … object-store` and the contract test `services/deployment-worker/tests/object_store.rs`. The certificates come from a throwaway authority; on macOS use Homebrew's `openssl@3`, because the system's LibreSSL writes certificates the worker refuses (see LESSONS-LEARNED). In a new, empty directory:

```sh
O=/opt/homebrew/opt/openssl@3/bin/openssl   # Linux: O=openssl
EC=(-newkey ec -pkeyopt ec_paramgen_curve:P-256 -pkeyopt ec_param_enc:named_curve -nodes)
$O req -x509 "${EC[@]}" -days 2 -subj "/CN=apelora test store authority" \
  -addext basicConstraints=critical,CA:TRUE -addext keyUsage=critical,keyCertSign,cRLSign \
  -keyout ca.key -out ca.pem
$O req -new "${EC[@]}" -subj /CN=localhost -keyout store.key -out store.csr
printf '%s\n' basicConstraints=critical,CA:FALSE keyUsage=critical,digitalSignature \
  extendedKeyUsage=serverAuth subjectAltName=DNS:localhost > leaf.ext
$O x509 -req -in store.csr -CA ca.pem -CAkey ca.key -CAcreateserial -days 2 -extfile leaf.ext -out store.crt
```

Run an S3-compatible server with object lock in a container, serving https on `127.0.0.1` with `store.crt` and `store.key`, with an account of its own and its telemetry off. Then use `https://localhost:<port>` as `APELORA_EXPORT_STORE_URL` (or `APELORA_TEST_STORE_URL`) and the authority's file as `APELORA_CA_BUNDLE=$PWD/ca.pem`. The certificate names `localhost` only, on purpose: the contract test connects once through `127.0.0.1` and expects the refusal. Make the drill's bucket with object lock on with any S3 client, for example `curl --aws-sigv4 aws:amz:us-east-1:s3 --user "$(cat access):$(cat secret)" --cacert ca.pem -X PUT -H 'x-amz-bucket-object-lock-enabled: true' https://localhost:<port>/apelora-drill`, where `access` and `secret` are files holding the account's key. Afterwards remove the container and the directory: the authority's key is in it.

**Through the screens:** `bash scripts/test-cluster/ui-e2e.sh` runs the real control plane, worker, Fabric Console and Studio against the lab and drives them with Playwright (`tests/lab/`). An administrator signs in to the Console with a token, creates a local account, gives it Project Administrator and turns local accounts on. That person signs in to the Studio with the password, builds three applications on the canvas, publishes and deploys them, and operates them. The test checks against the cluster itself: replicas on different members, instance addresses, the service address answered by both replicas, only drawn connections open, a volume's data kept across Stop and Start, the service name resolved through the resolver, and a virtual machine with an address. Two control plane processes share the database: the first gives a terminal its ticket, lists it and ends it, and the second serves it (`tests/lab/two-processes.mjs`). It uses its own database (dropped afterwards), its own ports (`APELORA_API_ADDR`, `LAB_SECOND_API_ADDR`, `LAB_FRONT_PORT`, `LAB_STUDIO_PORT`, `LAB_CONSOLE_PORT`) and applications named `e2e-*`, and removes them through the control plane at the end. `--only '<pattern>'` runs the sign-in steps and the tests whose names match, such as `--only 'image of one'`. `--serve` starts everything without the test, for trying the screens by hand; Ctrl-C cleans up.

**Two control planes on two hosts.** `bash scripts/test-cluster/two-control-planes.sh` prints its plan. With `APPLY=1` it installs a control plane, NGINX and keepalived on the third and fourth members, as the guide [run several control planes](../guides/several-control-planes.md) says, takes one part after another away while clients on the second member keep asking, prints what they saw, and removes everything. It fails when a request fails that should not. It takes about four minutes after the first build. Run it after a change to `infra/serve`, the control plane's TLS or the guide.

**Two databases on two hosts.** `bash scripts/test-cluster/two-databases.sh` prints its plan. With `APPLY=1` it installs PostgreSQL with TLS, a control plane and a worker on the third and fourth members, and sets the standby up with `scripts/ops/db-standby.sh`, as the guide [a standby for Apelora's database](../guides/database-standby.md) says. Clients on the second member read, create applications and deploy real instances while the standby is lost, the first host is cut off (but still reaches Incus) and PostgreSQL is killed. It fails when a confirmed change is missing, an instance is there twice or not at all, or the host that was cut off finished a job. It removes everything, and takes about nine minutes. Run it after a change to `db-standby.sh`, `crates/persistence/src/servers.rs` or `standby.rs`, or the guide. `KEEP_LOGS=1` keeps the services' logs.

**Check the installed release.** From the workstation, run `bash scripts/test-cluster/install-units.sh --check`. This reads the running services and both sites without installing anything. Both services should report `active as apelora` at the selected release. Both sites should report `the API is connected to Incus`. A failure names the service or site to check. The default is `v0.1.0-alpha.34`. Set `APELORA_INSTALL_TAG` to check another release.

**Install on the disposable member.** Run `bash scripts/test-cluster/install-units.sh` for the plan. With `APPLY=1` it replaces the programs and configuration on `apelora-incus`, restarts both units and checks the result. It checks the archive checksums and verifies the build attestations against the tag and release workflow. The binaries, Studio, Console, systemd units and NGINX files all come from that release. Use a release with an install-files archive and a recent GitHub CLI with `gh attestation verify --source-ref`.

This rehearsal uses one database role and lets the services migrate at startup. Issue #17 still needs the install guide followed on a clean host. `APPLY=1 STOP=1` disables the units. While they run, the member's control plane listens on its own `127.0.0.1:8080` and PostgreSQL on `127.0.0.1:5432`: on VMs created before the VM files ignored the guest's loopback ports, Lima forwards both to the same ports on your workstation, so a control plane you start there fails with "address in use" and `npm run dev:console` talks to the member's. Stop the units first, or apply the fix in [Things the real cluster taught us](#things-the-real-cluster-taught-us) (*Lima forwards ports bound to the guest's loopback*).

`bash scripts/test-cluster/observe.sh` (dry-run; `APPLY=1` to start on this workstation) runs the example collector on loopback: Prometheus, Loki, Tempo, Pyroscope, Grafana and Alloy (`infra/observe`). Point the control plane at `APELORA_METRICS_ADDR=127.0.0.1:9470`, `APELORA_LOG_FORMAT=json` and `APELORA_OTLP_ENDPOINT=http://127.0.0.1:4318`. Grafana is `http://127.0.0.1:3000`. Incus `/1.0/metrics` stays on the members (`metrics.sh`). REAL INCUS TESTED: Prometheus scraped both processes (`apelora_incus_up=1`, four members Online), Loki ingested JSON logs, Tempo held request traces.

Install replica anti-affinity (Incus's placement scriptlet, cluster-wide; `--remove` restores Incus's own placement) and check it:

```sh
bash scripts/test-cluster/placement.sh
cargo test -p apelora-deployment-worker --test real_incus -- --ignored replicas_spread
```

Shared storage (clustered LVM on the lab SAN; HA slice B in `docs/design/mobility-and-ha.md`). Start the SAN VM (first command below) and give it an iSCSI target that exports one LUN as `iqn.2026-10.org.apelora:lab-shared` with no authentication (done by hand on the VM so far, not scripted); then:

```sh
limactl start --name apelora-san scripts/test-cluster/san-vm.yaml
bash scripts/test-cluster/shared-storage.sh plan     # default: print every step, change nothing
bash scripts/test-cluster/shared-storage.sh apply    # safe to repeat; finished steps are skipped
bash scripts/test-cluster/shared-storage.sh status   # iSCSI sessions, locks, volume group, pools
```

On every member it installs the iSCSI initiator, the LVM lock daemon and sanlock, loads a software watchdog, logs in to the target (also at boot) and sets a unique `host_id`; then it creates the shared volume group `apelora-shared` on the LUN and the Incus pool `shared` (`lvmcluster`) on all members. `APELORA_SAN_IP` (default `192.168.104.6`, the SAN VM's `user-v2` address), `APELORA_SAN_IQN`, `APELORA_SHARED_VG` and `APELORA_SHARED_POOL` override the defaults. REAL INCUS TESTED: the pool exists on all four members, and `shared_pool_instances_keep_their_disks_on_it_and_move_without_copying` (`real_incus`) puts a module's root disk and volume on it and moves it cold to another member in 2.5 s without copying. Start the control plane with `APELORA_SHARED_POOL=shared` for `data-replicated` volumes. `down.sh` leaves the SAN VM alone: remove it with `limactl delete --force apelora-san`.

Fence probe (ADR 0013): an account `apelora-fence` on every member whose only authorised key runs `sanlock client gets -h 1`; the key and the pinned host keys stay in `~/.config/apelora/test-cluster/fence-probe` (0700):

```sh
bash scripts/test-cluster/fence-probe.sh plan     # default: print every step, change nothing
bash scripts/test-cluster/fence-probe.sh apply    # safe to repeat; writes ~/.config/apelora/test-cluster/fence-probe.env (worker only)
bash scripts/test-cluster/fence-probe.sh status   # each member's lockspace as the worker reads it; checks the account runs nothing else
bash scripts/test-cluster/fence-probe.sh remove
```

Lima gives a VM new SSH host keys at every boot: after restarting a member VM, run `apply` again (the probe refuses changed host keys, as it should).

HA drill (slice B): a stateful module on `shared`, its member force-stopped, restarted elsewhere after fencing, the member started again:

```sh
bash scripts/test-cluster/ha-drill.sh plan              # read-only: checks the lab, prints every step, writes a plan file
bash scripts/test-cluster/ha-drill.sh run <planfile>    # refuses without a fresh plan for the same member list
```

It never stops `apelora-san`, `apelora-test-1` (the API address and the OVN database) or the database leader, and only a member whose loss keeps the quorum; it runs its own database, control plane (:8095) and worker (:9495) and removes everything on exit. `HA_DRILL_VM=1` (set for both `plan` and `run`) deploys a virtual machine with `migration.stateful=true` instead of a container, and waits for the guest agent before it reads the marker back. `HA_DRILL_PAIR=1` (also for both) switches off two members at the same moment: the one the module runs on and a partner, one of them the database standby, so two of the three voters stay. Timings: [member failure](../runbooks/member-failure.md#modules-on-shared-storage) (typical) and [current state](../architecture/current-state.md#evidence-behind-the-guides) (per run).

One plane per cluster (ADR 0027). Each worker records its plane's id and epoch in the profile `apelora-plane` of its record project (`APELORA_PLANE_PROJECT`, else the first of `APELORA_DEPLOY_PROJECTS`), and changes nothing while another plane, or a newer copy of its own, is recorded there. The lab scripts that start a worker (`demo.sh`, `dns.sh`, `ipv6.sh`, `measure.sh`, `ha-drill.sh`, `drill-worker-restart.sh`, `ui-e2e.sh`, `install-units.sh`) each use a database of their own against project `apelora`, so each runs `apelora-control-plane plane advance --take-over` after `migrate`. A worker that another run's database started, and that is still running, stops from its next check: this is the behaviour under test, not a fault. To see the plane check itself:

```sh
bash scripts/test-cluster/plane.sh           # dry run: read-only checks and the plan
APPLY=1 bash scripts/test-cluster/plane.sh   # run it; removes everything it made
```

It works in a project of its own (`apelora-plane-lab`) with a restricted client certificate of its own, so it runs next to `demo.sh` without touching project `apelora`, and refuses to start if that project or identity exists already. Two databases in one throwaway PostgreSQL container: worker A records the plane, a copy of A's database (marked as restored) waits for `plane advance`, and after the copy advances worker A claims nothing and changes nothing while worker B runs the same job.

Blocked egress (ADR 0010: an installation without internet access). Outbound traffic from the members, and from the instances they run, is dropped except to the lab's own networks (the members' directly connected subnets, which include the host and `incusbr0`), the members' DNS resolvers, and the mirror you declare:

```sh
APELORA_LAB_MIRROR=192.168.104.20:443 scripts/test-cluster/egress.sh plan     # default: print and nft --check the rules, change nothing
APELORA_LAB_MIRROR=192.168.104.20:443 scripts/test-cluster/egress.sh block    # load them on every member
scripts/test-cluster/egress.sh status    # table loaded or not, drop counters, whether an upstream image server answers
scripts/test-cluster/egress.sh unblock   # remove them
```

- The rules are one nftables table, `inet apelora_egress`, per member: an output chain (the member itself) with policy drop, and a forward chain that drops what instances send out through the member's default-route interfaces (`eth0`, `lima0`). The lab subnets, the resolvers and the default-route interfaces are read from each member at run time; `plan` prints the result and has nft validate it without loading it.
- `APELORA_LAB_MIRROR` is `IPv4[/prefix][:port]`, comma separated, or `none`; `block` refuses to run without it. `APELORA_LAB_ALLOW` adds destinations (for example an NTP server: outside NTP is blocked too). `APELORA_LAB_PROBE` changes the URL `status` tries.
- Names still resolve through the host's resolver, so a lookup can leave the lab; only connections cannot. A VM restart clears the rules (they are not saved). The SAN VM is left alone.
- Then point both services at the mirror (`APELORA_IMAGE_MIRRORS`, `APELORA_IMAGE_SERVERS=mirrors-only`) and run the real-Incus tests; ADR 0010 asks for them to pass like this before a release is called ready for installations without internet access.
- Evidence so far: `plan` produced rules that `nft --check` accepted on all four members, and `status` showed egress open (the upstream simplestreams index answered HTTP 200). `block` and `unblock` have **not** been run, no mirror runs in the lab yet, and the real-Incus tests have not been run with egress blocked.

Upgrade drill: a rehearsal on the lab of tests T8 and T9 of the [production-like tests](PRODUCTION-LIKE-TESTS.md). It is lab evidence, not the production-like run those tests ask for.

```sh
bash scripts/test-cluster/upgrade-drill.sh        # plan (default): read the lab, print every step, change nothing
bash scripts/test-cluster/upgrade-drill.sh run    # the Apelora phase
DRILL_PHASES=command bash scripts/test-cluster/upgrade-drill.sh run   # the same with the one command
DRILL_PHASES="apelora incus" bash scripts/test-cluster/upgrade-drill.sh run   # then the rolling Incus upgrade
```

- It works on the installation that `install-units.sh` makes on the first lab member: published release archives, systemd units, PostgreSQL on that member. **`run` drops that member's database `apelora` and makes it again.**
- A client in the cluster sends five requests a second to a service address for the whole run, so each step is counted in failed requests.
- The Apelora phase (T9) installs `DRILL_FROM` (default `v0.1.0-alpha.33`), deploys three applications, takes a backup, upgrades to `DRILL_TO` (default `v0.1.0-alpha.34`) by the guide's route by hand, scales a module with the new release, goes back without a restore, goes back with a restore, and upgrades again.
- The command phase starts from a new installation of `DRILL_FROM` too. It upgrades with `apelora-upgrade apply`, scales a module, goes back with `apelora-upgrade rollback`, scales again and upgrades once more ([runbook](../runbooks/upgrade-apelora.md)). The first lab member needs GitHub CLI 2.49 or later.
- The Incus phase (T8) runs `upgrade-incus.sh` under the same traffic and reads `GET /api/v1/cluster/members` every 20 s. It measures an upgrade only when the `stable` channel holds a release newer than the lab's, so it can be run once per Incus release.
- It removes its applications and its token at the end, and leaves the installation on the last release it installed. Results and dates are in [current state](../architecture/current-state.md).

### A second sector

`site-b.sh` makes a second, standalone Incus in its own Lima VM, `apelora-site-b`, to register as another sector and deploy into ([ADR 0018](../adr/0018-deploying-into-a-sector.md)). It never joins the test cluster, and `up.sh`, `add-member.sh` and `down.sh` never touch it. Without `--apply` it only prints what it would do; on a running VM it reads each setting and says which are in place. `up` can be run again: it changes only what is missing or different.

```sh
scripts/test-cluster/site-b.sh up              # dry run
scripts/test-cluster/site-b.sh up --apply      # create or start the VM, configure Incus, write credentials
source ~/.config/apelora/test-cluster/env && source ~/.config/apelora/test-cluster/site-b/env
scripts/test-cluster/site-b.sh down --apply    # stop the VM (kept); add --delete to remove it and its credentials
```

- The VM is made from `incus-vm.yaml` with 4 CPUs, 4 GiB, a 30 GiB disk and **only a vzNAT network**: the host reaches its Incus API on `lima0`, and the test cluster's `user-v2` network and its saved leases are left alone (check `~/.lima/_networks/user-v2/leases.json` before and after; it did not change when the lab made this VM).
- Incus is initialised as a standalone server (pool `local`, bridge `incusbr0`), with the restricted project `apelora` and one client certificate restricted to it, as a sector's administrator would issue to the control plane. The files are in `~/.config/apelora/test-cluster/site-b/`; its `env` sets `APELORA_SITE_B_URL` and `APELORA_SECTOR_SITE_B_CLIENT_CERT`, `_CLIENT_KEY`, `_SERVER_CERT` and `_TLS_SERVER_NAME` (a standalone server presents its own certificate, which names the VM's host name, not the address).
- Then, with the control plane and a worker both started with the lab's and site-b's `env`, register it (Servers → Sectors, or `POST /api/v1/sectors` with the URL and the credentials name `SITE_B`), admit `apelora` (*Projects…*, or `PATCH /api/v1/sectors/{name}`), and choose the sector in the Studio's deploy dialog (or send `sector` in the plan and deploy requests).
- A worker started only for this needs no supervisor or alerts: `APELORA_SUPERVISE_SECS=0 APELORA_ALERT_EVALUATE_SECS=0`, with its own database and metrics address, so it never acts on the lab's other deployments.

### Network card layouts

`nic-layouts.sh` tries the two layouts of [servers and network](../guides/servers-and-network.md#make-the-uplink) on a two-member Incus cluster of its own, in two Lima VMs, `apelora-nic-1` and `apelora-nic-2` (4 CPUs, 4 GiB, 30 GiB each, from `incus-vm.yaml`). It never touches the test cluster, the SAN, site-b or the MAAS VM. Without `--apply` it only prints what it would do:

```sh
scripts/test-cluster/nic-layouts.sh networks --apply   # once: two Lima networks for the cards
scripts/test-cluster/nic-layouts.sh up --apply         # the VMs with ONE card each; Incus and OVN packages
scripts/test-cluster/nic-layouts.sh single --apply     # one card: br0 carries the address and is the uplink's parent
scripts/test-cluster/nic-layouts.sh check --apply      # application network, service address, from the uplink network
scripts/test-cluster/nic-layouts.sh restart --apply    # both VMs off and on: the layout must come back by itself
scripts/test-cluster/nic-layouts.sh two --uplink physical --apply   # two cards: card two is the parent
scripts/test-cluster/nic-layouts.sh two --uplink bridge --apply     # two cards: br-uplink on card two is the parent
scripts/test-cluster/nic-layouts.sh two --uplink vlan --apply       # two cards: br-uplink on tagged VLAN 20 of card two is the parent
scripts/test-cluster/nic-layouts.sh down --apply       # stop the VMs (kept); add --delete to remove them
```

- **The cards.** Each card is on a Lima `user-v2` network of its own, added to `~/.lima/_config/networks.yaml` by `networks` (a backup is kept next to it): `apelora-nic-a` (192.168.110.0/24) for card one and `apelora-nic-b` (192.168.111.0/24) for card two. Such a network is a switch shared by the VMs on it, with a gateway on `.2` that answers DNS and reaches the internet, so it stands in for a server's physical network. Card one is also the network Lima reaches the VM through. The lab's own `user-v2` network and its saved addresses are not used. Other agents add networks to the same file: `networks` refuses a subnet that is already there.
- **The tagged VLAN has its own gateway.** The switch between the VMs has none for VLAN 20, so `two --uplink vlan` and `check` make one: a network namespace `uplink-gw` on `apelora-nic-1`, on 192.168.120.2, with NAT out through card one. It is gone after a restart, and `check` makes it again.
- **Address changes have a timed rollback.** The script copies the netplan files, arms a `systemd-run` timer that puts them back after 120 seconds, applies the new file, and cancels the timer only when the VM still answers and reaches its gateway. The rollback steps of the guide were checked on this lab with a deliberately wrong address: the old address came back on its own.
- **Static addresses and Lima.** Lima finds a VM on a `user-v2` network by the address its card leased. The servers' addresses are static after `single`, so the VMs never ask again. Lima saved the leases itself in `~/.lima/_networks/apelora-nic-a/leases.json` when the VMs stopped; `restart` and `two` also write them there before a VM stops, so a restarted network hands out the same addresses.
- **One card means one card.** `up` makes VMs with a single card. `two` stops them, adds card two (`limactl edit`), moves the address back from `br0` to `eth0`, and makes the uplink on card two. To try the one-card layout again afterwards, make new VMs: `down --apply --delete`, then `up --apply`.
- **The check** creates, in the restricted project `apelora` (own networks, uplink `uplink`, service range `198.18.110.0/28`), an OVN network on the uplink, two Debian 13 containers on different members serving their names with NGINX (installed through the uplink), a client, and a load balancer on `198.18.110.1` with a health check. It reaches the address from the client, and from the uplink network on each member: from the member itself with one card, from a network namespace plugged into `br-uplink` or into Incus's Open vSwitch bridge with two cards. It prints which member holds the router, then deletes everything.
- OVN runs with one database on `apelora-nic-1` and no TLS (the OVN page's trial shortcut). The layouts do not depend on it.

### An uplink the servers share

`incusbr0` is a bridge of its own on each member, so a published address opens only from the member that holds the application's router. `bash scripts/test-cluster/shared-uplink.sh plan|apply|status|remove` makes what real servers have: one layer-2 network for all of them (`br-up`, joined by VXLAN) with the physical Incus network `l2up` on it. Its service range, `10.77.0.160/28`, is inside the uplink's subnet, so published addresses open from every member without a route.

`apply` prints the settings a project and the control plane need. Deployed applications keep their old network and address. `remove` refuses while an application uses the network.

### An image that needs a sign-in

`private-registry.sh` runs an image from a registry that asks for a user name and a password (ADR 0035). It starts a small registry on this computer with two builds of a public image and a password made for the run. The members trust the registry's certificate authority until the script ends. It then removes the authority, the registry and the images that Incus kept.

```sh
source ~/.config/apelora/test-cluster/env
DATABASE_URL=… bash scripts/test-cluster/private-registry.sh
```

The test creates an instance without the account and checks the error. It creates and updates one with the account, and looks for the password in the answers of Incus's API and in Apelora's jobs. An application without the account is then refused the cached image. At the end the script prints what Incus's database and log hold: the database always has the account while the image is kept. The log has it only after a slow download, which you get with `REGISTRY_DELAY=80` in front (about seven minutes). The VMs reach this computer as `host.lima.internal`, port 15443 (`APELORA_TEST_REGISTRY_PORT`).

### Lab runs beside an installation

Several scripts here start a worker of their own: `connected-member`, `demo`, `dns`, `drill-worker-restart`, `ha-drill`, `ipv6`, `measure`, `plane-restore-drill`, `two-databases` and `ui-e2e`. Such a run takes the record that says which Apelora drives the cluster ([ADR 0027](../adr/0027-one-plane-drives-a-cluster.md)). A worker installed on the lab then changes nothing any more.

The scripts refuse to start while an installed worker runs. To run one anyway:

1. Stop the installed worker on the machine that the message names: `systemctl stop apelora-deployment-worker`.
2. Run the script.
3. Give the record back to the installation. On its machine, as root:

   ```sh
   set -a; . /etc/apelora/apelora.env; set +a
   setpriv --reuid=apelora --regid=apelora --init-groups \
     /usr/local/bin/apelora-control-plane plane advance --take-over
   ```

4. Start the worker: `systemctl start apelora-deployment-worker`.

`LAB_TAKE_PLANE=1` skips the check, for a lab whose installation may stand still.

### Use every module

`module-uses.sh` deploys one application with every deployable module of the catalog and uses each of them as people do. It goes through an installed Apelora, with the images, commands and addresses that the Studio makes. A new deployable module makes it fail until the module has a place in `module-uses/design.ts`.

```sh
export MODULE_USES_PROJECT=<Incus project of the environment>
export MODULE_USES_ENVIRONMENT=<id of the environment>   # only for the first run
bash scripts/test-cluster/module-uses.sh plan     # the modules and connections, nothing changed
bash scripts/test-cluster/module-uses.sh run      # deploy, check, shut down, start, check again
bash scripts/test-cluster/module-uses.sh remove   # delete the instances; the volumes stay
```

The VM that runs Apelora needs an API token that may deploy, in `/root/module-uses/token`. The script makes the database's password there and never prints it.

The checks, each printed as `PASS` or `FAIL`:

- Every Linux system installs a package from its own distribution and serves a page on a port that was added to it.
- One module uses all the others over its connections: the databases and message servers with their own protocols, the exporter, the web pages.
- Prometheus reads what is connected to it, and its alert reaches a receiver through Alertmanager.
- The published addresses answer from outside. The script asks from the server that holds the gateway of the application's network, with a route that it removes again.
- What no connection or internet setting allows is refused.
- After a shutdown and a start of every module, the same again, with the data that was written before.

### Lose a server

`lost-server.sh` loses a server for good with a busy PostgreSQL on it, and restores the database onto the server that is left. It uses the two VMs of the network card layouts above, because a member of the test cluster that has the shared pool does not simply join again. The VMs need the layout `two`.

```sh
npm run -s runtime-requests -w @apelora/module-catalog > /tmp/requests.json
export APELORA_TEST_CATALOG_REQUESTS=/tmp/requests.json
export APELORA_SECRET_KEY_FILE=<a key file made for this run>
scripts/test-cluster/lost-server.sh run            # the steps, nothing changed
scripts/test-cluster/lost-server.sh run --apply    # the drill; afterwards the lost member joins again
scripts/test-cluster/lost-server.sh rejoin --apply # only the last step, when a run was cut short
```

The test puts the newest PostgreSQL of the catalog on `apelora-nic-2` and backs it up while clients write. The script then switches that VM off and removes the member by force. The test checks that Apelora refuses to create the module without its data, restores the backup on `apelora-nic-1`, deploys and reads every table and index. To join `apelora-nic-2` again, the script deletes everything in its `/var/lib/incus`.

### Keep applications under traffic for days

`soak.py` sends steady traffic to every HTTP service that the lab's applications publish, injects a failure at a fixed interval, and says what people would have noticed. It is test T10 of the [production-like tests](PRODUCTION-LIKE-TESTS.md).

**You need** an installed Apelora on `apelora-incus`, applications that run and publish a service, and an API token that may deploy in `/root/module-uses/token` on that VM (another file: `SOAK_TOKEN_FILE`). The computer has to stay awake and on mains power, and must not restart for an update.

```sh
python3 scripts/test-cluster/soak.py plan      # what would run; changes nothing
python3 scripts/test-cluster/soak.py start --apply --hours 2 --every 20 --first 10 --scale 0.2 --app web-start   # a rehearsal
python3 scripts/test-cluster/soak.py start --apply --app web-start   # 72 hours, a failure every 6 hours
python3 scripts/test-cluster/soak.py status    # how it is doing
python3 scripts/test-cluster/soak.py report    # judge it, also while it runs
python3 scripts/test-cluster/soak.py stop      # undo what is injected, stop the traffic, keep the results
```

Name with `--app` an application that may be away for a moment: it is shut down and started again, so that the worker has a job to be killed in. Before the run begins, the script checks that its own requests get answers from every service. The failures come in turn: a server off, the worker killed during a job, PostgreSQL restarted, 200 ms of delay to the other servers, and the shared storage cut off from one server. The storage is cut off from a server where an application uses it, and the report names the application. When there is no such server except the first, the report says that the cut met no application. The VM that runs Apelora is never switched off. A failure is skipped, and the report says so, while the lab has not recovered from the one before. The alert `supervisor-actions` counts the last hour, so it does not hold up *recovered*; it has to be closed by the next failure and at the end of the run.

A server that is switched off loses the last seconds of its own log with its power. The report leaves out a round in the 40 seconds before that when this server has no line for it and no other server got an answer.

`measure-load.py` reads what every instance and every server uses while the traffic runs: `python3 scripts/test-cluster/measure-load.py --minutes 15`. It changes nothing. Run it while no failure is injected.

Both scripts can also run on another disposable lab over SSH: [describe it first](PRODUCTION-LIKE-TESTS.md#t10-72-hour-soak-under-load-with-failures-injected-16).

A gap of more than four minutes in the samples means that the computer slept; such a run is void. The results stay in `~/.cache/apelora/soak/<start>`.

### A cluster with two architectures

`mixed-arch.sh` makes a two-member Incus cluster of its own whose members have different processors (issue #15): `apelora-mix-arm` (Apple Virtualization, aarch64, member `mix-arm`) and `apelora-mix-x86` (QEMU, x86_64 emulated, member `mix-x86`), 4 CPUs, 6 GiB and 30 GiB each, from `incus-vm.yaml`. It never touches the test cluster, the SAN, site-b, MAAS or the NIC-layout VMs. It needs `brew install qemu lima-additional-guestagents` (the second gives Lima its x86_64 guest agent). Without `--apply` it only prints what it would do:

```sh
scripts/test-cluster/mixed-arch.sh up --apply      # both VMs; mix-arm becomes a one-member cluster; credentials
source ~/.config/apelora/test-cluster/mixed-arch/env   # in a shell of its own, instead of the lab's env
# start a control plane and a worker with their own database (api() as above), then:
api -d '{"name":"mix-x86"}' http://127.0.0.1:8080/api/v1/machines >/dev/null
api -X POST http://127.0.0.1:8080/api/v1/machines/mix-x86/approve | jq -r .token |
  scripts/test-cluster/mixed-arch.sh join --apply
api -X POST http://127.0.0.1:8080/api/v1/machines/mix-x86/admit | jq '.checks[] | [.id, .status]'
scripts/test-cluster/mixed-arch.sh down --apply    # stop both VMs (kept); add --delete to remove them and the credentials
```

- **Networks.** Both VMs are on a Lima `user-v2` network of their own, `apelora-mix` (192.168.107.0/24, added to `~/.lima/_config/networks.yaml`), so the lab's leases are left alone. The arm VM is on it as `eth0` and has a vzNAT address (`lima0`) for the API. The emulated VM boots too slowly for Lima's two-minute wait for a `user-v2` address (the first try failed with `failed to configure usernet driver: … context deadline exceeded`), so it keeps QEMU's own network as `eth0` and joins `apelora-mix` as a plain socket, `lima0`. That socket exists only while the arm VM runs: start the arm VM first, stop it last. The x86 member's cluster address is its `lima0` address (192.168.107.3 in the lab's run); the workstation cannot reach it directly.
- **Speed.** With the workstation busy (load average about 100 on 18 cores), the emulated VM took about 7 minutes to answer SSH and about 65 more to finish its first-boot package installation, Incus included; Lima called it *degraded* because its guest agent answered late, which the script accepts. `join` waits for that installation to finish. Creating and starting a Debian container on it, image download included, took about 3 minutes; the ping between the members was 4–70 ms.
- **The control plane and worker** for it need their own database, API address and worker metrics address (`APELORA_WORKER_METRICS_ADDR`), so they never meet the lab's state.
- **Results (Incus 7.7):** see [current state](../architecture/current-state.md) and [servers of two architectures](../guides/servers-and-network.md#servers-of-two-architectures). Incus places an OCI image only on members of the architecture of the member that received the request (`GetImageAliasArchitectures` in Incus's OCI client returns the local architecture), refuses a cross-architecture live migration with *Migration operation failure: Instance move to destination failed on source: Failed migration on source: Error from migration control target: Requested architecture isn't supported by this host*, accepts a targeted cold move of a stopped container to the other architecture, and then refuses to start it (*Requested architecture isn't supported by this host*). Its own evacuation looks only for members of the instance's architecture.

Remove everything (the VMs and the credentials):

```sh
bash scripts/test-cluster/down.sh
```

## Lab equivalents of guide and runbook steps

The guides and runbooks describe real servers and no longer name the lab's scripts; these are the lab's versions of their steps (what each one proved is in [current state](../architecture/current-state.md#evidence-behind-the-guides)).

- **Install Incus** (`guides/install-incus.md`, `form-the-cluster.md`, `incus-storage.md`, `ovn-networking.md`, `apelora-project.md`): `incus-vm.yaml` holds the package-repository steps, with the signing-key check in code (it refuses a key whose fingerprint differs). `up.sh` is the first member's preseed and the project and identities; `add-member.sh` (through `scripts/enrol/enrol-member.sh`) the join preseed. The lab uses a file-backed pool and the managed NAT bridge `incusbr0` as the uplink, for convenience only (`ovn-networking.md` 8b). `up.sh` makes both client certificates (ECDSA P-384, client authentication only) with the exact `openssl` options. `ovn.sh` is the single-database shortcut without TLS; `ovn-ha.sh` (`APPLY=1`) the three-member TLS layout the OVN page describes. `shared-storage.sh` is the shared pool, `backup-pool.sh` the backup pool, `placement.sh` the placement scriptlet.
- **Servers and network, make the uplink** (`guides/servers-and-network.md`): `nic-layouts.sh` (above). `single` is a bridge on the single card, `two --uplink physical|bridge|vlan` the uplink card, `check` the uplink check with the load balancer in the restricted project instead of the `default` project.
- **Install Apelora Fabric:** `install-units.sh` (above) runs the page's units and NGINX example on one member.
- **Restore the plane onto a new host** ([database backup runbook](../runbooks/apelora-database-backup.md), section 8, with the cluster attached): `/opt/homebrew/bin/bash plane-restore-drill.sh plan` checks the lab and prints the steps; `run` starts a plane on its own PostgreSQL container, deploys `prd` (a client and two NGINX replicas behind a service address), backs it up with `db-backup.sh`, adds a third replica the backup does not know, then kills the control plane and the worker and removes the database container. The plane has a deploy identity of its own, `apelora-prd-old`, restricted to the project `apelora` like the lab's. The script restores onto a fresh PostgreSQL by steps 4 to 13 with the runbook's scripts and commands, while the client keeps sending requests to the service address, and prints the time from the loss to each step. Steps 8 and 9 trust a new identity, `apelora-prd-new`, and remove the old one; step 11 runs `plane advance` without `--take-over`. The lab's admin identity, which other runs share, is not rotated. It then checks step 15 (the third replica is kept, then removed on purpose) and step 16 (a new backup, drilled with the backup role). It refuses to start while another run's service address exists, because every lab plane takes its addresses from the one routed range. Ports: 8188 (API), 15464 and 15465 (the two databases), 9484 (worker metrics).
- **Rotate certificates:** `rotate-identity.sh client|admin` does steps 1–5 of the [certificates runbook](../runbooks/certificates.md), stopping before step 5 (removing the old certificate) if the check in step 3 fails.
- **A server fails, fence probe:** when Servers → Members says no healthy server answered the probe, run `fence-probe.sh status`. A member VM restarted since the probe was set up has new SSH host keys: run `fence-probe.sh apply` again. `HA_DRILL_BMC=1 ha-drill.sh` uses the `lima` provider in place of a BMC mapping (`APELORA_BMC_MAP`).
- **A server fails, and it is the member Apelora talks to** (row S10, [ADR 0029](../adr/0029-apelora-reaches-incus-through-every-member.md)): `/opt/homebrew/bin/bash connected-member.sh plan` checks the lab and says what it would change; `run` makes each member's API listen on every address (`core.https_address=[::]:8443`, kept: the added members listen only on their cluster address, `192.168.104.x`, which the workstation cannot reach), starts a plane on its own PostgreSQL container, deploys `cmf` (a client and two NGINX replicas behind a service address), restarts the plane with the member that holds one replica (and not the client) first in `APELORA_INCUS_URL`, force-stops that member's VM, and prints when the worker and the control plane moved to another address, when the substitute ran, when it was behind the service address (found by the backend's description, which starts with the instance's name; backends are named `r1`, `r1-s1`, …), when it first answered through it (its page is given its name, as the replicas' pages are), and how many requests from the client failed. It then starts the VM again and watches for up to 240 s (a returning replica may wait 120 s to rejoin) until one instance per replica is left, the service address lists exactly those two and both answer, and prints those times and the requests that failed after the start. It removes everything it made, and exits 1 when a check failed. It refuses to start while project `apelora` holds any instance. Ports: 8095 (API), 15463 (database), 9495 (worker metrics). `connected-member.sh plan beside` and `run beside` deploy four replicas instead, one on each member (it needs the placement scriptlet, `placement.sh`), so the substitute has to share a member with another replica and the returned original is the one kept. That run also checks that the original is behind the service address before the substitute leaves it, that the address never lists fewer than four replicas after the member's start, that the substitute is deleted, and that no request fails after the start; it prints the requests that failed in each phase.
- **Add a server, OVN check (step 5):** `incus launch … --target <name>` on the application network, then `ping` an instance on another member and resolve `<instance>.incus`.

## Things the real cluster taught us

- **The placement scriptlet sees only instances that already exist** (found by the A12 runs). Two creates of one module's replicas sent 20 ms apart both landed on one member. The worker now sends a module's creates one at a time, across all workers ([ADR 0026 amendment](../adr/0026-jobs-run-side-by-side-recovery-first.md)).
- **Docker Hub limits anonymous pulls, and every OCI create is a pull**. Incus asks the registry on every create, even for a cached image pinned by digest. After a morning of demonstration runs, creates failed with `toomanyrequests`. Run the lab scripts with the same digest from another registry (`DEMO_OCI_SERVER=https://public.ecr.aws DEMO_NGINX=docker/library/nginx@sha256:…`).
- **A restarted lab does not come back** when a VM's `eth0` address changed. The members' cluster addresses are fixed: `apelora-incus` 192.168.104.1, `-2` .3, `-3` .4, `-4` .5; the gateway is .2 and the SAN .6 (`shared-storage.sh`). Lima's `user-v2` network hands out addresses in the order VMs ask and saves them, by MAC, in `~/.lima/_networks/user-v2/leases.json`, so one start in another order (the SAN first, say) moves every member for good: no member can bind its cluster address and the database has no leader. A member's `limactl start` then never returns, because its boot waits for `incus.service`, which waits for the other members. To recover: `limactl stop -f` every lab VM, stop `limactl usernet`, back up `leases.json` and write the mapping above (each VM's MAC is in `/sys/class/net/eth0/address`), start the four members together, then the SAN, run `./scripts/test-cluster/shared-storage.sh apply` (the members booted before the SAN, so they have no iSCSI session), and `systemctl restart incus` on each member if the members stay Offline with an old heartbeat. `up.sh` refuses to initialise a member that has `cluster.crt`, so it does not take an unanswered cluster for a fresh VM and run `incus admin init` on it.
- **The server certificate names the member's host name** (and loopback), not the address clients dial. `up.sh` reads the name from the certificate and sets `APELORA_INCUS_TLS_SERVER_NAME`; the adapter still pins the exact certificate.
- **Some `openssl req -x509` versions issue X.509 v1 certificates** when no extensions are given, and TLS libraries reject them. `up.sh` issues a v3 client-auth certificate and replaces a v1 one (and its trust entry); the adapter reports a v1 client certificate by name.
- **`"profiles": []` means no profiles**, and so no root disk. An absent list takes the image's own profile list, which can be empty too (the lab's cached Debian 13 image had none). The adapter always names the profiles, `default` when the design names none.
- **OCI image fingerprints are Incus's own**, not the registry's manifest digest. Pin an OCI image with a digest in the alias (`repository@sha256:…`); the `fingerprint` field is for simplestreams images.
- **OVN load balancers (Incus 7.0.1):** the restricted deploy identity can create them in its project once the uplink routes a range (`ipv4.routes`, and `ipv6.routes` for IPv6 listen addresses) and the project allows it (`restricted.networks.subnets=incusbr0:<range>`); `ovn.sh` sets the IPv4 pair (198.18.100.0/28) and `fd42:198:100::/112` (`APELORA_TEST_SERVICES_V6=` skips IPv6). IPv6 listen addresses REAL INCUS TESTED (`ipv6.sh`). Traffic to the listen address is translated to a backend *before* ACLs are evaluated, so the existing consumer→provider address-set rules cover it and no rule for the listen address is needed. Health-check probes (source: the subnet's last host address) are not subject to the ACLs. With `healthcheck=true`, a stopped backend stops receiving traffic within a few seconds and rejoins when it is back — REAL INCUS TESTED across two members. Health-check mappings are bound to the instance's logical port, so a backend recreated *with the same address* is not monitored (and gets no traffic) until the load balancer changes; rewriting it unchanged is not enough. Apelora therefore writes each backend's description as `<instance> <volatile.uuid>`, so a recreated replica always changes it.
- **Internet access from an application network:** an egress rule with destination `@external` (Incus's subject for traffic leaving through the uplink) let an instance resolve names and fetch from a public mirror, kept other internet ports blocked, and did *not* open other instances of the application — unlike an any-destination egress allow. REAL INCUS TESTED, three members.
- **Reaching a service address from outside (publishing):** inside the uplink's subnet, the OVN router answers ARP for a listen address, and nothing has to be routed (`shared-uplink.sh`). It does not answer ARP for listen addresses outside the uplink's subnet, so the network outside must *route* them to the application network's router (`volatile.network.ipv4.address` of the network, e.g. `ip route add <address>/32 via <router> dev incusbr0`). On this lab every member has its own `incusbr0`, so that works only from the member that hosts the network's active gateway; on a real uplink (one shared network, or routes/BGP from the upstream router) it works from anywhere. With the route in place, a published port answered and an unpublished one stayed blocked — REAL INCUS TESTED, three members.
- **A member failure with shared storage (VM force-stopped; Incus 7.0.1, lvmcluster, sanlock 3.9.5):** the other members' sanlock reported the dead member's lease FAIL after 74–92 s and DEAD after 135–148 s; each member judges this from its own readings (up to about 10 s apart), so the member that restarted the instance sometimes still refused the LV lock ("LV locked by other host") for 5–7 s after another member reported DEAD. Relinking the instance to a healthy member took under a second, the start a few seconds. In one run Incus reported every member, not only the stopped one, Offline for about 10 s. The returning member rejoined the lockspace at boot with the next lease generation.
- **Evacuating and restoring a member with the drain (Incus 7.0.2, four members, `demo.sh`):** Incus records `volatile.evacuate.origin` on a moved instance, which is how a restore finds the replicas that will move back. A container moved by the evacuation runs on its new member with its IPv6 address a few seconds before its IPv4 lease, so a sync then must wait rather than skip it. After the member-failure step, the load balancer can still point at the retired substitute until a refused sync goes through, although Apelora's port check already reports both replicas healthy: measure from the load balancer's state. A single request is occasionally lost while OVN applies a change (1 in 11,800). In one of three runs a replica that moved back to the restored member was unreachable from the other members for at least 11 s while its health check passed (issue #51); `DEMO_SETTLE_SECS=300` watches it at its own address from the client for five minutes after the restore (in one run 13,336 requests, none failed, and the supervisor started no moved replica, issue #52). The published-port check from the members' bridge got no answer within 3 s in two of eight runs (cause not found; `demo.sh` now tries three rounds).
- **Breaking the path to a returning replica on purpose (Incus 7.7, `DEMO_BREAK_PATH=1 demo.sh`):** `DEMO_BREAK_PATH=plan` prints the rule and changes nothing; `1` adds, right after the restore takes the replica out of its service address, a `to-lport` ACL at priority 32000 on the application's switch (`incus-net<N>-ls-int`) that drops only the client's TCP port 80 to the replica's logical port (`incus-net<N>-instance-<instance uuid>-eth0`, which keeps its name when the instance moves). OVN's health check is sent from the switch's monitor address (`.254`), so it is not affected, as in issue #51. The script removes the rule itself and again in its cleanup. The OVN databases are a raft cluster whose leader moves (the member-failure step moves it), so every `ovn-nbctl` call in a script needs `--no-leader-only`. After the window `demo.sh` logs the returning replica's addresses, the backends and its OVN port (`dynamic_addresses`, `port_security`, the chassis it is bound to), and it probes the address the load balancer uses for it, not an `incus list` prefix match. In one of four ordinary runs on Incus 7.7, the load balancer's requests to the returning replica failed for the whole 300 s although it had passed Apelora's check from the client 8 s before it joined (issue #51).
- **A snapshot of the path to a replica (`path-capture.sh`):** `bash scripts/test-cluster/path-capture.sh <network> <replica> <client> <service address> [port]` changes nothing on the lab and prints, in one file: the load balancer and its health as Incus reports them; from OVN's northbound database the replica's port, every port of the switch with its addresses, and the load balancer on the switch and the router; from the southbound database the chassis and tunnels, the gateway port, the replica's and client's port bindings, the learned MAC addresses for both, the health monitors and the load balancer; `ovn-trace` from the client to the service address; on every member the OVS interface, the tunnel ports, conntrack entries for the addresses, `ofproto/trace` on the client's member and ovn-controller's recent log lines; the neighbour tables inside the client and the replica; and a packet capture (tunnel traffic on every member, the replica's own interface) while the client sends four requests to the service address and four to the replica. `demo.sh` runs it 30 s into the window after the restore (`capture-baseline.txt` in the run directory) and, the first time three rounds in a row fail there, twice 90 s apart (`capture-fail-1.txt`, `capture-fail-2.txt`). It also logs which member holds the network's gateway port and, at the end, the reach watch's counts and the worker's `reach:` lines. In a healthy run the client's member translates the service address and sends the packet straight to the replica's member through the tunnel.
- **A moved replica rejoining its load balancer (Incus 7.7, OVN 25.03, four members, `join-gap.sh`, issue #51; REAL INCUS TESTED):** `bash scripts/test-cluster/join-gap.sh plan` runs read-only checks and prints every command; `run` builds a network, ACLs, address sets, a load balancer and three instances named `x51-*` in project `apelora` straight through Incus (no control plane, bodies as the adapter sends them), runs the trials and removes every `x51-*` object again, also on failure. Each trial takes replica A out, moves it (`moved`: stop, `incus move --target`, start; `evac`: evacuate its member, the next trial restores it) or leaves it (`same`), waits until the client reaches A's own address, and adds it back with the worker's health-check toggle (`toggle`), without it (`plain`), or first behind a staging port of the same load balancer (`wait`); for 20 s it sends a request every 0.25 s from a client inside the network and records OVN's `Service_Monitor`, the port bindings and SYN/RST packets. In 37 trials (5 each of moved and not moved, with and without the toggle, 5 with the staging port, 6 evacuations and 6 restores), none of 2,959 requests failed, including trials where A's port was bound on its new member within 0.4 s of the add and where the router's gateway port moved with the evacuation. OVN sends requests to a backend it has not checked yet (status empty, which Incus shows as `unknown`): A answered 7–14 requests per trial before OVN called it online, 5.2–6.4 s after the add. On Incus 7.7 a plain load-balancer update keeps the health check (A came online and B stayed online), while the toggle returned every backend to `unknown` for about 5 s. A staging port whose backend targets the replica's real port lets OVN check it before it takes traffic (online 4.9–5.1 s after staging); the final update reuses that monitor, because OVN keeps one per address and port. The failure seen in `demo.sh` did not occur in these trials, so its cause is still open.
- **A member failure (VM force-stopped; Incus 7.0.1, OVN 25.03):** Incus marks the member Offline after about 20 s. Its instances stay listed with status `Error` and `config: null` (labels unknown); Apelora treats them as unreachable instead of failing the whole inventory. OVN health checks run on the backend's own chassis, so a dead member's load balancer backends stay "online" and keep receiving their share of requests until Apelora replaces them (with a 30 s recovery delay the service was whole again about 80 s after the failure). Incus may refuse load balancer updates while a member is going down (`peer node … is down`, HTTP 500); the supervisor retries failed syncs. Updates can also leave a load balancer without its OVN health check while Incus still reports `healthcheck: true` — its state endpoint then reports backends as `unknown`; switching `healthcheck` off and on reinstalls it. In releases before `v0.1.0-alpha.16`, `network.sync` did that after every change. From `v0.1.0-alpha.16` the supervisor does it only as a repair, when a backend of a running replica stays `unknown` for 15 s or has no entry in the state (`check_repair.rs`), because on Incus 7.7 a plain update keeps the check and the switch blinds every backend for about 5 s (join-gap entry above). In the first `demo.sh` run with the repair (Incus 7.7) the replica that stayed put was `online` in every sample of the evacuation and restore, and the repair ran once: after the health check restarted a replica whose port was still closed, its backend stayed `unknown` for 20 s instead of going offline, and one switch made OVN check it again.
- **Three end-to-end runs with a member force-stopped (`demo.sh`, three members):** all passed; the service was whole again after 93, 84 and 206 s. In one run Incus refused every load balancer update until the member returned, and the service still recovered after about 3.5 minutes (OVN's health check marking the dead backend offline, which later runs confirmed). In later runs on four members with Incus 7.0.2, Incus refused every load balancer change while the member was unreachable in each run; in one the service stayed degraded for the whole 5.5-minute outage, in two OVN's health check took the dead replica out and it was whole after 60 s (`architecture/current-state.md`, `runbooks/member-failure.md`). In another, Incus also reported a member that was *not* stopped as Offline for at least 30 s, so its replica got a needless substitute (retired later): keep `APELORA_RECOVER_AFTER_SECS` well above 30 s outside drills. The runs also exposed a supervisor bug — a slot could be retired twice (both instances deleted) when the returning member's instance was still starting — fixed: a slot is decided once, only when all its instances run.
- **Deleting a project removes it from restricted certificates**, but a running server may keep authorising them by project name until its identity cache is rebuilt — seen when a member went offline: the deploy identity then saw empty lists (HTTP 200) and got 403 on single objects. `ovn.sh` (which recreates the project) now re-grants it and warns if the deploy identity lacks it.
- **`incus launch` reads YAML from standard input**: in a script fed to `bash -s`, give it `</dev/null`, or it consumes the rest of the script.
- **Hot-plugging a NIC into a running OCI container leaves it without an address** (no DHCP client runs inside); set a NIC's ACLs when the instance is created.
- **Placement scriptlet:** `get_instances(location, project)` called with positional arguments returned no instances on Incus 7.0.1; keyword arguments (`location = …, project = …`) work. The scriptlet sees the new instance's `config`, so Apelora's labels drive the choice. `incus config set KEY VALUE` reads KEY as an instance name when VALUE contains `=`; use `KEY=VALUE`.
- **Custom volumes on the local pool** (details in `docs/architecture/STORAGE.md` §10): Incus does not place an instance next to the member-local volume it references (create fails with `Storage volume not found`); create the instance stopped, then the volume on its member, then attach. Quotas bind; shrinking is accepted by Incus; snapshots need `restricted.snapshots=allow` on the project and exports `restricted.backups=allow` (`up.sh` and `ovn.sh` set both); restore needs the instance stopped; evacuating a member stops such instances in place.
- **Copying volumes** (backups, moves; Incus 7.0.1, restricted identity): a copy into another pool or onto another member works with `source.type=copy` and `source.location`, but Incus carries neither the size nor the `user.*` labels over: Apelora sets both. Waiting on the copy's operation is refused (`User does not have permission for project "default"`, also with `?project=`), because that operation lives on the receiving member; the copy's other operation is listed in the project's operations and turns `Success` when the copy is done, which is what the adapter watches instead. A `refresh` copy brings a backup's data back into an existing volume but deletes the volume's own snapshots, and Incus accepts it while the instance runs: Apelora refuses that and takes a safety backup first. Moving an instance to another member (`?target=`) is refused for the restricted identity (`This project doesn't allow cluster member targeting`): moves use the admin identity.
- **OVN central database stopped** (member 1, application with a service address running): the service and names kept working from cached flows; a new replica's creation stalled until the database returned, then every queued job finished within 10 s.
- **Quorum loss** (two of three voters force-stopped): the surviving member's `incus cluster list` hung; the API answered 500 "context deadline exceeded" after 5 s (Apelora: 502 `incus_api_error`) or timed out (502 `incus_unreachable`); a running instance kept answering; with both members started again the database had quorum and all four members were Online within 10 s, roles unchanged.
- **Two planes against one project** (Incus 7.7, `plane.sh`; REAL INCUS TESTED): a restricted identity wrote the `apelora-plane` profile in its own project (create, then replace with `If-Match`). After a copy of the database advanced to epoch 2, the first worker reported itself stopped within 2 s, kept a queued `instance.stop` pending with no attempt for 25 s, answered 503 on `/readyz` with the reason, and left the record alone; the copy's worker ran the same job. In an earlier run the job was queued 2 s after the advance and the stale worker claimed it 0.4 s before its check noticed: the 5 s in which a confirmation is reused (ADR 0027, Consequences) is real. That job touched nothing only because the container was not Apelora's. On macOS, `openssl req -newkey ec` (LibreSSL) writes explicit curve parameters, which Incus refuses (`x509: invalid ECDSA parameters`): add `-pkeyopt ec_param_enc:named_curve`.
- **Worker killed mid-create** (`drill-worker-restart.sh`): the job stayed `running` with its Incus operation recorded; the next worker claimed it 30 s later (lease expiry), waited on that operation and succeeded on its second attempt; no second instance was created.
- **A replica failing its port check (NGINX moved off port 80 while running; four members, `demo.sh`):** the load balancer's state reported the backend `offline` within seconds and stopped sending it requests; with a 10 s supervision interval and 20 s hysteresis the worker reported it unhealthy after 36 s and restarted it after 66 s. The change survived the restart (container root file system), so it kept failing, and the cooldown prevented a second restart; after the port reopened it was healthy again in 40 s. Right after a deployment a service address exists before its load balancer (Incus answers 404): no check yet, not an error.
- **Holding a member out of placement:** `scheduler.instance=manual` on a member kept six new instances off it while an instance targeted at it still landed there (REAL INCUS TESTED). Incus cannot preset it before the member joins, so `scripts/enrol/enrol-member.sh` sets it right after the join. Updating a member (`PATCH /1.0/cluster/members/<name>`) without `roles` is read as dropping them (`The "database" role cannot be dropped`): send the member's roles, groups, failure domain and description back with the config; an empty value removes a config key.
- **Locations:** unmanaged host interfaces are listed with `"locations": null`; OVN networks list only the members that existed when they were created (the fourth member was missing from `apelora-default` and its instances still worked on it), so per-member checks look at bridges and pools only. `GET /1.0?target=<member>` returns that member's own Incus and kernel version.
- **Lima forwards ports bound to the guest's loopback even when told to ignore `0.0.0.0`** (Lima 2.2): a rule for `0.0.0.0` matches only sockets bound to all interfaces, and Lima's built-in last rule forwards the rest to the workstation. Found when the install test's control plane on a member took the workstation's `127.0.0.1:8080` (and its PostgreSQL `5432`; the MAAS VM's port 954 even on all of the workstation's interfaces). The VM files now ignore both `0.0.0.0` and `127.0.0.1`. For VMs created earlier, copy the `portForwards` block from `incus-vm.yaml` into `~/.lima/<vm>/lima.yaml` and `limactl restart <vm>`; `lsof -nP -iTCP -sTCP:LISTEN | grep limactl` should then show only each VM's SSH port.
- **While a lab member is evacuated, its `incusbr0` is down.** Creating an OVN network then fails on that member (`Failed getting MTU of uplink bridge "incusbr0"`), the network stays *Errored*, and every later update is refused (`Cannot update network global config when not in created state`) until it is deleted. So on this lab a new application cannot get its network during an evacuation; restore first. The uplink here is an Incus-managed bridge on each member; with a physical uplink this probably does not happen (not tested). `demo.sh` restores an evacuated member in its cleanup.
- A restricted client certificate can still read cluster members, managed networks and storage pools, so inventory and preflight work with least privilege; it sees only its own projects.

## Limits

- Four members (three database voters and a standby, since the fourth was enrolled through Apelora), all aarch64. Mixed architectures are tried on a separate two-member cluster ([above](#a-cluster-with-two-architectures)), with the x86-64 member emulated. With two members the second was only a database standby; with three, the cluster keeps quorum when one member is lost.
- The default package on the `stable` channel can be ahead of `pinned_tag`. Older versions can also appear in `apt-cache policy incus`. The script `up.sh` prints the running version, and evidence names the version it was produced with. A running lab is moved to a newer release with `upgrade-incus.sh` (dry run by default; stand-by, voters, database leader last). It starts each member's package upgrade as a job of its own, because the first member to run a release that changes the cluster database waits for the others and its package command does not return until they are upgraded. Incus upgrades its cluster database one way, so an older release means rebuilding the lab.
- Clock drift and member latency are not measurable through the Incus API; preflight reports them as not checked.
- Public image servers keep only recent builds: a fingerprint pin of an image they have dropped fails to download, and the job retries until it gives up. Pin images from a server you control (or mirror them) for anything that must keep working.
- **OVN findings (Incus 7.0.1, OVN 25.03, two members):** instances on different members reach each other by name (`<instance>.incus`) on an OVN network. ACL rules whose source or destination is *another ACL* (subject selectors) work only between instances on the same member: across members the destination member rejects the connection although `ovn-trace` allows it (`ovn-monitor-all` did not change that). Rules on IP addresses (and so address sets) work across members. Once an ACL is on a NIC, unmatched traffic is rejected in both directions, so consumers need egress rules; a consumer's egress allow and a provider's ingress allow combine with OR, so Apelora writes both sides; setting a NIC's default egress to allow overrides the provider's ingress rejection and must not be used.
- A spec that lists `architectures` is refused in a cluster that also runs other architectures unless the image is pinned by fingerprint, because Incus may place a multi-architecture alias on any of them.
