# Run several control planes

This page is for the administrator of an Apelora installation who does not want to lose the API and the two screens with one machine. After it, two hosts each run a control plane, a worker and the web server. People and programs use one address. When either host fails, they carry on with the other.

One control plane is enough for the load of 3 to 10 servers. A second one is for availability.

**Both control planes share one PostgreSQL database.** While its server is down, neither can work. Give it [a standby](database-standby.md) too, before or after this page. Your applications keep running whatever happens to Apelora.

## Before you start

- [ ] **A working installation** on a first host, made with [install Apelora](installing-apelora.md). It runs a release newer than `v0.1.0-alpha.26`.
- [ ] **PostgreSQL on a server of its own**, reached [over TLS](installing-apelora.md#on-another-server-over-tls). With PostgreSQL on the first host only, the second host would be lost with the first. With [a standby](database-standby.md), the two hosts themselves can run PostgreSQL.
- [ ] **A second host** like the first: Debian 13, outside the Incus cluster, on the same network, on other hardware.
- [ ] **A free address** on that network, which will move between the two hosts. You do not need one if your organisation has a load balancer.
- [ ] **A root shell** on both hosts, and `ssh` from the first to the second as root.

## Values

Set these in the shell you work in, on both hosts.

```sh
HOST_A=10.0.10.5
HOST_B=10.0.10.6
SHARED=10.0.10.7
```

| Variable | What it is |
|---|---|
| `HOST_A` | The first host's address |
| `HOST_B` | The second host's address |
| `SHARED` | The free address that people will use |

## 1. Let the control planes speak TLS

Until now the web server and the control plane were on one machine. From now on each web server also asks the control plane on the other host, so that connection needs a certificate. It is for the hosts only. Browsers never see it.

1. **Make an authority and one certificate.** Run this on the first host. If your organisation has its own certificate authority, ask it for a certificate for the name `api.example.internal` instead.

   ```sh
   umask 077
   mkdir -p /root/apelora-api-tls && cd /root/apelora-api-tls
   openssl req -x509 -sha256 -newkey ec -pkeyopt ec_paramgen_curve:prime256v1 -pkeyopt ec_param_enc:named_curve -nodes \
     -days 3650 -subj "/CN=Apelora API authority" -keyout authority.key -out authority.crt
   openssl req -newkey ec -pkeyopt ec_paramgen_curve:prime256v1 -pkeyopt ec_param_enc:named_curve -nodes \
     -subj "/CN=api.example.internal" -keyout api.key -out api.csr
   echo "subjectAltName=DNS:api.example.internal" >api.ext
   openssl x509 -req -sha256 -in api.csr -CA authority.crt -CAkey authority.key -CAcreateserial -days 397 -extfile api.ext -out api.crt
   openssl verify -CAfile authority.crt api.crt
   ```

   You should see `api.crt: OK`. The name `api.example.internal` needs no DNS record.
2. **Put the files where the services read them:**

   ```sh
   install -o root -g root -m 0644 authority.crt api.crt /etc/apelora/tls/
   install -o root -g apelora -m 0640 api.key /etc/apelora/tls/
   ```

3. **Move `authority.key` to your secret store**, and delete it here. You need it once a year, to make the next certificate.
4. **Change the control plane's settings** on the first host:

   ```sh
   sed -i '/^APELORA_API_ADDR=/d; /^APELORA_TLS_CERT=/d; /^APELORA_TLS_KEY=/d; /^APELORA_TRUSTED_PROXIES=/d' /etc/apelora/control-plane.env
   cat >>/etc/apelora/control-plane.env <<EOF
   APELORA_API_ADDR=0.0.0.0:8080
   APELORA_TLS_CERT=/etc/apelora/tls/api.crt
   APELORA_TLS_KEY=/etc/apelora/tls/api.key
   APELORA_TRUSTED_PROXIES=$HOST_A,$HOST_B
   EOF
   ```

   `APELORA_TRUSTED_PROXIES` names the two web servers. Only they may say which address a request came from.
5. **Tell the web server about both control planes:**

   ```sh
   cd /etc/apelora/serve
   sed -i "s/^    server 127\.0\.0\.1:8080;/    server $HOST_A:8080;\n    server $HOST_B:8080;/; s/^#proxy_ssl/proxy_ssl/" apelora.conf
   sed -i 's|proxy_pass http://apelora_api|proxy_pass https://apelora_api|' api-proxy.conf
   grep -n "server $HOST_A\|server $HOST_B\|^proxy_ssl" apelora.conf; grep -c 'https://apelora_api' api-proxy.conf
   ```

   You should see the two `server` lines, four lines that start with `proxy_ssl`, and `3`.

## 2. Open the ports between the two hosts

Each host must reach the other on TCP 8080, and with the protocol that moves the shared address (VRRP, IP protocol 112). Nobody else may reach port 8080.

1. **Add two lines to `/etc/nftables.conf`** on each host, above its line `drop`. This is the firewall from [harden an installation](hardening-apelora.md). On the first host, `<other host>` is the second one's address. On the second host, it is the first one's:

   ```text
   ip saddr <other host> tcp dport 8080 accept
   ip saddr <other host> ip protocol 112 accept
   ```

2. **Load it:** `nft -c -f /etc/nftables.conf && systemctl reload nftables`. No output is good.

Without a host firewall, port 8080 is open to the whole network. The API there still asks for a sign-in, but set up the firewall before you go on.

## 3. Restart the first host's services

1. **Restart them.** The API is away for a few seconds:

   ```sh
   nginx -t && systemctl restart apelora-control-plane && systemctl reload nginx
   sleep 3
   curl -fsSk https://127.0.0.1:8080/api/v1/ready; echo
   curl -fsSk https://127.0.0.1/api/v1/ready; echo
   ```

   You should see `{"status":"ready"}` twice. The first answer comes straight from the control plane, the second through the web server.

`-k` is fine here: these commands ask this host about itself, and send nothing secret.

## 4. Set up the second host

1. **Prepare it and install the same release**, with steps [1](installing-apelora.md#1-prepare-the-host) and [3](installing-apelora.md#3-get-the-programs) of the install guide. Leave out its steps 2, 4, 5 and 6: the database, the credentials and the settings exist already. Set `TAG` to the release the first host runs, not to a newer one.
2. **Copy the settings, credentials and certificates.** Run this on the first host. It replaces `/etc/apelora` on the second:

   ```sh
   tar -C /etc -cpf - apelora | ssh root@$HOST_B 'tar -C /etc -xpf -'
   ssh root@$HOST_B 'ls -l /etc/apelora /etc/apelora/tls'
   ```

   You should see the same files as on the first host, with the same owners. `secret.key` must be the same on both: without it, one host cannot read the secrets of your applications.
3. **Start the services** on the second host:

   ```sh
   systemctl daemon-reload
   systemctl enable --now apelora-control-plane apelora-deployment-worker
   sleep 3
   curl -fsSk https://127.0.0.1:8080/api/v1/ready; echo
   curl -fsS http://127.0.0.1:9471/readyz; echo
   ```

   You should see `{"status":"ready"}` twice.
4. **Install the web server and the screens** on the second host. Take only two parts of [step 7](installing-apelora.md#7-serve-the-studio-and-the-console) of the install guide: *Install NGINX and the screens*, and *Turn the site on*. The names and certificates came with the copy.
5. **Check it:** `curl -fsSk https://127.0.0.1/api/v1/ready; echo`. You should see `{"status":"ready"}`.

## 5. Give people one address

Choose one way.

- **Your organisation has a load balancer.** Send TCP port 443, and port 80 for the redirect, to both hosts. Let it ask `https://<host>/api/v1/ready` every few seconds, and leave out a host that does not answer `200`. The load balancer must keep the client's address. If it does not, Apelora sees every person as one client, and its limits on sign-in attempts then hit everybody at once. Go to step 5 below.
- **You have none.** Let the two hosts share an address with keepalived. Do every step below.

1. **Install keepalived** on both hosts: `apt-get install -y keepalived`.
2. **Write its configuration** on both hosts. Set the first three values for each host:

   | Value | On the first host | On the second host |
   |---|---|---|
   | `ME` | `$HOST_A` | `$HOST_B` |
   | `OTHER` | `$HOST_B` | `$HOST_A` |
   | `PRIORITY` | `100` | `90` |

   ```sh
   ME=$HOST_A OTHER=$HOST_B PRIORITY=100
   NIC=$(ip -4 -o addr show | awk -v a="$ME" 'index($4, a "/") == 1 {print $2}')
   LENGTH=$(ip -4 -o addr show | awk -v a="$ME" 'index($4, a "/") == 1 {split($4, p, "/"); print p[2]}')
   echo "$NIC $LENGTH"
   cat >/etc/keepalived/keepalived.conf <<EOF
   global_defs {
       enable_script_security
       script_user nobody
   }
   vrrp_script apelora_entry {
       script "/usr/bin/curl -fsk -o /dev/null -m 4 https://127.0.0.1/api/v1/ready"
       interval 2
       fall 2
       rise 2
       weight -20
   }
   vrrp_instance apelora {
       state BACKUP
       interface $NIC
       virtual_router_id 51
       priority $PRIORITY
       advert_int 1
       unicast_src_ip $ME
       unicast_peer {
           $OTHER
       }
       virtual_ipaddress {
           $SHARED/$LENGTH
       }
       track_script {
           apelora_entry
       }
   }
   EOF
   chmod 0644 /etc/keepalived/keepalived.conf
   keepalived -t && echo fine
   ```

   You should see the network card with its prefix length, for example `eth0 24`, and `fine`. If another pair of machines on this network already uses `virtual_router_id 51`, choose another number from 1 to 255, the same on both hosts.
3. **Start it** on both hosts: `systemctl enable keepalived && systemctl restart keepalived`.
4. **See who has the address.** On each host, run `ip -4 addr show | grep "$SHARED/"`. After about five seconds the first host prints a line, and the second prints nothing.
5. **Point the two DNS names at the shared address** (or at your load balancer), instead of at the first host. Open the Console and sign in.

## 6. Try it

Do this before you depend on it, at a quiet time.

1. **Stop a control plane:** on the first host, `systemctl stop apelora-control-plane`. The Console keeps working. Start it again.
2. **Stop a web server:** on the first host, `systemctl stop nginx`. Within about ten seconds the Console works again, and the second host has the address. Start NGINX again. The address goes back to the first host.
3. **Turn the first host off.** The Console works again within about ten seconds. Start the host, and check that `systemctl is-active apelora-control-plane apelora-deployment-worker nginx keepalived` prints `active` four times.

## Upgrades

Both hosts must run the same release, except during an upgrade.

1. **Upgrade the first host** as in [upgrade Apelora](../runbooks/upgrade-apelora.md), and wait for `done: <tag> runs`. The other host answers meanwhile. A release can work with the tables of the one that follows it, so the older control plane goes on.
2. **Upgrade the second host** the same way, soon after.

Read the release notes first. If `apelora-upgrade plan` says that `going back needs the backup`, stop both services on the second host before you upgrade the first. A backup put back replaces the database of both hosts.

If the hosts upgrade themselves every night, give the second one a later hour, so that they are never away together:

```sh
mkdir -p /etc/systemd/system/apelora-upgrade.timer.d
printf '[Timer]\nOnCalendar=\nOnCalendar=*-*-* 05:00\n' >/etc/systemd/system/apelora-upgrade.timer.d/later.conf
systemctl daemon-reload && systemctl restart apelora-upgrade.timer
systemctl list-timers apelora-upgrade.timer
```

## Changes you make later

- **A setting in `/etc/apelora`** belongs on both hosts. Change it on one, copy it to the other, and restart one host's services after the other's.
- **The certificate of the control planes** runs out after 397 days. Apelora warns 30 days before ([alerts](../runbooks/alerts.md)). Make a new one as in section 1 with the same authority, and copy `api.crt` and `api.key` to both hosts. Each control plane reads them again by itself.
- **The certificates of the two screens** also belong on both hosts. Run `systemctl reload nginx` on each.

## If something goes wrong

| What you see | Why | What to do |
|---|---|---|
| `502 Bad Gateway`, and `upstream SSL certificate verify error` in `/var/log/nginx/error.log` | NGINX does not trust the control plane's certificate, or `api.example.internal` is not in it | Compare `authority.crt` and `api.crt` with the first host's. Run `openssl verify` as in section 1 |
| `502 Bad Gateway`, and `connect() failed` for both addresses | No control plane runs, or the firewall is in the way | `systemctl status apelora-control-plane` on both hosts, then section 2 |
| `APELORA_TLS_CERT … and APELORA_TLS_KEY … do not form a usable pair` in the control plane's log | The key belongs to another certificate, or both were made with macOS's `openssl` without the options in section 1 | Make them again on the host, as in section 1 |
| Both hosts have the shared address | They do not hear each other | Open IP protocol 112 between them (section 2) |
| Neither host has the shared address | keepalived does not run | `journalctl -u keepalived -n 30` |
| The address does not move when NGINX stops | The check fails on both hosts, so neither is better | Run the `curl` line from `keepalived.conf` on the second host and fix what it says |
| Many people get `429` at sign-in | The control planes see one address for everybody | Check `APELORA_TRUSTED_PROXIES` on both hosts, and that your load balancer keeps the client's address |

## Details

**What each part does when something fails:**

| What fails | What happens | What people notice |
|---|---|---|
| A control plane stops cleanly | Each web server asks the other one | Nothing |
| A control plane crashes | The same. systemd starts it again after 2 seconds | A change that it was working on gets `502` |
| A web server, or a whole host | The shared address moves to the other host | No answer for 4 to 9 seconds |
| The first host comes back | The address goes back to it | Each open connection breaks once. Browsers open a new one |
| PostgreSQL | Both control planes answer `503` | Nothing works until it is back, or until its [standby](database-standby.md) is promoted |

**A change that got `502`** may or may not have been carried out, so nothing repeats it by itself. A program sends it again with the same `Idempotency-Key`, and Apelora carries it out once ([automating with the API](api.md)). A person looks at the page first, and repeats it if it did not happen.

**Terminals.** A session ends when the control plane that serves it stops. Open it again.

**The limits on requests.** Sign-in attempts and refused tokens are counted for both control planes together. The limit on public requests and the limit on changes are counted by each, so a client can reach up to twice as many.

**What belongs to one host only.** `/metrics` answers for the control plane that you ask: collect from both hosts directly, on port 8080, not through the shared address, and let the collector's address through the firewall. The Console reads the database backups from `APELORA_DB_BACKUP_DIR` on its own disk, so put that directory on storage that both hosts see. Run the nightly backup's timer on one host.

## Before you rely on it

- This set-up has run on two machines of a test cluster, with eight clients asking through the shared address. No request failed when a control plane was stopped or killed. When NGINX stopped, or a machine was cut off from the network, clients got no answer for up to nine seconds.
- There, PostgreSQL was reached without TLS, and the workers did not run on these two machines. Control planes and workers on two hosts, with TLS to two PostgreSQL servers, have run separately ([a standby for the database](database-standby.md#before-you-rely-on-it)).
- An upgrade of one host after the other has not been tried on two hosts. A release working with the tables of the one after it is tested for every change.
- An organisation's load balancer in front has not been tried.
- It has not run on a production server or on x86-64.

## Further reading

- [Availability and recovery](../architecture/AVAILABILITY-AND-RECOVERY.md): what Apelora survives, and how long recovery takes.
- [ADR 0036](../adr/0036-open-sessions-are-recorded-in-the-database.md) and [ADR 0037](../adr/0037-limits-on-guessing-are-counted-in-the-database.md): what the control planes share through the database.
- [keepalived's documentation](https://www.keepalived.org/manpage.html) and [NGINX's upstream module](https://nginx.org/en/docs/http/ngx_http_upstream_module.html).
