# Harden an Apelora installation

This page is for the administrator who installed Apelora on their own Linux servers and now prepares it for real use. It takes you, in order, through every setting and step that makes an installation hardened, and gives you a check for each one that shows it is in effect. When you finish, every installation you run is set up the same way, and you know what Apelora cannot protect yet.

Work through the sections in order. Each one says what to change, why in one sentence, and how to check it. The commands are for **Debian 13** on the Apelora host and on the cluster members. Run them as root on the Apelora host unless a step says otherwise.

## Before you start

- **A finished installation**, made with [install Apelora](installing-apelora.md) up to and including step 10: both services running, preflight passing, a first application deployed, and the bootstrap token revoked.
- **A person who signs in with the Platform Super Admin role**, preferably through your identity provider with multi-factor sign-in ([signing in](signing-in.md)).
- **A root shell on the Apelora host**, and a shell on one cluster member for the Incus checks in section 12.
- **The tools** from the install guide (`curl`, `jq`, `openssl`), plus the PostgreSQL client and nftables: `apt-get install -y postgresql-client nftables`.
- **A personal token for the checks** that read the audit trail and the metrics. In the Console, open your name, then **Your tokens**, then **Create token**, with a lifetime of 7 days. Revoke it when you finish this page.

## Values

Set these in the shell you work in. Each section repeats the ones it uses.

| Variable | Example | What it is |
|---|---|---|
| `CONSOLE_HOST` | `console.example.internal` | The Console's DNS name, as in the install guide |
| `STUDIO_HOST` | `studio.example.internal` | The Studio's DNS name |
| `ADMIN_NET` | `10.0.10.0/24` | The network your administrators connect from over SSH |
| `DB_NAME`, `DB_OWNER`, `DB_USER` | `apelora`, `apelora`, `apelora_service` | The database, its owner and the services' role, as in the install guide |
| `PROJECT` | `apelora` | The Incus project Apelora deploys into |
| `TOKEN` | read from the keyboard | Your personal token. Read it with `read -rs -p 'Token: ' TOKEN; echo` so that it is not shown or saved in your shell history |

## 1. The Apelora host

### 1.1 Where Apelora runs

In production, the control plane, the worker and PostgreSQL run on a machine of their own, outside the Incus cluster they manage ([ADR 0024](../adr/0024-enterprise-roadmap-decisions.md), decision 3). Losing a cluster member must not take away the tool you use to deal with it. Running Apelora on a cluster member is for evaluation only.

1. **Check that the Apelora host is not a cluster member.** On the Apelora host:

   ```sh
   command -v incus || echo 'no incus here'
   ```

   Good: `no incus here`. If the command prints a path, this host is probably a member: move Apelora to a host of its own before you rely on it.

2. **Keep the host for Apelora alone.** It runs the control plane, the worker, PostgreSQL and NGINX, and nothing else that listens on the network.

3. **Apply Debian's security updates** on the host as you do on your other servers.

### 1.2 Let in only what Apelora needs

Browsers need ports 80 and 443. Administrators need SSH. Nothing else needs to reach the host.

1. **Write the host firewall.** It accepts SSH from your administrators' network only, HTTP and HTTPS from anywhere, and drops everything else that arrives. Traffic on the host's own loopback interface is not filtered:

   ```sh
   ADMIN_NET=10.0.10.0/24
   cat >/etc/nftables.conf <<EOF
   #!/usr/sbin/nft -f
   table inet apelora_host
   delete table inet apelora_host
   table inet apelora_host {
     chain input {
       type filter hook input priority filter; policy accept;
       iif "lo" accept
       ct state established,related accept
       ct state invalid drop
       meta l4proto { icmp, ipv6-icmp } accept
       ip saddr $ADMIN_NET tcp dport 22 accept
       tcp dport { 80, 443 } accept
       drop
     }
   }
   EOF
   nft -c -f /etc/nftables.conf && systemctl enable --now nftables && nft list table inet apelora_host
   ```

   Good: `nft -c` prints nothing, and the last command prints the table with your `ADMIN_NET`. Keep this SSH session open, and open a second one from your administrators' network to prove you can still get in. If PostgreSQL is on another server, give that server a firewall too: TCP 5432 from the Apelora host only ([install Apelora, step 2](installing-apelora.md#on-another-server-over-tls)).

2. **Check what listens.** On the Apelora host:

   ```sh
   ss -ltnH | awk '{print $4}' | sort -u
   ```

   Good, with PostgreSQL on this host:

   ```text
   0.0.0.0:22
   0.0.0.0:443
   0.0.0.0:80
   127.0.0.1:5432
   127.0.0.1:8080
   127.0.0.1:9471
   [::1]:5432
   [::]:22
   [::]:443
   [::]:80
   ```

   The control plane (`8080`), the worker's metrics and readiness (`9471`) and PostgreSQL (`5432`) listen on loopback only. Any other address on those ports, or any other port, is something to explain or remove. Section 10 covers the metrics listeners.

### 1.3 Outbound connections

Apelora opens connections to the systems below and to nothing else. Allow these in your network firewall, and block the rest, so that a compromised process cannot reach the internet.

| From the Apelora host to | Port | Why |
|---|---|---|
| Every cluster member | TCP 8443 | The Incus API |
| PostgreSQL, when on another server | TCP 5432 | The database, over TLS |
| Your identity provider, and each directory | TCP 443; TCP 636 or 389 | Sign-in: the provider's keys and discovery document, directory sign-ins |
| Your image mirrors | TCP 443 | Preflight checks that each mirror answers |
| Alert webhook receivers | TCP 443 | Alert notifications from the worker |
| Your log collector, if `APELORA_AUDIT_STREAM_URL` is set | as set | The audit trail, from the worker |
| Your trace receiver, if `APELORA_OTLP_ENDPOINT` is set | as set | Traces |
| MAAS and server management controllers, if used | as configured | Machines and fencing |
| Cluster members, if the fence probe is on (`APELORA_FENCE_PROBE=ssh`) | TCP 22 | Reading the shared storage's leases |
| Your DNS, time and package servers | 53, 123, 443 | The operating system |
| `github.com` | TCP 443 | Only to download releases. Not needed if you carry releases in |

Apelora never calls home, sends telemetry or checks a licence online ([running without internet access](../architecture/DISCONNECTED.md)).

### 1.4 Encrypt the disks

Apelora does not encrypt its database or your volumes. Encrypted disks under them protect the data when a disk or a server is stolen, sold or sent for repair. They do not protect against somebody who is root on a running server.

| Data | Where it is | What encrypts it |
|---|---|---|
| Settings with secrets, and the keys to Incus | `/etc/apelora` on the Apelora host | The host's disk |
| Apelora's database: people, password hashes, the audit trail | `/var/lib/postgresql` on the database server | That server's disk |
| Incus's database and keys, and storage pools kept in a directory or a file | `/var/lib/incus` on each member | The member's disk |
| Storage pools with disks of their own | Those disks | Encryption under the pool, or the disks' own |
| Shared pools on a storage array | The array | The array's own encryption |
| Backups of Apelora's database | Your backup storage | The backup itself, once you set a key (section 9) |
| Exports of volume backups | Your export storage | Always encrypted by the worker |

1. **Choose how a server gets its key when it starts.** Do this first, because it decides how servers come back after a power cut:
   - *A passphrase typed at the console.* The simplest and strictest. A server that restarts stays down until somebody types it.
   - *The server's TPM, or a key server on your network.* The server starts by itself. A TPM protects a disk taken out of the server, but not a whole server that is stolen.
2. **Encrypt when you install the server.** In the Debian 13 installer, choose **Guided - use entire disk and set up encrypted LVM**. It encrypts everything except `/boot`, swap included. A disk that is already in use cannot simply be switched over: for a member, [evacuate it and remove it from the cluster](../runbooks/member-removal.md), install it again, and [let it join](../runbooks/member-join.md).
3. **Turn on encryption in the storage array** for the volumes behind shared pools. Do not put disk encryption of your own under a shared pool: Apelora has not been tried with it.
4. **Keep each passphrase or recovery key in your secret store,** away from the servers. Without it the data is lost.
5. **Check** on the Apelora host, the database server and each member. The command lists every disk, partition or volume whose data is not on an encrypted disk, swap and storage pools included. `lsblk` and `awk` come with Debian:

   ```sh
   lsblk -Ppo KNAME,PKNAME,TYPE,FSTYPE,SIZE,MOUNTPOINTS,NAME | awk -F'"' '
     $6 == "loop" || $6 == "rom" || $2 ~ /zram/ { next }
     { parent[$4] = 1; line[$2] = $14 " " $8 " " $10 " " $12 }
     $6 != "crypt" && $8 != "crypto_LUKS" && ($4 == "" || plain[$4]) { plain[$2] = 1 }
     END { for (d in plain) if (!parent[d]) print "NOT ENCRYPTED", line[d] }'
   ```

   Good: only the partitions for `/boot` and `/boot/efi`, which a server needs in clear text to start. The check sees Linux disk encryption (LUKS) only. A disk, a storage array or a ZFS pool that encrypts by itself is listed too: check those with their own tools. A storage pool that Incus keeps in a file is on the disk that holds `/var/lib/incus`.

## 2. The services' units and files

### 2.1 Keep the units as released

The example units run each program as the `apelora` account, with no capabilities, a read-only system, no access to home directories and a private `/tmp`. Keep these lines when you adapt a unit.

1. **Compare your units with the release's.** With `TAG` set to the release you run, and its install files unpacked as in [install Apelora, step 3](installing-apelora.md#3-get-the-programs):

   ```sh
   TAG=v0.1.0-alpha.16
   SRC=/root/apelora-$TAG/apelora-install-files-$TAG
   for f in apelora-control-plane.service apelora-deployment-worker.service; do diff -u "$SRC/infra/systemd/$f" "/etc/systemd/system/$f"; done
   ```

   Good: no output. A difference that removes a line such as `NoNewPrivileges=yes` or `ProtectSystem=strict` weakens the unit: put the line back.

2. **Check the confinement systemd applies.**

   ```sh
   systemctl show apelora-control-plane -p User,Group,NoNewPrivileges,ProtectSystem,ProtectHome,PrivateTmp,CapabilityBoundingSet,RestrictAddressFamilies,MemoryDenyWriteExecute,UMask
   ```

   Good, in systemd's own order:

   ```text
   UMask=0077
   CapabilityBoundingSet=
   User=apelora
   Group=apelora
   PrivateTmp=yes
   ProtectHome=yes
   ProtectSystem=strict
   NoNewPrivileges=yes
   RestrictAddressFamilies=AF_INET AF_INET6 AF_UNIX
   MemoryDenyWriteExecute=yes
   ```

   Run it again with `apelora-deployment-worker`. The answer is the same.

3. **Ask systemd for its exposure score.**

   ```sh
   systemd-analyze security apelora-control-plane apelora-deployment-worker --no-pager
   ```

   Good: `3.6 OK` for both units. Debian's own units for NGINX and PostgreSQL score far higher. This page does not change them.

### 2.2 Keep the admin key away from the worker

The worker never needs the unrestricted admin identity. Its unit does not load `control-plane.env`, but it runs as the same account as the control plane, so it could open the admin key file. A drop-in hides the file from the worker.

1. **Add the drop-in and restart the worker:**

   ```sh
   mkdir -p /etc/systemd/system/apelora-deployment-worker.service.d
   printf '[Service]\nInaccessiblePaths=/etc/apelora/admin.key\n' >/etc/systemd/system/apelora-deployment-worker.service.d/no-admin.conf
   systemctl daemon-reload
   systemctl restart apelora-deployment-worker
   systemctl is-active apelora-deployment-worker
   ```

   Good: `active`.

2. **Check what the worker sees:**

   ```sh
   ls -l /proc/$(systemctl show -p MainPID --value apelora-deployment-worker)/root/etc/apelora/admin.key
   ```

   Good: `---------- 1 root root 0 …`: an empty file that nobody may read. The control plane still sees the real key.

A worker on another host gets `apelora.env`, the deploy identity, `cluster.crt` and `db-ca.crt` if PostgreSQL uses TLS. Never copy `control-plane.env` or `admin.key` to it.

### 2.3 Owners and modes of the files

systemd reads the environment files as root. The services read the certificates and keys as the `apelora` group.

1. **List the owners and modes:**

   ```sh
   stat -c '%U:%G %a %n' /etc/apelora /etc/apelora/*.env /etc/apelora/*.crt /etc/apelora/*.key /etc/apelora/tls/*
   ```

   Good:

   | Files | Owner and mode |
   |---|---|
   | `/etc/apelora` | `root:root 755` |
   | `apelora.env`, `control-plane.env`, `migrate.env` | `root:root 600` |
   | `cluster.crt`, `deploy.crt`, `admin.crt`, `deploy.key`, `admin.key`, `secret.key` | `root:apelora 640` |
   | `db-ca.crt`, if PostgreSQL is on another server | `root:root 644` |
   | `tls/<host>.crt` for NGINX | `root:root 644` |
   | `tls/<host>.key` for NGINX | `root:root 600` |
   | `tls/api-chain.pem` and `tls/api.key`, only with TLS in the control plane | `root:apelora 644` and `root:apelora 640` |

2. **Look for anything readable by others that should not be:**

   ```sh
   find /etc/apelora \( -name '*.key' -o -name '*.env' \) -perm /o=rwx
   ```

   Good: no output. For a file it lists, run `chmod o-rwx` on it.

3. **Remove the copies left over from the installation.** The install guide copied the Incus credentials from `/root/apelora-incus`. If you keep no copy there on purpose:

   > **Warning:** this deletes the keys in that directory for good. Make sure `/etc/apelora` holds them first.

   ```sh
   ls /etc/apelora/deploy.key /etc/apelora/admin.key && shred -u /root/apelora-incus/*.key && rm -rf /root/apelora-incus
   ```

   Good: the two paths are listed, then nothing. Keep the keys in your secret store, not on another disk of this host.

### 2.4 The key for the secrets of applications

Apelora encrypts the secrets of applications, and the accounts of organisations at container registries, with the key in the file that `APELORA_SECRET_KEY_FILE` names. An installation older than `v0.1.0-alpha.26` has none, and there no secret can be set.

- **Make the key** as in [install Apelora, step 4](installing-apelora.md#4-put-the-incus-credentials-on-the-host). Add `APELORA_SECRET_KEY_FILE=/etc/apelora/secret.key` to `/etc/apelora/apelora.env`. Then run `systemctl restart apelora-control-plane apelora-deployment-worker`.
- **Give every host the same file.** The control plane encrypts. It decrypts only an account at a registry, to look an image up. The worker decrypts a secret only to write it into the instance that needs it, and an account only to have Incus fetch an image.
- **Keep a copy in your secret store,** apart from the database's backups. The database alone does not give the secrets away, and neither does the key alone.
- **Replace the key** when somebody who should not have it may have seen it:

  1. Put a new key on the first line and keep the old one below it:

     ```sh
     cd /etc/apelora && umask 077
     (openssl rand -base64 32; cat secret.key) >secret.key.new
     chown root:apelora secret.key.new && chmod 0640 secret.key.new && mv secret.key.new secret.key
     systemctl restart apelora-control-plane
     ```

     With workers on other hosts, copy the new file to each of them before the restart: a worker opens only what its own file has the key for.

  2. Set every secret of every application again, and replace every [registry account](deploying-applications.md#use-an-image-that-needs-a-sign-in). Until then the old key still opens them. A database keeps its first password: change it inside the database too, or enter the value it has ([secrets](deploying-applications.md#secrets)).
  3. Deploy the applications, so that their instances get the new values.
  4. Check that nothing needs the old key any more. When it starts, the control plane names the secrets that still do:

     ```sh
     systemctl restart apelora-control-plane
     journalctl -u apelora-control-plane --since "-1 min" | grep "older key"
     ```

     Expected: no output. Set any secret it names again.

  5. Remove the old key's line, on every host. A secret that still needed it cannot be opened any more, and the deployment that needs it fails and says so.

## 3. TLS on every connection

### 3.1 Browsers

The example NGINX configuration serves the Studio and the Console over TLS 1.2 and 1.3 only, sends port 80 to HTTPS, and adds the browser security headers: a content security policy that loads nothing from other origins, no framing, no referrer, and `Strict-Transport-Security` (HSTS) for one year.

1. **Use a certificate your browsers trust**, from your organisation's authority, not the self-signed trial certificate ([certificates and names](certificates-and-names.md#https-for-the-api-and-the-screens)).

2. **Check the headers** from a machine whose browser will be used. Add `--cacert <your root>.crt` if it does not trust your authority yet:

   ```sh
   CONSOLE_HOST=console.example.internal
   curl -sSI "https://$CONSOLE_HOST/" | grep -iE '^(strict-transport|content-security|x-frame|x-content-type|referrer)'
   curl -sS -D - -o /dev/null "https://$CONSOLE_HOST/api/v1/health" | grep -iE '^(strict-transport|content-security|cache-control)'
   curl -sS -o /dev/null -w '%{http_code} %{redirect_url}\n' "http://$CONSOLE_HOST/"
   ```

   Good: the first command prints five headers, among them `Strict-Transport-Security: max-age=31536000`. The second prints `content-security-policy: default-src 'none'; frame-ancestors 'none'`, `cache-control: no-store` and `Strict-Transport-Security: max-age=31536000`. The third prints `301 https://console.example.internal/`. Repeat with `STUDIO_HOST`.

### 3.2 The API listener

The control plane refuses to serve plain HTTP on any address other than loopback. With NGINX on the same host, keep it on `127.0.0.1:8080`.

1. **Check the address:**

   ```sh
   grep -h '^APELORA_API_ADDR=' /etc/apelora/*.env
   ```

   Good: `APELORA_API_ADDR=127.0.0.1:8080`, and `127.0.0.1:8080` in the listener list of section 1.2.

2. **If the proxy runs on another host**, the control plane must listen on a reachable address. Then set `APELORA_BEHIND_PROXY=1` and `APELORA_TRUSTED_PROXIES` to the proxy's address in `control-plane.env`, and let only the proxy reach that port in the host firewall. Without `APELORA_TRUSTED_PROXIES`, every client shares the proxy's rate limits: one of them can stop everybody from signing in. To serve TLS from the control plane itself instead, see [certificates and names](certificates-and-names.md#install-a-certificate-in-the-control-plane).

### 3.3 PostgreSQL

The services accept PostgreSQL in two places only: on the Apelora host over loopback, or on another server over TLS with the certificate and the name checked (`sslmode=verify-full`).

1. **Check that no exception is set:**

   ```sh
   grep -c '^APELORA_DATABASE_ALLOW_PLAINTEXT' /etc/apelora/*.env
   ```

   Good: `0` for every file. `APELORA_DATABASE_ALLOW_PLAINTEXT=1` lets the services reach another server without a verified certificate. Remove the line, and set up TLS instead.

2. **With PostgreSQL on the Apelora host,** check that it listens on loopback only:

   ```sh
   sudo -u postgres psql -Atc 'show listen_addresses'
   ```

   Good: `localhost`.

3. **With PostgreSQL on another server,** check that every connection of the services is encrypted. On the PostgreSQL server:

   ```sh
   sudo -u postgres psql -c "select a.usename, s.ssl, s.version from pg_stat_ssl s join pg_stat_activity a using (pid) where a.usename = 'apelora_service';"
   ```

   Good: `t` and `TLSv1.3` (or `TLSv1.2`) on every row. Its `pg_hba.conf` lets the Apelora host in with a `hostssl` line only ([install Apelora, step 2](installing-apelora.md#on-another-server-over-tls)).

### 3.4 Incus

Apelora checks the Incus server's certificate on every call: pinned (`APELORA_INCUS_TRUST=pin`, the default) or issued by an authority in the trust bundle (`APELORA_INCUS_TRUST=ca`). There is no setting that skips the check.

1. **Check how Incus is trusted:**

   ```sh
   grep -hE '^APELORA_INCUS_(URL|TRUST|SERVER_CERT|TLS_SERVER_NAME)=' /etc/apelora/apelora.env
   ```

   Good: an `https://` URL, and either `APELORA_INCUS_SERVER_CERT` (pinned) or `APELORA_INCUS_TRUST=ca` without it.

2. **Check that the connection works:**

   ```sh
   curl -fsS http://127.0.0.1:8080/api/v1/health | jq -c '{provider, incus}'
   ```

   Good: `{"provider":"incus","incus":{"connected":true}}`.

3. **Renew Apelora's two Incus client certificates before they expire.** The install pages make them for 90 days. **Administration → System → Certificates** lists them with the days left, and the built-in alerts warn 30 and 7 days before ([rotate Apelora's Incus certificates](../runbooks/certificates.md)).

### 3.5 OVN and the trust bundle

1. **OVN databases over TLS.** On any cluster member:

   ```sh
   incus config get network.ovn.northbound_connection
   ```

   Good: every address starts with `ssl:`. If one starts with `tcp:`, the cluster runs the single-database trial layout: follow [OVN networking](ovn-networking.md) to move to three databases with TLS. The tunnels between servers (UDP 6081) are not encrypted: keep them on a private network.

2. **Your organisation's authorities.** Put them in one file and name it in `APELORA_CA_BUNDLE` in `apelora.env`, so that every connection Apelora opens trusts them ([trust your authorities everywhere](certificates-and-names.md#trust-your-authorities-everywhere)). Restart both services after a change to the file.

## 4. The database: two roles

The services sign in as a role that can read and write Apelora's records and add to the audit trail, but cannot change the tables or the audit trail ([ADR 0023](../adr/0023-schema-changes-run-by-the-owner-services-run-least-privilege.md)). Only `apelora-control-plane migrate` signs in as the database owner. An installation made with the install guide is already set up this way. An installation made with `v0.1.0-alpha.13` or earlier is not: follow [give the services a role of their own](installing-apelora.md#give-the-services-a-role-of-their-own) first.

1. **Check that the services do not change the schema at start:**

   ```sh
   grep -h '^APELORA_DATABASE_MIGRATE_ON_START=' /etc/apelora/apelora.env
   journalctl -u apelora-control-plane -u apelora-deployment-worker --since -1d | grep -c MIGRATE_ON_START
   ```

   Good: `APELORA_DATABASE_MIGRATE_ON_START=0`, then `0`.

2. **Check that no unit loads the owner's connection:**

   ```sh
   systemctl show apelora-control-plane apelora-deployment-worker -p EnvironmentFiles | grep -c migrate.env
   ```

   Good: `0`.

3. **Check the two roles.** With PostgreSQL on the Apelora host (otherwise run it on the PostgreSQL server):

   ```sh
   DB_NAME=apelora DB_OWNER=apelora DB_USER=apelora_service
   sudo -u postgres psql -d "$DB_NAME" -At \
     -c "select rolname, rolsuper, rolcreaterole, rolcreatedb from pg_roles where rolname in ('$DB_OWNER', '$DB_USER') order by 1" \
     -c "select pg_get_userbyid(datdba) from pg_database where datname = '$DB_NAME'" \
     -c "select count(*) from pg_tables where schemaname = 'public' and tableowner <> '$DB_OWNER'" \
     -c "select string_agg(privilege_type, ',' order by privilege_type) from information_schema.role_table_grants where grantee = '$DB_USER' and table_name = 'audit_events'"
   ```

   Good:

   ```text
   apelora|f|f|f
   apelora_service|f|f|f
   apelora
   0
   INSERT,SELECT
   ```

   Neither role is a superuser or may create roles or databases. The owner owns the database and every table. The service role may only read and add audit entries.

4. **Prove that the services' role cannot change the audit trail.** This statement changes nothing even when it is allowed (`where false`):

   ```sh
   bash -c 'set -a; . /etc/apelora/apelora.env; set +a; psql "$DATABASE_URL" -c "delete from audit_events where false"'
   ```

   Good: `ERROR:  permission denied for table audit_events`. If it prints `DELETE 0`, the services sign in as the owner: follow [give the services a role of their own](installing-apelora.md#give-the-services-a-role-of-their-own).

The owner's password in `migrate.env` and the PostgreSQL superuser can still change the audit trail. Its seals show it afterwards (section 8). Only root on the Apelora host and your database administrators may reach them.

## 5. Sign-in

### 5.1 An identity provider with multi-factor sign-in

People sign in through your identity provider, which asks for the second factor. Apelora never asks for one itself: it reads from the provider's token whether the person used one.

1. **Add your provider** in the Console ([signing in, section 5](signing-in.md#5-setting-up-an-identity-provider)). Keep its token lifetime at one hour or less: Apelora refuses longer ones.
2. **Accept tokens from your Apelora clients only.** Set **Clients a token must be issued to (azp)** in the provider's dialog to the client id of the Studio and the Console. For a provider set in the environment, the setting is `APELORA_OIDC_AUTHORIZED_PARTIES` in `control-plane.env`.
3. **Make sure Apelora sees the second factor.** Sign in through the provider with your second factor. Then, from any machine, with your personal token:

   ```sh
   read -rs -p 'Token: ' TOKEN; echo
   curl -fsS -H "Authorization: Bearer $TOKEN" "https://$CONSOLE_HOST/api/v1/audit/export?action=auth.oidc.signed_in&format=jsonl" | head -3 | jq -c '{at, actorName, mfa: .detail.mfa}'
   ```

   Good: your latest sign-in with `"mfa":true`. If it says `false`, your provider does not send a value Apelora counts. Ask its administrator which `amr` or `acr` values it sends, and set them under **Claims and multi-factor rules** (or `APELORA_OIDC_MFA_AMR` and `APELORA_OIDC_MFA_ACR`). Do not go on to section 6.3 until this says `true`.

### 5.2 Local accounts and directories

- **Local accounts are off by default.** Turn them on only for an installation without an identity provider, or for a way back in (section 5.4). Then have every person with an administrative role turn on [two-step sign-in](signing-in.md#two-step-sign-in), which Apelora has from `v0.1.0-alpha.25`. Do it when the account is made: whoever signs in first with the password can turn it on. Check **Audit** for `auth.second_factor.enabled`. Apelora does not turn it on for them, but in an installation made with `v0.1.0-alpha.25` or later it refuses their changes to infrastructure and security until they do (section 6.3). After five wrong passwords in a row an account is locked for 15 minutes, and one address may try 10 times a minute.
- **Directories are reached over TLS only.** Apelora refuses plain LDAP and always checks the directory's certificate and name. The second factor, if any, is the directory's own business: Apelora cannot see it.

Check from any machine. This address is public and needs no token:

```sh
curl -fsS "https://$CONSOLE_HOST/api/v1/sign-in" | jq -c '{providers: [.providers[].label], apiTokens, localAccounts, directories: [.directories[].name]}'
```

Good: your provider in `providers`, and `"localAccounts":false` unless you turned them on on purpose. `apiTokens` is the subject of the next section.

### 5.3 Turn API tokens off

API tokens (`apl_…`) carry a platform-wide role and are not subject to approvals or multi-factor rules. Once people sign in through your provider, turn them off. Automation then uses service identities, which follow every rule.

1. **Move automation to service identities.** For each script that uses an API token, create a service identity with the narrowest role at the narrowest scope ([an automation identity](access-and-tokens.md#an-automation-identity)). A service identity cannot change infrastructure while the multi-factor policy of section 6.3 covers it. For a script that must, leave that option out, or keep its API token.
2. **List the API tokens that still work:**

   ```sh
   bash -c 'set -a; . /etc/apelora/apelora.env; set +a; exec /usr/local/bin/apelora-control-plane token list' | grep active
   ```

   Every line is `<id>  <name>  <role>  active`. A role marked `(legacy)` is an older, wider role. Tokens that no longer work end in `expired` or `revoked` and are left out by the `grep`. Releases up to `v0.1.0-alpha.16` print `active` for an expired token too; there, the Console's **Administration → API tokens** shows the expiry.

3. **Revoke each one** once its script uses a service identity:

   ```sh
   ID=885518ca-5144-40ac-b357-d5fc3073757d     # the id on the token's line
   bash -c "set -a; . /etc/apelora/apelora.env; set +a; exec /usr/local/bin/apelora-control-plane token revoke $ID"
   ```

   Good: `Revoked token <id>`.

4. **Turn API tokens off in the control plane's environment,** with the exact value `disabled`, and restart it:

   ```sh
   echo 'APELORA_LEGACY_TOKENS=disabled' >>/etc/apelora/control-plane.env
   systemctl restart apelora-control-plane
   journalctl -u apelora-control-plane --since -1min | grep -c 'legacy API tokens are disabled'
   ```

   Good: `1`. A restart ends open terminal sessions. Running applications are not affected.

   If the control plane does not start and its log says `APELORA_LEGACY_TOKENS: unknown value`, correct the spelling: the values are lower case. Releases up to `v0.1.0-alpha.16` accepted any other value, such as `Disabled`, as leaving tokens on, without a message. There, the log line above is the proof.

5. **Check from any machine:**

   ```sh
   curl -fsS "https://$CONSOLE_HOST/api/v1/sign-in" | jq .apiTokens
   ```

   Good: `false`. A request with an API token now answers `401` with *legacy API tokens are disabled; sign in with your identity provider or use a service identity*.

Turn them off in the environment, as above, rather than only with the Console's switch (**Identity & Access → Sign-in methods → API tokens**). A token must pass both. The environment setting keeps the way back in of the next section, and the Console cannot turn it on again.

If you must keep an API token for a while, give it a built-in role key (`fabric-administrator`, `application-operator`, `application-designer` or `auditor`) and a short lifetime, never an older name (`fabric-admin`, `operator`, `studio-designer`) ([a legacy API token](access-and-tokens.md#a-legacy-api-token)).

### 5.4 A way back in

When your identity provider is down, people cannot sign in. Decide now how an administrator gets in then. Two ways exist:

- **Root on the Apelora host.** Remove the `APELORA_LEGACY_TOKENS=disabled` line from `control-plane.env`, restart the control plane, and make a short-lived token with `apelora-control-plane token create --role fabric-admin --expires-in-days 1` ([signing in, section 2](signing-in.md#2-the-first-api-token)). When the work is done, revoke the token, put the line back and restart. The token's creation and every request made with it are in the audit trail. This works only if the Console's API token switch is still on.
- **One local account**, kept for emergencies, with a long password in your password safe. Turn on [two-step sign-in](signing-in.md#two-step-sign-in) for it, and keep its recovery codes in a different place from the password. While your people use a second factor through the provider, this account's own does not count for multi-factor policies. When the provider is down, restart the control plane: it then finds that the provider does not answer, and the account's second factor counts. If the provider is set in `control-plane.env`, first put a `#` before its `APELORA_OIDC_ISSUER` and `APELORA_OIDC_CLIENT_ID` lines, and take it away again when the provider is back.

Write down which one you chose, and test it once.

## 6. Roles, approvals and multi-factor rules

### 6.1 Least privilege

1. **Keep Platform Super Admin to a few named people.** Everyone else gets a predefined role at the narrowest scope: Application Operator on a project, not Fabric Administrator on the platform ([signing in, section 3](signing-in.md#3-roles)).
2. **Ask for the second factor on administrative roles.** When you give Platform Super Admin or Fabric Administrator, tick *Only when the person signed in with multi-factor authentication* under **Conditions** ([give a person a role](access-and-tokens.md#give-a-person-a-role)). The role then counts only after a sign-in that section 5.1 showed as multi-factor, or, until a Platform Super Admin has used a second factor through a provider, one with a local account and two-step sign-in.
3. **Give roles to groups from your provider,** not to people one by one ([give a group a role](access-and-tokens.md#give-a-group-a-role)). A person who leaves the group loses its roles at their next sign-in.
4. **Remove people who leave yourself.** Apelora does not learn that someone left. Their personal tokens and local account keep working until you choose **Users → Disable…** ([revoke access](../runbooks/access-revocation.md)).
5. **Review the roles at fixed times,** for example every quarter, with the file that **Project memberships → Download access review** gives ([review who has access](access-and-tokens.md#review-who-has-access)).

Check: **Identity & Access → Project memberships** lists who holds which role in each scope, including roles inherited from above.

### 6.2 Approvals

These actions always need another person's approval, with nothing to configure: deleting or powering a physical machine, erasing its disks, evacuating a server when it is not safe, confirming that a failed server is powered off, changing sensitive cluster settings, creating a Fabric Administrator token, and opening a terminal or remote desktop in a production environment ([approvals](access-and-tokens.md#approvals-a-second-person-for-risky-actions)).

1. **Add evacuation to them.** In **Identity & Access → Policies & approvals**, choose **Create policy**, kind *Approval*, tick `cluster.evacuate`, and name it, for example `approve-evacuation`.
2. **Check:** the policy is listed with *Enabled*.

### 6.3 Multi-factor rules

An access policy of kind *Multi-factor sign-in* refuses an action to a person who signed in without a second factor.

An installation made with `v0.1.0-alpha.25` or later already has the policy `administrators-need-a-second-factor`, which covers infrastructure and security. Skip step 2 when **Policies & approvals** lists it with *Enabled*. An installation that was upgraded does not have it.

1. **Require it for production.** In **Identity & Access → Policies & approvals**, choose **Create policy**, kind *Multi-factor sign-in*, and tick *production* under **Require multi-factor sign-in for**.
2. **Require it for infrastructure and security.** Unless you have that policy, tick in the same one **Changes to infrastructure and security (cluster, networks, storage, hardware, sign-in, people, tokens)**. It covers joining, evacuating and removing servers, fencing, sensitive cluster settings, quotas, networks, storage pools and physical machines, and every change to sign-in, policies, tokens, service identities, people, roles and emergency access. So a session without a second factor cannot remove the policy either. Reading the cluster, metrics and alerts is not covered: the metrics collector of section 10 keeps scraping.

   Personal tokens, directory sign-ins, service identities and local accounts without two-step sign-in never count as multi-factor, so they are refused the covered actions. Local accounts with two-step sign-in count until a Platform Super Admin has signed in through a provider with a second factor. Automation that must change infrastructure needs the policy without this option. Apelora refuses to save the policy (`409 mfa_unavailable`) until somebody has signed in with a second factor through a provider or uses two-step sign-in with a local account, and refuses to take the last one away while the policy is on. If nobody can give a second factor any more (the provider is down, or the one set in the environment was removed), nobody can change the policy either: use the way back in of section 5.4, since API tokens are exempt from multi-factor rules, and remove or change the policy with that token. Keep the infrastructure option on whenever you use an environment policy: without it, removing the policy does not need a second factor.
3. **Check:** the policies are listed with *Enabled*. A person who signs in without a second factor and tries a covered action is refused with *… needs a sign-in with multi-factor authentication*.

## 7. Terminal, PowerShell and remote desktop

Sessions into modules are the most direct way to change a running system. Terminal sessions are on by default. PowerShell and remote desktop are off by default and have never reached a Windows guest.

1. **Turn sessions off unless your teams need them.** Add to `control-plane.env`, then restart the control plane:

   ```sh
   echo 'APELORA_CONSOLE_ACCESS=disabled' >>/etc/apelora/control-plane.env
   systemctl restart apelora-control-plane
   ```

2. **If you keep terminal sessions,** keep them as they are by default: as an ordinary user inside the instance (uid and gid 1000, never `0`), ending after 15 minutes without typing and after 60 minutes in any case, at most 3 per person. Production sessions need an approval. Leave `APELORA_ALLOWED_ORIGINS` unset when each screen is served on its own host name, as in the example proxy ([terminal sessions](terminal-sessions.md#settings-and-details)).
3. **Leave PowerShell and remote desktop off** (`APELORA_CONSOLE_POWERSHELL` and `APELORA_RDP_GATEWAY` unset).
4. **Check:**

   ```sh
   grep -hE '^APELORA_(CONSOLE_[A-Z_]+|RDP_GATEWAY|ALLOWED_ORIGINS)=' /etc/apelora/*.env
   ```

   Good: `APELORA_CONSOLE_ACCESS=disabled`, or only the lines you set on purpose. In the Console, **Administration → Settings** shows the values the control plane runs with. With sessions off, the terminal dialog shows **Not available** and *Interactive sessions are turned off on this control plane.*

## 8. The audit trail

Apelora writes every change and every refusal to its audit trail, in the same transaction as the change. The trail lives in three places:

- **In PostgreSQL.** The services' role can only add entries (section 4).
- **In the worker's log.** The worker holding the outbox lease writes one line per entry, `outbox: message`, with the action, the outcome, who acted and the target. That is `APELORA_OUTBOX_SINK=log`, the default.
- **In exports** you take with **Audit log → Export**, or through the API.

1. **Check that entries reach the log.** With several workers, run this on the host of the worker that holds the outbox lease:

   ```sh
   journalctl -u apelora-deployment-worker --since -1h | grep -c 'outbox: message'
   ```

   Good: a number above `0` after any change, such as a sign-in. `0` after a change means no worker runs the relay: check that no worker has `APELORA_OUTBOX_SINK=off`.

2. **Send the trail to your log collection,** so that a copy of each entry leaves the Apelora host. There are two ways, and you can use both:

   - **Straight from Apelora.** The worker sends each entry in full to your collector, keeps it until the collector has taken it, and an alert tells you when that stops working. Your collector must accept JSON over HTTPS. Steps 3 and 4 set this up. They need `v0.1.0-alpha.37` or later.
   - **Through the journal.** Forward the worker's journal with the tool your organisation uses. With `APELORA_LOG_FORMAT=json` (set by the install guide), each line is one JSON object. The lines leave out the details of an entry. Go on with step 5.

3. **Give the worker the collector's address.** On every host that runs a worker, add these lines to `/etc/apelora/apelora.env`, with your own values:

   ```sh
   APELORA_AUDIT_STREAM_URL=https://logs.example.org:8443/apelora
   APELORA_AUDIT_STREAM_TOKEN=paste-the-token-here
   ```

   The token is sent as `Authorization: Bearer …`. If your collector wants a user name and password, write `APELORA_AUDIT_STREAM_TOKEN="Basic …"`, with the Base64 form of `user:password`. Leave the line out if the collector asks for nothing. If its certificate comes from your own certificate authority, that authority must be in the trust bundle (section 3.5).

   Then restart the worker:

   ```sh
   systemctl restart apelora-deployment-worker
   journalctl -u apelora-deployment-worker --since -1min | grep 'outbox relay started'
   ```

   Good: a line that names `log and audit stream`. If the worker does not start, its log names the setting that is wrong.

4. **Check that entries arrive.** Sign in to the Fabric Console, then look for that entry in your collector. You should see an object with `"topic": "audit.recorded"`, the `action`, who acted (`actor`, `actorName`) and the `target`. Sort by `id`: an entry that was sent again can arrive late, or twice with the same `eventId`. Seals arrive as `"topic": "audit.sealed"`. Keep those for as long as you keep the trail.

   Nothing arrives? See [The outbox backlog grows](../runbooks/troubleshooting.md#the-outbox-backlog-grows).

5. **Export the trail regularly** to storage that cannot be changed afterwards. For one day, with your personal token (it needs permission to read the audit trail):

   ```sh
   DAY=2026-12-11
   curl -fsS -H "Authorization: Bearer $TOKEN" -o "apelora-audit-$DAY.jsonl" \
     "https://$CONSOLE_HOST/api/v1/audit/export?format=jsonl&from=${DAY}T00:00:00Z&to=$(date -u -d "$DAY + 1 day" +%F)T00:00:00Z"
   wc -l "apelora-audit-$DAY.jsonl"
   ```

   Good: one line per event of that day. The export itself is recorded as `audit.exported`. On macOS, replace the `date` part with `$(date -u -j -v+1d -f %F "$DAY" +%F)`.

6. **Check the trail against its seals.** This step and the next need `v0.1.0-alpha.25` or later. The worker adds a seal over the new entries every ten minutes. Each seal's digest covers the entries and the seal before it, so a changed, removed or added entry no longer matches. As root on the Apelora host:

   ```sh
   bash -c 'set -a; . /etc/apelora/apelora.env; set +a; exec /usr/local/bin/apelora-control-plane audit verify'
   ```

   Good: `The audit trail matches its seals.` `No seals yet` is normal in the first ten to twenty minutes. The worker does this check once a day by itself, and the alert [The audit trail was altered](../runbooks/alerts.md#the-audit-trail-was-altered) reports a mismatch.

7. **Compare with a seal from your log collection.** Whoever has the database owner's rights could write new seals too, but not the copies that left the host. Find a seal in the log:

   ```sh
   journalctl -u apelora-deployment-worker --since -1d | grep audit.sealed | tail -1
   ```

   If the worker sends the trail to your collector, search there for `audit.sealed` instead. Take the numbers from its `seal` and `digest` fields, from the copy in your log collection, and give them to the check:

   ```sh
   SEAL=12
   DIGEST=paste-the-64-characters-here
   bash -c 'set -a; . /etc/apelora/apelora.env; set +a; exec /usr/local/bin/apelora-control-plane audit verify --expect "$1:$2"' verify "$SEAL" "$DIGEST"
   ```

   Good: the same answer as in step 6. After you restored the database from a backup, newer seals from the log no longer match: use one from before the backup.

## 9. Backups of the database

Follow [back up and restore Apelora's own database](../runbooks/apelora-database-backup.md). For a hardened installation, these points matter:

- The backups go to storage that does not depend on the cluster: not a member's disk, an Incus pool or the cluster's SAN.
- The backup directory belongs to `apelora` with mode `0700`, and each dump has mode `0600`. A dump holds user names, token hashes and the whole audit trail.
- The backups sign in as their own role, which can read everything and change nothing (`pg_read_all_data`).
- Backups are encrypted with a public key (`APELORA_BACKUP_AGE_RECIPIENTS` or `APELORA_BACKUP_OPENSSL_CERT`). The private key stays in your secret store, away from the Apelora host.
- A weekly drill restores the newest backup into a scratch database and checks it.

1. **Check the schedule and the directory:**

   ```sh
   systemctl list-timers 'apelora-db-*' --no-pager
   stat -c '%U:%G %a %n' /srv/apelora-backups
   ls -l /srv/apelora-backups | tail -3
   ```

   Good: both timers listed with a next run, `apelora:apelora 700 /srv/apelora-backups`, and recent files with `-rw-------`. Encrypted dumps end in `.dump.age` or `.dump.cms`.

2. **Let Apelora show and watch them.** Set `APELORA_DB_BACKUP_DIR=/srv/apelora-backups` in `control-plane.env` and `APELORA_RESTORE_DRILL_RECORD=/srv/apelora-backups/restore-drill-last-verified.json` in `apelora.env`, then restart both services. **Administration → Apelora's database backups** then shows the newest backup and the last verified restore, and the built-in alert warns when the restore is not proven.

3. **Keep a copy of the configuration without its secrets,** next to the backups: the environment files with each password, key and token removed, and the units. Keep the secrets themselves in your secret store.

**Exports of application volumes.** If you export volume backups to your own storage ([volumes runbook](../runbooks/volumes.md#export-backups-to-your-organisations-storage)), the same rules apply to them:

- The export directory is on storage that does not depend on the cluster, and holds `.apelora-export-target` only while that storage is mounted.
- Prefer an object store with object lock where you have one: exports there are write-once until `APELORA_EXPORT_RETAIN_DAYS` ends, so an attacker who takes an Apelora server or the store's account cannot delete or encrypt them. Give Apelora's store account the right to write and read objects in its bucket only, not to delete them or change their retention. Keep its access key in the two files named by `APELORA_EXPORT_STORE_ACCESS_KEY_FILE` and `APELORA_EXPORT_STORE_SECRET_KEY_FILE`, owned by root, group `apelora`, mode `0640`, never in `apelora.env`.
- `APELORA_EXPORT_AGE_RECIPIENTS` holds public keys only. The worker refuses to start if the file holds a private key. Keep the private key in your secret store, away from every Apelora host, and keep a second key in another place if losing one would lose every export.
- The worker writes the export and import directories only through a `ReadWritePaths=` drop-in. Both belong to `apelora` with mode `0700`.
- A decrypted export is not encrypted. Put it only in the import directory, and delete every other copy once it is imported. The worker deletes the one it imported.

4. **Check the export settings,** if you use exports:

   ```sh
   EXPORT_DIR=/srv/apelora-exports
   sudo stat -c '%U:%G %a %n' "$EXPORT_DIR" "$EXPORT_DIR/.apelora-export-target"
   sudo grep -c 'AGE-SECRET-KEY' /etc/apelora/export-recipients.txt
   ```

   Good: `apelora:apelora 700` for the directory, the marker present, and `0` for the count of private keys.

   With an object store, check the key files instead:

   ```sh
   sudo stat -c '%U:%G %a %n' /etc/apelora/export-store-access-key /etc/apelora/export-store-secret-key
   sudo journalctl -u apelora-deployment-worker -b | grep 'volume exports go to'
   ```

   Good: `root:apelora 640` for both files, and the log line `volume exports go to this object store, encrypted and write-once`. A worker that started also found object lock on the bucket.

## 10. Metrics and health endpoints

Apelora serves metrics in three places. Only the first asks for a token.

| Endpoint | Who may read it | Hardened setting |
|---|---|---|
| The control plane's `/metrics` on its API address | A token whose role holds `fabric.metrics.read` | Scrape it with a service identity that holds only **Metrics Reader** |
| A second listener for the control plane (`APELORA_METRICS_ADDR`) | Anyone who reaches it | `off` (the default), or a loopback address for a collector on the Apelora host |
| The worker's `/metrics`, `/healthz` and `/readyz` (`APELORA_WORKER_METRICS_ADDR`) | Anyone who reaches it | `127.0.0.1:9471` (the default) |

The example proxy passes `/api/` and exactly `/metrics` to the control plane. A collector on another machine scrapes `https://$CONSOLE_HOST/metrics` with its token, so the token travels inside the proxy's TLS; a collector on the Apelora host can read `http://127.0.0.1:8080/metrics` the same way. Proxy files from `v0.1.0-alpha.16` and earlier pass only `/api/`: there, `/metrics` from another machine answers the Console's start page with `200`. Install the new `api-proxy.conf` ([install Apelora, step 7](installing-apelora.md#7-serve-the-studio-and-the-console)).

1. **Make the collector's identity.** In **Identity & Access → Service identities**, choose **Create identity**, name it `metrics-collector`, and copy its token. Then give it the role **Metrics Reader** at platform scope ([monitoring](../architecture/MONITORING.md#22-the-collectors-identity)).
2. **Check it on the Apelora host,** with the collector's token:

   ```sh
   read -rs -p 'Collector token: ' METRICS_TOKEN; echo
   curl -sS -H "Authorization: Bearer $METRICS_TOKEN" http://127.0.0.1:8080/metrics | head -1
   curl -sS -o /dev/null -w '%{http_code}\n' http://127.0.0.1:8080/metrics
   curl -sS -o /dev/null -w '%{http_code}\n' -H "Authorization: Bearer $METRICS_TOKEN" http://127.0.0.1:8080/api/v1/applications
   ```

   Good: `# HELP apelora_build_info …`, then `401` without a token, then `403`: the identity reads metrics and nothing else. From the collector's machine, `curl -sS -H "Authorization: Bearer $METRICS_TOKEN" "https://$CONSOLE_HOST/metrics" | head -1` gives the same first line. The multi-factor policies of section 6.3 do not cover reading metrics, so they do not change this.
3. **Keep the listeners without a token on loopback.** The listener list of section 1.2 shows `127.0.0.1:9471`, and `127.0.0.1:9470` if you set it. A non-loopback address there is logged as a warning at start.

`/api/v1/health` and `/api/v1/ready` answer without a token, for people and load balancers. They say whether the process runs and whether its database answers, and `/api/v1/health` gives the Apelora release. The release is public on purpose: the screens' licence page names it too, as the licence notices require, and the install and upgrade checks read it without a token. The versions of Incus and its members, and Incus's errors, are only on `/api/v1/system`, after sign-in. They are limited per client address.

## 11. Images and outbound traffic

By default a design may use any image server its module classes name, on the internet included. People can also make modules that run [images of their own](deploying-applications.md#run-an-image-of-your-own). A hardened installation takes images from its own mirrors only. With `mirrors-only`, an image of one's own has to come from a registry that has a mirror too.

1. **Set up the mirrors** ([running without internet access, section 3](../architecture/DISCONNECTED.md#3-setting-up-image-mirrors)), and add both settings to `apelora.env`, which both services read:

   ```sh
   APELORA_IMAGE_MIRRORS="https://images.upstream.example=https://images.mirror.internal"
   APELORA_IMAGE_SERVERS=mirrors-only
   ```

   Restart both services.
2. **Check:**

   ```sh
   journalctl -u apelora-control-plane -u apelora-deployment-worker --since -5min | grep -c "images come from this installation's mirrors"
   ```

   Good: `2`, one line per service. In **Servers → Preflight**, the `image-mirrors` check passes.
3. **Decide which registries people may ask about images.** `APELORA_IMAGE_REGISTRIES` lists them. The control plane contacts Docker Hub, `ghcr.io` and `quay.io` for that when the setting is empty. Set `none` where the control plane must not reach the internet. Lookups through your mirrors still work. Once a day it also asks them, by itself, whether deployed images have a newer build. `APELORA_IMAGE_CHECK_HOURS=0` turns that off. An organisation can keep an [account](deploying-applications.md#use-an-image-that-needs-a-sign-in) only at a listed registry that no mirror stands in for. Ask for tokens that can only read images.
4. **Keep the other outbound settings inside your network.** `APELORA_OTLP_ENDPOINT` names a receiver inside the installation, or stays `off`. Alert webhooks use `https://`.

## 12. Incus

Apelora is as safe as the Incus cluster it drives. These checks repeat what the Incus pages set up.

1. **Run a release without published security advisories.** **Servers → Preflight** warns on `incus-version` when a member runs a release older than 7.7. Upgrade one member at a time ([rolling upgrade](../runbooks/incus-rolling-upgrade.md)).
2. **Keep Apelora's projects restricted.** Preflight warns on `project-<name>` when a project is not restricted. On a member:

   ```sh
   PROJECT=apelora
   incus project get "$PROJECT" restricted
   ```

   Good: `true`.
3. **Keep the deploy identity restricted to its projects.** On a member: `incus config trust list -c ntrp`. Good: the deploy identity `RESTRICTED` `YES`, with its projects. Only the admin identity is unrestricted, and only the control plane holds its key ([the project and identities](apelora-project.md#4-trust-them)).
4. **Let only the servers and the Apelora host reach the Incus API** (TCP 8443), with the member firewall of [install Incus, step 3.4](install-incus.md#34-firewall).
5. **Treat Incus's database and log as places with passwords,** if an organisation has an [account at a registry](deploying-applications.md#use-an-image-that-needs-a-sign-in). Incus keeps the account readable with each image it downloaded, and writes it to its log when a download stands still for a minute.

   - Stop Incus from signing in by itself, also with accounts that were removed. Projects that Apelora creates have this setting. On a member:

     ```sh
     incus project set "$PROJECT" images.auto_update_cached=false
     ```

   - If you send logs to another system, let only the administrators of the servers read those of Incus: its unit in the journal, and `/var/log/incus/incusd.log`.
   - Run Incus 7.8 or later. The API of earlier releases shows the account to every client that may list the images.
   - After a token was withdrawn or may have been seen, delete the images from Incus. Instances keep running, and Incus downloads an image again when it is needed. List them, then delete by fingerprint:

     ```sh
     incus image list --columns lfdu
     incus image delete <fingerprint>
     ```

   To keep the accounts out of Incus altogether, let [a mirror of your own](#11-images-and-outbound-traffic) sign in at the registry.

## 13. Check the whole installation

Run through this list after any change to the host, and at least once a quarter.

| What | Check | Good |
|---|---|---|
| Host outside the cluster | `command -v incus` on the Apelora host | nothing |
| Only the expected listeners | `ss -ltnH \| awk '{print $4}' \| sort -u` | the list of section 1.2 |
| Firewall | `nft list table inet apelora_host` | the table of section 1.2 |
| Units confined | `systemd-analyze security apelora-control-plane apelora-deployment-worker --no-pager` | `3.6 OK` for both |
| Admin key hidden from the worker | `ls -l /proc/$(systemctl show -p MainPID --value apelora-deployment-worker)/root/etc/apelora/admin.key` | `----------` and size `0` |
| File modes | `find /etc/apelora \( -name '*.key' -o -name '*.env' \) -perm /o=rwx` | nothing |
| Browser headers | `curl -sSI https://$CONSOLE_HOST/` | HSTS and the content security policy |
| No plain database connection | `grep -c '^APELORA_DATABASE_ALLOW_PLAINTEXT' /etc/apelora/*.env` | `0` everywhere |
| Services cannot change the audit trail | the `delete … where false` of section 4 | `permission denied` |
| Audit trail unaltered | `audit verify` of section 8 | `The audit trail matches its seals.` |
| API tokens off | `curl -fsS https://$CONSOLE_HOST/api/v1/sign-in \| jq .apiTokens` | `false` |
| Local accounts | same answer, `.localAccounts` | `false`, unless chosen |
| Roles reviewed | **Access history**, action `access_review.exported` | an entry from the last quarter |
| Disks encrypted | the check of section 1.4, on the Apelora host, the database server and each member | nothing but `/boot`, and disks that encrypt by themselves |
| Second factor seen | the audit export of section 5.1 | `"mfa":true` |
| Sessions | `grep -h '^APELORA_CONSOLE_ACCESS=' /etc/apelora/*.env` | `disabled`, unless needed |
| Audit leaves the host | `journalctl -u apelora-deployment-worker --since -1h \| grep -c 'outbox: message'` | above `0` |
| Backups | **Administration → Apelora's database backups** | a recent backup and a verified restore |
| Metrics | `curl -sS -o /dev/null -w '%{http_code}\n' http://127.0.0.1:8080/metrics` | `401` |
| Images | **Servers → Preflight**, `image-mirrors` | passes |
| Incus | **Servers → Preflight**, `incus-version` and `project-…` | pass |
| Certificates | **Administration → System → Certificates** | none expires within 30 days |

## What is not available yet

Say these plainly to anyone who asks how the installation is protected.

- **No second factor for local accounts** in `v0.1.0-alpha.24` and earlier. Later releases have codes from an authenticator app. Security keys are not supported, and an upgraded installation asks for a second factor only where you set it up as in section 6.
- **No view of a directory's second factor.** Apelora cannot see whether a directory asked for one, so a directory sign-in never counts as multi-factor.
- **API tokens skip approvals and multi-factor rules** while they are accepted. That is why section 5.3 turns them off.
- **No signed upgrade bundles yet.** Releases carry checksums and build-provenance attestations, which you check as in [install Apelora, step 3](installing-apelora.md#3-get-the-programs). The release signing key is not made yet, so no bundle is signed and the upgrade commands refuse the placeholder keys. [`apelora-upgrade`](../runbooks/upgrade-apelora.md) can check the attestations instead, if you choose that.
- **No software bill of materials** for `v0.1.0-alpha.24` and earlier. Each later release has one for every archive with programs or screens (`<archive>.cdx.json`, CycloneDX 1.6), which a vulnerability scanner can read.
- **No secret store** in `v0.1.0-alpha.25` and earlier. Later releases keep the secrets of applications encrypted in the database (section 2.4). Inside the instance a secret is a file that only its program's user and `root` can read, on the instance's own disk. Whoever may deploy an application can also deploy a program that reads its secrets. Apelora's own secrets are files on the Apelora host, protected by their owners and modes.
- **No connection to an outside secret manager.**
- **No tamper evidence for the audit trail** in `v0.1.0-alpha.24` and earlier. Later releases seal it (section 8). A change within the ten to twenty minutes before an entry is sealed is not found, nor is a chain written again by the database owner unless you compare it with a seal from your log collection.
- **No retention period for the audit trail.** Entries are kept for ever. In `v0.1.0-alpha.36` and earlier, only the worker's log lines carry them to your log collection. Later releases can send each entry in full (section 8).
- **No encryption at rest by Apelora.** The database and the volumes are as encrypted as the disks under them (section 1.4). Apelora holds no keys for them, and cannot use a separate key for each tenant. Backups can be encrypted (section 9).
- **The OVN tunnels between servers are not encrypted.** Keep them on a private network.
- **No automatic removal of people who leave.** See section 6.1.
- **No warning before the PostgreSQL server's certificate expires.** Track its date yourself.
- **One control plane.** It is not highly available yet, and its sessions and rate limits live in its own memory. What Apelora survives, how fast it recovers, and which recovery targets are not met yet: [availability and recovery](../architecture/AVAILABILITY-AND-RECOVERY.md).
- **Remote desktop and PowerShell** have never reached a Windows guest.

## If something goes wrong

| What you see | Why | What to do |
|---|---|---|
| The control plane does not start: `refusing to serve plain HTTP on …: bearer tokens would cross the network unencrypted` | `APELORA_API_ADDR` is not loopback, and neither TLS nor a proxy is declared | Set it back to `127.0.0.1:8080`, or follow section 3.2 |
| A service does not start: `refusing to connect to PostgreSQL at … with sslmode=…` | The database is on another server without `sslmode=verify-full` | Set up TLS ([install Apelora, step 2](installing-apelora.md#on-another-server-over-tls)). Do not add `APELORA_DATABASE_ALLOW_PLAINTEXT` |
| `DELETE 0` in section 4, step 4 | The services sign in as the database owner | [Give the services a role of their own](installing-apelora.md#give-the-services-a-role-of-their-own) |
| The control plane does not start: `APELORA_LEGACY_TOKENS: unknown value …` | The value is not one it knows, such as `Disabled` | Write `APELORA_LEGACY_TOKENS=disabled` in `/etc/apelora/control-plane.env` and restart |
| `grep -c 'legacy API tokens are disabled'` prints `0` after the restart | The line is in a file the control plane does not load, or the release is `v0.1.0-alpha.16` or earlier and the value is misspelt | Write `APELORA_LEGACY_TOKENS=disabled` in `/etc/apelora/control-plane.env` and restart |
| `401` with *legacy API tokens are disabled; sign in with your identity provider or use a service identity* | API tokens are off, as section 5.3 intends | Use a service identity's token, or the way back in of section 5.4 |
| The Console refuses with *nothing was changed: … so nobody could sign in* | The change would leave no way in | Set up the provider or local accounts first ([turning API tokens off](signing-in.md#8-turning-api-tokens-off)) |
| `403` with `"code":"mfa_required"` | An access policy or a role condition needs a sign-in with a second factor, and the caller has none | Sign in through the provider with the second factor, or, until a Platform Super Admin has used one through a provider, with a local account that uses two-step sign-in. A service identity can never give one: leave its actions out of the policy |
| Saving a multi-factor policy, or changing or removing a provider, answers `409` with `"code":"mfa_unavailable"` | Nobody has given a second factor here, or nobody could afterwards | Sign in once with a second factor through the provider of section 5.1, or set up two-step sign-in for a local account, first |
| `/metrics` from another machine answers the Console's HTML page | The proxy files are from `v0.1.0-alpha.16` or earlier, which pass only `/api/` | Install the current `api-proxy.conf` and reload NGINX (section 10) |
| The worker stays `activating`, and its log says `Failed at step NAMESPACE` and `status=226/NAMESPACE` | The drop-in of section 2.2 names a path that does not exist on this host | `ls -l /etc/apelora/admin.key`. Correct the path in `no-admin.conf`, then `systemctl daemon-reload` and `systemctl restart apelora-deployment-worker` |
| You are locked out of SSH after section 1.2 | `ADMIN_NET` does not include your address | From the host's console, correct `/etc/nftables.conf` and `systemctl restart nftables` |
| The terminal dialog says **Not available** and *Interactive sessions are turned off on this control plane.* | `APELORA_CONSOLE_ACCESS=disabled`, as section 7 intends | Remove the line and restart the control plane only if your teams need sessions |

## Details

The settings this page changes, in the file where they belong. Every setting is described in the [settings reference](../architecture/SETTINGS.md).

| Setting | Hardened value | Default | File |
|---|---|---|---|
| [`APELORA_API_ADDR`](../architecture/SETTINGS.md#apelora_api_addr) | `127.0.0.1:8080` with the proxy on the same host | `127.0.0.1:8080` | `control-plane.env` |
| [`APELORA_BEHIND_PROXY`](../architecture/SETTINGS.md#apelora_behind_proxy), [`APELORA_TRUSTED_PROXIES`](../architecture/SETTINGS.md#apelora_trusted_proxies) | Only with the proxy on another host: `1` and the proxy's address | `0`, this host itself | `control-plane.env` |
| [`APELORA_DATABASE_ALLOW_PLAINTEXT`](../architecture/SETTINGS.md#apelora_database_allow_plaintext) | not set | `0` | none |
| [`APELORA_DATABASE_MIGRATE_ON_START`](../architecture/SETTINGS.md#apelora_database_migrate_on_start) | `0` | `1` | `apelora.env` |
| [`APELORA_DATABASE_SERVICE_ROLE`](../architecture/SETTINGS.md#apelora_database_service_role) | the services' role | none | `migrate.env` |
| [`APELORA_INCUS_TRUST`](../architecture/SETTINGS.md#apelora_incus_trust) | `pin`, or `ca` with a trust bundle | `pin` | `apelora.env` |
| [`APELORA_CA_BUNDLE`](../architecture/SETTINGS.md#apelora_ca_bundle) | your organisation's authorities | none | `apelora.env` |
| [`APELORA_LEGACY_TOKENS`](../architecture/SETTINGS.md#apelora_legacy_tokens) | `disabled` | `enabled` | `control-plane.env` |
| [`APELORA_OIDC_AUTHORIZED_PARTIES`](../architecture/SETTINGS.md#apelora_oidc_authorized_parties) | the Studio's and the Console's client id, for a provider set in the environment | none | `control-plane.env` |
| [`APELORA_CONSOLE_ACCESS`](../architecture/SETTINGS.md#apelora_console_access) | `disabled`, unless your teams need sessions | `enabled` | `control-plane.env` |
| [`APELORA_CONSOLE_POWERSHELL`](../architecture/SETTINGS.md#apelora_console_powershell), [`APELORA_RDP_GATEWAY`](../architecture/SETTINGS.md#apelora_rdp_gateway) | not set | `disabled` | none |
| [`APELORA_CONSOLE_UID`](../architecture/SETTINGS.md#apelora_console_uid) | not `0` | `1000` | `control-plane.env` |
| [`APELORA_ALLOWED_ORIGINS`](../architecture/SETTINGS.md#apelora_allowed_origins) | not set, with one host name per screen | none | none |
| [`APELORA_OUTBOX_SINK`](../architecture/SETTINGS.md#apelora_outbox_sink) | `log` on at least one worker | `log` | `apelora.env` |
| [`APELORA_AUDIT_STREAM_URL`](../architecture/SETTINGS.md#apelora_audit_stream_url), [`APELORA_AUDIT_STREAM_TOKEN`](../architecture/SETTINGS.md#apelora_audit_stream_token) | your log collector's address and token | not set | `apelora.env` |
| [`APELORA_DB_BACKUP_DIR`](../architecture/SETTINGS.md#apelora_db_backup_dir) | the backup directory | none | `control-plane.env` |
| [`APELORA_RESTORE_DRILL_RECORD`](../architecture/SETTINGS.md#apelora_restore_drill_record) | the drill's result file | none | `apelora.env` |
| [`APELORA_METRICS_ADDR`](../architecture/SETTINGS.md#apelora_metrics_addr) | `off`, or a loopback address | `off` | `control-plane.env` |
| [`APELORA_WORKER_METRICS_ADDR`](../architecture/SETTINGS.md#apelora_worker_metrics_addr) | a loopback address | `127.0.0.1:9471` | `apelora.env` |
| [`APELORA_IMAGE_SERVERS`](../architecture/SETTINGS.md#apelora_image_servers), [`APELORA_IMAGE_MIRRORS`](../architecture/SETTINGS.md#apelora_image_mirrors) | `mirrors-only`, with your mirrors | `any`, none | `apelora.env` |
| [`APELORA_OTLP_ENDPOINT`](../architecture/SETTINGS.md#apelora_otlp_endpoint) | `off`, or a receiver inside the installation | `off` | `apelora.env` |

Both services read `apelora.env`. Only the control plane reads `control-plane.env`. A change takes effect after a restart of the services that read it.

## Before you rely on it

- **What has run.** The published `v0.1.0-alpha.16` was installed by the install guide on Debian 13, with systemd 257, Debian's PostgreSQL 17 and NGINX 1.26, in a container on a workstation, with the simulated cluster instead of Incus. On it, the commands of this page were run as written: the firewall and the listener list, the unit confinement and its score, the worker's drop-in, the file modes, the headers and the redirect through the example proxy, the two database roles and the refused audit change, turning API tokens off and the way back in, the Metrics Reader identity, the mirror settings' log lines, the audit export, and the backup timers and directory.
- **Tried on a workstation build.** The refusals of plain HTTP and of a database without `verify-full`, and the access policies, against a control plane built from the source with PostgreSQL 18.
- **Changed since that run, and checked by the control plane's tests only** (against PostgreSQL 18, with the simulated cluster): the multi-factor policy's *infrastructure* option no longer covers reads, metrics and alerts, so the metrics collector keeps scraping, and the policy and its last multi-factor provider cannot be removed in a way that would lock everyone out (section 6.3); a misspelt `APELORA_LEGACY_TOKENS` stops the control plane at start, and `token list` prints `expired` for an expired token (section 5.3).
- **Sending the audit trail to a log collector** (section 8, steps 3 and 4) ran on a workstation and on a test cluster, with a real collector over HTTPS, a private certificate authority and a user name and password. Entries arrived in full, waited while the collector was stopped, and followed when it was back. A seal arrived too, with the digest that the database holds. It has not run for weeks, nor against a hosted log service.
- **Not run for this page.** A production host, PostgreSQL on another server, the Incus commands of sections 3.4, 3.5 and 12, a real image mirror, a backup and its drill, a volume export, and sign-in through a real identity provider. Those steps repeat the pages they link to, whose own *Before you rely on it* lists say what was tried.
- Treat your first hardened installation as an evaluation, and report what you find.

## Further reading

- [ADR 0023: schema changes run by the owner, the services with least privilege](../adr/0023-schema-changes-run-by-the-owner-services-run-least-privilege.md)
- [ADR 0024: decisions on the enterprise roadmap](../adr/0024-enterprise-roadmap-decisions.md)
- [Availability and recovery](../architecture/AVAILABILITY-AND-RECOVERY.md): what Apelora survives and how fast it recovers
- [ADR 0007: sign-in methods](../adr/0007-sign-in-methods.md)
- [Identity and authorization](../architecture/IDENTITY-AND-AUTHORIZATION.md)
- [Monitoring](../architecture/MONITORING.md)
- [Running without internet access](../architecture/DISCONNECTED.md)
- [Enterprise readiness review](../design/enterprise-readiness.md)
- [A security incident](../runbooks/security-incident.md)
