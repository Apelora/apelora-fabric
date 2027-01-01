# Servers and network

This page says what the servers need, how many network cards to give them, and which IP addresses Apelora Fabric and Incus use. Read it before you [install Incus](install-incus.md), the first of the five pages that build the cluster. To use mini PCs instead of rack servers, start with [build a cluster on small desktop computers](small-desktop-cluster.md).

## The short answers

- **One network card is enough to start**, for a lab or a small evaluation: everything shares it. For anything you depend on, use **two or more**. One carries management and cluster traffic; another carries the networks your applications use to reach the outside. Details in [network layouts](#network-layouts).
- **Use static IPv4 addresses**, private or public, on a network where every server reaches every other server within **10 ms**.
- **Plan two address ranges** besides the servers' own: a range the application networks' routers take on the uplink, and free addresses in it for service addresses. The networks inside applications are private, and Incus chooses them. See [IP addresses](#ip-addresses).

## The servers

| What | Needed | Notes |
|---|---|---|
| **Number** | Three or more | Three servers keep the cluster database's majority when one fails. Two work, with no tolerance for a failure. Incus recommends at most about 50 servers per cluster, with at most 10 ms between them. |
| **Operating system** | **Debian 13**, the system Apelora is tested on | Other choices, Ubuntu and IncusOS among them, and what has been tried: [choose the operating system](install-incus.md#1-choose-the-operating-system). The Incus daemon runs only on Linux. |
| **Kernel and tools** | Linux 6.12 or later, cgroup v2, QEMU (for virtual machines), LXC and nftables | The exact versions are `host_minimums` in `upstream.lock.yaml` (at the time of writing: kernel 6.12, QEMU 8.2, LXC 6.0, nftables 1.0). Debian 13 meets them; the Incus packages bring their own LXC and QEMU. Preflight and the enrolment script check the kernel and Incus versions. |
| **CPU** | x86-64 or ARM64, with hardware virtualisation if you run virtual machines | One cluster can hold both. An instance only ever runs on a server of its own architecture. Read [servers of two architectures](#servers-of-two-architectures) before you mix them. |
| **Memory and disk** | Enough for what you will run | Plan **2 GiB of memory** for the operating system, Incus and OVN on each server. Add the **whole memory limit** of each virtual machine, and what each container uses. As a floor, an idle Debian system container uses about **40 MiB of memory** and **15 MiB of disk**. With one or two requests per second and little data, NGINX uses about 5 MiB, Valkey 10 MiB, Prometheus 70 MiB and Uptime Kuma 130 MiB, and the file cache comes on top. Under full load NGINX still used 5 MiB and Valkey 20 MiB. Plan 200 MiB for a PostgreSQL that works. Real data needs more. Leave room for the modules that restart here when another server fails. These figures come from virtual machines, ARM64 and x86-64, not from physical servers: [how they were measured](../design/capacity-lab-sizing.md). The Studio's capacity check compares a design with what the servers report free; use it. |
| **Local storage** | One or more disks for an Incus storage pool | Root disks and volumes live in pools. Apelora asks Incus to create, grow, snapshot and delete volumes in the pools it is told to use. It does not manage storage drivers. See [storage](../architecture/STORAGE.md). |
| **Shared storage** (optional) | A storage area network (SAN) reached over iSCSI, Fibre Channel or NVMe over Fabrics, with a clustered LVM pool | Needed only if modules with data should restart on another server after their server fails. |
| **Clocks** | Synchronised on every server (NTP or chrony) | Clock drift can make a member look offline or fail to join. It also affects certificate validity and join-token expiry. |
| **Management controller** (optional) | A baseboard management controller (BMC) with Redfish | Lets Apelora switch off a failed server to fence it. |

Apelora itself (the control plane, the worker, PostgreSQL and the web server for the two screens) needs one more machine. In production it runs outside the Incus cluster it manages, on a server or virtual machine of its own ([ADR 0024](../adr/0024-enterprise-roadmap-decisions.md), decision 3). Running it on a cluster member is for evaluation installations only: losing that member would also take away the tool you need to deal with it. It is not in the data path: running instances keep running if it is down.

### Servers of two architectures

A cluster can have x86-64 servers and ARM64 servers. Incus calls the two architectures `x86_64` and `aarch64`. An instance is built for one of them, and it can run only on a server of that architecture, for as long as it exists. The table says what that means in practice.

| Situation | What happens | What to do |
|---|---|---|
| A module from an operating-system image, such as Debian or Ubuntu | Incus can place it on a server of either architecture. Two replicas can end up on different architectures. | Nothing. |
| A module from a container registry image (OCI), such as NGINX or Valkey | Incus places it only on servers of the same architecture as the server Apelora talks to (the address in use from `APELORA_INCUS_URL`). This is true even when the image is built for both. | List servers of the architecture that most of your modules should use first in `APELORA_INCUS_URL`, and only servers of that architecture, so that the architecture stays the same when Apelora moves to another server. Give that architecture enough servers and room for every OCI module and its replicas. |
| A module whose image supports one architecture only | Apelora refuses to create it unless the image is pinned by its fingerprint. The job fails with *the cluster also has members of other architectures and Incus could place the instance on one; pin the image by fingerprint to run it only on x86_64*. With a pin, Incus places it on a server of that architecture. Every module in the catalog supports both. | Pin the image by fingerprint. |
| An image pinned by its fingerprint | Each fingerprint is one build, for one architecture. Before it creates anything, Apelora asks Incus which architecture that build is for. If Incus does not have the image yet, Apelora reads it from the image server, through your mirror if you have one. If the request names other architectures, nothing is created. The API answers `409` with the code `image_architecture_mismatch`, and a job fails with *image … is built for x86_64, not for the declared aarch64; nothing was created*. If the request names no architecture, the instance goes to a server of the build's architecture. The Studio names none. | Name the architecture of the build you pinned, or name none. |
| Apelora cannot find out a pinned build's architecture | This happens when Incus does not have the image and the host that runs Apelora cannot reach the image server. Apelora writes a warning to its log and lets Incus place the instance. If the instance then runs on an architecture the request did not name, the job fails, and it deletes the instance it created. | Let the host that runs Apelora reach the image server or your mirror over HTTPS. |
| Moving an instance to a server of the other architecture | The Fabric Console shows **Cannot move: mix-x86 runs x86_64, the instance needs aarch64**, and nothing moves. | Move instances only between servers of the same architecture. |
| Evacuating a server | Each instance that has no other server of its architecture is listed as **Cannot evacuate: … cannot move: no other member runs aarch64**, and the evacuation does not start. | Keep at least two servers of each architecture you use, so that you can evacuate either of them. |
| Admitting the first server of a new architecture | The **Architecture** check warns: *x86_64 is new to this cluster: only images built for it can run there, and instances cannot move between it and the other members*. You can still admit it. | Admit it if you meant to mix architectures. |
| The capacity check | The Servers page shows each server's architecture, memory and threads. The Studio shows each server's memory and threads, and its architecture when the cluster has both. It counts, for each module, only the servers of an architecture the module runs on. If there is none, it says **does not fit** and names the architecture, for example *No server runs aarch64, which web needs.* An OCI module counts only the servers of the architecture Apelora connects to, and the panel says which one that is: *The server Apelora connects to runs x86_64, so OCI modules run only on x86_64 servers.* It also lists the free memory and threads of each architecture. The totals in the table still add up the servers of both. If Incus does not say which server answered, the Studio says that whether the OCI modules fit is uncertain, and the chip shows **unknown**. | If the chip shows **unknown** for this reason, count only the servers of the architecture of the server in `APELORA_INCUS_URL`. |
| Installing Apelora | Releases have archives for `x86_64` and `aarch64`. | Take the archives for the processor of the host that runs Apelora (`uname -m`). |

Do not move an instance with the `incus move` command between architectures. Incus refuses to move a running virtual machine (*Requested architecture isn't supported by this host*). It does move a stopped container, and that container then cannot start on its new server.

## Network layouts

Incus, OVN (Open Virtual Network) and Apelora use several kinds of traffic. You decide whether they share one network card or each have their own. The table says what each carries and where it should be reachable from.

| Traffic | Protocol and port | Between | Where it should live |
|---|---|---|---|
| Incus API and cluster | TCP 8443, mutual TLS | the servers; the control plane and the worker to a server | A private management network |
| Cluster database and heartbeats | the same, TCP 8443 | the servers | The same network, at most 10 ms apart |
| Tunnels between application networks (OVN) | UDP 6081 (Geneve), not encrypted | the servers | A **private** network: nothing authenticates it on the wire |
| OVN databases | TCP 6641 (northbound) and 6642 (southbound), TLS | the servers; Incus to the northbound database | A private network, with TLS on the database connections |
| Application traffic to and from the outside | whatever your applications serve | the uplink and the outside | The **uplink network**: the one that is routed to your users |
| Volume copies and backups | through Incus (TCP 8443) | the servers | The management network |
| Shared storage (optional) | iSCSI TCP 3260, or Fibre Channel | each server and the SAN | A storage network of its own, if you have the cards |
| Fence probe (optional) | SSH, TCP 22 | the worker to each server | The management network |
| Apelora's database | PostgreSQL, TCP 5432 | the control plane and the worker | The management network |
| The two screens and the API | HTTPS, TCP 443 | people's browsers | Wherever your people are, behind your own TLS |
| Metrics (optional) | HTTPS to the API; the worker on `127.0.0.1:9471`; Incus metrics on `core.metrics_address` | your collector | A management network |

Open these ports between the servers, and from the machine that runs Apelora to the servers' port 8443, and nowhere else. Browsers never reach Incus, OVN, PostgreSQL or the SAN. [Connections and scale](../architecture/CONNECTIONS-AND-SCALE.md) has the full list, with how each connection is authenticated.

### One network card

Everything above shares the card. This is enough to try Apelora on real hardware.

- **The cost:** a busy application can slow the cluster's own heartbeats, and the tunnels and the uplink share a network.
- **The uplink:** it must be a network Incus can attach OVN routers to. Incus requires the uplink's parent to be an unmanaged bridge or a card nothing else uses. With a single card, that means a **bridge** on that card, and the bridge carries the server's own address. [A bridge on the single card](#a-bridge-on-the-single-card) shows how.
- **The uplink network is the servers' own network.** Application routers take addresses in the servers' subnet, so keep a free range in it for them.

### Two network cards

The layout we recommend for a first real installation:

1. **Card one:** management and cluster: the servers' addresses, Incus's API and database, OVN's databases and tunnels, backups, the fence probe.
2. **Card two:** the uplink. It has no address. Give it to Incus as the uplink's parent itself, or put a bridge on it and give Incus the bridge ([the uplink card](#the-uplink-card)).

### Three or more

Add a network of its own for **shared storage** (iSCSI or NVMe over Fabrics). If you want, also separate the **tunnels** from management.

Bonding, VLANs and jumbo frames are yours to set up on the servers before Incus sees them. Apelora does not manage the physical network; preflight only checks the uplink ranges it needs.

## IP addresses

| What | Which addresses | Notes |
|---|---|---|
| **The servers' own** | One **static** IPv4 address each, on one network, public or private (RFC 1918) | Use a specific address or a name that resolves: a cluster does not accept the wildcard address as its own. The same network carries the cluster, so keep the servers within 10 ms of each other. |
| **Cluster address** | The same address, or a separate one if you give the cluster its own network (`cluster.https_address`) | Members reach each other on it. |
| **Uplink: DHCP and gateway** | The uplink network's own subnet and gateway | Whatever your network already gives the servers' neighbours. |
| **Uplink: addresses for application routers** | A range inside the uplink's subnet, not used by anything else (`ipv4.ovn.ranges`) | Each application network has an OVN router that takes one address from this range. Plan one per application. |
| **Service addresses** | Free **IPv4** addresses **inside the uplink's subnet**, for example a /28 (`ipv4.routes`; `APELORA_SERVICE_ADDRESSES`), or an **IPv6** range `/112`–`/126` (`ipv6.routes`) | A module that others connect to gets one address from this range, on an OVN load balancer. Consumers use that address while replicas come and go. Each module gets one address, in one family. An IPv6 `/64` cannot be enumerated, so the range must be `/112` or longer; IPv6 has no broadcast, so the last address is usable. IPv4 addresses inside the uplink's subnet open without a route. For a range elsewhere, and for IPv6, your network must route each published address to its application's router ([how](ovn-networking.md#8-the-uplink-network)). A design that includes the resolver module also answers the service names; without it, OVN's DNS answers instance names only. The address in the environment stays the contract. Use addresses that are yours. |
| **Application networks** | Private addresses that Incus picks for each application's own network: an IPv4 subnet, and an IPv6 subnet of its own even when the uplink has no IPv6 | They are not routed outside, and you do not plan them. Connections are enforced over both IPv4 and IPv6. |
| **Instance addresses** | Private, from the application network, IPv4 and IPv6 | Modules receive their providers' service addresses and names as settings (`APELORA_SERVICE_*`, `APELORA_SERVICE_NAME_*`). OVN's DNS answers instance names. The resolver module, when the design includes it, answers the service names and forwards the rest. |

### An example plan

The Incus pages use this plan in their examples. Replace it with yours.

| Range | Example | Used for |
|---|---|---|
| Management network | `10.0.10.0/24`, router `10.0.10.1` | The servers (`10.0.10.11`, `.12`, `.13`, …), the Apelora host (`10.0.10.5`), DNS (`10.0.10.53`) |
| Uplink network | `10.0.20.0/24`, router `10.0.20.1` | The second card of each server, through a bridge |
| Addresses for application routers | `10.0.20.100-10.0.20.149` | Inside the uplink subnet, outside its DHCP range: one per application |
| Service addresses | `10.0.20.160/28` | Inside the uplink subnet, outside its DHCP range and the router range: 14 usable addresses, one per module that others connect to. Machines on the uplink network open them directly, and others through the router `10.0.20.1` |

**Public or private?** Both work for the servers. People and other systems connect to the addresses of the service range, so those follow your own rules: private addresses behind your firewall, or public addresses that you route to the uplink. Apelora does not do network address translation for you.

**Without the uplink**, Apelora still deploys, but it cannot enforce the connections you draw: instances then share the project's network, and the deploy dialog says so. Set `APELORA_NETWORK_UPLINK` and the service range to turn enforcement on.

**Changing the uplink or the service range later** affects new applications. An application that is deployed already keeps its network and its addresses. In an environment whose Incus project Apelora created, the next deployment allows the new uplink and range beside the old ones; this needs the administrator identity. In a project that you made yourself, allow them on a member before anyone deploys:

```sh
incus project get PROJECT restricted.networks.uplinks
incus project get PROJECT restricted.networks.subnets
incus project set PROJECT restricted.networks.uplinks=OLD_UPLINK,NEW_UPLINK
incus project set PROJECT restricted.networks.subnets=OLD_UPLINK:OLD_RANGE,NEW_UPLINK:NEW_RANGE
```

The first two commands show what is allowed now. Keep those entries in the new lists. Until it is done, the deploy review says *this cannot be deployed*, and nothing is changed.

## Make the uplink

The uplink is an Incus network of type `physical`. On each server it has a **parent**: the bridge or the card that is plugged into the uplink network. This section prepares the parent for your layout, creates the uplink, and checks it with an application network and a service address across two servers.

When to do each part:

- **The bridge on a single card**, or **the uplink card**: while you prepare each server ([install Incus, step 3.2](install-incus.md#32-a-static-address)), before Incus is installed. Doing it later also works: the server keeps its address, so the cluster is not disturbed.
- **Create the uplink** and **check the uplink**: after OVN is connected, in place of the commands in [OVN, step 8](ovn-networking.md#8-the-uplink-network).

### Before you start

- A root shell on each server. Use its console if you can: a screen and keyboard, or the remote console of its management controller. Over SSH, the steps below arm a rollback first.
- A server that configures its network with **netplan** and **systemd-networkd**: `ls /etc/netplan/` lists a file, and `systemctl is-active systemd-networkd` prints `active`. Debian 13 cloud images and Ubuntu do. A server from Debian's installer uses `/etc/network/interfaces`: [change it to netplan](small-desktop-cluster.md#4-change-the-network-to-netplan), or see [Details](#details).
- The values of [install Incus](install-incus.md#values-used-on-these-pages).

### A bridge on the single card

With one card, the card joins a bridge named `br0`, and the bridge carries the server's address, route and DNS. The card keeps no address of its own. Do this on each server, one server at a time.

1. **Set the values for this server.** Use your own.

   ```sh
   MGMT_IF=eno1
   SERVER_IP=10.0.10.11
   MGMT_PREFIX=24
   MGMT_GATEWAY=10.0.10.1
   DNS_SERVER=10.0.10.53
   ```

2. **Stop cloud-init from writing the network at boot**, if the server came from a cloud image:

   ```sh
   echo 'network: {config: disabled}' >/etc/cloud/cloud.cfg.d/99-disable-network-config.cfg
   ```

3. **Keep a copy of the current network files.**

   ```sh
   mkdir -p /root/netplan.before
   cp -a /etc/netplan/. /root/netplan.before/
   ```

4. **Arm the rollback.** If you lose the server in the next steps, this puts the copy back after five minutes:

   ```sh
   systemd-run --unit=netplan-rollback --on-active=300 /bin/sh -c \
     'ip link del br0; rm -f /etc/netplan/*.yaml; cp -a /root/netplan.before/. /etc/netplan/; netplan apply'
   ```

   You should see `Running timer as unit: netplan-rollback.timer`.

5. **Replace the network files with one that puts the address on the bridge.** Warning: the first line deletes the current files. Their copy is in `/root/netplan.before`.

   ```sh
   rm -f /etc/netplan/*.yaml
   cat >/etc/netplan/60-apelora-bridge.yaml <<EOF
   network:
     version: 2
     renderer: networkd
     ethernets:
       $MGMT_IF:
         dhcp4: false
         dhcp6: false
     bridges:
       br0:
         interfaces: [$MGMT_IF]
         addresses: [$SERVER_IP/$MGMT_PREFIX]
         routes:
           - to: default
             via: $MGMT_GATEWAY
         nameservers:
           addresses: [$DNS_SERVER]
         dhcp4: false
         dhcp6: false
   EOF
   chmod 0600 /etc/netplan/60-apelora-bridge.yaml
   ```

   Do not give the bridge the card's MAC address (`macaddress`) if the card is matched by its MAC address (`match: macaddress`): netplan then finds two interfaces with that address and refuses.

6. **Apply it:** `netplan apply`. Over SSH, the session can stop for a few seconds while the card joins the bridge. If it does not come back within a minute, connect again. If you cannot connect, wait five minutes for the rollback, then check the values.
7. **Check the bridge.**

   ```sh
   ip -br addr show br0
   bridge link
   ip route show default
   ping -c 2 "$MGMT_GATEWAY"
   ```

   Good: `br0 UP 10.0.10.11/24`, `eno1 … master br0 state forwarding`, `default via 10.0.10.1 dev br0`, and the pings answer. `ip -br addr show "$MGMT_IF"` shows no address. Also ping every other server.
8. **Cancel the rollback:** `systemctl stop netplan-rollback.timer`.
9. **Restart the server once**, then run step 7 again. The bridge comes back with the address.

From now on the server's address is on `br0`, not on the card. Where a later page uses `MGMT_IF`, for example in the firewall rules, use `br0`.

The uplink values for this layout come from the servers' own network:

```sh
UPLINK=uplink
UPLINK_PARENT=br0
UPLINK_GATEWAY=10.0.10.1/24            # the servers' router, with its prefix length
ROUTER_RANGE=10.0.10.100-10.0.10.149   # free addresses in the servers' subnet, outside any DHCP range
SERVICE_RANGE=10.0.10.160/28           # more free addresses in the same subnet
UPLINK_DNS=10.0.10.53
```

### The uplink card

With two cards, card one carries the server's address as in [install Incus, step 3.2](install-incus.md#32-a-static-address), and card two carries only the uplink. Card two has no address. Choose its parent:

| Parent | Choose it when | What Incus does with it |
|---|---|---|
| **The card itself** | Nothing else on the server uses card two | When the first application network is created, Incus moves the card into an Open vSwitch bridge of its own (`incusovn` and a number). The server cannot use the card for anything else. |
| **A bridge on the card** (`br-uplink`) | You want to plug something else into the uplink network on the server too | Incus connects its own Open vSwitch bridge to `br-uplink`. The card stays in `br-uplink`. |
| **A bridge on a tagged VLAN of the card** (`br-uplink`) | The switch port of card two is a trunk and the uplink network is one of its VLANs | The same as with a bridge on the card. The server adds and removes the VLAN's tag. |

All three use the same uplink settings. Only `UPLINK_PARENT` differs. Card one is not touched, so SSH stays up. On each server:

1. **Find card two.** `ip -br link` lists the cards. Card two is the one with no address, cabled to the uplink network.

   ```sh
   UPLINK_IF=eno2
   ```

2. **Bring card two up without an address.** For **the card itself** as the parent:

   ```sh
   cat >/etc/netplan/61-apelora-uplink.yaml <<EOF
   network:
     version: 2
     renderer: networkd
     ethernets:
       $UPLINK_IF:
         dhcp4: false
         dhcp6: false
         link-local: []
   EOF
   UPLINK_PARENT=$UPLINK_IF
   ```

   For **a bridge on the card** as the parent:

   ```sh
   cat >/etc/netplan/61-apelora-uplink.yaml <<EOF
   network:
     version: 2
     renderer: networkd
     ethernets:
       $UPLINK_IF:
         dhcp4: false
         dhcp6: false
         link-local: []
     bridges:
       br-uplink:
         interfaces: [$UPLINK_IF]
         dhcp4: false
         dhcp6: false
         link-local: []
   EOF
   UPLINK_PARENT=br-uplink
   ```

   For **a bridge on a tagged VLAN of the card** as the parent, with the VLAN's number on your switch:

   ```sh
   UPLINK_VLAN=20
   cat >/etc/netplan/61-apelora-uplink.yaml <<EOF
   network:
     version: 2
     renderer: networkd
     ethernets:
       $UPLINK_IF:
         dhcp4: false
         dhcp6: false
         link-local: []
     vlans:
       uplink$UPLINK_VLAN:
         id: $UPLINK_VLAN
         link: $UPLINK_IF
         dhcp4: false
         dhcp6: false
         link-local: []
     bridges:
       br-uplink:
         interfaces: [uplink$UPLINK_VLAN]
         dhcp4: false
         dhcp6: false
         link-local: []
   EOF
   UPLINK_PARENT=br-uplink
   ```

   The switch port must carry this VLAN tagged, on every server. The uplink's gateway must be on the same VLAN.

3. **Apply it.**

   ```sh
   chmod 0600 /etc/netplan/61-apelora-uplink.yaml
   netplan apply
   ip -br addr show "$UPLINK_PARENT"
   ```

   Good: the parent is `UP` and has no address. With the bridge, `bridge link` shows `eno2 … master br-uplink state forwarding`. With the VLAN it shows `uplink20@eno2 … master br-uplink state forwarding`.

The uplink values for this layout come from the uplink network: `UPLINK_GATEWAY=10.0.20.1/24`, `ROUTER_RANGE=10.0.20.100-10.0.20.149`, `SERVICE_RANGE=10.0.20.160/28` and `UPLINK_DNS=10.0.10.53`, as in [the example plan](#an-example-plan).

### Create the uplink

On any one member, with the values of your layout set:

1. **Give the uplink its parent on every member.**

   ```sh
   for m in $(incus cluster list -f csv -c n); do
     incus network create "$UPLINK" --type=physical parent="$UPLINK_PARENT" --target="$m"
   done
   ```

   Each line prints `Network uplink pending on member srv1`. If card two has another name on some servers, run the `incus network create` line once per server, with that server's card name and `--target`.
2. **Create it for the cluster.**

   ```sh
   incus network create "$UPLINK" --type=physical \
     ipv4.gateway="$UPLINK_GATEWAY" \
     ipv4.ovn.ranges="$ROUTER_RANGE" \
     ipv4.routes="$SERVICE_RANGE" \
     dns.nameservers="$UPLINK_DNS"
   incus network list -c ntmsu
   ```

   Good: `Network uplink created`, then `uplink`, type `physical`, state `CREATED`.
3. **Then the project.** [The project for Apelora](apelora-project.md) limits it to this uplink and this service range (`restricted.networks.uplinks`, `restricted.networks.subnets`). Create the uplink first: Incus refuses a project setting that names an uplink that does not exist yet.

### Check the uplink

This makes a throwaway application network, two web servers on different members behind a service address, and a client. Then it reaches the service address from inside, and from the uplink network. Run it on any member, in the `default` project.

1. **Set the values.** `SRV_A` and `SRV_B` are two members. `CHECK_ADDRESS` is the first address of `SERVICE_RANGE`.

   ```sh
   SRV_A=srv1
   SRV_B=srv2
   CHECK_ADDRESS=10.0.20.161
   ```

2. **Create the network and three containers.**

   ```sh
   incus network create uplink-check --type=ovn network="$UPLINK"
   incus launch images:debian/13 uplink-check-1 --network uplink-check --profile default --target "$SRV_A"
   incus launch images:debian/13 uplink-check-2 --network uplink-check --profile default --target "$SRV_B"
   incus launch images:debian/13 uplink-check-3 --network uplink-check --profile default --target "$SRV_A"
   incus list uplink-check -c ns4L
   ```

   Good: three containers `RUNNING`, each with an address from the network, two on `SRV_A` and one on `SRV_B`.
3. **Install a web server on the first two and a client on the third.** The packages come through the uplink, so this also checks the way out.

   ```sh
   for c in uplink-check-1 uplink-check-2; do
     incus exec "$c" -- sh -c 'apt-get update -q && apt-get install -yq nginx >/dev/null && hostname >/var/www/html/index.html'
   done
   incus exec uplink-check-3 -- sh -c 'apt-get update -q && apt-get install -yq curl >/dev/null'
   ```

4. **Put the service address in front of the two web servers**, with a health check:

   ```sh
   ip1=$(incus list uplink-check-1 -f csv -c 4 | cut -d' ' -f1)
   ip2=$(incus list uplink-check-2 -f csv -c 4 | cut -d' ' -f1)
   incus network load-balancer create uplink-check "$CHECK_ADDRESS"
   incus network load-balancer backend add uplink-check "$CHECK_ADDRESS" web1 "$ip1" 80
   incus network load-balancer backend add uplink-check "$CHECK_ADDRESS" web2 "$ip2" 80
   incus network load-balancer port add uplink-check "$CHECK_ADDRESS" tcp 80 web1,web2
   incus network load-balancer set uplink-check "$CHECK_ADDRESS" healthcheck=true
   incus network load-balancer info uplink-check "$CHECK_ADDRESS"
   ```

   Good, within about 30 seconds: both backends `tcp/80: online`.
5. **Reach the service address from inside.**

   ```sh
   incus exec uplink-check-3 -- sh -c "for i in \$(seq 1 20); do curl -s http://$CHECK_ADDRESS/; done | sort | uniq -c"
   ```

   Good: both names, for example `10 uplink-check-1` and `10 uplink-check-2`. One of them answers from the other member.
6. **Reach it from the uplink network.** With one card, every server is on that network. With two cards, use another machine on it, such as its router.

   ```sh
   curl -s "http://$CHECK_ADDRESS/"
   ```

   Good: a container's name. With one card, run it on every server: the answer comes whichever server holds the router.

   When the service range is **not** inside the uplink's subnet, send the address to the network's router first, and remove the route afterwards:

   ```sh
   ROUTER=$(incus network get uplink-check volatile.network.ipv4.address)   # on a member
   ip route add "$CHECK_ADDRESS/32" via "$ROUTER"
   curl -s "http://$CHECK_ADDRESS/"
   ip route del "$CHECK_ADDRESS/32" via "$ROUTER"
   ```
7. **Delete the check.**

   ```sh
   incus delete --force uplink-check-1 uplink-check-2 uplink-check-3
   incus network load-balancer delete uplink-check "$CHECK_ADDRESS"
   incus network delete uplink-check
   ```

### If something goes wrong

| What you see | Why | What to do |
|---|---|---|
| The server does not answer after `netplan apply` | A value in the file is wrong, or another file still gives the card an address | Wait five minutes: the rollback restores the old files. Then check the values and that `/etc/netplan` holds only the new file. |
| `Cannot find unique matching interface for eno1` | The bridge has the card's MAC address, and the card is matched by its MAC address | Remove `macaddress` from the bridge. |
| After a restart, the card has its old address again | cloud-init wrote its own network file at boot | Do step 2 of [a bridge on the single card](#a-bridge-on-the-single-card), and remove `/etc/netplan/50-cloud-init.yaml`. |
| `Invalid uplink network "uplink": Network not found` when setting the project | The uplink does not exist yet | Create the uplink first, then set the project. |
| A backend stays `tcp/80: unknown` | The health check was turned on when the load balancer was created, before its backends were added (seen once on the lab) | Turn it off and on: `healthcheck=false`, then `healthcheck=true`. For its own service addresses, Apelora does this itself when a backend stays `unknown` for 15 seconds. |
| The service address does not answer from the uplink network | It is not inside the uplink's subnet, and nothing routes it to the application network's router. Or another machine uses the same address | Add the route of step 6 on that machine, or on the uplink network's router. Keep the service range out of your DHCP server's range. |

### Details

**The uplink settings**, the same for every layout:

| Setting | Where | Value |
|---|---|---|
| `type` | the network | `physical` |
| `parent` | each member (`--target`) | `br0` with one card. `eno2` or `br-uplink` with two cards. |
| `ipv4.gateway` | the cluster | The uplink network's router, with its prefix length |
| `ipv4.ovn.ranges` | the cluster | Free addresses in the uplink's subnet, one per application router |
| `ipv4.routes` | the cluster | The service range |
| `dns.nameservers` | the cluster | The resolver the application networks use |
| `restricted.networks.uplinks`, `restricted.networks.subnets` | the project | The uplink, and `uplink:<service range>` |

**The bridge's MAC address.** systemd-networkd gives a bridge a MAC address of its own, which stays the same across restarts. It is not the card's. If a DHCP reservation or a switch's port security is tied to the card's MAC address, update it.

**With `/etc/network/interfaces`** (not tried with Apelora), the bridge on a single card needs the `bridge-utils` package and looks like this. Use the console: `systemctl restart networking` has no rollback.

```text
auto eno1
iface eno1 inet manual

auto br0
iface br0 inet static
    bridge_ports eno1
    bridge_stp off
    address 10.0.10.11/24
    gateway 10.0.10.1
    dns-nameservers 10.0.10.53
```

## Checklist

- [ ] Three or more servers, a kernel that meets the host minimums, clocks synchronised.
- [ ] A static address on each, on a network with at most 10 ms between them.
- [ ] A card or VLAN for management, and (recommended) one for the uplink.
- [ ] A subnet and gateway for the uplink, a free range inside it for application routers, and a routed range for service addresses.
- [ ] The ports above open between the servers.
- [ ] A disk for each server's storage pool, and optionally a SAN.

Next: [install Incus on each server](install-incus.md).

## Before you rely on it

- Apelora's own lab is virtual machines with one network card each, a private network between them, and a network bridge that Incus manages as the uplink. Physical servers have not been tried. Plan a trial on your own servers before production.
- **One card, with the server's address on a bridge as the uplink's parent:** tried on two lab virtual machines whose single virtual card sits on a shared virtual switch with a router (Debian 13, Incus 7.7, OVN 25.03 with one database and no TLS). An application network spanned both servers, its containers reached the internet through the uplink, a service address with a health check answered from both web servers, and it answered from the uplink network on both servers, whichever server held the router. The bridge and the cluster came back after both servers restarted, and the rollback put the old address back after a wrong one.
- **Two cards, with card two or a bridge on it as the uplink's parent:** both worked the same way on the same two virtual machines with a second virtual card on a second switch. This layout has not been tried on physical servers, so it stays a recommendation.
- **Two cards, with a bridge on a tagged VLAN of card two as the uplink's parent:** worked the same way on the same two virtual machines (Incus 7.7), with the router on one server and the uplink's gateway behind the other. The frames between the servers carried the VLAN's tag. The switch was a virtual one: try your own switch's trunk ports.
- These checks used Incus commands that create the objects Apelora creates (an application network on the uplink and a load balancer from the service range, in a project restricted to both). Deploying through Apelora on these layouts, a separate storage network, a one-card server on a VLAN, bonds, jumbo frames, an IPv6 uplink, the three-database OVN cluster with TLS, and `/etc/network/interfaces` have not been tried with them.
- **Service addresses inside the uplink's subnet:** tried through Apelora on the four lab virtual machines, with a physical uplink on a network they share. The published address opened from every server without a route, and an address that is not published did not. Physical switches have not been tried.
- IPv6 addresses and DNS names for the servers themselves have not been tried. IPv6 inside application networks and for service addresses works.
- **Servers of two architectures:** tried on lab virtual machines, one ARM64 and one x86-64 whose processor was emulated, in one Incus 7.7 cluster. Everything in [servers of two architectures](#servers-of-two-architectures) was seen there: placement, the refused moves and evacuation, the admission warning, the capacity figures, and the release archives of both architectures running the control plane and the worker on their own server. A pin named for the other architecture was refused with nothing created, for a build Incus had and for one only the image server knew; the x86-64 server was switched off for that test. Deleting an instance a refused job had created has been tried in automated tests only. Emulation made the x86-64 server slow, and Incus once reported it not Online for a few seconds while it unpacked an image; Apelora waited and created the instance. Two servers are not a production cluster. Physical servers of both architectures, more than one server of each, and virtual machines on the x86-64 server have not been tried.
- Shared storage has been tried with an iSCSI target only. Fencing through a BMC has been tried against test servers only, not real hardware.
