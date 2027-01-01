# Install Incus on each server

This is the first of five pages that take you from bare Linux servers to an Incus cluster that Apelora Fabric can deploy to. Apelora runs your modules on Incus, the open-source system that runs containers and virtual machines on a cluster of servers. Apelora does not install or upgrade Incus for you: you do it once, with these pages, and then Apelora manages what runs on it.

## Who this is for

An administrator who can log in to Linux servers as root, edit files and run commands, and who has read [servers and network](servers-and-network.md). You do not need to know Incus or OVN beforehand. Every command on these pages can be copied once the variables in it are set.

## What you will have at the end

After the five pages:

- three or more servers running the same Incus release, joined in one **cluster**, with three of them holding the cluster database;
- a **storage pool** on every server, and optionally a shared pool on a SAN;
- **OVN** (Open Virtual Network) on every server, with its databases on three servers over TLS, and an **uplink** network that application networks attach to;
- a **restricted Incus project** for Apelora and two **client certificates** that Apelora uses to reach Incus.

Then [install Apelora Fabric](installing-apelora.md) on top.

## The path

| Step | Page | What it does | Time |
|---|---|---|---|
| 1 | **Install Incus on each server** (this page) | Operating system, hardware checks, server preparation, Incus packages | about 30 minutes per server |
| 2 | [Form the cluster](form-the-cluster.md) | The first member, join tokens, the other members, database roles | about 20 minutes |
| 3 | [Storage pools](incus-storage.md) | The local pool on each server; optionally a shared pool on a SAN | 10 minutes, or an hour with a SAN |
| 4 | [Application networks with OVN](ovn-networking.md) | OVN, its databases with TLS, Incus connected to them, the uplink | about an hour |
| 5 | [The project and identities for Apelora](apelora-project.md) | The restricted project, the deploy and admin certificates | 15 minutes |
| | [Upgrades and troubleshooting](incus-troubleshooting.md) | Upgrading Incus later, and the failures we have met | when you need it |

## Before you start

- The servers, network cards and address plan from [servers and network](servers-and-network.md): at least three servers, each with a static address on one management network.
- Root access to every server (console or SSH).
- A workstation with `openssl` for making certificates (any Linux or macOS machine).
- Internet access from the servers to `pkgs.zabbly.com` and to the Debian mirrors, or a local mirror of both.

## Values used on these pages

Each page starts with the variables it uses, set to the example values below. Replace them with yours. They are explained here, once.

| Variable | Example | What it is, and where the value comes from |
|---|---|---|
| `MEMBER` | `srv1` | This server's name in the cluster. Lowercase letters, digits and hyphens. Use its host name. |
| `SERVER_IP` | `10.0.10.11` | This server's static address on the management network, from your address plan. |
| `MGMT_IF` | `eno1` | The network interface that carries `SERVER_IP`. `ip -br link` lists the interfaces. |
| `MGMT_PREFIX` | `24` | The management network's prefix length (`10.0.10.0/24` has 24). |
| `MGMT_GATEWAY` | `10.0.10.1` | The management network's router. |
| `DNS_SERVER` | `10.0.10.53` | Your DNS resolver. `resolvectl status` shows the one a server uses now. |
| `SERVERS_NET` | `10.0.10.0/24` | The management network, used in firewall rules. |
| `APELORA_HOST` | `10.0.10.5` | The machine that will run Apelora's control plane and worker. |
| `POOL_DISK` | `/dev/disk/by-id/nvme-SAMSUNG_MZ7L3960_S6ABC123` | The empty disk for this server's storage pool. Step 3.5 shows how to find it. |
| `CHANNEL` | `stable` | The Incus package channel: `channel` in [`upstream.lock.yaml`](../../upstream.lock.yaml). |
| `FIRST_IP` | `10.0.10.11` | The address of the first cluster member ([form the cluster](form-the-cluster.md)). |
| `DB1`, `DB2`, `DB3` | `10.0.10.11`, `10.0.10.12`, `10.0.10.13` | The three servers that hold OVN's databases ([OVN](ovn-networking.md)). |
| `UPLINK` | `uplink` | The name of the Incus network that application routers attach to. |
| `UPLINK_PARENT` | `br-uplink` | On each server, the bridge or unused card that carries the uplink. |
| `UPLINK_GATEWAY` | `10.0.20.1/24` | The uplink network's router, with its prefix length. |
| `ROUTER_RANGE` | `10.0.20.100-10.0.20.149` | Free addresses inside the uplink subnet, one per application. |
| `SERVICE_RANGE` | `10.0.20.160/28` | More free addresses inside the uplink subnet, for service addresses. |
| `PROJECT` | `apelora` | The Incus project Apelora deploys into. |

The examples use private addresses: `10.0.10.0/24` for management, `10.0.20.0/24` for the uplink, and `10.0.20.160/28` inside it for service addresses. [Servers and network](servers-and-network.md#ip-addresses) explains how to choose each range.

## 1. Choose the operating system

Starting with empty computers, such as mini PCs? [Build a cluster on small desktop computers](small-desktop-cluster.md) says what to buy and how to install Debian on them.

**Use Debian 13 ("trixie").** It is what Apelora's lab runs, and the only system Apelora has been tested on as a cluster.

The lab: four servers (virtual machines standing in for physical servers), arm64 (aarch64), with these packages at the time of writing:

| Part | Version on the lab |
|---|---|
| Debian | 13 (trixie), kernel `6.12.115+deb13.1-cloud-arm64` |
| Incus | `1:7.7-debian13-202612061700` (Incus 7.7), from the package repository's `stable` channel |
| LXC and QEMU, as `incus info` reports them | LXC 7.0.0, QEMU 11.1.4 (they come with the Incus packages) |
| OVN and Open vSwitch | `ovn-host` and `ovn-central` 25.03.0-1, `openvswitch-switch` 3.5.0-1+b1 (Debian's own) |
| Storage tools | `btrfs-progs` 6.14-1, `lvm2` and `lvm2-lockd` 2.03.31-2, `sanlock` 3.9.5-1, `open-iscsi` 2.1.11-1+deb13u2 |
| Firewall and time | `nftables` 1.1.3-1, `systemd-timesyncd` 257.13 |

Apelora needs **Linux 6.12 or later** and **Incus 7 or later**. Preflight and the check for a joining server refuse anything older, and they warn on any Incus before 7.7, whose release fixed 30 published security advisories.

### Where Incus comes from

- **The Incus package repository** (`pkgs.zabbly.com`, run by the Incus maintainers) is how the lab installs Incus. At the time of writing it publishes packages for Debian 12 and 13 and for Ubuntu 22.04, 24.04 and 26.04, on amd64 and arm64. Its channels are `stable` (the newest release), `lts-7.0` and `lts-6.0` (long-term series) and `daily` (untested builds).
- **Your distribution's own package** is often older. Debian 13's own `incus` is 6.0.4, which Apelora refuses; `trixie-backports` offers 7.0.2, which works but gets the security warning. Use a distribution's package only if it is Incus 7.7 or later.
- **IncusOS** is a different way to run Incus: an operating system image made only for Incus. It is immutable (its system partitions are read-only and signed, and updates switch between two copies, so a bad update can be undone), it needs UEFI Secure Boot and a TPM 2.0 chip, it encrypts its disks with keys held in the TPM, and it has no shell: you manage it, and Incus on it, only through its API. You download an image (an ISO for a virtual CD drive, or a USB image written directly to a stick), with an installation "seed" that names the client certificate to trust, and boot the server from it. Its stated minimums are a recent x86-64 (`x86_64_v3`) or arm64 system, 4 GiB of memory for itself and 50 GiB of storage. It offers clustering, clustered LVM over iSCSI, Fibre Channel or NVMe over TCP, and an OVN service for the server's side of OVN.

  **Apelora has not been tried on IncusOS.** It is a reasonable choice if you want servers that are identical, locked down and updated as a unit, and your hardware has Secure Boot and a TPM. It is a poor fit, for now, if you need to follow these pages: steps that run commands on a server (the OVN databases, the shared-storage lock manager, the firewall, the enrolment script and the fence probe that reads sanlock over SSH) do not apply as written, because there is no shell. Treat it as an evaluation.

### Recommendation

| Operating system | How Incus is installed | Tested with Apelora | Notes |
|---|---|---|---|
| **Debian 13, arm64** | Package repository, `stable` channel | **Yes**: the four-server lab (virtual machines) | Recommended. Every step on these pages was run here unless it says otherwise. |
| Debian 13, amd64 | Package repository, `stable` channel | No | The same packages built for amd64; expected to behave the same, not tried. |
| Ubuntu 24.04 | Package repository, `stable` channel | Partly: Apelora's automated tests run against a one-server Incus on Ubuntu 24.04 (no cluster, no OVN) | Its original kernel (6.8) is below 6.12. Check `uname -r`; a newer kernel series may meet it. |
| Ubuntu 26.04 | Package repository, `stable` channel | No | Check `uname -r` is 6.12 or later. |
| Debian 12, Ubuntu 22.04 | Package repository | No | Kernels 6.1 and 5.15 are below 6.12: preflight fails. Do not use. |
| Other distributions | Their own packages | No | Only if they offer Incus 7.7 or later and Linux 6.12 or later. |
| IncusOS | Image from an ISO or USB stick, managed through its API | **No** | Needs Secure Boot and TPM 2.0. No shell, so several steps here do not apply. |

The rest of these pages assume Debian 13.

## 2. Check the hardware

Run these on each server after installing Debian 13.

1. **Processor and virtualisation.** Containers need nothing special. Virtual machines need hardware virtualisation, turned on in the firmware (Intel VT-x or AMD-V on x86-64).

   ```sh
   uname -m                              # x86_64 or aarch64
   grep -cE 'vmx|svm' /proc/cpuinfo      # x86-64 only: more than 0 when virtualisation is on
   ls -l /dev/kvm                        # both: the device exists
   ```

   Good: `/dev/kvm` is listed, for example `crw-rw---- 1 root kvm 10, 232 … /dev/kvm`. On arm64 the `grep` prints `0`; only `/dev/kvm` counts. If it is missing on x86-64, turn virtualisation on in the firmware setup and boot again.

2. **Kernel.**

   ```sh
   uname -r
   ```

   Good: 6.12 or later (Debian 13: `6.12.…`).

3. **Memory and disks.**

   ```sh
   free -h
   lsblk -o NAME,SIZE,TYPE,MODEL,SERIAL,MOUNTPOINTS
   ```

   You need one disk (or partition) for the storage pool that nothing else uses. [Servers and network](servers-and-network.md#the-servers) explains sizing.

4. **Network cards.**

   ```sh
   ip -br link
   ip -br addr
   ```

   Note the interface for management (`MGMT_IF`) and, if you have one, the card for the uplink.

## 3. Prepare each server

Do every step on every server, with that server's values.

```sh
MEMBER=srv1
SERVER_IP=10.0.10.11
MGMT_IF=eno1
MGMT_PREFIX=24
MGMT_GATEWAY=10.0.10.1
DNS_SERVER=10.0.10.53
SERVERS_NET=10.0.10.0/24
APELORA_HOST=10.0.10.5
```

### 3.1 Host name

```sh
hostnamectl set-hostname "$MEMBER"
hostnamectl --static
```

Good: it prints the name. Set it before Incus is installed. The certificate Incus creates names the host it was created on, and Apelora checks that name later.

### 3.2 A static address

Cluster members find each other by address, and an address that changes after a restart stops the cluster (see [troubleshooting](incus-troubleshooting.md#if-something-goes-wrong)). Give each server a static address.

Debian 13 cloud images, which the lab uses, configure the network with **netplan** and **systemd-networkd**. A server installed from the Debian installer uses `/etc/network/interfaces` instead: [change it to netplan](small-desktop-cluster.md#4-change-the-network-to-netplan) first, because the uplink steps need it. Check which one you have:

```sh
ls /etc/netplan/ /etc/network/interfaces 2>/dev/null
systemctl is-active systemd-networkd
```

With netplan (files in `/etc/netplan/`, `systemd-networkd` active), write the address in one file, mode 0600:

```sh
cat >/etc/netplan/60-apelora-static.yaml <<EOF
network:
  version: 2
  renderer: networkd
  ethernets:
    $MGMT_IF:
      dhcp4: false
      addresses: [$SERVER_IP/$MGMT_PREFIX]
      routes:
        - to: default
          via: $MGMT_GATEWAY
      nameservers:
        addresses: [$DNS_SERVER]
EOF
chmod 0600 /etc/netplan/60-apelora-static.yaml
netplan try        # applies it, and reverts after 120 seconds unless you press Enter
```

If the server came from a cloud image, also stop cloud-init from writing its own network file at boot, and move its file away. Read `/etc/netplan/50-cloud-init.yaml` first: if it also configures another card you still need, copy that card's lines into your own file before you move it.

```sh
echo 'network: {config: disabled}' >/etc/cloud/cloud.cfg.d/99-disable-network-config.cfg
mv /etc/netplan/50-cloud-init.yaml /root/50-cloud-init.yaml.orig
netplan apply
```

With `/etc/network/interfaces`, the same address is:

```text
auto eno1
iface eno1 inet static
    address 10.0.10.11/24
    gateway 10.0.10.1
    dns-nameservers 10.0.10.53
```

Then `systemctl restart networking`.

Check:

```sh
ip -br addr show "$MGMT_IF"
ip route show default
```

Good: `eno1 UP 10.0.10.11/24`, and `default via 10.0.10.1 dev eno1`. Then `ping -c 2` every other server's address.

If the server has **one card**, the uplink needs a bridge on it that carries this address: follow [a bridge on the single card](servers-and-network.md#a-bridge-on-the-single-card) instead of the file above. With a **second card** for the uplink, prepare it now too ([the uplink card](servers-and-network.md#the-uplink-card)).

### 3.3 Time

Clocks must agree: clock drift can make a member look offline, stop it joining, and make certificates look invalid. Debian 13 runs `systemd-timesyncd`, which is what the lab uses. To use your own time servers:

```sh
mkdir -p /etc/systemd/timesyncd.conf.d
printf '[Time]\nNTP=ntp1.example.internal ntp2.example.internal\n' >/etc/systemd/timesyncd.conf.d/local.conf
systemctl restart systemd-timesyncd
timedatectl
```

Good: `System clock synchronized: yes` and `NTP service: active`. If you prefer `chrony`, install it (`apt-get install -y chrony`); it replaces `systemd-timesyncd`, and `timedatectl` reports it the same way.

### 3.4 Firewall

The lab has **no host firewall** of its own: only the nftables tables Incus manages for its networks (`inet incus`, `ip nat`). If your servers need one, the rules below allow what Incus, OVN and Apelora use on the management interface and drop everything else that arrives there. They leave other interfaces (bridges, the uplink, instance traffic) alone, so they do not interfere with Incus's own rules. Add a rule for anything else you run (monitoring agents, backups).

If this server will also run Apelora (the control plane and its web server), browsers must reach it on ports 80 and 443. Add this line just before the final `drop`:

```text
    tcp dport { 80, 443 } accept                                 # only on the Apelora host: browsers
```

```sh
apt-get install -y nftables
cat >/etc/nftables.conf <<EOF
#!/usr/sbin/nft -f
table inet apelora_host
delete table inet apelora_host
table inet apelora_host {
  chain input {
    type filter hook input priority filter; policy accept;
    iifname != "$MGMT_IF" accept
    ct state established,related accept
    ct state invalid drop
    meta l4proto { icmp, ipv6-icmp } accept
    tcp dport 22 accept                                           # SSH; narrow it to your admin network
    ip saddr $SERVERS_NET tcp dport 8443 accept                   # Incus API and cluster
    ip saddr $APELORA_HOST tcp dport 8443 accept                  # Apelora to Incus
    ip saddr $SERVERS_NET udp dport 6081 accept                   # OVN tunnels (Geneve)
    ip saddr $SERVERS_NET tcp dport { 6641, 6642, 6643, 6644 } accept   # OVN databases and their cluster
    drop
  }
}
EOF
nft -c -f /etc/nftables.conf && systemctl enable --now nftables && nft list table inet apelora_host
```

Good: `nft -c` prints nothing, and the last command prints the table. Once Incus has networks, `nft list tables` shows `inet apelora_host` next to Incus's `inet incus` and `ip nat`, also after a restart. The file replaces Debian's default `/etc/nftables.conf` on purpose: the default starts with `flush ruleset`, which would also delete the rules Incus creates for its networks whenever the `nftables` service starts. Test from another server and from the Apelora host that `nc -zv $SERVER_IP 8443` connects once Incus runs. The full list of ports, including optional ones (iSCSI, the fence probe, metrics), is in [servers and network](servers-and-network.md#network-layouts).

### 3.5 The disk for the storage pool

Pick the disk by a name that does not change between boots:

```sh
ls -l /dev/disk/by-id/ | grep -v -- -part
lsblk -o NAME,SIZE,TYPE,MODEL,SERIAL,MOUNTPOINTS
```

Choose the entry whose model and serial match the empty disk, for example `/dev/disk/by-id/nvme-SAMSUNG_MZ7L3960_S6ABC123`.

A virtual disk often has no serial number. Then `/dev/disk/by-id/` does not list it, or does not exist at all (`ls: cannot access '/dev/disk/by-id/': No such file or directory`). Use the disk's slot name instead, which also stays the same between boots:

```sh
ls -l /dev/disk/by-path/ | grep -v -- -part
```

Choose the entry that points at the empty disk, for example `/dev/disk/by-path/virtio-pci-0000:00:07.0 -> ../../vdb`.

Check it is not mounted and holds nothing you need, then clear old signatures:

```sh
POOL_DISK=/dev/disk/by-id/nvme-SAMSUNG_MZ7L3960_S6ABC123
lsblk "$POOL_DISK"                   # no MOUNTPOINTS, no partitions you want
wipefs --all "$POOL_DISK"            # erases partition tables and file system signatures
```

**`wipefs` destroys what is on the disk.** Check the name twice. It lists each signature it erases, and prints nothing for a disk that was already empty. [Storage pools](incus-storage.md) explains which driver to use; the pool itself is created when the cluster is formed.

## 4. Install Incus

Do this on every server. It takes about two minutes.

1. Read the channel Apelora is tested with:

   ```sh
   curl -fsS https://raw.githubusercontent.com/Apelora/apelora-fabric/main/upstream.lock.yaml | grep -E '^ *(channel|pinned_tag|tested_release):'
   ```

   At the time of writing this prints `channel: stable`, `pinned_tag: v7.7.0` and `tested_release: "7.7"`.

2. Install the tools, fetch the repository's signing key and **check its fingerprint**. The command stops and deletes the key if the fingerprint is not the published one, `4EFC 5906 96CB 15B8 7C73 A3AD 82CC 8797 C838 DCFD`:

   ```sh
   CHANNEL=stable
   apt-get update && apt-get install -y curl gpg btrfs-progs
   install -d -m 0755 /etc/apt/keyrings
   curl -fsSL https://pkgs.zabbly.com/key.asc -o /etc/apt/keyrings/zabbly.asc
   got=$(gpg --show-keys --with-colons /etc/apt/keyrings/zabbly.asc | awk -F: '/^fpr/ {print $10; exit}')
   [ "$got" = 4EFC590696CB15B87C73A3AD82CC8797C838DCFD ] && echo "key OK" || { echo "unexpected key $got"; rm -f /etc/apt/keyrings/zabbly.asc; }
   ```

   Good: `key OK`. Anything else: stop, and do not continue with this key.

3. Add the repository and check which package it offers:

   ```sh
   cat >/etc/apt/sources.list.d/zabbly-incus-$CHANNEL.sources <<EOF
   Enabled: yes
   Types: deb
   URIs: https://pkgs.zabbly.com/incus/$CHANNEL
   Suites: $(. /etc/os-release && echo "$VERSION_CODENAME")
   Components: main
   Architectures: $(dpkg --print-architecture)
   Signed-By: /etc/apt/keyrings/zabbly.asc
   EOF
   apt-get update
   apt-cache policy incus incus-base incus-client
   ```

   Good: the version table for each package lists the same Incus 7.7 build from `pkgs.zabbly.com/incus/stable`. Check the full tables on every server. The `Candidate:` line can name a newer release even when 7.7 is available.

   **If 7.7 is missing on any server, stop.** Older packages can disappear from the channel. Check the [tested release](https://github.com/Apelora/apelora-fabric/blob/main/upstream.lock.yaml) before choosing another version.

   - Incus 7.8 can leave modules stopped during an evacuation. Maintenance requires [moving each module separately](../runbooks/member-maintenance.md#move-one-module-first).
   - With Incus 7.8 and Apelora `v0.1.0-alpha.22` or earlier, port checks can restart healthy replicas and modules can lose name resolution.

4. **Preview the install on each new server.** Set `VERSION` to the full version shared by all three packages in step 3. Include the leading `1:`. The example is for Debian 13.

   **Use these steps only on a fresh server.** Never downgrade a member of an existing cluster. An Incus upgrade can change the cluster database in a way that earlier releases cannot read.

   ```sh
   VERSION=1:7.7-debian13-202612061700
   apt-get -s install "incus=$VERSION" "incus-base=$VERSION" "incus-client=$VERSION"
   ```

   Good: the three `Inst` lines for the Incus packages show the selected version. If any server reports a missing version or a downgrade, stop before installing anything.

5. Install the selected packages as root in the same shell.

   ```sh
   apt-get install "incus=$VERSION" "incus-base=$VERSION" "incus-client=$VERSION"
   ```

   Good: the command finishes without errors. Check the installed version in the next step.

   If a new server is still running its first-boot setup, `apt-get` may stop with a lock error. Wait for it (`cloud-init status --wait` on a cloud image) and run the command again.

6. Check the version against the pin:

   ```sh
   incus version
   apt-cache policy incus | head -3
   ```

   Good: `Client version: 7.7` and `Server version: 7.7`, and the installed package comes from `pkgs.zabbly.com/incus/stable`. On a new server `incus version` also suggests running `incus admin init` and launching a first container: ignore that, the next page initialises Incus. The Fabric Console says when it is newer than the tested one.

7. Hold the packages, so that an unattended `apt upgrade` never upgrades one server alone:

   ```sh
   apt-mark hold incus incus-base incus-client
   apt-mark showhold
   ```

   Good: `incus set on hold.` for each package, then the three names. You upgrade all servers together, on purpose ([upgrades](incus-troubleshooting.md#upgrading-incus-later)). The lab's own packages are not held.

Incus is now installed but not configured. Do not run `incus admin init` yet: the next page does it with the right answers.

**The long-term series.** You may install from `lts-7.0` instead (set `CHANNEL=lts-7.0`): Apelora needs only the API extensions its preflight checks. That series was last tested with Apelora on 7.0.2. Later Apelora versions are tested on the pinned release only, and releases before 7.7 get the security warning. The reasoning is in [upstream Incus](../development/UPSTREAM-INCUS.md).

## Check that it works

On every server:

```sh
hostnamectl --static; ip -br addr show "$MGMT_IF"; timedatectl | grep synchronized
incus version
ls -l /dev/kvm
```

Good: the host name, the static address, `System clock synchronized: yes`, the same Incus version on every server, and `/dev/kvm`.

Next: [form the cluster](form-the-cluster.md).

## Before you rely on it

- The lab used Debian 13 arm64 virtual machines with one network card each. Selecting all three packages by exact version has been checked with an APT simulation only. The lab installed 7.7 when it was the default candidate. The static address with netplan, the host firewall rules, wiping a second disk and holding the packages were run as written on two fresh Debian 13 arm64 virtual machines that then formed a cluster, ran OVN and Apelora, and came back after a restart with their names, addresses and firewall intact. Not tried: amd64 servers, other distributions and IncusOS.
- Physical servers and physical network cards have not been tried. Plan a trial on your own servers before production.
