# Application networks with OVN

Step 4 of 5. Apelora gives every application its own private network and turns the connections you draw in the Studio into access rules on it. Incus builds those networks with **OVN** (Open Virtual Network), which spans all cluster members. This page installs OVN, puts its databases on three servers with TLS, connects Incus to them, and creates the **uplink**: the network that each application network's router attaches to, and through which applications reach the outside.

Without OVN, Apelora still deploys, but it cannot enforce the connections you draw, and the deploy dialog says so. You can skip this page to try deployment first, and come back before you rely on the connections.

## How the parts fit

| Part | Package | Runs on | What it does |
|---|---|---|---|
| Northbound and southbound databases, `northd` | `ovn-central` | three servers (`DB1`–`DB3`), clustered | Hold the virtual networks Incus describes, and translate them into flows. |
| OVN controller and Open vSwitch | `ovn-host` | every member | Program each server's switch, and carry traffic between servers in Geneve tunnels (UDP 6081). |
| Incus | | every member | Writes networks, routers, access rules and load balancers into the northbound database, as a client with its own certificate. |

Ports: 6641 (northbound) and 6642 (southbound) for clients, 6643 and 6644 for the databases' own cluster traffic, all over TLS; 6081 UDP for tunnels, which are **not encrypted**: keep them on a private network.

Set the values once on each server ([values used on these pages](install-incus.md#values-used-on-these-pages)):

```sh
SERVER_IP=10.0.10.11                  # this server
DB1=10.0.10.11 DB2=10.0.10.12 DB3=10.0.10.13
OVN_NB=ssl:$DB1:6641,ssl:$DB2:6641,ssl:$DB3:6641
OVN_SB=ssl:$DB1:6642,ssl:$DB2:6642,ssl:$DB3:6642
```

## 1. Install the packages

On the three database servers:

```sh
apt-get install -y ovn-central ovn-host
```

On every other member:

```sh
apt-get install -y ovn-host
```

These are Debian's own packages (on the lab, OVN 25.03 and Open vSwitch 3.5). Installing `ovn-central` starts an empty database on its own; the next steps turn the three into one cluster.

## 2. Make the certificates

OVN's components authenticate each other with certificates from a certificate authority (CA) of your own. Each server gets **one** certificate and key, used for every OVN role it has (northbound and southbound database, `northd`, and the controller), valid as both server and client. Incus gets a client certificate of its own.

Make them on your workstation, in a directory only you can read. The CA key never leaves it.

```sh
PKI=$HOME/apelora-ovn-pki
install -d -m 0700 "$PKI" && cd "$PKI"

# The CA (ECDSA P-384, 90 days, as on the lab)
openssl ecparam -name secp384r1 -genkey -noout | openssl pkcs8 -topk8 -nocrypt -out ca.key
openssl req -new -x509 -key ca.key -subj "/CN=Apelora OVN CA $(date +%Y%m%d%H%M%S)" -days 90 -out ca.crt \
  -config <(printf '[req]\ndistinguished_name=dn\nx509_extensions=v3\n[dn]\n[v3]\nbasicConstraints=critical,CA:TRUE\nkeyUsage=critical,keyCertSign,cRLSign\n')

# issue <file name> <common name> <subject alternative names>
issue() {
  openssl ecparam -name secp384r1 -genkey -noout | openssl pkcs8 -topk8 -nocrypt -out "$1.key"
  openssl req -new -key "$1.key" -subj "/CN=$2" -out "$1.csr"
  openssl x509 -req -sha256 -in "$1.csr" -CA ca.crt -CAkey ca.key -CAcreateserial -days 90 -out "$1.crt" \
    -extfile <(printf 'basicConstraints=critical,CA:FALSE\nkeyUsage=critical,digitalSignature,keyEncipherment\nextendedKeyUsage=serverAuth,clientAuth\nsubjectAltName=%s\n' "$3")
  rm -f "$1.csr"
}
issue srv1 srv1 IP:10.0.10.11,DNS:srv1
issue srv2 srv2 IP:10.0.10.12,DNS:srv2
issue srv3 srv3 IP:10.0.10.13,DNS:srv3
issue srv4 srv4 IP:10.0.10.14,DNS:srv4      # one line per member, database server or not
issue incus incus-ovn DNS:incus              # Incus's client certificate
ls
```

Good: `ca.crt`, `ca.key`, `ca.srl` (the CA's serial-number counter), and a `.crt` and `.key` per server and for `incus`. Keep `-sha256`: some `openssl` builds (macOS's) sign with SHA-1 otherwise, and Debian's OpenSSL refuses such a certificate, so OVN never starts TLS. Check with `openssl x509 -in srv1.crt -noout -text | grep 'Signature Algorithm'`, which should say `ecdsa-with-SHA256`.

These certificates expire after 90 days, the same as the lab's. Choose a longer life if you prefer, and [replace them](#replace-the-certificates) before they expire.

Copy each server's files to it, then install them on the server. If the server does not accept SSH logins as root, copy the files to your own account's home directory instead, and change `/root/` in the `install` and `rm` lines to that directory:

```sh
scp ca.crt srv1.crt srv1.key root@10.0.10.11:/root/       # from the workstation; same for each server
```

```sh
# on that server (srv1 here)
install -d -m 0755 /etc/ovn/apelora
install -m 0644 /root/ca.crt  /etc/ovn/apelora/ca.crt
install -m 0644 /root/srv1.crt /etc/ovn/apelora/cert.crt
install -m 0600 /root/srv1.key /etc/ovn/apelora/key.key
rm -f /root/ca.crt /root/srv1.crt /root/srv1.key
ls -l /etc/ovn/apelora
```

Good: three files, the key readable by root only.

## 3. Configure the OVN controller on every member

On **every** member, tell the controller's start script which certificate to use:

```sh
cat >/etc/default/ovn-host <<'EOF'
OVN_CTL_OPTS=" \
     --ovn-controller-ssl-key=/etc/ovn/apelora/key.key \
     --ovn-controller-ssl-cert=/etc/ovn/apelora/cert.crt \
     --ovn-controller-ssl-ca-cert=/etc/ovn/apelora/ca.crt"
EOF
```

## 4. Configure the three databases

Each database server gets `/etc/default/ovn-central`. The first one starts the cluster; the second and third join it.

**On `DB1`** (the first):

```sh
LOCAL=$DB1
cat >/etc/default/ovn-central <<EOF
OVN_CTL_OPTS=" \\
     --db-nb-addr=$LOCAL \\
     --db-nb-create-insecure-remote=no \\
     --db-sb-addr=$LOCAL \\
     --db-sb-create-insecure-remote=no \\
     --db-nb-cluster-local-addr=$LOCAL \\
     --db-sb-cluster-local-addr=$LOCAL \\
     --db-nb-cluster-local-proto=ssl --db-sb-cluster-local-proto=ssl \\
     --ovn-northd-nb-db=$OVN_NB \\
     --ovn-northd-sb-db=$OVN_SB \\
     --ovn-nb-db-ssl-key=/etc/ovn/apelora/key.key \\
     --ovn-nb-db-ssl-cert=/etc/ovn/apelora/cert.crt \\
     --ovn-nb-db-ssl-ca-cert=/etc/ovn/apelora/ca.crt \\
     --ovn-sb-db-ssl-key=/etc/ovn/apelora/key.key \\
     --ovn-sb-db-ssl-cert=/etc/ovn/apelora/cert.crt \\
     --ovn-sb-db-ssl-ca-cert=/etc/ovn/apelora/ca.crt \\
     --ovn-northd-ssl-key=/etc/ovn/apelora/key.key \\
     --ovn-northd-ssl-cert=/etc/ovn/apelora/cert.crt \\
     --ovn-northd-ssl-ca-cert=/etc/ovn/apelora/ca.crt"
EOF
```

**On `DB2` and `DB3`**, the same file with their own address in `LOCAL` and two more lines that name the first server to join:

```sh
LOCAL=$DB2        # on DB3: LOCAL=$DB3
cat >/etc/default/ovn-central <<EOF
OVN_CTL_OPTS=" \\
     --db-nb-addr=$LOCAL \\
     --db-nb-create-insecure-remote=no \\
     --db-sb-addr=$LOCAL \\
     --db-sb-create-insecure-remote=no \\
     --db-nb-cluster-local-addr=$LOCAL \\
     --db-sb-cluster-local-addr=$LOCAL \\
     --db-nb-cluster-local-proto=ssl --db-sb-cluster-local-proto=ssl \\
     --db-nb-cluster-remote-addr=$DB1 --db-nb-cluster-remote-proto=ssl \\
     --db-sb-cluster-remote-addr=$DB1 --db-sb-cluster-remote-proto=ssl \\
     --ovn-northd-nb-db=$OVN_NB \\
     --ovn-northd-sb-db=$OVN_SB \\
     --ovn-nb-db-ssl-key=/etc/ovn/apelora/key.key \\
     --ovn-nb-db-ssl-cert=/etc/ovn/apelora/cert.crt \\
     --ovn-nb-db-ssl-ca-cert=/etc/ovn/apelora/ca.crt \\
     --ovn-sb-db-ssl-key=/etc/ovn/apelora/key.key \\
     --ovn-sb-db-ssl-cert=/etc/ovn/apelora/cert.crt \\
     --ovn-sb-db-ssl-ca-cert=/etc/ovn/apelora/ca.crt \\
     --ovn-northd-ssl-key=/etc/ovn/apelora/key.key \\
     --ovn-northd-ssl-cert=/etc/ovn/apelora/cert.crt \\
     --ovn-northd-ssl-ca-cert=/etc/ovn/apelora/ca.crt"
EOF
```

`cat /etc/default/ovn-central` should show the addresses filled in, with no `$` left.

## 5. Start the databases as a cluster

**On Debian, `ovn-central.service` does nothing by itself** (it runs `/bin/true`). The databases are `ovn-ovsdb-server-nb` and `ovn-ovsdb-server-sb`, and the translator is `ovn-northd`: stop and start those.

1. **On `DB1`**, restart them with the new options:

   ```sh
   systemctl stop ovn-northd ovn-ovsdb-server-nb ovn-ovsdb-server-sb
   systemctl start ovn-ovsdb-server-nb ovn-ovsdb-server-sb ovn-northd
   systemctl enable ovn-central ovn-ovsdb-server-nb ovn-ovsdb-server-sb ovn-northd
   ```

   On `DB1` the start turns the empty database that the package created into a one-server cluster. It keeps the old files next to the new ones (`ls /var/lib/ovn` shows `ovnnb_db.db.backup…` and `ovnsb_db.db.backup…`); leave them.

2. **On `DB2`, then on `DB3`**, do the same, but delete the empty databases the package created first. A server joins a cluster only when it starts without database files:

   ```sh
   systemctl stop ovn-northd ovn-ovsdb-server-nb ovn-ovsdb-server-sb
   rm -f /var/lib/ovn/ovnnb_db.db /var/lib/ovn/ovnsb_db.db
   systemctl start ovn-ovsdb-server-nb ovn-ovsdb-server-sb ovn-northd
   systemctl enable ovn-central ovn-ovsdb-server-nb ovn-ovsdb-server-sb ovn-northd
   ```

   Never delete the database files on a server that already holds your networks.

3. **On `DB1`**, open the client ports over TLS on every database server. `pssl:` without an address makes each one listen on all its addresses:

   ```sh
   ovn-nbctl set-connection pssl:6641
   ovn-sbctl set-connection pssl:6642
   ```

   If either says the server is not the leader, run it on the server that `cluster/status` (below) names as leader.

**Check** on any database server:

```sh
ovn-appctl -t /var/run/ovn/ovnnb_db.ctl cluster/status OVN_Northbound
ovn-appctl -t /var/run/ovn/ovnsb_db.ctl cluster/status OVN_Southbound
ovn-nbctl --no-leader-only get-connection
```

Good: `Status: cluster member`, a `Role` (one server is `leader`, the others `follower`), and three entries under `Servers:`, each `at ssl:…:6643` (northbound) or `:6644` (southbound). The answer starts with the server's short id on a line of its own. The lab's northbound, on its leader:

```text
Name: OVN_Northbound
Address: ssl:192.168.104.1:6643
Status: cluster member
Role: leader
Servers:
    407f (407f at ssl:192.168.104.3:6643) next_index=15749 match_index=15748 last msg 291 ms ago
    4969 (4969 at ssl:192.168.104.4:6643) next_index=15749 match_index=15748 last msg 291 ms ago
    73e2 (73e2 at ssl:192.168.104.1:6643) (self) next_index=14795 match_index=15748
```

and `get-connection` prints `pssl:6641`.

## 6. Connect every member's controller

On **every** member, point the controller at the three southbound databases and give it this server's tunnel address, then restart it:

```sh
ovs-vsctl set open_vswitch . \
  external_ids:ovn-remote="$OVN_SB" \
  external_ids:ovn-encap-type=geneve \
  external_ids:ovn-encap-ip="$SERVER_IP"
systemctl restart ovn-host
```

**Check** on a database server:

```sh
ovn-sbctl --no-leader-only show
```

Good: one `Chassis` per member, each with `Encap geneve` and its `ip:`. On the lab:

```text
Chassis "3c4c1c83-b685-47f2-bdb6-613c43fc2f16"
    hostname: lima-apelora-incus-2
    Encap geneve
        ip: "192.168.104.3"
        options: {csum="true"}
```

A member missing here cannot carry application traffic: check its `ovs-vsctl get open_vswitch . external_ids` and `journalctl -u ovn-controller`.

## 7. Connect Incus to the northbound databases

Incus uses one client certificate on every member (it is cluster-wide configuration). Copy `ca.crt`, `incus.crt` and `incus.key` from the workstation to **one** member, set them, and delete the copies:

```sh
scp "$PKI/ca.crt" "$PKI/incus.crt" "$PKI/incus.key" root@10.0.10.11:/root/     # from the workstation
```

```sh
# on that member
incus config set network.ovn.northbound_connection="$OVN_NB" \
  network.ovn.ca_cert="$(cat /root/ca.crt)" \
  network.ovn.client_cert="$(cat /root/incus.crt)" \
  network.ovn.client_key="$(cat /root/incus.key)"
rm -f /root/ca.crt /root/incus.crt /root/incus.key
incus config get network.ovn.northbound_connection
```

Good: `ssl:10.0.10.11:6641,ssl:10.0.10.12:6641,ssl:10.0.10.13:6641`.

### The single-database shortcut (trials only)

The lab first ran OVN with **one** database on the first member and **no TLS**, so that application-network tests could start; Apelora's `scripts/test-cluster/ovn.sh` does it. It is not highly available, and anyone on the network can change it. Do not use it for anything you depend on. In short: install `ovn-central` on `srv1` only and `ovn-host` everywhere, then

```sh
ovn-nbctl set-connection ptcp:6641:$DB1          # on srv1
ovn-sbctl set-connection ptcp:6642:$DB1          # on srv1
ovs-vsctl set open_vswitch . external_ids:ovn-remote=tcp:$DB1:6642 \
  external_ids:ovn-encap-type=geneve external_ids:ovn-encap-ip=$SERVER_IP    # on every member
incus config set network.ovn.northbound_connection=tcp:$DB1:6641             # once
```

and skip steps 2 to 7.

## 8. The uplink network

Each application network has an OVN router. The router takes one address on the **uplink**, and traffic between the application and the outside passes through it. Four values describe the uplink:

| Variable | Example | How to choose it |
|---|---|---|
| `UPLINK_GATEWAY` | `10.0.20.1/24` | The router of the network the uplink cards are on, with its prefix length. On a server attached to it, `ip -4 route show default` shows the router. |
| `ROUTER_RANGE` | `10.0.20.100-10.0.20.149` | Free addresses **inside** that subnet, used by nothing else (keep them out of your DHCP server's range). Each application's router takes one: plan one per application, plus spares. |
| `SERVICE_RANGE` | `10.0.20.160/28` | Addresses for **service addresses**: one per module that others connect to, on an OVN load balancer. IPv4 from /16 to /30. A /28 gives 14 addresses, a /25 gives 126. Take free addresses **inside** the same subnet, apart from the router, the router range and your DHCP server's range. |
| `UPLINK_DNS` | `10.0.10.53` | The resolver instances use for names outside their application. `resolvectl status` on a server shows its own. |

Inside the cluster, consumers reach service addresses through OVN: nothing to route. What it takes to reach one **from outside** depends on where the range is:

- **Inside the uplink's subnet** (recommended): nothing. The application's OVN router answers address resolution (ARP) for its service addresses, so they open like any other machine on that network.
- **A range of its own**, for example `10.0.30.0/28`: your router must send each published address to the uplink address of that application's router. The OVN router does not answer ARP for these addresses. `incus network get <network> volatile.network.ipv4.address --project apelora` shows the router's address, and the route is, for example, `ip route add 10.0.30.5/32 via 10.0.20.101`. Every new application needs another route. Incus can also announce these addresses with BGP; *not tried with Apelora*.

An application keeps the uplink and the addresses it was first deployed with. If you change the range later, deployed applications stay where they are, and new ones use the new range.

### 8a. A physical uplink (real servers)

The uplink's parent on each member must be **an unmanaged bridge, or a card nothing else uses**, on one layer-2 network shared by all members, so that an application's router can move between members. A bridge is the easier choice. With a second card `eno2` on the uplink network, add a bridge with netplan on each member:

```sh
cat >/etc/netplan/61-apelora-uplink.yaml <<'EOF'
network:
  version: 2
  renderer: networkd
  ethernets:
    eno2:
      dhcp4: false
  bridges:
    br-uplink:
      interfaces: [eno2]
      dhcp4: false
EOF
chmod 0600 /etc/netplan/61-apelora-uplink.yaml
netplan try
ip -br link show br-uplink
```

Good: `br-uplink` is `UP`. The bridge has no address: the servers do not need one on the uplink. The card itself, without a bridge, also works as the parent. With a **single card**, the bridge must carry the server's own address instead: [servers and network](servers-and-network.md#a-bridge-on-the-single-card) has the steps, with a rollback in case you lose the server.

Then, on any member, create the uplink on every member with its parent, and once for the cluster with the values above:

```sh
UPLINK=uplink
UPLINK_PARENT=br-uplink
UPLINK_GATEWAY=10.0.20.1/24
ROUTER_RANGE=10.0.20.100-10.0.20.149
SERVICE_RANGE=10.0.20.160/28
UPLINK_DNS=10.0.10.53

for m in $(incus cluster list -f csv -c n); do
  incus network create "$UPLINK" --type=physical parent="$UPLINK_PARENT" --target="$m"
done
incus network create "$UPLINK" --type=physical \
  ipv4.gateway="$UPLINK_GATEWAY" \
  ipv4.ovn.ranges="$ROUTER_RANGE" \
  ipv4.routes="$SERVICE_RANGE" \
  dns.nameservers="$UPLINK_DNS"
incus network list -c ntmsu
```

Each `--target` line prints `Network uplink pending on member srv1`; the last `Network uplink created`. Good: `uplink`, type `physical`, state `CREATED`.

*Both parents, a bridge on the single card that carries the server's address, and `--target` lines like these have been tried on lab virtual machines, not on physical servers ([servers and network](servers-and-network.md#before-you-rely-on-it)). Apelora's main lab uses the bridge below.*

### 8b. The lab's bridge uplink (trials only)

The lab has one card per server, so it uses a **managed** bridge, `incusbr0`, as the uplink: Incus creates a NAT bridge on each member, and part of its subnet goes to routers. Each member has its own `incusbr0`, so a published address is reachable only from the member that hosts the application's active router. Use it to try Apelora, not in production.

If the cluster has no `incusbr0` yet, create it on every member, then once for the cluster (the lab created it in its first member's preseed instead):

```sh
for m in $(incus cluster list -f csv -c n); do incus network create incusbr0 --type=bridge --target="$m"; done
incus network create incusbr0 --type=bridge ipv4.address=auto ipv6.address=none
```

Then split its subnet between DHCP and routers, and add the service range, as the lab does:

```sh
UPLINK=incusbr0
SERVICE_RANGE=198.18.100.0/28       # the lab's: from the range reserved for network tests
subnet=$(incus network get incusbr0 ipv4.address)      # for example 10.8.171.1/24
UPLINK_GATEWAY=$subnet                                  # the bridge itself is the gateway
prefix=${subnet%.*}
incus network set incusbr0 ipv4.dhcp.ranges=$prefix.2-$prefix.99 ipv4.ovn.ranges=$prefix.100-$prefix.199
incus network set incusbr0 ipv4.routes="$SERVICE_RANGE"
```

Keep `ipv6.address=none` on this bridge: giving the lab's live bridge an IPv6 address made new OVN networks hang ([troubleshooting](incus-troubleshooting.md#if-something-goes-wrong)).

### IPv6 service addresses (optional)

Service addresses may also be IPv6: a range from /112 to /126 (an IPv6 /64 is too large to hand out one by one). Add it to the uplink, and later to the project:

```sh
incus network set "$UPLINK" ipv6.routes=fd42:198:100::/112
```

Application networks get IPv6 inside them in any case.

## 9. Check that it works

Create a throwaway OVN network on the uplink, start a container on it on another member, and check that it gets an address and reaches its router and the uplink's gateway. Then delete both.

```sh
incus network create ovn-check --type=ovn network="$UPLINK"
incus launch images:debian/13 ovn-check-1 --network ovn-check --profile default --target srv2
sleep 20
incus list ovn-check-1 -f csv -c ns4L
incus network get ovn-check ipv4.address                  # the router inside the network
incus network get ovn-check volatile.network.ipv4.address # the router's address on the uplink
incus exec ovn-check-1 -- ping -c 3 "$(incus network get ovn-check ipv4.address | cut -d/ -f1)"
incus exec ovn-check-1 -- ping -c 3 "${UPLINK_GATEWAY%/*}"
incus delete --force ovn-check-1
incus network delete ovn-check
```

Good, as on the lab (through the lab's bridge uplink, whose gateway is `10.8.171.1`; the ping lines abridged):

```text
Network ovn-check created
ovn-check-1,RUNNING,10.139.250.2 (eth0),apelora-test-3
10.139.250.1/24
10.8.171.101
3 packets transmitted, 3 received, 0% packet loss
3 packets transmitted, 3 received, 0% packet loss
Network ovn-check deleted
```

The container has an address from the OVN network, the router's uplink address is in `ROUTER_RANGE`, and both pings answer. If the container has no address after a minute, check that every member is a chassis (step 6) and that UDP 6081 passes between members.

Next: [the project and identities for Apelora](apelora-project.md).

## Replace the certificates

Do this before the certificates expire, or at once when a key has been seen by somebody who should not have it. The applications keep running. The OVN programs read changed files by themselves; Incus must be restarted at the end, one server at a time. Both sides of every connection must trust each other throughout, so the order matters.

1. **On your workstation**, make a new authority and new certificates in a new directory, with the commands of [step 2](#2-make-the-certificates) and `PKI=$HOME/apelora-ovn-pki-new`. The authority's name must differ from the old one's, which is why it contains the time. With two authorities of one name, OpenSSL picks the wrong one and refuses the new certificates. Then put both authorities in one file:

   ```sh
   cat "$HOME/apelora-ovn-pki/ca.crt" ca.crt > both.crt
   openssl x509 -in "$HOME/apelora-ovn-pki/ca.crt" -noout -subject
   openssl x509 -in ca.crt -noout -subject
   ```

   Good: two different names.

2. **Trust both authorities.** Copy `both.crt` to every server and install it there. Then set it in Incus, on one member:

   ```sh
   install -m 0644 /root/both.crt /etc/ovn/apelora/ca.crt     # on every server
   ```

   ```sh
   incus config set network.ovn.ca_cert="$(cat /root/both.crt)"     # on one member
   ```

3. **Install the new certificates**, one server after the other. Copy the server's new `.crt` and `.key` to it first (`srv1` here):

   ```sh
   cd /etc/ovn/apelora
   install -m 0600 /root/srv1.key key.key
   install -m 0644 /root/srv1.crt cert.crt
   touch key.key cert.crt
   rm -f /root/srv1.key /root/srv1.crt
   ```

   The `touch` matters. OVN loads the key and the certificate only when it finds both changed at the same moment; without it, a server can keep the old pair. **Check** on each database server, about five seconds later:

   ```sh
   openssl x509 -in cert.crt -noout -fingerprint -sha256
   for port in 6641 6642; do
     openssl s_client -connect 127.0.0.1:$port -cert cert.crt -key key.key </dev/null 2>/dev/null | openssl x509 -noout -fingerprint -sha256
   done
   ```

   Good: the same fingerprint three times. If one differs, run the `touch` line again.

   Then set Incus's own certificate, on one member, both settings in one command:

   ```sh
   incus config set network.ovn.client_cert="$(cat /root/incus.crt)" network.ovn.client_key="$(cat /root/incus.key)"
   rm -f /root/incus.crt /root/incus.key
   ```

   Incus refuses the command when it cannot connect with them.

4. **Check that every server can open new connections.** The connections that were open stay open and would hide a mistake. On every server, with `$OVN_SB` from the start of this guide:

   ```sh
   cd /etc/ovn/apelora
   for db in $(echo "$OVN_SB" | tr , ' '); do
     ovn-sbctl --no-leader-only --timeout=5 --db=$db -p key.key -c cert.crt -C ca.crt get SB_Global . nb_cfg && echo "$db answers"
   done
   ovn-appctl -t ovn-controller connection-status
   ```

   Good: every database answers, and `connected`. Go on only when this is so on every server. To go back instead, install the old certificates as in point 3, and then the old `ca.crt`.

5. **Trust the new authority alone.** Repeat point 2 with the new `ca.crt` in place of `both.crt`, and then the check of point 4. From now on the old keys are refused.

6. **Let every program connect again**, one server at a time. This closes the server's open OVN connections; the programs open new ones within seconds:

   ```sh
   ss -K '( dport = :6641 or dport = :6642 or dport = :6643 or dport = :6644 )'
   ```

   Run the check of point 4 before you go to the next server.

7. **Restart Incus**, one server at a time. Instances keep running. Without the restart, Incus goes on trying the old certificates hundreds of times a second. That takes more than one processor core on each server and fills the databases' logs with gigabytes a day. The Incus project has [a report of this](https://github.com/lxc/incus/issues/4746).

   ```sh
   systemctl restart incus.service
   incus cluster list
   ```

   Good: every server is `ONLINE`. Go to the next server only then.

8. **Check that nothing uses the old certificates.** On each database server:

   ```sh
   timeout 10 tail -n 0 -f /var/log/ovn/ovsdb-server-nb.log | grep -c "Protocol error"
   ```

   Good: `0`. Any other number means that a program still tries the old certificates. The address in the log's lines names its server; restart Incus there. Then delete `both.crt` and the old directory on the workstation.

If you go back to the old certificates, do points 7 and 8 too.

## Before you rely on it

- The three-database OVN cluster with TLS (steps 2 to 7) is what the lab runs, with OVN 25.03: stopping the leader's databases elected another server, existing access rules were unchanged, and an instance kept reaching its router. The lab built it by converting the single-database layout (`scripts/test-cluster/ovn-ha.sh`). Step 9 was run on the lab as written.
- Steps 1 to 9, with the bridge uplink of 8b, were also run as written on freshly installed packages on a two-server trial, with the certificates made by macOS's `openssl`. That trial had two database servers, not three: the second joined the first over TLS, both controllers registered, Incus connected to both databases, and step 9 passed. A third database server joining a fresh cluster has not been run.
- A physical uplink (8a) has been tried on lab virtual machines only: a second card as the parent, a bridge on it, and a bridge on a single card that carries the server's address ([servers and network](servers-and-network.md#before-you-rely-on-it)). Not on physical servers.
- The certificates were replaced on the running lab with `scripts/test-cluster/ovn-renew.sh`, which does the points above: 101 seconds with the restarts of Incus, and none of 21,997 requests to eleven published services failed; the slowest took 1.1 seconds. Before Incus was restarted, the databases refused 5,880 connections in five seconds; afterwards none. The old key was refused afterwards. The commands for real servers were not run one by one, by hand.
- Not tried: BGP, and IPv6 for the servers' own addresses. The main lab's uplink is the managed bridge of 8b.
