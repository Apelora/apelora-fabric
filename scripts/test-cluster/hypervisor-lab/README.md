# Stage 1 test environment: a hypervisor lab

Stage 1 of the production-like tests runs on your own x86 server, under a type-1 hypervisor with nested virtualization, for example the one you already run. Each guest stands in for a physical server. The plan, the tests and their pass criteria are in [production-like tests](../../../docs/development/PRODUCTION-LIKE-TESTS.md). Create the guests with your hypervisor's own tools.

## Guests

| Guest | CPU | Memory | Disks | Network cards | Role |
|---|---|---|---|---|---|
| `hv-plane` | 2 | 8 GiB | 40 GiB | 1, VLAN 10 | Apelora's control plane, worker and PostgreSQL |
| `hv-restore` | 2 | 4 GiB | 40 GiB | 1, VLAN 10 | Empty host for the restore test |
| `hv-m1` to `hv-m4` | 4 | 16 GiB | 40 GiB system, 100 GiB for the Incus pool | 2, or 3 with a storage network | Incus members: three database voters and a standby |
| `hv-san` | 2 | 2 GiB | 20 GiB system, 100 GiB to export | 1, VLAN 30 | iSCSI target for the shared pool |

All guests run Debian 13 with static addresses. VLAN 10 is management, VLAN 20 the uplink, VLAN 30 storage.

## Settings the guests need

- **Hardware virtualization exposed to the guest** (nested virtualization), with the host's CPU model passed through, on the four members.
- **Promiscuous mode or MAC learning** on the port group or bridge that carries the uplink, and on the management one for the one-card test. Also allow the guest to send frames from other MAC addresses and to change its MAC address. OVN routers and bridges inside the guests need this.
- **Two virtual network cards per member**, and a third for the storage-network test.
- **VLAN trunking** on each member's second card, so the guest receives tagged frames. Access ports on one VLAN for the other cards and guests.
- **An iSCSI target guest** (`hv-san`), or one virtual disk shared by all four members with multi-writer access, for the shared-storage tests.
- **A hard power-off** you can trigger on every guest, for the failure tests.
- **No memory ballooning, overcommit or CPU limits** on the members, so the sizing figures are the guests' own.
- **Time synchronised** from one NTP source on every guest.

Do not restore a snapshot of one member on its own: Incus's cluster database cannot go back in time on one member.

## Check the seven guests before installing Incus

Use the seven-guest layout above with `hv-san`. On the workstation you need Node.js and OpenSSH. The check runs as an ordinary user on each Debian 13 guest. It needs Bash, the standard Linux tools including `findmnt` and `lsblk`, and `timedatectl`. It reads the guest inventory without changing the guest.

1. **Preview the allocation** from the repository root.

   ```sh
   node scripts/test-cluster/hypervisor-lab/preflight.mjs --plan
   ```

   You should see seven names, 22 vCPUs, 78 GiB of memory and 760 GiB of disk. The host still needs at least 24 CPU threads, 96 GiB and 1 TB free. The plan makes no connections.

2. **Set up SSH** to the seven names in the table. Use each name as the guest's short hostname and as its SSH alias. Check the SSH host key fingerprints against the hypervisor console before trusting them. Use a jump host with access to VLAN 30 for `hv-san` if needed. Keep the storage network isolated.

3. **Check the designated disposable guests** from the workstation.

   ```sh
   node scripts/test-cluster/hypervisor-lab/preflight.mjs --check
   ```

   Expect `7/7 guest checks passed.` A failed check names the guest and exits with status 1 after checking the other guests. If members have just two cards for the first rehearsal, add `--two-cards`. Repeat without that option after attaching card 3 on VLAN 30.

4. **Compare with the hypervisor console.** Verify the exact memory allocation, CPU settings, time source and switch policies above. Map each guest interface to its port group by MAC address. Confirm the second disk belongs to the lab and is safe to use before preparing a pool. Verify the power controls without switching off a guest.

### If something goes wrong

| What you see | Why | What to do |
|---|---|---|
| `SSH failed` | The alias, key, route or non-interactive login failed, or the check timed out | Try `ssh -o BatchMode=yes -o StrictHostKeyChecking=yes hv-m1 hostname -s` with the affected name. Verify any changed key at the console |
| `wrong hostname` | The alias reached a differently named guest | Check the alias and the guest's short hostname before installing anything |
| `guest inventory failed` | A command failed or the root file system spans several disks | Run `ssh hv-m1 bash -s < scripts/test-cluster/hypervisor-lab/guest.sh` with the affected name. Check `timedatectl` and `lsblk` there |
| `check VMX/SVM` | A CPU flag or the KVM device is missing | Check CPU passthrough and nested virtualization on the hypervisor, then the KVM driver in the member |
| `separate disk` | The largest disk outside the system disk is too small or missing | Check that the guest has a separate 100 GiB disk. A second partition on the system disk does not count |
| `clock not synchronized` | The guest has not synchronized its clock | Check the time service and its source on the guest, then repeat the check |

## Using the Mac lab's steps inside the guests

| Step | What to use |
|---|---|
| Install Incus | Follow [Install Incus, step 4](../../../docs/guides/install-incus.md#4-install-incus) on each new guest. Preview the exact tested versions before installing. The stable channel can select a newer release |
| Check a published installation on `hv-plane` | Run `scripts/test-cluster/check-install.sh` as described in [T1](../../../docs/development/PRODUCTION-LIKE-TESTS.md#t1-install-from-a-published-release-17) |
| Measure sync times | Run `scripts/test-cluster/measure-jobs.sql` as described in [T2](../../../docs/development/PRODUCTION-LIKE-TESTS.md#t2-sizing-measurements-16) |
| Keep the applications under traffic for 72 hours, and measure them | `soak.py` and `measure-load.py` reach the guests over SSH once the lab is described, as in [T10](../../../docs/development/PRODUCTION-LIKE-TESTS.md#t10-72-hour-soak-under-load-with-failures-injected-16) |
| Add a member through Apelora | `scripts/enrol/enrol-member.sh` runs on the new member as it is |
| OVN, shared storage, placement, fence probe, measurements of idle containers, the demonstration, Incus upgrades | `ovn.sh`, `shared-storage.sh`, `placement.sh`, `fence-probe.sh`, `measure.sh`, `demo.sh` and `upgrade-incus.sh` reach the members through `limactl`. Run the same commands on the guests over SSH, following the guides each script names |
| A second sector | Follow the steps of `site-b.sh` on one more guest with its own standalone Incus |

Never point the Mac lab's scripts at anything other than a disposable lab.

## Record the Stage 1 run

Copy this table to local notes. Record the date, UTC start and end, host CPU, memory, hypervisor, guest OS, Incus and Apelora versions. For each row, record the result and the observations below. Use the [test plan](../../../docs/development/PRODUCTION-LIKE-TESTS.md#the-tests) for the pass criteria. Leave an unrun test marked `Not run`.

| Test | Result | What to record |
|---|---|---|
| T1 | Not run | Minutes per install step, corrections, service accounts, external DNS and HTTPS, preflight and first deployment |
| T2 | Not run | Each workload, workers, RAM and disk per instance, job counts, p95 sync times, database growth and load |
| T4, one card | Not run | Bridge, server address, routes and reachability from the member, plane and outside |
| T4, two cards | Not run | Both uplink parents, exact Incus settings per member, DNS and reachability after restart |
| T4, VLANs | Not run | Tagged uplink traffic on card 2, iSCSI path on card 3, shared-pool T7 result |
| T6 | Not run | Live voter roles, pair switched off, shared module's owner, remaining majority, fence and restart times, failed requests |
| T7 | Not run | Last lease renewal, fence, single writer, replica recovery and any separate Redfish run |
| T8 | Not run | Version before and after each member, skew, failed and total requests, recovery time |
| T9 | Not run | Release tags, backup, upgrade and rollback times, application checks and requests throughout |
| T10 | Not run | Continuous 72-hour timeline, each six-hour fault, alert and recovery times, failures outside fault windows, longest job and memory and database growth |
| T11 | Not run | Restore drill, time to recover on `hv-restore`, identity rotation, rejected old credentials and jobs checked |

Publish only the verified results in [current state](../../../docs/architecture/current-state.md). Remove credentials, tokens and identifying machine details from the notes before sharing them.

## Before you rely on it

- The preflight checks guest-visible capacity. It warns below 90 % of planned RAM because Linux reserves some memory. Check the exact amount in the hypervisor.
- Counting cards cannot verify VLAN tags or MAC learning. Seeing a KVM device cannot prove a nested VM starts.
- The full x86 lab has yet to run. The two-card rehearsal omits the third card check. Neither rehearsal verifies physical cards for issue #12.
