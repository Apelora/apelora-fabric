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

## Using the Mac lab's steps inside the guests

| Step | What to use |
|---|---|
| Install Incus | Follow [Install Incus, step 4](../../../docs/guides/install-incus.md#4-install-incus) on each new guest. Preview the exact tested versions before installing. The stable channel can select a newer release |
| Check a published installation on `hv-plane` | Run `scripts/test-cluster/check-install.sh` as described in [T1](../../../docs/development/PRODUCTION-LIKE-TESTS.md#t1-install-from-a-published-release-17) |
| Measure sync times | Run `scripts/test-cluster/measure-jobs.sql` as described in [T2](../../../docs/development/PRODUCTION-LIKE-TESTS.md#t2-sizing-measurements-16) |
| Add a member through Apelora | `scripts/enrol/enrol-member.sh` runs on the new member as it is |
| OVN, shared storage, placement, fence probe, measurements, the demonstration, Incus upgrades | `ovn.sh`, `shared-storage.sh`, `placement.sh`, `fence-probe.sh`, `measure.sh`, `demo.sh` and `upgrade-incus.sh` reach the members through `limactl`. Run the same commands on the guests over SSH, following the guides each script names |
| A second sector | Follow the steps of `site-b.sh` on one more guest with its own standalone Incus |

Never point the Mac lab's scripts at anything other than a disposable lab.

## Before you rely on it

- Nothing here has been built or run yet.
