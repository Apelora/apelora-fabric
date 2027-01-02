# Production-like tests

This page is the plan for testing Apelora outside the Mac lab, in two stages. Stage 1 is a lab of virtual machines on your own x86 servers. Stage 2 is two AWS regions, each holding one Incus cluster that Apelora uses as a sector. After reading it you can prepare both environments, run each test, and know when a test has passed.

Neither stage has run yet. The AWS provisioning scripts default to a dry run. The installation and failure tests change the guests. Run them only in a dedicated disposable lab.

## Why we test outside the Mac lab

The [disposable test cluster](TEST-CLUSTER.md) runs four ARM64 virtual machines on one workstation. It proves a lot about Incus and Apelora, but it cannot prove these things:

- **Real x86 servers.** The four main lab members are ARM64 guests on one workstation. Their [sizing figures](../design/capacity-lab-sizing.md) cannot predict server performance. Real x86-64 has run only as one Incus server on a [CI runner](CI.md#the-installation-guides-as-written), itself a virtual machine.
- **Physical network cards.** Separate test VMs passed the [one-card and two-card layouts](../guides/servers-and-network.md#make-the-uplink). Test the uplink on the server's own switch and cards before relying on it. A pass with virtual cards still leaves issue #12 open.
- **Mixed architectures.** The mixed lab emulates x86-64. Stage 2 tests placement with native x86-64 and ARM64 members.
- **Distance.** All lab members sit on one host. Nothing has run across data centres, Availability Zones or regions.
- **A published release on a clean host.** The guides are followed word for word on a clean x86-64 virtual machine [in CI](CI.md#the-installation-guides-as-written). Issue #17 still needs a production-like host, real DNS names and trusted certificates.
- **Time.** No test has run for days under load while failures were injected.
- **Losing more than one server at once**, as when a data centre or an Availability Zone goes down.

## Before you start

You need all of the following for either stage:

- Owner or maintainer access to the repository, and the newest published release tag (for example `v0.1.0-alpha.37`) and the one before it.
- A workstation with `git`, `bash`, `jq`, `curl` and `openssl`.
- One free day for the first run of a stage, and three more days for the soak test.

For Stage 1 you also need:

- An x86 server you own, running a type-1 hypervisor with nested virtualization, for example the one you already run.
- At least 24 CPU threads, 96 GiB of memory and 1 TB of free disk on it, for the seven guests in [the Stage 1 layout](#stage-1-a-hypervisor-lab-with-nested-virtualization).
- A switch, or the hypervisor's own virtual switch, that can carry VLANs 10, 20 and 30.

For Stage 2 you also need:

- **A separate AWS account used only for these tests.** Nothing else may run in it. Its id goes into `APELORA_TEST_AWS_ACCOUNT`.
- **A budget with alarms in that account.** Use AWS Budgets: a monthly cost budget with alerts at 50 %, 80 % and 100 % of the estimate in [Cost of Stage 2](#cost-of-stage-2). `up.sh --apply` refuses to run in an account without a budget.
- **A named AWS CLI profile** for that account, in `~/.aws/config` on your workstation. It goes into `AWS_PROFILE`. Use single sign-on or short-lived credentials. Keys never go into the repository, a script or a shell history.
- The AWS CLI version 2, recent enough to know `--cpu-options NestedVirtualization=enabled`.
- An SSH public key on your workstation, and your workstation's public IPv4 address.
- For the certificate test only: a domain name you control.

## Stage 1: a hypervisor lab with nested virtualization

Stage 1 rehearses everything cheaply on real x86 hardware with real layer-2 networking. Each guest is a virtual machine on your hypervisor that stands in for a physical server. Run Stage 1 first. Move to Stage 2 when its tests pass.

### Guests and networks

```mermaid
flowchart LR
  subgraph HV["x86 server: type-1 hypervisor with nested virtualization"]
    P["hv-plane<br/>Apelora control plane, worker, PostgreSQL"]
    R["hv-restore<br/>empty host for the restore test"]
    M1["hv-m1<br/>Incus member"]
    M2["hv-m2<br/>Incus member"]
    M3["hv-m3<br/>Incus member"]
    M4["hv-m4<br/>Incus member"]
    S["hv-san<br/>iSCSI target"]
  end
  V10(["VLAN 10: management"])
  V20(["VLAN 20: uplink"])
  V30(["VLAN 30: storage"])
  P --- V10
  R --- V10
  M1 & M2 & M3 & M4 -- "card 1" --- V10
  M1 & M2 & M3 & M4 -- "card 2, trunk" --- V20
  M1 & M2 & M3 & M4 -- "card 3 (optional)" --- V30
  S --- V30
```

| Guest | CPU | Memory | Disks | Network cards | Role |
|---|---|---|---|---|---|
| `hv-plane` | 2 | 8 GiB | 40 GiB | 1, VLAN 10 | Apelora's control plane, worker and PostgreSQL, installed from a published release |
| `hv-restore` | 2 | 4 GiB | 40 GiB | 1, VLAN 10 | Empty Debian 13 host, used only by the restore test |
| `hv-m1` to `hv-m4` | 4 | 16 GiB | 40 GiB system, 100 GiB for the Incus pool | 2, or 3 with a storage network | Incus members. Three database voters and one standby |
| `hv-san` | 2 | 2 GiB | 20 GiB system, 100 GiB to export | 1, VLAN 30 | iSCSI target for the shared pool |

All guests run Debian 13. Give every guest a static address. The example plan in [servers and network](../guides/servers-and-network.md#an-example-plan) fits this layout: management `10.0.10.0/24`, uplink `10.0.20.0/24`, service addresses `10.0.30.0/28`. Use another range for VLAN 30, for example `10.0.40.0/24`.

### Hypervisor settings the guests need

| Setting | On | Why |
|---|---|---|
| Hardware virtualization exposed to the guest (nested virtualization) | `hv-m1` to `hv-m4` | Incus runs virtual machines inside the members |
| CPU model passed through from the host | `hv-m1` to `hv-m4` | QEMU inside the guest needs the host's CPU features |
| Promiscuous mode, or MAC learning, on the port group or bridge | The uplink port group (VLAN 20). Also the management port group for the one-card test | OVN routers and the bridge in the guest send frames from MAC addresses that are not the guest's own |
| Allow the guest to send frames from other MAC addresses, and to change its MAC address | The same port groups | The same reason. Some hypervisors list these as separate switches |
| Two virtual network cards per member, a third for the storage network | `hv-m1` to `hv-m4` | The two-card layout (issue #12). The one-card test uses only the first |
| VLAN trunking: the guest receives tagged frames | Card 2 of each member | The uplink test puts VLAN 20, and later more VLANs, on one card |
| An access port on one VLAN | Card 1 (VLAN 10), card 3 (VLAN 30), `hv-plane`, `hv-restore`, `hv-san` | Untagged traffic for management and storage |
| An iSCSI target guest, or one virtual disk shared by all four members with multi-writer access | `hv-san`, or the shared disk | The shared-pool tests (clustered LVM with sanlock) |
| A hard power-off you can trigger | Every guest | The member-failure and fencing tests switch a guest off without warning |
| No memory ballooning or overcommit, and no CPU limits | `hv-m1` to `hv-m4` | The sizing test measures the guests, not the hypervisor's sharing |
| Time synchronised from one NTP source | Every guest | Incus's database and certificates need it |

Do not restore a hypervisor snapshot of one member on its own. Incus's cluster database cannot go back in time on one member. Snapshot all members together, while they are stopped, or not at all.

### Check the Stage 1 guests

Run this check between steps 2 and 3 of [Build Stage 1](#build-stage-1). It covers the seven guests with an iSCSI target. Use Node.js and OpenSSH on the workstation. The preview makes no connections.

```sh
node scripts/test-cluster/hypervisor-lab/preflight.mjs --plan
```

The seven guests need 22 vCPUs, 78 GiB of memory and 760 GiB of disk in total. Check the host minimum separately. Set up SSH aliases matching the seven short hostnames in the table. Verify the host keys against the hypervisor console. Use an ordinary account with non-interactive login. If the workstation cannot reach `hv-san`, use an SSH jump host on the storage network.

Run the read-only check only against the designated disposable guests.

```sh
node scripts/test-cluster/hypervisor-lab/preflight.mjs --check
```

Expect `7/7 guest checks passed.` For an initial rehearsal with two cards per member, add `--two-cards`. Repeat without it before the storage test. A failure names the guest. Correct it and run the check again.

The check reads the hostname, OS, CPU architecture, online CPUs, memory, disk sizes, network card count and clock synchronization. On the members it also checks the CPU virtualization flags and `/dev/kvm`. Linux reserves some memory, so the warning threshold is 90 % of the planned allocation. Check the exact allocation, switch settings and time source at the hypervisor. The check cannot prove VLAN isolation, safe use of a disk, nested VM startup, fencing or recovery.

### Build Stage 1

1. **Create the VLANs and port groups** on your hypervisor with the settings in the table above.
2. **Create the seven guests** with Debian 13, static addresses and the sizes above. Run [the guest checks](#check-the-stage-1-guests) before installing Incus.
3. **Install the tested Incus release on `hv-m1` to `hv-m4`.** Follow [Install Incus, step 4](../guides/install-incus.md#4-install-incus). Check the package versions on all four fresh guests and preview the exact versions before installing. The newest package in the stable channel can be newer than the pin. Incus 7.8 can leave modules stopped during evacuation. Do not downgrade an existing member.
4. **Form the cluster** on `hv-m1` to `hv-m3` by following [form the cluster](../guides/form-the-cluster.md). Keep `hv-m4` out for now.
5. **Set up the uplink and OVN** by following [OVN networking](../guides/ovn-networking.md). For the first round use the two-card layout: card 2 is the uplink.
6. **Set up the shared pool** on `hv-san` and the members by following [Incus storage](../guides/incus-storage.md). The steps `scripts/test-cluster/shared-storage.sh` runs are the lab's version: it uses `limactl` to reach the members, so run the same commands over SSH instead.
7. **Install Apelora on `hv-plane`** as test T1 describes.
8. **Enrol `hv-m4` through Apelora** by following [add a server](../runbooks/member-join.md). `scripts/enrol/enrol-member.sh` runs on the new member as it is.

`soak.py` and `measure-load.py` reach a described lab over SSH ([T10](#t10-72-hour-soak-under-load-with-failures-injected-16)). The other lab scripts (`measure.sh`, `upgrade-incus.sh`, `demo.sh`, `ha-drill.sh`, `fence-probe.sh`) call `limactl`. [`scripts/test-cluster/ssh-lab/limactl`](../../scripts/test-cluster/ssh-lab/limactl) takes its place and reaches the same described lab over SSH, so the scripts run as they are. Only its own tests have used it so far, not a real lab. To set it up:

1. **Describe the lab** as in [T10](#t10-72-hour-soak-under-load-with-failures-injected-16). Add `"san": "hv-san"` when it has the iSCSI target. A lab that is not marked `disposable` is refused.
2. **Put the stand-in first in `PATH`**, in the terminal that runs the scripts and nowhere else:

   ```sh
   export SOAK_LAB=~/lab/lab.json PATH="$PWD/scripts/test-cluster/ssh-lab:$PATH"
   limactl list --format '{{.Name}} {{.Status}}'
   ```

   Good: it prints `apelora-incus Running` for the first member, then `apelora-incus-2 Running` and so on for the others.
3. **Point the scripts' Incus settings at the same lab.** They read `~/.config/apelora/test-cluster/env`, which `up.sh` writes for the Lima lab. Keep a copy of that file, then set `APELORA_INCUS_URL` and the certificate paths in it to this lab's. If the two disagree, a script changes one lab and measures the other.
4. **Name the Incus members** `apelora-test-1` to `apelora-test-4` if you want to run `demo.sh`, `ha-drill.sh` or `fence-probe.sh`: they look members up by these names. `measure.sh` and `upgrade-incus.sh` do not.

## Stage 2: two AWS regions as sectors

Stage 2 runs Apelora across data centres. Each region holds one Incus cluster, spread over three Availability Zones. One cluster is never stretched across regions: Incus needs its members within about 10 ms of each other. The control plane runs in region A. Region A's cluster is the home sector. Region B's cluster is registered as a second sector ([ADR 0018](../adr/0018-deploying-into-a-sector.md)).

The default regions are `us-east-1` (A) and `us-east-2` (B). They are about 10 to 15 ms apart, inside the 30 ms a regional plane is designed for ([global fabric](../architecture/GLOBAL-FABRIC.md)). A pair further apart tests beyond that design. Run it only as an extra, and say so with the result.

### Regions, zones and instances

```mermaid
flowchart TB
  subgraph A["Region A (us-east-1): home sector, VPC 10.60.0.0/16"]
    direction LR
    subgraph A1["Zone 1"]
      PA["plane<br/>control plane, worker, PostgreSQL<br/>m7i.large"]
      A1M["a-1 voter<br/>m8i.xlarge"]
      A4M["a-4 standby, ARM64<br/>m7g.xlarge"]
    end
    subgraph A2["Zone 2"]
      A2M["a-2 voter<br/>m8i.xlarge"]
      A5M["a-5 ARM64 VMs (optional)<br/>c7g.metal"]
    end
    subgraph A3["Zone 3"]
      A3M["a-3 voter<br/>m8i.xlarge"]
    end
  end
  subgraph B["Region B (us-east-2): second sector, VPC 10.61.0.0/16"]
    direction LR
    subgraph B1["Zone 1"]
      B1M["b-1 voter<br/>m8i.large"]
      RB["restore (optional), ARM64<br/>m7g.large"]
    end
    subgraph B2["Zone 2"]
      B2M["b-2 voter<br/>m8i.large"]
    end
    subgraph B3["Zone 3"]
      B3M["b-3 voter, ARM64<br/>m7g.large"]
    end
  end
  PA -- "Incus API, TCP 8443" --> A1M
  PA -- "Incus API over VPC peering" --> B1M
```

| Name | Region | Zone | Type | Architecture | Role |
|---|---|---|---|---|---|
| `plane` | A | 1 | `m7i.large` | x86-64 | Control plane, worker and PostgreSQL, from a published release |
| `a-1`, `a-2`, `a-3` | A | 1, 2, 3 | `m8i.xlarge`, nested virtualization on | x86-64 | Home sector: three database voters |
| `a-4` | A | 1 | `m7g.xlarge` | ARM64 | Home sector: standby. Runs containers only |
| `a-5` (optional, `--with-arm-metal`) | A | 2 | `c7g.metal` | ARM64 | Home sector: ARM64 virtual machines. Stop when idle outside T3 |
| `b-1`, `b-2` | B | 1, 2 | `m8i.large`, nested virtualization on | x86-64 | Second sector: database voters |
| `b-3` | B | 3 | `m7g.large` | ARM64 | Second sector: database voter. Containers only |
| `restore` (optional, `--with-restore-host`) | B | 1 | `m7g.large` | ARM64 | Empty host for test T11. ARM64, so the restore also tests the ARM64 release files |

Each instance has a 30 GiB system disk. Each member also has a 50 GiB disk for its Incus pool. All disks are `gp3`.

**Which instance types can run Incus virtual machines.** Incus runs a virtual machine with QEMU and KVM, so the member needs hardware virtualization:

- On x86, AWS offers nested virtualization on some Intel types. The EC2 user guide lists the 7th and 8th generations: M7i, C7i, R7i and their flex variants, R7iz, M8i, C8i, R8i and their `d` and flex variants, X8i, I7i and I7ie. The AWS CLI's own help lists only the 8th generation. The scripts use 8th-generation types for that reason, and check that each type reports `nested-virtualization` before they launch it. Nested virtualization is off unless the launch asks for it (`--cpu-options NestedVirtualization=enabled`).
- On ARM64 (Graviton), only `.metal` types run virtual machines.
- Containers run on any type. That is why `a-4` and `b-3` are ordinary Graviton types.

### How AWS networking differs from a data centre

| Difference | What it means for Incus and Apelora | What the plan does |
|---|---|---|
| No broadcast and no VLANs. AWS answers ARP itself, only for addresses it assigned to a network interface | A bridge on the instance's card cannot carry other machines' addresses. OVN routers cannot simply take addresses on the VPC subnet | The uplink is the same as in the Mac lab: a managed NAT bridge (`incusbr0`) on each member. The two-card and VLAN tests (#11, #12) stay in Stage 1 |
| Source and destination checks: an instance may only send and receive packets with its own addresses | Traffic for service addresses and application routers is dropped | `up.sh` turns the check off on every member |
| Security groups decide which traffic passes, also between members | OVN tunnels and Incus's cluster traffic are blocked by default | One security group per region allows all traffic between its members (Incus TCP 8443, Geneve UDP 6081, OVN databases TCP 6641 and 6642). It allows TCP 8443 from region A's VPC, and SSH only from your address |
| Service and published addresses are not on any network interface | Nothing outside the member that holds the application network's gateway can reach them | Either assign them as secondary private addresses on that member's network interface, or add a route for the service range to that interface in the VPC route table. When the gateway moves to another member, the address or the route must move too. Test T6 measures this gap |
| Internet-facing names need a public address | A service address is private | An Elastic IP on a secondary private address, or a network load balancer whose targets are the service addresses. Test T12 tries both |
| Regions do not share a network | Region A's plane cannot reach region B's Incus API on a private address | `up.sh` creates a VPC peering connection between the two VPCs, with routes on both sides. The VPC ranges do not overlap |
| Traffic between Availability Zones and between regions is charged per gigabyte | Volume copies, backups and the soak's traffic cost money | The cost estimate counts it. Keep test volumes small |

### Fencing on AWS: a design note (not built)

AWS instances have no management controller. Today a member that stops answering is fenced only by the shared pool's lease, or by a person's **Confirm powered off…**. A fence provider for AWS would work like the BMC provider ([ADR 0014](../adr/0014-bmc-power-off-fencing.md)):

1. **The mapping names each member's instance**: member name, region and instance id. No credentials go into the mapping. The worker uses an IAM role on its own host.
2. **Before anything is sent, the provider checks the instance**: its id, and a tag `apelora-member=<member name>` on it. A mismatch refuses, as a wrong hardware UUID does for a BMC.
3. **The power-off is `StopInstances` with `Force=true`.** "The request was accepted" is never the fence.
4. **The fence is the read-back**: `DescribeInstances` reports the state `stopped`, not `stopping`. Until then the member is not fenced, and nothing restarts.
5. **The IAM policy allows only** `ec2:StopInstances` and `ec2:DescribeInstances`, on instances that carry this installation's tag.
6. **The same guards apply** as for a BMC: a wait after the member goes Offline, no power-off when half the members or more are Offline, one power-off at a time, and every attempt audited.

Two things to know. During an Availability Zone outage the EC2 API may not stop or describe instances in that zone, so the provider cannot fence and recovery waits, which is the safe outcome. On a Ceph pool, a fence provider is the only automatic proof today, because Ceph pools have no sanlock lease ([ADR 0013](../adr/0013-fencing-before-restart.md)).

Until a provider is built, test T7 on AWS uses **Confirm powered off…** after the instance shows `stopped`.

### Shared storage on AWS

AWS has no block storage shared across Availability Zones. There are two options, and neither is tested with Apelora yet:

| Option | How | Caveats |
|---|---|---|
| Ceph across the members (Incus `ceph` driver) | One OSD on each member's data disk, in three zones, three copies | Every write crosses zones, so writes are slower and the traffic is charged. Ceph needs more memory per member. Apelora restarts modules on a Ceph pool only after a fence or a person's confirmation (see the note above) |
| EBS Multi-Attach | One `io2` volume attached to up to 16 instances, with clustered LVM and sanlock as in the lab | Only inside one Availability Zone, so losing that zone loses the storage. Only `io2` volumes and Nitro instances. `io2` is billed for provisioned IOPS too. The instances must coordinate writes, which is what sanlock does |

The plan uses neither by default. Run the shared-storage parts of tests T6 and T7 in Stage 1, where `hv-san` is the shared target. Add one of these options to Stage 2 only after Stage 1 passes, and create its resources with the run's tag (see [Details](#details)).

### Build Stage 2

Run the dry run first. It prints every AWS call and changes nothing.

1. **Set the variables.** Use your own values:

   ```sh
   export AWS_PROFILE=apelora-test
   export APELORA_TEST_AWS_ACCOUNT=123456789012
   export APELORA_TEST_ADMIN_CIDR=203.0.113.7/32
   export APELORA_TEST_SSH_PUBLIC_KEY=~/.ssh/id_ed25519.pub
   ```

2. **Run the dry run.** It reads the account, the Availability Zones, the Debian 13 images and the instance types, and prints the calls it would make:

   ```sh
   scripts/test-cluster/aws/up.sh
   ```

   You should see `dry run: nothing was changed` at the end, and the run id it would use, for example `apelora-test=20261210-1432-ab12`. Without access to AWS, add `--offline`: the lookups are skipped and placeholders are printed instead.
3. **Read the dry run.** Check the regions, the instance types and the count of instances. Include `--with-arm-metal` for the ARM64 virtual machine in T3 and `--with-restore-host` for T11 in both the dry run and the creation command. These options launch the extra hosts immediately. Check the [cost of Stage 2](#cost-of-stage-2) first.
4. **Create the resources.** Use the run id from the dry run:

   ```sh
   RUN=20261210-1432-ab12
   scripts/test-cluster/aws/up.sh --apply --run-id "$RUN"
   ```

   You should see each instance's name, id and addresses, and `created; tear down with: down.sh --apply --run-id 20261210-1432-ab12`. Write the run id down. Stop any optional hosts that you will use later. Their disks remain allocated.
5. **Install the tested Incus release on every member.** Follow [Install Incus, step 4](../guides/install-incus.md#4-install-incus) on each new instance. Check that the release is available for both architectures before installing on either.
6. **Form one cluster per region** by following [form the cluster](../guides/form-the-cluster.md). In region A, `a-1` to `a-3` are the voters. Enrol `a-4` later through Apelora. In region B, `b-1` to `b-3` form their own cluster.
7. **Set up OVN in each region** by following [OVN networking](../guides/ovn-networking.md), with `incusbr0` as the uplink (the lab's layout).
8. **Install Apelora on `plane`** as test T1 describes. Point it at region A.
9. **Register region B as a sector** with the restricted identity its administrator issues, as `scripts/test-cluster/site-b.sh` does for the lab. Admit the test project.

## The tests

| Id | Test | Stage | Issues | Evidence it produces |
|---|---|---|---|---|
| T1 | Install from a published release, following the guide literally | 1, then 2 | #17 | REAL INCUS TESTED, on a production-like host |
| T2 | Sizing measurements | 1 and 2 | #16 | Measured figures, labelled with the environment |
| T3 | Mixed architectures | 2 | #15 | REAL INCUS TESTED, mixed cluster (AWS) |
| T4 | Network-card layouts | 1 | #11, #12 | REAL INCUS TESTED (hypervisor lab) |
| T5 | Sectors across regions | 2 | — | REAL INCUS TESTED, two regions (AWS) |
| T6 | Losing an Availability Zone | 2 (1 for shared storage) | — | REAL INCUS TESTED (AWS) |
| T7 | A member fails, with fencing | 1 and 2 | — | REAL INCUS TESTED |
| T8 | Rolling Incus upgrade | 1 and 2 | — | REAL INCUS TESTED |
| T9 | Apelora upgrade from the previous alpha, and rollback | 1, then 2 | #17 | REAL INCUS TESTED |
| T10 | 72-hour soak under load, with failures injected | 1, then 2 | #16 | REAL INCUS TESTED, with the duration |
| T11 | Backup, restore, restore on a new host, old plane locked out | 1 and 2 | — | REAL INCUS TESTED |
| T12 | Certificates with a public name | 2 | — | REAL-BROWSER TESTED against the public name |

Each result goes into [current state](../architecture/current-state.md) with its date, the environment, the Incus and Apelora versions, and the label. A test that is not finished is not labelled.

### T1. Install from a published release (#17)

1. **Start from a clean Debian 13 host**: `hv-plane`, or `plane` on AWS.
2. **Follow [install Apelora Fabric](../guides/installing-apelora.md) word for word**, from "Before you start" to "Deploy a first application". Use the newest published release. Run the services under systemd with a dedicated account, and the web server example.
3. **Time each numbered section.** Write down every place where the page and the host differ.
4. **Fix the page** for each difference, in the same change as the result.
5. **Check the running processes and both sites.** Copy `scripts/test-cluster/check-install.sh` to the Apelora host. Run it there as root with Bash, Python 3 and curl installed. Use the tag and host names from the installation. The script reads the certificates under `/etc/apelora/tls` and connects to the local NGINX listener.

   ```sh
   TAG=v0.1.0-alpha.37
   STUDIO_HOST=studio.example.internal CONSOLE_HOST=console.example.internal bash check-install.sh "$TAG"
   ```

   Both services should report `active as apelora` at the chosen release. Both sites report `the API is connected to Incus`. If a check fails, follow [the install guide's troubleshooting table](../guides/installing-apelora.md#if-something-goes-wrong) and repeat it. The check uses loopback, so still sign in from another machine to test DNS and certificate trust.

Passes when every step worked as written, or the page was corrected. Both services are active under their own account, the Studio and the Fabric Console load through the example web server, preflight passes, and a first application runs.

### T2. Sizing measurements (#16)

1. **Run `measure.sh`'s two shapes**: 4 applications of 10 modules with one worker, and 8 of 15 with four workers. In Stage 1, set up the [SSH stand-in](#build-stage-1) first.
2. **Add two shapes**: modules in use, and 10 virtual machines. Single modules at full load are measured [in CI](CI.md#the-installation-guides-as-written). For the first, run `python3 scripts/test-cluster/measure-load.py --minutes 15` on the workstation while [T10](#t10-72-hour-soak-under-load-with-failures-injected-16) runs and no failure is injected. It reads each instance's memory and CPU and changes nothing. For the second, run `python3 scripts/test-cluster/measure-vms.py` when the lab is quiet: it says whether there is room, and with `--apply` it deploys ten virtual machines through Apelora, measures them and deletes them.
3. **Record memory** and disk per container and per virtual machine, time until all instances run, `network.sync` duration (p95), ACL write time, supervisor pass time, the control plane's and the workers' memory, and PostgreSQL's growth for each run.
4. **Measure time to sync.** On the test database host, run the following as a user with read access to `jobs` and `job_attempts`. Copy `scripts/test-cluster/measure-jobs.sql` there first. Use a database dedicated to one test. Replace the example UTC times with the start and end of the run, before cleanup.

   ```sh
   psql -X -d apelora -v since=2026-01-01T10:00:00Z -v until=2026-01-01T11:00:00Z -f measure-jobs.sql
   ```

   The `network.sync` row for `succeeded` should show the number of attempts and two times in milliseconds. The first is the 95th percentile of successful attempt durations. The second includes queueing and retries from the creation of the job. The query counts attempts that ended at or after the start and before the end. Failed attempts have their own row. If there is no success row, check the time window and the job outcomes. Never report a missing sample as zero.

5. **Write the results** as a capacity page per environment. Give assumptions with units and sources, arithmetic, decision, threshold and the metric to watch.

Passes when [servers and network](../guides/servers-and-network.md) gives sizing rules from measured x86 and ARM64 figures, each labelled with where it was measured.

### T3. Mixed architectures (#15)

1. **Deploy a module whose image exists for one architecture only.** It must land on a member of that architecture, in region A and in region B.
2. **Deploy a design that lists `architectures` with a multi-architecture image that is not pinned.** It must be refused with the reason.
3. **Try to move an instance to a member of the other architecture.** It must be refused before anything changes. A virtual machine with live migration must not be offered a member of the other architecture.
4. **Run the capacity check** with modules of both architectures, and compare it with what each member reports free.
5. **Start `a-5` (`c7g.metal`) and deploy an ARM64 virtual machine on it.** Stop `a-5` again when this step is done.
6. **Install the ARM64 release files** on an ARM64 host. Test T11 does this on `restore`.

Passes when every step behaves as described and the guide's "Clusters that mix x86-64 and ARM64 servers have not been tried" is replaced by the result.

### T4. Network-card layouts (#11, #12)

1. **One card (#11).** On each member, put the server's own address on a bridge over card 1, and give that bridge to Incus as the OVN uplink. Leave card 2 disconnected.
2. **Check application networks and service addresses**: deploy the demonstration, reach a service address from another member and from `hv-plane`, and reach a published port from outside the cluster.
3. **Two cards (#12).** Move the uplink to card 2. Follow [Make the uplink](../guides/servers-and-network.md#make-the-uplink) for both parents, first the unused interface and then a bridge over it. For each run, record the parent on each member, gateway, address ranges, routes, DNS servers, project restrictions and reachability after a restart. Identify the cards as virtual or physical.
4. **Repeat step 2.**
5. **VLANs.** Put the uplink on a tagged VLAN on card 2, and repeat step 2.
6. **A storage network.** Move iSCSI to card 3 on VLAN 30, and repeat the shared-pool part of test T7.

Passes when each layout works and [servers and network](../guides/servers-and-network.md) and [OVN networking](../guides/ovn-networking.md) give the steps for each, with the settings that were used.

### T5. Sectors across regions

1. **Deploy an application into region B** from the Studio, with region B chosen in the deploy dialog.
2. **Time a plan and a deployment** into region B, and the same into region A.
3. **Operate it**: Stop, Start, Restart, a rolling update, and removal.
4. **Cut region B off** by removing the peering route in region A for 15 minutes.
5. **While it is cut off**, deploy and operate an application in region A.

Passes when step 1 to 3 work, region A's timings are not slower while region B is reached, and during the cut only region B's applications are affected: plans into it are refused and nothing is saved, its status reads as unknown, its jobs retry and then fail, and region A's applications deploy and run as usual. After the cut, region B's applications report their real status again.

### T6. Losing an Availability Zone

Run the demonstration's traffic against a service address during the whole test. For Stage 1 go directly to step 6.

1. **Partition zone 2 in region A** for 20 minutes: add a network ACL that denies all traffic to and from zone 2's subnet. Tag it with the run's tag.
2. **Watch**: the cluster keeps its majority (two of three voters), Apelora replaces the replicas on `a-2`, and the service becomes whole again.
3. **Remove the network ACL.** `a-2` returns Online, and no module runs twice.
4. **Power-loss variant**: stop `a-2` with force instead, and repeat steps 2 and 3.
5. **Zone 1 (the plane's zone)**: stop `plane` and `a-1` with force. The cluster keeps its majority without them. Restore the plane on a host in zone 2, as test T11 does.
6. **Shared storage (Stage 1 only).** [Read quorum](../runbooks/incus-rolling-upgrade.md#read-quorum) immediately before the test. Confirm all four members are online with three voters and a standby. Choose the standby and one voter, including the member holding the shared module. Two voters must stay online. If the roles differ or the pair would lose quorum, stop.

   **Warning.** This interrupts applications. On the disposable lab only, preview the selected pair and confirm how to power both back on. Switch both off together. Record the surviving voters, the fence and the restart. The shared module must have only one writer and restart only after fencing. Power both members back on and verify all four are online.

Passes when the cluster keeps its majority, failed requests stop within the recovery time measured in the lab (84 to 206 s for replicas, about 140 s after the last lease renewal for the shared pool), no module runs twice, and every member returns. Write down how long service addresses were unreachable from outside while the route or the secondary address had to move.

### T7. A member fails, with fencing

1. **Stage 1**: switch `hv-m2` off from the hypervisor, without warning, while it runs a module on the shared pool and replicas of a stateless module.
2. **Watch the fence**: the fence probe sees its lease expire, Apelora records the fence, and the module restarts on another member. If your hypervisor offers a Redfish endpoint for its guests, repeat with a BMC mapping for `hv-m2`.
3. **Stage 2**: stop `a-2` with force. When EC2 reports it `stopped`, choose **Confirm powered off…** in the Fabric Console.
4. **Start the member again** in both stages.

Passes when the module on the shared pool restarts only after the fence or the confirmation, never runs on two members, and the stateless service is whole again. Record each timing the way [current state](../architecture/current-state.md#evidence-behind-the-guides) records the lab's drills.

### T8. Rolling Incus upgrade

1. **Check both Incus versions** against [the rolling upgrade prerequisites](../runbooks/incus-rolling-upgrade.md#get-ready). Start on the release immediately before the target. Use fresh guests if the lab already runs a newer release. If the packages are unavailable or the target release blocks evacuation, defer T8 and record why. Do not downgrade an existing member or force an evacuation.
2. **Run the demonstration's traffic** against a service address.
3. **Upgrade one member at a time** by following [a rolling Incus upgrade](../runbooks/incus-rolling-upgrade.md): the standby, then the voters, the database leader last.

Passes when every member returns Online with the database roles as before, failed requests are counted and stay within what the runbook says, the Fabric Console shows the version skew during the upgrade and clears it after, and the demonstration's checks pass afterwards.

To rehearse it on the Mac lab first: `DRILL_PHASES=incus bash scripts/test-cluster/upgrade-drill.sh run` ([test cluster](TEST-CLUSTER.md)).

### T9. Apelora upgrade from the previous alpha, and rollback (#17)

1. **Install the previous published alpha** on the plane host, and deploy the demonstration and two more applications.
2. **Take a database backup.**
3. **Upgrade to the newest alpha** by following "Upgrading Apelora" in [install Apelora Fabric](../guides/installing-apelora.md). Use the bundle if the release has a signed one. Otherwise upgrade by hand.
4. **Check**: every application still runs, and its status in the Studio and the Fabric Console is healthy.
5. **Roll back** by following "Roll back" in [update without internet access](../runbooks/offline-update.md): put the previous files back and restore the database.
6. **Check again** on the previous release.

Passes when applications keep serving throughout, each step worked as written, and each step is timed.

To rehearse it on the Mac lab first: `bash scripts/test-cluster/upgrade-drill.sh run` ([test cluster](TEST-CLUSTER.md)).

### T10. 72-hour soak under load, with failures injected (#16)

1. **Deploy** the demonstration and five more applications, one of them in region B (Stage 2), with replicas, volumes and a module on the shared pool (Stage 1).
2. **Send steady traffic** to every service address for 72 hours, and record each request's result.
3. **Inject one failure every 6 hours**, in this order, and repeat:
   - a member switched off for 10 minutes;
   - the worker killed during a job;
   - PostgreSQL restarted;
   - 200 ms of extra delay between the plane and the members for 30 minutes (`tc qdisc add dev <card> root netem delay 200ms` on the plane host);
   - a zone partitioned for 20 minutes (Stage 2), or the storage network cut for 5 minutes on the member that runs the module on the shared pool (Stage 1);
   - region B cut off for 30 minutes (Stage 2).
4. **Collect** the metrics with the example collector (`infra/observe`), and the alerts.

[`soak.py`](TEST-CLUSTER.md#keep-applications-under-traffic-for-days) does steps 2 to 4 and judges the run, except for the zone partition and region B. On the lab of Lima VMs it needs no preparation. For Stage 1, and for one region of Stage 2, describe the lab first:

1. **Set up SSH** from the workstation to the Apelora host and every member, by the names below, with a user that may run `sudo` without a password.
2. **Write `power.sh`**, a small program of your own that uses your hypervisor's or cloud's command line tool. `power.sh off hv-m2` cuts that machine's power without a shutdown, and `power.sh on hv-m2` starts it. Both exit with status 0 when it is done. Try both by hand on one member before the test.
3. **Describe the lab** in a file outside the repository:

   ```json
   {"disposable": true, "plane": "hv-plane", "members": ["hv-m1", "hv-m2", "hv-m3", "hv-m4"], "power": "/home/me/lab/power.sh"}
   ```

   `plane` runs Apelora and PostgreSQL. The first member is never switched off, because the test asks it about the cluster. The test refuses a lab that is not marked `disposable`.
4. **Print the plan.** It changes nothing. `SOAK_API` is the address of the API as the Apelora host reaches it, and `SOAK_TOKEN_FILE` a file on that host with an API token that may deploy:

   ```sh
   export SOAK_LAB=~/lab/lab.json SOAK_API=https://console.example.internal/api/v1 SOAK_TOKEN_FILE=/root/soak-token
   python3 scripts/test-cluster/soak.py plan
   ```

   Good: it lists every published service of the lab.
5. **Rehearse for two hours**, read the report to its end, and only then start the 72 hours. The commands are in [test cluster](TEST-CLUSTER.md#keep-applications-under-traffic-for-days).

Passes when every injected failure that lasts longer than its alert rule waits raises the alert and the alert clears, every failure is recovered without a person (except where a confirmation is the design), no job stays running for more than 15 minutes, failed requests outside the injection windows stay below 0.1 %, and the memory of the control plane and the workers shows no steady growth over the 72 hours. Record PostgreSQL's growth per day.

### T11. Backup, restore, and restore on a new host, with the old plane locked out

1. **Back up and drill** by following [back up and restore Apelora's own database](../runbooks/apelora-database-backup.md), sections 3 to 7.
2. **Restore onto a new host** by following section 8, onto `hv-restore` or `restore`. Time it from the first step to the worker running.
3. **Lock the old plane out before the restored plane starts.** Rotate the Incus deploy and admin identities by following [certificates](../runbooks/certificates.md). The old plane keeps its old certificates.
4. **Start the restored plane**, then reconnect the old plane's host to the network.
5. **Check that the old plane cannot change anything**: its calls to Incus are refused (HTTP 403), and its worker queues nothing that reaches the cluster.

Passes when the restored plane shows every application, finishes the jobs it should and none it should not, and the old plane is refused. Publish the measured recovery time. The plane recorded in Incus ([ADR 0027](../adr/0027-one-plane-drives-a-cluster.md)) already stops the old plane's worker once the restored one has run `plane advance`, but the old worker can still send a change for up to 5 seconds. Step 3 closes that gap, so do not skip it.

### T12. Certificates with a public name

1. **Give the plane a public name** in your domain, pointing at an Elastic IP on `plane`. Open TCP 443 only to your address.
2. **Get a publicly trusted certificate** for that name, and install it by following [certificates and names](../guides/certificates-and-names.md#install-a-certificate-in-the-control-plane).
3. **Open the Studio and the Fabric Console** under the public name in a browser. The browser must trust the certificate without a warning.
4. **Replace the certificate** before it expires, by following the same page.
5. **Publish an application** to the internet: once through an Elastic IP on a secondary private address, and once through a network load balancer. The module serves its own certificate for its public name.

Passes when the browser trusts both names and the replacement works without downtime other than what the page says. Automatic issuance, names managed by Apelora and a TLS-terminating edge are not built ([certificates and names design](../design/certificates-and-names.md)). Add them to this test when they are.

## Cost of Stage 2

**Allow about $1.30 per hour for the eight default hosts**, before traffic, the extra resources in T12 and taxes. The estimate uses the default regions, Linux On-Demand instances with shared tenancy, standard `gp3` performance and one public IPv4 address per running host. It assumes 730 hours per month for storage. Stage 1 uses your own hardware and power.

### Instances, disks and addresses

| Role | Type | Count | Region | USD per host per hour | USD per hour |
|---|---|---|---|---|---|
| Plane | `m7i.large` | 1 | `us-east-1` | 0.10080 | 0.10080 |
| Region A voters | `m8i.xlarge` | 3 | `us-east-1` | 0.21168 | 0.63504 |
| Region A standby, ARM64 | `m7g.xlarge` | 1 | `us-east-1` | 0.16320 | 0.16320 |
| Region B voters, x86 | `m8i.large` | 2 | `us-east-2` | 0.10584 | 0.21168 |
| Region B voter, ARM64 | `m7g.large` | 1 | `us-east-2` | 0.08160 | 0.08160 |
| **Default compute** | | **8** | | | **1.19232** |
| Optional ARM64 virtual machines | `c7g.metal` | 1 | `us-east-1` | 2.32000 | 2.32000 |
| Optional restore host | `m7g.large` | 1 | `us-east-2` | 0.08160 | 0.08160 |

In both regions, storage costs $0.08 per GiB-month and each public IPv4 address costs $0.005 per hour. The default layout has eight 30 GiB system disks and seven 50 GiB data disks, or 590 GiB. Storage adds about $0.06466 per hour and the eight addresses add $0.04 per hour.

**Each optional host starts as soon as the script creates it.** The ARM64 member adds 80 GiB and the restore host adds 30 GiB. Stop each when idle. Its automatically assigned public address is released, but its disks still cost money until deleted. Check its address again after a restart.

### Hours

| Run | Hours including setup and teardown | Default eight | Both extras running for four hours each | All ten running throughout |
|---|---|---|---|---|
| One day | 12 | $15.56 | $25.35 | $44.65 |
| 72-hour soak | 78 | $101.16 | $111.75 | $290.21 |

The two columns with optional hosts include their disks for the whole run. The default eight cannot run the ARM64 virtual machine step of T3 or the separate restore host step of T11. For the soak alone, omit both options.

### Formula

Use the hours each resource exists. For the default regions the estimate in US dollars is

```text
compute = 1.19232 × run hours + 2.32 × metal running hours + 0.0816 × restore running hours
storage = (590 × run hours + 80 × metal disk hours + 30 × restore disk hours) × 0.08 ÷ 730
addresses = (8 × run hours + metal running hours + restore running hours) × 0.005
subtotal = compute + storage + addresses
```

Add both sides of traffic between zones, data transfer between regions and internet egress at the applicable rates. For T12 include extra public addresses, the load balancer's hours and its capacity charges. Include any extra shared storage, snapshots and taxes. Add 50 % headroom for the soak and set the budget alerts in [Before you start](#before-you-start). Check the alert recipients yourself. The script checks only that a budget exists.

### Price sources

Check the rates again before each run, especially if you change the regions or instance types. The AWS regional price lists are large CSV downloads. Use the Linux `RunInstances` rows with shared tenancy and no extra software, and the `gp3` volume usage rows.

- [EC2 and storage in Northern Virginia](https://pricing.us-east-1.amazonaws.com/offers/v1.0/aws/AmazonEC2/current/us-east-1/index.csv)
- [EC2 and storage in Ohio](https://pricing.us-east-1.amazonaws.com/offers/v1.0/aws/AmazonEC2/current/us-east-2/index.csv)
- [Public IPv4 addresses](https://aws.amazon.com/vpc/pricing/)

## Tear down

**Warning:** this deletes every resource tagged with the run id, in both regions.

1. **Run the dry run.** It lists what carries the tag and prints each delete:

   ```sh
   RUN=20261210-1432-ab12
   scripts/test-cluster/aws/down.sh --run-id "$RUN"
   ```

2. **Delete:**

   ```sh
   scripts/test-cluster/aws/down.sh --apply --run-id "$RUN"
   ```

   You should see `nothing tagged apelora-test=20261210-1432-ab12 is left` at the end. If it lists anything, delete that by hand and run it again.
3. **Check the bill the next day** in the AWS console's Billing pages. Costs appear with a delay of up to a day.
4. **Remove the records** of the run from your workstation: the SSH host keys of its instances in `~/.ssh/known_hosts`.

For Stage 1, switch the guests off and delete them. Nothing outside your hypervisor was created.

## If something goes wrong

| What you see | Why | What to do |
|---|---|---|
| `refused: AWS_PROFILE is not set` | The scripts never use default credentials | Set `AWS_PROFILE` to the test account's profile |
| `refused: the profile's account is … and APELORA_TEST_AWS_ACCOUNT is …` | The profile points at another account | Use the test account's profile. Never change the variable to match another account |
| `refused: the account has no budget` | No AWS Budgets budget exists in the account | Create one with alarms (see "Before you start") |
| `… does not report nested-virtualization in …` | The type, or the region, does not offer nested virtualization | Choose another 8th-generation Intel type with `APELORA_TEST_X86_LARGE` or `APELORA_TEST_X86_XLARGE` |
| `InsufficientInstanceCapacity` | The zone has no capacity of that type now | Run `down.sh --apply` for the run, then try again later or with another type |
| A member's virtual machine does not start: `KVM not available` | Nested virtualization was not turned on at launch | Stop the instance, run `aws ec2 modify-instance-cpu-options --instance-id <id> --nested-virtualization enabled`, start it |
| Members do not join: OVN tunnels fail | A security group blocks UDP 6081, or the source and destination check is on | Check the security group of the run and the member's `SourceDestCheck` |
| `down.sh` lists resources it did not delete | Something was created by hand during the tests | Delete it in the AWS console, then run `down.sh --apply` again |

## Details

| Item | Value |
|---|---|
| Tag on every resource | `apelora-test=<run id>`, and `Name` |
| Run id | `YYYYMMDD-HHMM-xxxx`, made by `up.sh`, or given with `--run-id` |
| Variables `up.sh` and `down.sh` require | `AWS_PROFILE`, `APELORA_TEST_AWS_ACCOUNT` |
| Variables `up.sh --apply` also requires | `APELORA_TEST_ADMIN_CIDR` (where SSH is allowed from), `APELORA_TEST_SSH_PUBLIC_KEY` |
| Optional variables | `APELORA_TEST_REGION_A` (default `us-east-1`), `APELORA_TEST_REGION_B` (`us-east-2`), `APELORA_TEST_X86_LARGE` (`m8i.large`), `APELORA_TEST_X86_XLARGE` (`m8i.xlarge`), `APELORA_TEST_PLANE_TYPE` (`m7i.large`), `APELORA_TEST_ARM_LARGE` (`m7g.large`), `APELORA_TEST_ARM_XLARGE` (`m7g.xlarge`), `APELORA_TEST_ARM_METAL` (`c7g.metal`) |
| VPC ranges | Region A `10.60.0.0/16`, region B `10.61.0.0/16`. One `/24` per zone |
| Images | Debian 13 from Debian's own AWS account (`136693071363`), newest `debian-13-amd64-*` and `debian-13-arm64-*`. Log in as `admin` |
| What `up.sh` creates per region | A VPC, an internet gateway, a route table, three subnets, a security group, a key pair, the instances and their disks. Once: a VPC peering connection and its routes |
| What it never creates | IAM users or keys, NAT gateways, load balancers, Elastic IPs, budgets. Create the load balancer and Elastic IPs of test T12 by hand, with the tag |
| Resources created by hand | Tag them `apelora-test=<run id>`, so `down.sh` finds them. It deletes the network ACLs, volumes, network interfaces and Elastic IPs it finds with the tag, and lists anything else it cannot delete |

## Before you rely on it

- None of these tests has been run. No result on this page is evidence.
- `up.sh` and `down.sh` have only been run as an offline dry run. They have never created or deleted anything in AWS.
- The AWS fence provider is a proposal. Nothing of it is built.
- Neither shared-storage option for AWS has been tried with Apelora.

## Further reading

- [Disposable test cluster](TEST-CLUSTER.md) and [testing without hardware](../guides/testing-without-hardware.md).
- [Enterprise readiness review](../design/enterprise-readiness.md): roadmap items A9, A11, A12, B7 and B8.
- [Lab sizing](../design/capacity-lab-sizing.md), [global fabric](../architecture/GLOBAL-FABRIC.md).
- ADRs [0013](../adr/0013-fencing-before-restart.md), [0014](../adr/0014-bmc-power-off-fencing.md), [0017](../adr/0017-follow-the-newest-incus-release.md), [0018](../adr/0018-deploying-into-a-sector.md).
- AWS documentation: nested virtualization on EC2, EBS Multi-Attach, VPC peering, AWS Budgets.
- The two stages are tracked in issues [#82](https://github.com/Apelora/apelora-fabric/issues/82) (Stage 1) and [#83](https://github.com/Apelora/apelora-fabric/issues/83) (Stage 2).
- Issues [#11](https://github.com/Apelora/apelora-fabric/issues/11), [#12](https://github.com/Apelora/apelora-fabric/issues/12), [#15](https://github.com/Apelora/apelora-fabric/issues/15), [#16](https://github.com/Apelora/apelora-fabric/issues/16), [#17](https://github.com/Apelora/apelora-fabric/issues/17).
