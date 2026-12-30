# A server fails

Use this page when a cluster member goes **Offline**. It says what Apelora does on its own, what you need to do, and how modules on shared storage restart on another server.

## Before you start

- You can open **Servers → Members** in the Fabric Console (the `cluster.view` permission, held by Fabric administrators, Viewers and Auditors).
- To confirm that a server is powered off, you need the `cluster.fence_confirm` permission, and another person must approve the action.
- For the Incus commands, you have a root shell on a member that is still Online.

## What happens on its own

1. **If it is the member Apelora talks to, Apelora moves to another member.** The control plane and the worker send their Incus requests to one member's address at a time. When that member stops answering, they send them to the next address: the next one in `APELORA_INCUS_URL`, then the members' addresses Incus lists. This takes up to 20 seconds, the time a request already sent to the failed member waits for its answer. The worker logs `incus: moved to another member's address`. A change the failed member received but never answered fails once and its job tries again. Everything below then happens as for any other member.
2. **Incus marks the member Offline** after about 20 seconds without a heartbeat. Its instances stay listed, with status `Error` and an unknown configuration. Incus does not move them, because its own automatic healing (`cluster.healing_threshold`) stays off.
3. **Some requests fail.** Service addresses keep sending a share of requests to the replicas on the dead member. The load balancer's health checks run on the member that hosts each replica, so they cannot notice that the member is gone.
4. **Apelora starts a substitute for each stateless replica.** A stateless replica is one that keeps no data of its own. After 120 seconds (`APELORA_RECOVER_AFTER_SECS`), the replica supervisor (the part of the deployment worker that keeps replicas running) creates a substitute on another member, named `<replica>-s<n>`. The next network sync puts the substitute in the load balancer in place of the dead replica. Before it does, an instance on another member must reach the substitute's port (see Details, "Joining a service address").
5. **On Incus 7.0, traffic may stay stuck.** Incus 7.0 refuses every load balancer change in the cluster while a member is Offline (the error says `peer node … is down`). The substitute then runs but receives no traffic. Incus 7.7 accepted these changes in tests, and the substitute received its share of the traffic. Apelora shows **Traffic stuck: a server is unreachable**, naming the member (see Details for where). This lasts until the member returns or you remove it from the cluster (step 5 of [What to do](#what-to-do)).
6. **Modules on shared storage restart elsewhere once the failed server is fenced.** This covers single-instance and stateful modules whose disks are all on the shared pool (volume class `data-replicated`). Fenced means Apelora has proof that the server has stopped writing to that storage. See [Modules on shared storage](#modules-on-shared-storage).
7. **Everything else waits.** A module on a pool local to the member is not recovered automatically. It waits for its member, or you restore it elsewhere.

**Servers → Members** lists every instance of the failed server, with what happens to it and why: **Gets a substitute elsewhere**, **Restarts on …**, **Restarts once fenced** or **Waits for its server**.

## What to do

1. **Confirm the failure.** Open **Servers → Members**. You should see the member as **Offline**, and a **Failed servers** section below the list.
2. **Check the server itself:** its power, its network and the Incus service.
3. **Decide whether the member will be back soon.**
   - If it will, wait for it, then go to step 6.
   - If it will not, go on with step 4.
4. **Check the backups of the volumes that live on the server.** On the **Storage** page, choose **Backups…** next to each one. You need a backup on another server, or an export. Whatever has neither is lost with the server. You restore them after the member is removed, because until then Apelora has to assume that the volumes still exist.
5. **Remove the member by force** if you have to restore volumes that lived on it, or if the service addresses must stop sending requests to its replicas. Run this on a remaining member. Apelora never forces a removal for you. Set the member's name first:

   ```sh
   MEMBER=node-2
   ```

   **Warning:** a forced removal deletes the member and the records of every instance on it. This cannot be undone. Do it only after step 4.

   ```sh
   incus cluster remove --force "$MEMBER"
   ```

   You should see the member disappear from **Servers → Members**. Load balancer changes go through again, and the substitutes receive the traffic. Then follow [A member that will not return](#a-member-that-will-not-return).
6. **When the member returns,** Incus starts its instances again. For a while, each replica slot then holds two instances. The supervisor keeps the one that spreads the replicas over different members. When both spread them equally, it keeps the one that already serves the service address, usually the substitute. A replica named `<replica>-s<n>` can therefore stay for good; that is expected, and later deployments update it like any other replica. It deletes the other one only once the one it keeps serves the service address, so the service never runs on fewer replicas. You should see `application.replica.retire` in the audit trail. A replica that goes back into its service address is checked from another member first (see Details, "Joining a service address").
7. **Check the load balancer's health checks.** Read `GET /1.0/networks/<network>/load-balancers/<address>/state` on Incus. Each backend of a running replica should show `online` or `offline`. A replica that just joined shows `unknown` for about 5 seconds, until the load balancer checks it for the first time. If a backend still shows `unknown` after that, wait one supervision pass: Apelora applies the health check again (see Details for the timings).

## Modules on shared storage

A single-instance or stateful module whose disks are all on the shared pool can restart on another server. Apelora restarts it only after the failed server is **fenced**: Apelora must know that the server has stopped writing to the shared disks, or two copies could write the same data and damage it.

The shared pool is clustered LVM with sanlock. Each server holds a storage lease that it renews while it runs. A lease is **LIVE** while it is renewed, **FAIL** once renewals stop, and **DEAD** 140 seconds after the last renewal. A server whose lease is DEAD is off, or its watchdog has reset it.

Apelora reads the leases through the fence probe on the worker (`APELORA_FENCE_PROBE=ssh`; see Details). Without the probe, only a person's confirmation (step 5 below) fences a server.

What happens, in order (the measured times are in Details):

1. Incus marks the member Offline.
2. The supervisor opens a failure for it. **Servers → Members** shows the server as **Waiting for fencing**, with the reason "its storage lease is still being renewed (LIVE)".
3. sanlock on another member sees the lease's renewals stop (FAIL).
4. A healthy member reports the lease DEAD. The supervisor records the evidence and its decision, and queues one restart job per module (`instance.recover`). The server now shows **Fenced**.
5. The job moves the instance's record to another member. Incus moves the records only. Nothing is copied.
6. The move or the start on the new member may be refused while that member's sanlock still sees the lease as held ("Instance storage may still be in use by another cluster member" for the move, "LV locked by other host" for the start). Each member judges the lease from its own readings. The job waits without using up its attempts (see Details for how long).
7. The module runs on the other member, with the data written before the failure intact.

A virtual machine module restarts the same way, as a cold start.

A module that was stopped through Apelora before its server failed is moved to the other member and left stopped. Start it there when you want it to run.

While one server is failing, Incus can briefly report healthy servers as Offline too. Apelora then opens failures for them, sees their leases LIVE, fences nothing and closes the failures again. This is why nothing restarts on Incus's word alone.

### When a server waits for fencing

1. **Look at the failed server in Servers → Members, under Failed servers.**
   - If it shows **Fenced** and its instances show **Restarts on …**, you have nothing to do. Check the application afterwards: the restart is a cold start, which the application sees as a crash.
   - If it shows **Waiting for fencing**, go to step 2.
2. **Read the reason under the server's name.** If it stays waiting for 5 minutes, the alert **A failed server is waiting for fencing** (`member-unfenced`) fires. Find the reason in the table below and do what it says.
3. **If the lease is FAIL, wait.** It becomes DEAD within 140 seconds of its last renewal.
4. **Check that the server is really switched off,** or cut off from the shared storage (the SAN). Switch it off at its BMC (its management controller) or at the wall if needed.
5. **Confirm it.** Choose **Confirm powered off…** on the failed server. Type the server's name and choose **Confirm powered off**. Another person must approve it. You should see "… is recorded as powered off". The next supervision pass restarts its modules on other servers.

   **Warning:** if the server is still running, two copies would write the same disks and damage their data. Confirm only after you have checked.

| Reason shown | Why | What to do |
|---|---|---|
| its storage lease is still being renewed (LIVE) | The server may still be running, cut off from the other servers but not from the SAN. Its modules keep running there. | Find out. Do not confirm unless it is off. If BMC fencing is set up, Apelora may switch it off (next section). |
| its storage lease stopped being renewed (FAIL) | Renewals stopped. sanlock declares the lease dead 140 seconds after the last renewal. | Wait. |
| no healthy server answered the storage-lease probe in the last … s | The probe failed. The worker logs `recovery: the fence probe failed`. | Check the probe. It pins each server's SSH host key, so a server whose host key changed is refused until the probe is set up again for it. Or confirm the server is off (step 4). |
| no storage-lease probe is configured (APELORA_FENCE_PROBE) | The fence probe is off. | Confirm the server is off (step 4), or set up the probe. |
| Apelora never read this server's storage lease while it was online | Apelora has no reading to compare with, so it cannot prove anything. | Go to step 4. |
| the lease of host … has generation …, not … | The server may have joined again with a new lease. Apelora cannot prove it is off. | Go to step 4. |
| it released its storage lease (FREE), which does not prove it is off | A released lease is not proof. | Go to step 4. |

**When the server returns,** Incus marks it Online within about 20 seconds. The instances that restarted elsewhere are no longer recorded on it, so Incus does not start them there. Its sanlock rejoins at boot (`lvmlocks.service`) with a new lease generation. The worker learns that within a minute or two, and Apelora closes the failure. Nothing was evacuated, so there is nothing to restore in Incus. To move instances back, open each one in **Workloads → Instances** and choose **Move…**.

**When the server returns and fails again before Apelora sees it Online,** Apelora closes the failure all the same and opens a new one. It can tell from the time in Incus's Offline message, which is when Incus last heard the server. A server that was heard after its failure began has been running since. The fence, a person's confirmation and the restart jobs of the closed failure do not count for the new one. The server shows **Waiting for fencing** again until there is new proof. If you had confirmed it, check it and confirm it again.

### A server cut off but still running: fencing through its BMC

A server that is cut off from the other servers but still reaches the SAN keeps renewing its lease. Its lease stays LIVE, so it would never be fenced. A BMC (baseboard management controller, the server's out-of-band power and management card) settles this case.

When the worker has a map of the servers' BMCs (`APELORA_BMC_MAP`), Apelora switches off a member that has been Offline for 30 seconds (`APELORA_BMC_FENCE_AFTER_SECS`). It then reads the power state back. A read-back of **Off** is the fence.

This fences earlier, and in a case nothing else can, but **it does not shorten the restart** on clustered LVM. Incus refuses the start until sanlock expires the dead server's lease. The restart job waits without using up attempts. See Details for the timeline.

Apelora never switches a server off when:

- it has been Offline for less than the wait above;
- half or more of the members are Offline, which more likely means a problem with the control plane's own network;
- Apelora already switched another server off and it is still down (confirm the second one yourself);
- Apelora switched this server off in the last 10 minutes.

Just before it switches a server off, Apelora reads the members from Incus again. It does not switch the server off if Incus no longer reports it Offline, if Incus heard it after the failure began, or if the members cannot be read. The next supervision pass decides again.

Each refusal is audited once as `cluster.member.power_off` with outcome `denied` and the reason. A failed attempt is audited with outcome `failed` and its reason. A person's **Confirm powered off…** still works and wins. **Servers → Members** lists recent attempts under **Power-offs**.

Before you turn on a BMC mapping for real servers:

1. Read each BMC's power state with the check described in [ADR 0014](../adr/0014-bmc-power-off-fencing.md). The BMC must report the mapped hardware UUID.
2. Test on one server you can afford to lose.

For a BMC without Redfish (IPMI), see Details.

## A member that will not return

Apelora does not remove an unreachable member. For a member that is evacuated and reachable, see [Remove a server for good](member-removal.md) instead.

1. **Set the member's name** on a remaining member:

   ```sh
   MEMBER=node-2
   ```

2. **Remove it from the cluster by force.**

   **Warning:** this deletes the records of every instance and volume on the member. Check the backups first (step 4 of [What to do](#what-to-do)).

   ```sh
   incus cluster remove --force "$MEMBER"
   ```

3. **Let the supervisor recreate the missing stateless replicas.** You should see them running on other members within a few supervision passes.
4. **Do not switch the removed server on as it is.** Its Incus waits for a cluster that no longer knows it, and that can hold up the server's start. To use the machine again, install it from new and [add it to the cluster](member-join.md).
5. **Restore the volumes that lived on the member.** A module with a `data-local` volume there is gone with its data, and Apelora does not start it empty. Make each volume again from its backup, then deploy the application: see [Restore a volume whose server is lost](volumes.md#restore-a-volume-whose-server-is-lost).
6. **Check the cluster database.** Keep at least three database members, so the cluster keeps working when one is lost. To add a server, see [Add a server to the cluster](member-join.md).

## If something goes wrong

| What you see | Why | What to do |
|---|---|---|
| **Health** shows Incus unreachable, and every job fails with `no connection` or `did not answer`, since the member failed | `APELORA_INCUS_URL` names only the failed member, and Apelora had not yet read the other members' addresses from Incus (it reads them after its first request that succeeds, then every 5 minutes), or `APELORA_INCUS_MEMBER_DISCOVERY` is `off`. | In `/etc/apelora/apelora.env`, set `APELORA_INCUS_URL` to the addresses of at least two members that are Online, separated by commas. Restart both services: `systemctl restart apelora-control-plane apelora-deployment-worker`. |
| The worker logs `incus: moved to another member's address` | The member it talked to stopped answering, and it moved to the next address. | Nothing, if that member has failed. If the member is Online, check the network between Apelora and it. |
| **Traffic stuck: a server is unreachable** in the Studio's header, or "Incus refuses load balancer changes while … is unreachable" on the application's row | Incus refuses every load balancer change while any member is unreachable (seen on Incus 7.0, not on 7.7). The substitute runs but gets no traffic. | Bring the member back, or remove it (step 5 of [What to do](#what-to-do)). The notice clears after the first network sync that goes through. |
| The alert **Jobs are failing** for `network.sync` | Same cause as above. | Same as above. |
| Both instances of a replica slot keep running after the member returned, and the worker logs `supervisor: duplicate replicas; the one kept joins its service address before the other is retired` | The instance the supervisor keeps is not in the service address yet. It waits to join (see Details, "Joining a service address"), and the other instance serves meanwhile. | Nothing, if it joins within about two minutes. If it stays out longer, read the `network.sync` job's error and the rows above. |
| A backend stays `unknown` in the load balancer's state | The load balancer is not checking that backend. A replica that just joined is `unknown` for about 5 s. Longer than 15 s means the check was lost (older Incus versions lost it on some load balancer changes). | Wait one supervision pass (30 s by default). Apelora switches the health check off and on again, and the worker logs `OVN is not checking a service backend; its load balancer's health check was re-applied`. If the worker logs that the health check `could not be re-applied`, Incus is refusing load balancer changes: see the first row of this table. |
| Every backend shows `unknown` for about 5 s, then `online` again | Apelora just switched the health check off and on (the row above). While it is off, the load balancer cannot take a failing replica out. | Nothing. It happens at most once every 15 s per service address, and only as a repair. |
| The `network.sync` job says `waiting for <replica> on <member> to answer <instance> on <member> at port <port> …; it stays out of <module>'s service address until then, at most 120 s` | A replica that moved, a substitute or a returning replica does not answer from another member yet. Its own health check may still pass, because the load balancer checks it from its own member. The other replicas serve meanwhile. | Wait up to two minutes. If it keeps appearing, check the network path between the two members named (see [A network incident](network-incident.md)). After 120 s the replica joins anyway, and the worker logs `still does not answer from another member; it joins its service address anyway`. |
| The audit log shows `application.replica.unreachable` for a replica | After it joined its service address, an instance on another server stopped getting an answer from it, while its own server still did and the same instance still reached another replica. Apelora took it out of the service address; the other replicas serve. The entry names the checking instance, its server, the port and the reason. | Nothing at first: it goes back by itself once the other servers reach it again (`application.replica.reachable`). If it stays out, check the network path between the two servers named (see [A network incident](network-incident.md)). Restarting the replica through Apelora also moves it back through the check. |
| A server stays **Waiting for fencing** | See the reasons table under [Modules on shared storage](#modules-on-shared-storage). | As the table says. |
| An `instance.recover` job failed with `LV locked by other host` | The start on the new member was still refused 200 seconds after the server was fenced. The storage lock layer on that member still counts the failed server's lease as held. The instance is on the new member, stopped. | Nothing at first: while the server stays failed and fenced, Apelora queues the job again 5 minutes after it failed (see Details, "When a restart job fails"). If it keeps failing, check that the failed server is really switched off. A server that still runs and reaches the SAN keeps its lease, and the lock stays held. |
| An `instance.recover` job failed with `Incus heard <server> again after this failure began …; nothing was changed` | The server joined the cluster again and dropped off again after the job was queued. Its fence was about the server before that. | Nothing was moved. Look at the server in **Servers → Members**: it has a new failure and waits for fencing again. Follow [When a server waits for fencing](#when-a-server-waits-for-fencing). |
| A server that showed **Fenced** shows **Waiting for fencing** again, and your confirmation is gone | Incus heard the server after the failure began, so Apelora closed that failure and opened a new one. | Check that the server is off, then confirm it again. |
| `the BMC offers neither cipher suite 17 nor 3` | The IPMI BMC offers only weaker encryption. | Use Redfish or MAAS for that server. |

## Details

**Settings** (read by the worker; see [Fencing failed servers](../architecture/SETTINGS.md#fencing-failed-servers) in the settings reference):

| Setting | Default | What it does |
|---|---|---|
| [`APELORA_RECOVER_AFTER_SECS`](../architecture/SETTINGS.md#apelora_recover_after_secs) | `120` | Offline time before stateless replicas get a substitute |
| [`APELORA_FENCE_PROBE`](../architecture/SETTINGS.md#apelora_fence_probe) | `off` | `ssh` reads the shared storage's leases on healthy members |
| [`APELORA_FENCE_PROBE_KEY`](../architecture/SETTINGS.md#apelora_fence_probe_key), [`APELORA_FENCE_PROBE_KNOWN_HOSTS`](../architecture/SETTINGS.md#apelora_fence_probe_known_hosts), [`APELORA_FENCE_PROBE_TARGETS`](../architecture/SETTINGS.md#apelora_fence_probe_targets), [`APELORA_FENCE_PROBE_USER`](../architecture/SETTINGS.md#apelora_fence_probe_user) | | The probe's key, pinned host keys, addresses and account |
| [`APELORA_BMC_MAP`](../architecture/SETTINGS.md#apelora_bmc_map) | none | File naming each server's BMC. No passwords in it. Without it, no fencing through a BMC |
| [`APELORA_BMC_FENCE_AFTER_SECS`](../architecture/SETTINGS.md#apelora_bmc_fence_after_secs) | `30` | Offline time (at least 20) before a server is switched off through its BMC |
| `APELORA_BMC_SECRET_<NAME>` | | The password of a BMC whose map entry names it as `secretRef` |

**Which member Apelora talks to:** the metric `apelora_incus_endpoint_position{connection="deploy"}` is the place of the address in use in the list: 1 for the first address in `APELORA_INCUS_URL`, then the others in order, then the members' addresses read from Incus. `apelora_incus_endpoints` says how many addresses it knows, and `apelora_incus_endpoint_switches_total` counts the moves. The log line of each move names both addresses. The control plane's own connections are `deploy` and `admin`, and each sector's is `sector-<name>` ([ADR 0029](../adr/0029-apelora-reaches-incus-through-every-member.md)).

The fence probe is connection 22 in [connections and scale](../architecture/CONNECTIONS-AND-SCALE.md): SSH from the worker to each member, with a key that may run only a read-only command.

**Where Apelora shows that traffic is stuck:** on the application's row in the Fabric Console (**Workloads → Applications**), as **Traffic stuck: a server is unreachable** in the Studio's header, in the failed `network.sync` job, and in the **Jobs are failing** alert.

**Timings on shared storage,** after the server stopped:

| Step | What | About |
|---|---|---|
| 1 | Incus marks the member Offline (no heartbeat for 20 s) | 22 s |
| 2 | The supervisor opens the failure (`cluster.member.failed`). **Servers → Members** shows **Waiting for fencing**: "its storage lease is still being renewed (LIVE)" | 30 s |
| 3 | sanlock on another member sees the lease's renewals stop (FAIL) | 75–90 s |
| 4 | A healthy member's sanlock reports the lease DEAD, 140 s after its last renewal. The supervisor records the evidence (`cluster.member.fenced`) and the decision, and queues one `instance.recover` job | 140–150 s |
| 5 | The job moves the instance's record to another member (`POST /1.0/instances/<name>?target=`) | 140–150 s |
| 6 | The move or the start may be refused while that member's sanlock still sees the lease held ("Instance storage may still be in use by another cluster member", "LV locked by other host"). The job waits without using up attempts, for up to 200 s after the server was fenced | 0–7 s more |
| 7 | The module runs on the other member, with its data intact (`application.instance.recovered`) | 145–155 s |

A virtual machine module is reported Running about 140–145 seconds after the failure, and its guest answers some 15–20 seconds later. A returning server is Online within about 20 seconds. The worker reads Online members' leases once a minute, so it learns the new lease within a minute or two.

**Timeline with BMC fencing,** for a server cut off but still running (times after the cut):

| t | What |
|---|---|
| +22 s | Incus reports the member Offline |
| +29 s | The supervisor opens the failure: "its storage lease is still being renewed (LIVE)" |
| +61 s | After the 30 s wait: power state read (On), power-off sent, **Off read back**: fenced (`cluster.member.power_off`, `cluster.member.fenced`), decision recorded, restart queued |
| +152 s / +215 s | sanlock sees the powered-off server's lease FAIL, then DEAD (about 140 s after its last renewal, which stopped at the power-off) |
| +220 s | The instance runs on another member, with its data intact |

The metric `apelora_bmc_power_offs_total{outcome}` counts power-offs by outcome: success, failed, refused, unreadable.

**How long a restart job waits for the storage lock.** The job tries the move, and then the start, every 5 seconds without using up an attempt, until 200 seconds after the server was fenced. That is the 140 seconds sanlock takes to call a lease dead, plus 60 seconds. A server that was switched off through its BMC, or confirmed by a person, may have renewed its lease until the moment it was fenced, so its lease is dead only 140 seconds after that. After the 200 seconds, a refused move or start counts as a failed attempt.

**When a restart job fails.** A job that has used up its attempts stays failed. While the failure is open and the server is fenced, Apelora queues one more job for the module 5 minutes after the last one failed, up to 12 more times. Each job checks the failure, the fence and the server again before it moves anything. Apelora does not queue another job after one that succeeded or that a person cancelled, or once the failure is closed. After that, open the failed job in **Operations** in the Fabric Console and retry it yourself.

**An IPMI BMC (without Redfish).** Map it like this in `APELORA_BMC_MAP`:

```json
{ "provider": "ipmi", "host": "<BMC address>", "user": "<operator user>", "secretRef": "APELORA_BMC_SECRET_<NAME>", "uuid": "<system GUID>" }
```

- `port` defaults to 623.
- Give the BMC user the operator role, not administrator.
- The BMC must offer cipher suite 17 or 3. One that offers only weaker suites is refused.
- The GUID is the server's system UUID as its operating system reports it (`dmidecode -s system-uuid`). Byte-order differences between BMCs are handled.

To read the power state once without switching anything, set the test variables and run the test. It prints the power state and checks that a wrong GUID is refused:

```sh
APELORA_IPMI_TEST_HOST=10.0.0.21 \
APELORA_IPMI_TEST_USER=apelora-fence \
APELORA_IPMI_TEST_UUID=<the server's system GUID> \
APELORA_BMC_SECRET_IPMI_TEST=<the BMC user's password> \
  cargo test -p apelora-deployment-worker --test real_ipmi -- --ignored --nocapture
```

**Joining a service address.** A replica that is added to a service address that other replicas already serve must first answer from another member. This covers a substitute, a replica that moved back after a restore or an evacuation, and a new replica. The worker asks the instances that connect to the module, one on each other member, to open a connection to the replica's own address on their connection's port. Every one of them must get an answer. Until then the replica stays out, and the other replicas serve.

| What | Value |
|---|---|
| Who checks | A running instance of each module connected to it over TCP, on each other Online member, as the readiness commands' user (`APELORA_PROBE_UID`) |
| How | `bash`'s `/dev/tcp`, or `nc`, inside that instance, through Incus exec |
| One check | 5 s at most |
| Longest hold | 120 s. Then the replica joins anyway, with a warning in the worker's log |
| Not checked | A service with no replica serving yet, a module with no TCP connection to it, no connected instance on another member, or an instance without `bash` or `nc` |
| Metric | `apelora_supervisor_actions_total{action="rejoin_check"}`, outcome `passed`, `held`, `hold_ended` or `unchecked` |

**After it joined.** The checks go on, from the same instances: every 10 s for the first 5 minutes after a replica joins, then once per supervision pass (`APELORA_SUPERVISE_SECS`, 30 s by default). They run on the worker that leads the supervision.

| What | Value |
|---|---|
| Taken out when | A check from another server gets no answer, the load balancer's own check (from the replica's server) passes, the replica answers a connection to its own address from inside itself (without `bash` or `nc` in it: the next check fails too), and the same checking instance still reaches another replica of the service |
| Never taken out | The last replica of the service that answers, or when the checking instance reaches no replica at all (its own trouble) |
| Not checked | A replica on a server Incus does not report online: the member-failure steps above handle it |
| How | A drain recorded by `supervisor:unreachable`, the audit action `application.replica.unreachable` (with the checking instance, its server, the port and the reason), and a network sync |
| Put back when | The other servers reach it again, no checking instance is left, or it does not answer inside itself either (then the health check finds it and restarts it). Audit action `application.replica.reachable`; it then rejoins through the check above |
| While it stays out | Checked every 10 s; its drain is renewed, so the 15-minute limit on drains does not put it back |
| Metric | `apelora_supervisor_actions_total{action="reach_watch"}`, outcome `passed`, `unchecked`, `inconclusive`, `taken_out`, `kept_out` or `put_back` |

**The load balancer's health check.** Each service address checks its backends' port every 5 s. A change to the backends keeps that check running, so Apelora does not touch it after a change. Switching it off and on again (`healthcheck=false`, then `healthcheck=true`) puts every backend back to `unknown` for about 5 s, healthy ones included, and in that time the load balancer cannot take a failing replica out. Apelora does it only as a repair, from the supervisor's pass:

| What | Value |
|---|---|
| Repaired when | A backend of a running replica on an online server shows `unknown` for 15 s (three check intervals), counted from the last change to the load balancer if that came later, or has no entry in the state at all |
| Not repaired | While a network sync of the application is queued or running, or within 15 s of the previous repair of the same service address |
| How often | At most once every 15 s per service address; in practice once per supervision pass (`APELORA_SUPERVISE_SECS`, 30 s by default) while the backend stays `unknown` |
| After a repair | A network sync of the application follows. It changes nothing when the load balancer is as it should be, and puts back a change the repair may have written over |
| Log | `OVN is not checking a service backend; its load balancer's health check was re-applied` (warning, the first time), with the backend, the instance and the reason (`still_unknown` or `no_health_entry`); `every backend of the service has a health check result again` (info) once they all report |
| Metric | `apelora_supervisor_actions_total{action="health_check_repair"}`, outcome `repaired` or `failed` |

**Audit actions:**

| Action | When |
|---|---|
| `application.replica.substitute` | A substitute replica was created |
| `application.replica.retire` | One of two instances in a replica slot was deleted |
| `application.replica.unreachable` | A replica was taken out of its service address because another server could not reach it |
| `application.replica.reachable` | That replica went back (it rejoins after the check before joining) |
| `cluster.member.failed` | A failure was opened for an Offline member |
| `cluster.member.failure.resolved` | A failure was closed. Without a `reason`, the member is no longer Offline. With `reason` "heard again after this failure began", it is still Offline but Incus heard it in between, and a new failure follows |
| `cluster.member.power_off` | A power-off through a BMC, with outcome (`denied`, `failed`) and reason |
| `cluster.member.fenced` | The evidence that a server was fenced |
| `application.instance.recover` | A restart job was queued for a module. `retryOf` names the failed job it follows |
| `application.instance.recovered` | A module was moved to another member. `running` says whether it was started there or left stopped (`leftStopped` says why) |

## Before you rely on it

- On a four-server test cluster running Incus 7.8, a module on shared storage restarted on another server in 140 and 155 seconds. Its test data survived both runs.
- Only simulations have covered a server returning and failing again between checks, a new job after a failed recovery, moving a deliberately stopped module, and the final check before a BMC power-off.

- Substituting the replicas of a failed server has been tried several times on a test cluster of virtual machines. The service was whole again within about 1.5 to 3.5 minutes.
- In a later run, Incus 7.0 refused every load balancer change for the whole outage. The substitute ran, but about half the requests failed until the server came back. That is the "Traffic stuck" case on this page.
- With Incus 7.7, the server Apelora talked to was force-stopped three times on the test cluster, with the wait before a substitute set to 30 seconds. Apelora moved to another server's address within 30 seconds. The substitute received requests 70 to 82 seconds after the failure. Requests failed only in the first 25 seconds. When the server came back, the substitute was kept each time, and the service was whole on two replicas within 30 seconds, with no failed request.
- With Incus 7.7 and one replica on each of four servers, the substitute had to share a server with another replica. When the failed server came back, the original replica was kept three times out of three. It was back in the service address 30 to 45 seconds after the server started, and only then did the substitute leave and get deleted. The service address never had fewer replicas, and no request failed.
- The times on this page come from a lab of virtual machines with clustered LVM on a test SAN. Your servers and storage will differ. Measure them once on your own hardware.
- A virtual machine module has restarted on another server, as a cold start, on nested virtual machines, not on a physical server.
- Fencing through a BMC has been tried with a lab stand-in for a BMC. The Redfish and IPMI providers have been checked against test servers only, not real BMCs.
- A member that will not return has been removed by force on a test cluster of two servers, and a database that lived on it was restored from its backup on the other server. Removing one to unblock its service addresses has not been tried yet.
- On a test cluster with Incus 7.7, the health check stayed in place through every load balancer change of an evacuation and a restore: the replica that did not move stayed `online` throughout. The repair ran once in that run, after Apelora restarted a replica whose port was closed: its backend stayed `unknown` for 20 seconds, and after the repair the load balancer checked it again. The sync that follows a repair has been tried only against a simulated Incus.
- The check before a replica joins a service address has been tried on a test cluster. With the path to a returning replica broken on purpose, the replica stayed out and the service lost no request. It joined once the path worked again.
- In one of four ordinary test runs, a returning replica passed the check, joined, and then failed every request the load balancer sent it for several minutes, while the load balancer still called it healthy. The cause is not known yet. Since then, Apelora keeps checking a replica after it joins, and takes it out when the other servers stop reaching it (see Details, "After it joined"). On the test cluster that check has not yet met this fault. If you see it, note which replica last moved and to which server, and report it.

## Further reading

- [Moving modules and surviving failures](../design/mobility-and-ha.md), section 3b: the design for restarting on another server.
- [ADR 0013](../adr/0013-fencing-before-restart.md): fencing before restart.
- [ADR 0014](../adr/0014-bmc-power-off-fencing.md): switching a server off through its BMC.
- [ADR 0021](../adr/0021-a-replica-joins-a-service-once-another-member-reaches-it.md): a replica joins a serving service address once another member reaches it.
