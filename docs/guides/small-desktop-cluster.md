# Build a cluster on small desktop computers

This page is for someone who wants to run Apelora Fabric on real hardware without buying rack servers. It takes you from buying small desktop computers (mini PCs) to three servers with Debian 13 and a network that the next pages can use.

## Before you start

- The computers and the switch from [what to buy](#what-to-buy).
- A USB stick of 2 GB or more. Everything on it is erased.
- A screen and a keyboard. You need them for the installation, and when a network setting is wrong.
- A workstation (macOS or Linux) to prepare the USB stick.
- Access to the settings of your network's router.

## What to buy

**Buy four computers of the same model.** Three are the servers of the Incus cluster. The fourth is the Apelora host: it runs the control plane, the worker, PostgreSQL and the two screens.

| Computers | What you get |
|---|---|
| **4** | The recommended layout. The cluster keeps working when one of its three servers fails, and the tool you repair it with is not on that server. |
| 3 | For an evaluation: Apelora runs on one of the cluster's servers. If that server fails, you also lose Apelora until it is back. |
| 5 | Four cluster servers and the Apelora host. Three servers are left when you take one down for maintenance. |

| Part | Each cluster server | The Apelora host |
|---|---|---|
| Processor | x86-64, 4 cores or more, with Intel VT-x or AMD-V | x86-64, 2 cores or more |
| Memory | 16 GB. Take 32 GB for virtual machines. | 4 GB or more |
| Disk | An SSD of 500 GB or more. A second SSD for the storage pool is better. | 20 GB or more |
| Network | **Two built-in wired ports.** One works too, with a different layout. | One wired port |

These sizes are a starting point, not a measurement on such computers. [Servers and network](servers-and-network.md#the-servers) says what the modules use.

Also buy a network switch with a port for every cable: eight for four computers with two ports on each cluster server and one for the router. Do not use Wi-Fi: an application network cannot use a wireless card as its uplink.

**What small computers do not have:**

- **A management controller (BMC).** Apelora cannot switch such a computer off by itself. When one fails, you press its power button.
- **Shared storage.** A module that keeps data stays on its server and waits for it. To restart such modules on another server, you need [a shared pool](incus-storage.md#3-a-shared-pool-on-a-san-optional) on separate storage.

## 1. Plan the addresses

This plan fits a home or office network with one router and no VLANs. Every computer and the uplink share one network. Replace `192.168.1` with your own.

| Variable on the next pages | Value | Used for |
|---|---|---|
| `SERVER_IP` | `192.168.1.11`, `.12`, `.13` | The cluster's servers `srv1`, `srv2`, `srv3` |
| `APELORA_HOST` | `192.168.1.5` | The Apelora host |
| `MGMT_GATEWAY`, `DNS_SERVER` | `192.168.1.1` | Your router |
| `SERVERS_NET` | `192.168.1.0/24` | The network, for the firewall rules |
| `UPLINK_GATEWAY` | `192.168.1.1/24` | Your router, with the prefix length |
| `ROUTER_RANGE` | `192.168.1.100-192.168.1.119` | One address per application |
| `SERVICE_RANGE` | `192.168.1.128/28` | Addresses that people open, `.129` to `.142` |

**Keep your router from giving these addresses away.** In its settings, limit the DHCP range to addresses outside the plan, for example `192.168.1.150` to `192.168.1.250`. Otherwise two machines can get the same address.

**Cables:** connect every port to the same switch, and the switch to the router. On a cluster server with two ports, the first port carries the server's address. The second carries only the uplink and gets no address.

## 2. Set the firmware

On each computer, open the firmware setup (BIOS or UEFI). The key is often F2, F10 or Del while it starts. Names differ between makers.

1. **Turn on virtualisation:** *Intel Virtualization Technology (VT-x)*, or *SVM Mode* on AMD. Virtual machines need it.
2. **Let it start by itself after a power cut:** *Restore on AC Power Loss* or *After Power Failure*, set to on. Without it, somebody must press the button of every computer.
3. **Allow starting from USB,** and keep UEFI mode on.

## 3. Install Debian 13

1. **Download the installer** on your workstation: the *netinst* image for **amd64** of Debian 13, from <https://www.debian.org/distrib/netinst>. Check it against the `SHA256SUMS` file next to it: `sha256sum` on Linux, `shasum -a 256` on macOS.

2. **Find the USB stick's name:** `lsblk` on Linux, `diskutil list` on macOS. Compare the size.

3. **Write the image to the stick.** **This erases the disk you name.** Check the name twice.

   On Linux:

   ```sh
   IMAGE=debian-13-amd64-netinst.iso    # the file you downloaded
   STICK=/dev/sdX                       # the whole stick, not a partition such as /dev/sdX1
   sudo dd if="$IMAGE" of="$STICK" bs=4M status=progress conv=fsync
   ```

   On macOS:

   ```sh
   IMAGE=debian-13-amd64-netinst.iso    # the file you downloaded
   STICK=diskN                          # from diskutil list, for example disk4
   diskutil unmountDisk "/dev/$STICK"
   sudo dd if="$IMAGE" of="/dev/r$STICK" bs=4m
   ```

4. **Start the computer from the stick** and choose **Install**. Connect only the first network port for now, so that the installer picks that one.

5. **Give it its name:** `srv1`, `srv2` and `srv3` for the cluster, `apelora` for the Apelora host.

6. **Divide the disk.** The storage pool needs a disk or a partition that nothing else uses.
   - **With two disks:** install Debian on one and leave the other alone.
   - **With one disk:** choose manual partitioning. Make a 1 GB EFI system partition and a 60 GB `ext4` partition for `/`. Make a third partition from the rest, and set it to be **not used**. The Apelora host needs no third partition.

7. **Choose the software:** only the SSH server and the standard system utilities. Leave every desktop out.

8. **Restart without the stick,** sign in, and become root with `su -`. Every command from here on runs as root.

## 4. Change the network to netplan

Debian's installer describes the network in `/etc/network/interfaces`. The uplink steps on the next pages use **netplan**. This section moves a server from one to the other and gives it its static address. Work at the screen and keyboard, one computer at a time.

1. **Find the cards.** The one that is `UP` with an address is the first port.

   ```sh
   ip -br addr
   ```

   Good: for example `enp1s0 UP 192.168.1.37/24`, and `enp2s0 DOWN` for the second port.

2. **Set this computer's values:**

   ```sh
   MGMT_IF=enp1s0
   SERVER_IP=192.168.1.11
   MGMT_PREFIX=24
   MGMT_GATEWAY=192.168.1.1
   DNS_SERVER=192.168.1.1
   ```

3. **Install netplan and write the address:**

   ```sh
   apt-get update && apt-get install -y netplan.io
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
   netplan generate
   ```

   Good: `netplan generate` prints nothing. If it names an error, correct the file before you go on.

4. **Turn the old network service off and the new one on.** The old file is kept in `/root/interfaces.orig`.

   ```sh
   mv /etc/network/interfaces /root/interfaces.orig
   systemctl disable networking
   systemctl enable systemd-networkd
   rm -f /etc/resolv.conf
   echo "nameserver $DNS_SERVER" >/etc/resolv.conf
   ```

5. **Restart:** `systemctl reboot`.

6. **Check it** after the restart:

   ```sh
   ip -br -4 addr
   ip route show default
   getent hosts deb.debian.org
   systemctl is-active systemd-networkd
   ```

   Good: the static address, `default via 192.168.1.1`, an address for `deb.debian.org`, and `active`.

Now connect the second port of each cluster server.

## 5. Go on with the other pages

On these pages, use the values of [your plan](#1-plan-the-addresses).

1. [Install Incus on each server](install-incus.md), from [step 2](install-incus.md#2-check-the-hardware). The address of step 3.2 is done. If you made a partition for the pool, find its name for step 3.5 with `ls -l /dev/disk/by-id/ | grep -- -part3`.
2. Prepare the uplink on each cluster server. With two ports, follow [the uplink card](servers-and-network.md#the-uplink-card) and choose **the card itself**. With one port, follow [a bridge on the single card](servers-and-network.md#a-bridge-on-the-single-card).
3. [Form the cluster](form-the-cluster.md), and then the three pages it leads to: [storage](incus-storage.md), [OVN](ovn-networking.md) and [the project and identities](apelora-project.md).
4. [Install Apelora](installing-apelora.md) on the fourth computer.

## If something goes wrong

| What you see | Why | What to do |
|---|---|---|
| `/dev/kvm` does not exist | Virtualisation is off in the firmware | Repeat [step 2.1](#2-set-the-firmware). |
| The installer or Debian finds no network card | The card is newer than Debian's kernel, or its firmware is missing | Look up the card's model with `lspci`. Use a USB network adapter for the installation, then update Debian. |
| No network after the restart in section 4 | A wrong card name or address in the netplan file | At the keyboard: compare `ip -br link` with the file, correct it, and run `netplan apply`. |
| You want the old network settings back | | `mv /root/interfaces.orig /etc/network/interfaces`, `rm /etc/netplan/60-apelora-static.yaml`, `systemctl enable networking`, `systemctl disable systemd-networkd`, then restart. |
| Names are not found, but addresses answer | `/etc/resolv.conf` names the wrong resolver | Write your router's address in it, as in step 4 of section 4. |
| A server's address is taken by another device | The router gave it away | Limit its DHCP range as in [section 1](#1-plan-the-addresses). |

## Before you rely on it

- **Nobody has built an Apelora cluster on small desktop computers yet.** Apelora has run on virtual machines only. The sizes, the firmware settings and the Debian installation on this page have not been tried on such computers.
- **Section 4** was run as written, apart from its example values, on a Debian 13 arm64 virtual machine set up the way Debian's installer leaves one. The address, the route and the name lookups were right after the restart. Putting the old settings back worked too, on another such machine.
- **The uplink inside the servers' own network** has been tried on virtual machines with one card. Two cards have been tried with the uplink on a network of its own, not with both cards on one network as in this page's plan. A storage pool on a partition has not been tried.
- Write down what differs on your computers and [open an issue](https://github.com/Apelora/apelora-fabric/issues): it would be the first report from real hardware.

## Further reading

- [Debian's installation guide](https://www.debian.org/releases/trixie/installmanual)
- [Testing without buying hardware](testing-without-hardware.md)
