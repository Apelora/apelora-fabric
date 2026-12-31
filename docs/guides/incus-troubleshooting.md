# Incus: upgrades and troubleshooting

This page belongs to the Incus installation pages ([install Incus](install-incus.md) to [the project and identities](apelora-project.md)). It explains how to upgrade Incus later and lists the failures we have met while building and running Apelora's lab, with their causes and fixes.

## Upgrading Incus later

Apelora is tested on the release pinned in [`upstream.lock.yaml`](../../upstream.lock.yaml); a weekly check proposes each new Incus release, and the pin moves once that release has passed Apelora's tests. Upgrade when the pin moves, or sooner for a security fix. All members must end up on the same release: when the new release changes the cluster database, upgraded members report `BLOCKED` and stop answering until every member runs it (their instances keep running).

In short:

1. **Before:** every member `ONLINE`, the Fabric Console's **Servers → Members** says *Majority safe*, Apelora's database is backed up, and you have read the release notes.
2. **Order:** stand-by members first, then the voters, the database leader last (`incus cluster list` shows the roles; read it again between members, because roles move).
3. **For each member:** evacuate it in the Console (it moves or stops its instances), then on the member:

   ```sh
   apt-mark unhold incus incus-base incus-client
   apt-get update && apt-get install -y incus incus-base incus-client
   apt-mark hold incus incus-base incus-client
   incus version
   ```

   Wait until it is `ONLINE` on the new release, then restore it in the Console. A member that reports `BLOCKED` is waiting for the others to reach the same release: carry on with the next one.
4. **After:** the Console's **Servers → Upgrades** says *Up to date*, and Preflight passes.

The upgrade changes the cluster database in a way that cannot be undone: there is no going back to the older release. The full procedure, with what to do when a step fails, is the [rolling-upgrade runbook](../runbooks/incus-rolling-upgrade.md); the Console's **upgrade assistant** walks it with you one member at a time and records each step. The lab was upgraded this way from 7.6 to 7.7, without the hold and without evacuating first.

## If something goes wrong

Each row is a failure we met while building and running Apelora's lab, with what caused it and what fixed it.

| What you see | Why | What to do |
|---|---|---|
| After the servers were restarted, `incus cluster list` hangs or shows members `OFFLINE`. A server's boot waits a long time for `incus.service`. | A member's address changed. Members are known by the address they joined with, so a member that comes back on another address cannot take its place. Without a majority of voters the cluster database has no leader. On the lab this happened when the virtual machines started in a different order and the DHCP server gave out their addresses in that order. | Give every member its old address back ([a static address](install-incus.md#32-a-static-address)). Start all members together. If they still show `OFFLINE` with an old heartbeat once all are up, run `systemctl restart incus` on each. Never run `incus admin init` again on a server that was in a cluster (`/var/lib/incus/cluster.crt` exists): that starts a second cluster. |
| `incusd` uses more than one processor core on servers with nothing to do, and `/var/log/ovn/ovsdb-server-nb.log` fills with `connection dropped (Protocol error)`. | OVN's certificates were replaced, and Incus still tries the old ones. | Restart Incus, one server at a time: [replace the certificates](ovn-networking.md#replace-the-certificates), points 7 and 8. |
| With two of three voters down, `incus cluster list` hangs on the surviving member. The API answers `500 context deadline exceeded`, and Apelora reports `502 incus_api_error` or `incus_unreachable`. Running instances keep running. | The cluster database needs a majority of voters to answer. | Start the other members. On the lab, all members were `ONLINE` within 10 seconds of both coming back, with their roles unchanged. If a member is gone for good, follow [quorum loss](../runbooks/quorum-loss.md). |
| Apelora cannot connect to Incus and names the client certificate, or the TLS handshake fails although the certificate is trusted. | The certificate is X.509 **version 1**. Some `openssl req -x509` versions make version 1 when no extensions are given, and TLS libraries reject it. | Make the certificate again with the extensions, as in [make the two client certificates](apelora-project.md#3-make-the-two-client-certificates). Check that it says `Version: 3`. Trust the new one and remove the old one with `incus config trust remove <fingerprint>`. |
| `incus admin init` or `incus cluster enable` refuses the address. | The cluster address is the wildcard (`[::]:8443` or `0.0.0.0:8443`). A cluster needs a specific address. | Set `cluster.https_address` to the server's own address, as in [set up the first member](form-the-cluster.md#1-set-up-the-first-member). `core.https_address` may stay on the wildcard when `cluster.https_address` is specific. |
| A join fails, or stops to ask for the pool's `size` or `source`. | Each new member must answer the questions the pool asks per member. A preseed with only the address and the token does not. | Add `member_config` to the join preseed: `source` for a disk, or `size` and an empty `source` for a file-backed pool ([join every other server](form-the-cluster.md#3-join-every-other-server)). |
| `apt-get` stops at once with a lock error (`/var/lib/apt/lists/lock`) on a freshly started server. | The server is still running its first-boot setup, which holds the lock. | Wait for it (`cloud-init status --wait` on a cloud image), then run the command again. |
| `systemctl restart ovn-central` returns at once, and the OVN databases keep their old options. | On Debian, `ovn-central.service` runs `/bin/true`. The databases are `ovn-ovsdb-server-nb` and `ovn-ovsdb-server-sb`, and the translator is `ovn-northd`. | Stop and start those three units ([start the databases](ovn-networking.md#5-start-the-databases-as-a-cluster)). |
| After forming the OVN cluster, clients cannot connect to 6641 or 6642 on `DB2` and `DB3`. | A connection that names one server's address (`ptcp:10.0.10.11:6641`, left from a single-database setup) is copied to every database server. The others cannot listen on an address they do not have. | Run `ovn-nbctl set-connection pssl:6641` and `ovn-sbctl set-connection pssl:6642`, without an address. |
| The OVN databases or controllers log TLS errors, and Debian's OpenSSL reports `ca md too weak`. | A certificate was signed with SHA-1. macOS's `openssl x509 -req` does that unless told otherwise. | Sign again with `-sha256` ([make the certificates](ovn-networking.md#2-make-the-certificates)). |
| `incus network create … --type=ovn` hangs with no operation. | On the lab, the uplink bridge `incusbr0` had been given an IPv6 address while the cluster was running. | Keep `ipv6.address=none` on a bridge uplink and use `ipv6.routes` for IPv6 service addresses. The lab recovered by killing `incusd` and starting it again. `systemctl restart incus` alone did not help. |
| While a member is evacuated, a new OVN network fails with `Failed getting MTU of uplink bridge "incusbr0"`, stays *Errored*, and later changes to it are refused. | On the lab's bridge uplink, an evacuated member's `incusbr0` is down. | Restore the member, then delete the errored network. Apelora creates it again. With a physical uplink this probably does not happen (not tried). |
| Preflight says the project is not visible to Apelora's Incus identity, or the deploy identity gets empty lists and `403` on single objects. | The project was deleted and created again, for example to change its features. Deleting a project removes it from every restricted certificate's list. | Grant it again: run `incus config trust edit <fingerprint>` and add the project under `projects`, or remove the certificate and add it again with `--projects`. See the [deploy identity runbook](../runbooks/deploy-identity.md). |
| After a restart, instances on the `shared` pool do not start. `vgs` does not show the shared volume group, or shows it without locks. | The members started before the SAN, so they have no iSCSI session. Or the lock space was not started. | On each member, run `iscsiadm -m node -T <iqn> -p <san>:3260 --login`, then `vgchange --lockstart <vg>` ([a shared pool](incus-storage.md#3-a-shared-pool-on-a-san-optional)). |
| An instance on the `shared` pool does not start on one server: `lock failed: storage errors for sanlock leases`. The server is online. | The server could not reach the storage for more than about 80 s and gave up its lease. | [Take the lease back](incus-storage.md#a-server-that-lost-its-lease). `vgchange --lockstart` alone changes nothing here. The timer of [step 3.5](incus-storage.md#35-on-every-member-keep-the-lease) does it for you. |
| `curl --cacert /var/lib/incus/cluster.crt` fails with a verification error (OpenSSL 3). | The cluster certificate is a self-signed end certificate, not a CA. | Pin its public key instead, as in [check that it works](apelora-project.md#check-that-it-works). `--insecure` without a pin is not a check. |
| `incus launch images:debian/13 …` fails with `No root device could be found`, although the `default` profile has a root disk. | When a request names no profiles, Incus takes the profile list stored with the cached image. On the lab the cached Debian 13 image carried an empty list, so the instance got no profile and no root disk. | Name the profile: `incus launch … --profile default`. Apelora names the profiles itself when it creates instances. |
| A command such as `incus storage create …` or `incus network create …` waits forever with no output when run from a script or over `ssh` without a terminal. | When its standard input is not a terminal, the command reads a configuration from it, and waits for the input to end. Typed at a terminal, it does not. | Give the command an empty input: add `</dev/null` to it, or to the script that runs it. |
| Moving an instance is refused with `This project doesn't allow cluster member targeting`. | The project does not allow choosing a member. | Run `incus project set <project> restricted.cluster.target=allow` ([create the project](apelora-project.md#1-create-the-project)). Apelora moves instances with the admin identity. |

More, from Apelora's side: [troubleshooting with logs](../runbooks/troubleshooting.md), [network incidents](../runbooks/network-incident.md), [storage incidents](../runbooks/storage-incident.md).

## Before you rely on it

- Every failure above was met on the lab (virtual machines), and each fix is the one that worked there, except where a row says otherwise.
- The upgrade steps with `apt-mark unhold` and `hold`, and evacuating before each member, have not been run on the lab.

## Further reading

These are references. The pages above are complete without them.

| Topic | Where |
|---|---|
| Incus documentation (installing, clustering, storage drivers, OVN setup, project restrictions) | <https://linuxcontainers.org/incus/docs/main/> |
| Incus releases and their notes | <https://github.com/lxc/incus/releases> |
| The Incus package repository for Debian and Ubuntu | <https://github.com/zabbly/incus> |
| IncusOS | <https://linuxcontainers.org/incus-os/docs/main/> |
| OVN | <https://docs.ovn.org/> |
| The release Apelora is tested with, and how the pin moves | [`upstream.lock.yaml`](../../upstream.lock.yaml), [upstream Incus](../development/UPSTREAM-INCUS.md), [ADR 0017](../adr/0017-follow-the-newest-incus-release.md) |
