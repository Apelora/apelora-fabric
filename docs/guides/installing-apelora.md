# Install Apelora Fabric

This page installs Apelora Fabric on one Linux machine next to your Incus cluster: the control plane, the worker, PostgreSQL, and the web server that serves the two screens (the Studio and the Fabric Console). It ends with the first administrator signed in, preflight passing and a first application running. Then it covers upgrades, backups, uninstalling and troubleshooting.

Values you choose are written as variables, for example `$STUDIO_HOST`. Each is defined once, in [values](#values), with an example and where it comes from. Run every command as root on the Apelora host unless a step says otherwise.

## Before you start

You need all of these. Tick them off first.

- [ ] **The Incus cluster**, built with the five Incus pages from [install Incus](install-incus.md) to [the project and identities](apelora-project.md). From the last of them you have, in `/root/apelora-incus/` on the machine where you made them: `cluster.crt`, `deploy.crt`, `deploy.key`, `admin.crt`, `admin.key`, and the name inside `cluster.crt`.
- [ ] **A machine for Apelora** (the *Apelora host*), outside the Incus cluster for production, described below.
- [ ] **PostgreSQL**: installed on the Apelora host in step 2 (recommended), or an existing server reached over TLS with a certificate from your certificate authority (step 2 explains).
- [ ] **Two DNS names** pointing at the Apelora host, one for the Studio and one for the Console, for example `studio.example.internal` and `console.example.internal`.
- [ ] **A TLS certificate and key for each name**, from your organisation's certificate authority or a public one. Browsers must trust it.
- [ ] **Open ports** as listed below.
- [ ] **A person who will be the first administrator**, at the host's console or SSH session, with a browser that can reach the two names.
- [ ] Internet access from the host to `github.com` to download the release (or the signed offline bundle: [update without internet access](../runbooks/offline-update.md)).

### The Apelora host

| What | Recommended | Notes |
|---|---|---|
| Operating system | **Debian 13**, x86-64 or arm64 | Both have run: arm64 on a lab cluster member, x86-64 in a virtual machine of its own. Releases are built for `x86_64` and `aarch64` Linux. |
| Where | **A machine of its own, outside the Incus cluster** (a small VM on other hardware, or a server) | **In production, the control plane, the worker and PostgreSQL run outside the cluster they manage** ([ADR 0024](../adr/0024-enterprise-roadmap-decisions.md), decision 3). Losing a member must not take away the tool you would use to deal with it. Running Apelora on a cluster member is for evaluation installations only (the lab and the trials of this page do it). Never run it as an instance on the cluster it manages. Apelora is not in the data path: running instances keep running while it is down. |
| CPU and memory | 2 CPUs, 4 GiB of memory | A recommendation with room to spare. Measured on the lab: the control plane uses 17 to 27 MiB and a worker 15 to 20 MiB of memory with 40 to 120 containers ([lab sizing](../design/capacity-lab-sizing.md)); PostgreSQL grew by under a megabyte. With a mock cluster of 1,000 instances, the control plane and a worker together use under 100 MiB ([load figures](../design/capacity-api-load.md)). |
| Disk | 20 GiB, plus room for database backups | Apelora's own records are small. |
| Address | A static address on the management network | Example `10.0.10.5`. [Install Incus, step 3](install-incus.md#3-prepare-each-server) shows how to set the address, host name and time; do the same here. |

Before you choose the host, read [availability and recovery](../architecture/AVAILABILITY-AND-RECOVERY.md). It says what keeps working when each part fails, how long recovery took on the test cluster, and what you must plan for: [a second control plane](several-control-planes.md) and a second worker on another host, continuous archiving of the database, and backups outside the cluster.

### Ports

| Direction | Port | Between | Why |
|---|---|---|---|
| In | TCP 443 | browsers → Apelora host | The Studio, the Console and the API (`/api/`), over TLS |
| In | TCP 80 | browsers → Apelora host | Only redirects to 443 |
| In | TCP 22 | administrators → Apelora host | SSH |
| Out | TCP 8443 | Apelora host → every cluster member | The Incus API, with the client certificates |
| Out | TCP 5432 | Apelora host → PostgreSQL | Only when PostgreSQL is on another machine; over TLS |
| Out | TCP 443 | Apelora host → `github.com` | Downloading releases (optional) |

Nothing else needs to reach the Apelora host, unless you [run several control planes](several-control-planes.md). The control plane listens on `127.0.0.1:8080`, reached only by the web server on the same host. Browsers never reach Incus, OVN or PostgreSQL.

## Values

Set these in the shell you work in. Each step repeats the ones it needs.

| Variable | Example | What it is, and where it comes from |
|---|---|---|
| `TAG` | `v0.1.0-alpha.37` | The release to install: the newest one, as step 3 shows. |
| `ARCH` | `aarch64` | The host's processor: `uname -m` prints `x86_64` or `aarch64`. |
| `INCUS_URL` | `https://10.0.10.11:8443,https://10.0.10.12:8443,https://10.0.10.13:8443` | The API addresses of at least two cluster members, separated by commas ([collect what Apelora needs](apelora-project.md#5-collect-what-apelora-needs)). Apelora talks to one of them at a time and moves to the next when it stops answering. |
| `CERT_NAME` | `srv1` | The name inside `cluster.crt` (same page). |
| `PROJECT` | `apelora` | The Incus project you created for Apelora. |
| `UPLINK` | `uplink` | The OVN uplink network ([OVN](ovn-networking.md#8-the-uplink-network)); `incusbr0` on a trial bridge. |
| `SERVICE_RANGE` | `10.0.20.160/28` | The range of service addresses on the uplink (same page). |
| `STUDIO_HOST` | `studio.example.internal` | The Studio's DNS name. |
| `CONSOLE_HOST` | `console.example.internal` | The Console's DNS name. |
| `DB_HOST` | `127.0.0.1` | Where PostgreSQL listens: the host itself, recommended. On another server, the name on its certificate, for example `db.example.internal`. |
| `DB_TLS` | empty | Empty when PostgreSQL is on the Apelora host. On another server: `?sslmode=verify-full&sslrootcert=/etc/apelora/db-ca.crt` ([step 2](#on-another-server-over-tls)). |
| `DB_NAME`, `DB_OWNER` | `apelora`, `apelora` | The database, and the role that owns it. Only `apelora-control-plane migrate` uses that role. Any names. |
| `DB_OWNER_PASSWORD` | made in step 2 | A random password for the owner. |
| `DB_USER` | `apelora_service` | The role both services connect as. It cannot change the tables or the audit trail. Any name of lowercase letters, digits and `_`. |
| `DB_PASSWORD` | made in step 2 | A random password for that role. |
| `ADMIN_NAME` | `first-admin` | A label for the first administrator's token; it appears in the audit trail. |

## 1. Prepare the host

1. Install Debian 13 and give the host its static address, host name and time synchronisation, as for the servers ([install Incus, step 3](install-incus.md#3-prepare-each-server)).
2. Install the tools this page uses. `sudo` is one of them: Debian's installer leaves it out when you give root a password.

   ```sh
   apt-get update && apt-get install -y curl jq openssl ca-certificates sudo
   ```

3. Create the account both services run as. It has no password, no home and no shell:

   ```sh
   useradd --system --no-create-home --shell /usr/sbin/nologin apelora
   id apelora
   ```

   Good: `uid=… (apelora) gid=… (apelora) groups=… (apelora)`.

4. Create the directories:

   ```sh
   install -d -m 0755 /etc/apelora /etc/apelora/serve /etc/apelora/tls /srv/apelora/studio /srv/apelora/console /usr/local/share/doc/apelora
   ```

## 2. PostgreSQL

Apelora keeps its own records in PostgreSQL: designs, deployments, jobs, accounts and the audit trail, not your applications' data. Development and CI use **PostgreSQL 18**; the lab install used Debian 13's own **PostgreSQL 17**. Use 17 or 18.

Everything Apelora keeps crosses the connection to PostgreSQL, the database password included. So the control plane and the worker accept two places for it:

- **On the Apelora host** (recommended). The connection stays on the host: `127.0.0.1`, `::1`, `localhost` or a Unix socket.
- **On another server, over TLS.** The connection is encrypted, and the services check that the server's certificate comes from your certificate authority and names the server (`sslmode=verify-full`). Follow [on another server](#on-another-server-over-tls).

With any other `DATABASE_URL`, both services refuse to start and say why. To accept an unprotected connection to another server anyway, on a network you trust, set `APELORA_DATABASE_ALLOW_PLAINTEXT=1`. Each start then logs a warning.

TLS to PostgreSQL needs `v0.1.0-alpha.13` or newer. Earlier releases cannot encrypt this connection: with them, keep PostgreSQL on the Apelora host.

### Create the database

Do this on the machine that will run PostgreSQL: the Apelora host, or the other server.

1. Install it, and check that it runs and listens on loopback only (Debian's default):

   ```sh
   apt-get update && apt-get install -y postgresql openssl sudo
   systemctl is-active postgresql
   ss -ltnp | grep 5432
   ```

   Good: `active`, and `127.0.0.1:5432` (and `[::1]:5432`).

2. Create the database and two roles, each with a strong password of hexadecimal digits (they need no escaping anywhere). The passwords go to `psql` on standard input, not on a command line:

   ```sh
   DB_NAME=apelora DB_OWNER=apelora DB_USER=apelora_service
   DB_OWNER_PASSWORD=$(openssl rand -hex 24)
   DB_PASSWORD=$(openssl rand -hex 24)
   sudo -u postgres psql -v ON_ERROR_STOP=1 <<EOF
   CREATE ROLE $DB_OWNER LOGIN PASSWORD '$DB_OWNER_PASSWORD';
   CREATE ROLE $DB_USER LOGIN PASSWORD '$DB_PASSWORD';
   CREATE DATABASE $DB_NAME OWNER $DB_OWNER;
   EOF
   ```

   Good: `CREATE ROLE` twice, then `CREATE DATABASE`.

   The two roles have different jobs:

   - **The owner** (`apelora`) owns the database. Only the command `apelora-control-plane migrate` signs in as it, to create and upgrade Apelora's tables (step 6 and every upgrade).
   - **The service role** (`apelora_service`) is what the control plane and the worker sign in as. It can read and write Apelora's records and add entries to the audit trail. It cannot change the tables, and it cannot change or delete audit entries. `migrate` gives it these rights in step 6.

   Someone who learns the services' password therefore still cannot rewrite the audit trail.

3. Check that both roles can sign in over TCP:

   ```sh
   PGPASSWORD="$DB_OWNER_PASSWORD" psql -h 127.0.0.1 -U "$DB_OWNER" -d "$DB_NAME" -c 'select current_user;'
   PGPASSWORD="$DB_PASSWORD" psql -h 127.0.0.1 -U "$DB_USER" -d "$DB_NAME" -c 'select current_user, version();'
   ```

   Good: one row with `apelora`, then one row with `apelora_service` and `PostgreSQL 17…`.

Keep `DB_OWNER_PASSWORD` and `DB_PASSWORD` in this shell until step 5, which writes them into the environment files. They are not needed anywhere else.

**With PostgreSQL on the Apelora host, go on with [step 3](#3-get-the-programs).** The next section is only for another server.

### On another server (over TLS)

You need a server certificate for PostgreSQL from your certificate authority, and that authority's certificate. The certificate must:

- name the server as the Apelora host will reach it: its DNS name, or its IP address if you connect by address (in the *subject alternative names*);
- be a server certificate, not a certificate authority (`CA:FALSE`, with `serverAuth`);
- be signed with SHA-256 or stronger, with an RSA key or an ECDSA key on a named curve.

On the PostgreSQL server, in the shell where you [created the database](#create-the-database) (the paths are for PostgreSQL 17; write 18 for PostgreSQL 18):

1. Copy the certificate to this server as `/root/server.crt` and its key as `/root/server.key`. In `server.crt`, the server's own certificate comes first, then any intermediate authorities. Then put both where PostgreSQL reads them. The key must belong to `postgres` with mode `0600`, or PostgreSQL refuses to start:

   ```sh
   install -d -m 0750 -o postgres -g postgres /etc/postgresql/tls
   install -m 0644 -o postgres -g postgres /root/server.crt /etc/postgresql/tls/server.crt
   install -m 0600 -o postgres -g postgres /root/server.key /etc/postgresql/tls/server.key
   shred -u /root/server.key
   ```

2. Turn TLS on and listen on the server's private address, here `10.0.10.20`:

   ```sh
   DB_ADDRESS=10.0.10.20
   cat >/etc/postgresql/17/main/conf.d/apelora.conf <<EOF
   listen_addresses = 'localhost,$DB_ADDRESS'
   ssl = on
   ssl_cert_file = '/etc/postgresql/tls/server.crt'
   ssl_key_file = '/etc/postgresql/tls/server.key'
   EOF
   ```

3. Let only the Apelora host in, here `10.0.10.5`. It gets in only over TLS, with a password, and only to this database with its two roles:

   ```sh
   APELORA_ADDRESS=10.0.10.5
   echo "hostssl    $DB_NAME    $DB_OWNER,$DB_USER    $APELORA_ADDRESS/32    scram-sha-256" >>/etc/postgresql/17/main/pg_hba.conf
   ```

   `hostssl` refuses the same connection without TLS.

4. Restart PostgreSQL, and check that it listens on both addresses:

   ```sh
   systemctl restart postgresql
   systemctl is-active postgresql@17-main
   ss -ltn | grep 5432
   ```

   Good: `active`, then `127.0.0.1:5432` and the server's private address. If it is not active, `journalctl -u postgresql@17-main -n 20` names the file it could not use. If this server has a firewall, allow TCP 5432 from the Apelora host only.

5. Show the two passwords. You type them on the Apelora host in step 7:

   ```sh
   printf '%s\n' "$DB_OWNER_PASSWORD" "$DB_PASSWORD"
   ```

   The first is the owner's, the second the service role's. Do not keep them in a file here. Clear the screen once step 8 works.

On the Apelora host:

6. Copy your certificate authority's certificate to this host as `/root/db-ca.crt`. Then put it where the services can read it. It is not secret:

   ```sh
   install -m 0644 -o root -g root /root/db-ca.crt /etc/apelora/db-ca.crt
   ```

7. Set the values for step 5 of this page. The two passwords are asked for, and not shown while you type:

   ```sh
   DB_HOST=db.example.internal
   DB_TLS='?sslmode=verify-full&sslrootcert=/etc/apelora/db-ca.crt'
   DB_NAME=apelora DB_OWNER=apelora DB_USER=apelora_service
   read -rs -p "Password of $DB_OWNER: " DB_OWNER_PASSWORD; echo
   read -rs -p "Password of $DB_USER: " DB_PASSWORD; echo
   ```

   Keep this shell open until step 5 of this page.

8. Check the connection with the same checks Apelora makes:

   ```sh
   apt-get install -y postgresql-client
   for role in "$DB_OWNER:$DB_OWNER_PASSWORD" "$DB_USER:$DB_PASSWORD"; do
     PGPASSWORD="${role#*:}" psql "host=$DB_HOST dbname=$DB_NAME user=${role%%:*} sslmode=verify-full sslrootcert=/etc/apelora/db-ca.crt" \
       -c 'select current_user, ssl, version from pg_stat_ssl where pid = pg_backend_pid();'
   done
   ```

   Good: one row for `apelora` and one for `apelora_service`, each with `t` and `TLSv1.3` (or `TLSv1.2`). An error about the certificate means the services would refuse it too: see [if something goes wrong](#if-something-goes-wrong).

To survive the loss of this server, add [a standby](database-standby.md) once the installation works.

### Passwords with other characters

`DATABASE_URL` is a URL: a password with characters such as `@`, `:`, `/`, `?`, `#` or `%` must be percent-encoded in it. The hexadecimal password above needs none. To encode another one:

```sh
jq -rn --arg p 'p@ss:w/rd' '$p|@uri'        # prints p%40ss%3Aw%2Frd
```

## 3. Get the programs

1. **Find the newest release.** Releases so far are pre-releases, which GitHub's "latest release" link skips, so ask for the newest one:

   ```sh
   TAG=$(curl -fsS 'https://api.github.com/repos/Apelora/apelora-fabric/releases?per_page=1' | jq -r '.[0].tag_name')
   ARCH=$(uname -m)
   echo "$TAG $ARCH"
   ```

   Good, at the time of writing: `v0.1.0-alpha.37 aarch64` (or `x86_64`). With the GitHub CLI, `gh release list --repo Apelora/apelora-fabric --limit 3` shows the same. All releases, with their notes: <https://github.com/Apelora/apelora-fabric/releases>.

   If `curl` answers `403`, GitHub's hourly limit for your network address is used up: 60 requests without a sign-in, shared by everyone behind that address. If it answers `Failed to connect to api.github.com`, this host cannot reach GitHub's API. In both cases, take the newest tag from the releases page and set it by hand, for example `TAG=v0.1.0-alpha.37`, then run the other two lines. The downloads in step 2 come from `github.com`, which this host must reach.

2. **Download** the two services for your processor, the two screens, the install files, and the checksum files:

   ```sh
   mkdir -p /root/apelora-$TAG && cd /root/apelora-$TAG
   BASE=https://github.com/Apelora/apelora-fabric/releases/download/$TAG
   for f in apelora-control-plane-$TAG-linux-$ARCH.tar.gz apelora-deployment-worker-$TAG-linux-$ARCH.tar.gz \
            apelora-studio-$TAG.tar.gz apelora-fabric-console-$TAG.tar.gz apelora-install-files-$TAG.tar.gz \
            SHA256SUMS-services-$ARCH SHA256SUMS-apps; do
     curl -fLO "$BASE/$f"
   done
   ```

   Or, with the GitHub CLI: `gh release download "$TAG" --repo Apelora/apelora-fabric --pattern "*-linux-$ARCH.tar.gz" --pattern "SHA256SUMS-services-$ARCH" --pattern 'apelora-studio-*' --pattern 'apelora-fabric-console-*' --pattern 'apelora-install-files-*' --pattern SHA256SUMS-apps`.

   Releases up to `v0.1.0-alpha.12` have no `apelora-install-files` archive: `curl` prints `curl: (22) The requested URL returned error: 404` for that file and downloads the others. For those releases, use the fallback in step 6.

3. **Check the checksums:**

   ```sh
   sha256sum --check --ignore-missing SHA256SUMS-services-$ARCH SHA256SUMS-apps
   ```

   Good: `OK` after each of the five archives (four for releases up to `v0.1.0-alpha.12`). Stop if any line says `FAILED`.

4. **Check where they were built.** Each archive has a signed build-provenance attestation that ties it to Apelora's release workflow. With the GitHub CLI 2.49 or later (`gh --version`):

   ```sh
   for f in *.tar.gz; do gh attestation verify "$f" --repo Apelora/apelora-fabric; done
   ```

   Good: `Verification succeeded!` for each. An older `gh` prints its list of commands instead. Debian 13's own `gh` package is 2.46, which is too old: install a current one from GitHub's own package repository, or copy the archives to a workstation that has it and run the check there. Without `gh`, the checksums prove only that the files match the checksum files published next to them, not who built them; say so in your records.

5. **Unpack and install the programs.** The control plane's archive holds the program, `LICENSE` and `README.md`; the worker's also holds `apelora-dns`, the name resolver the worker copies into applications that include the resolver module (it looks for it next to itself):

   ```sh
   tar -xzf apelora-control-plane-$TAG-linux-$ARCH.tar.gz
   tar -xzf apelora-deployment-worker-$TAG-linux-$ARCH.tar.gz
   install -m 0755 apelora-control-plane-$TAG-linux-$ARCH/apelora-control-plane /usr/local/bin/
   install -m 0755 apelora-deployment-worker-$TAG-linux-$ARCH/apelora-deployment-worker /usr/local/bin/
   install -m 0755 apelora-deployment-worker-$TAG-linux-$ARCH/apelora-dns /usr/local/bin/
   ls -l /usr/local/bin/apelora-*
   /usr/local/bin/apelora-control-plane --version
   /usr/local/bin/apelora-deployment-worker --version
   ```

   Good: three programs, and each program's name followed by the release without its `v`, for example `apelora-control-plane 0.1.0-alpha.37`. Releases up to `v0.1.0-alpha.12` do not know `--version`: the control plane prints `Error: "unknown arguments: --version"`, and the worker prints a warning that `DATABASE_URL is not set` and stops. Both are harmless, and the `ls` line is the check for those releases.

6. **Install the service units and web server files.** They are in `apelora-install-files-$TAG.tar.gz`, at the same paths as in the source repository. The checksums and the attestations of steps 3 and 4 cover this archive too. **If your `TAG` is `v0.1.0-alpha.12` or earlier**, there is no such archive: skip the next block and use the one for those releases below it.

   ```sh
   tar -xzf apelora-install-files-$TAG.tar.gz
   SRC=/root/apelora-$TAG/apelora-install-files-$TAG
   install -m 0644 "$SRC"/infra/systemd/apelora-control-plane.service "$SRC"/infra/systemd/apelora-deployment-worker.service /etc/systemd/system/
   install -m 0644 "$SRC"/infra/serve/apelora.conf "$SRC"/infra/serve/api-proxy.conf "$SRC"/infra/serve/web-security-headers.conf /etc/apelora/serve/
   install -m 0644 "$SRC"/docs/guides/installing-apelora.md /usr/local/share/doc/apelora/
   ls -l /etc/systemd/system/apelora-*.service /etc/apelora/serve/
   ```

   Good: the two units and the three `.conf` files, each `-rw-r--r--`. The same archive also holds the database backup units and scripts that [Backups](#backups) uses (`infra/systemd/apelora-db-*`, `scripts/ops/`).

   **Releases up to `v0.1.0-alpha.12`** have no install-files archive. For them, take the same files from the tag in the source repository. The checksums and attestations do not cover these files, so read them before you use them. They are short. The block prints nothing when it succeeds; check with the `ls` line above.

   ```sh
   RAW=https://raw.githubusercontent.com/Apelora/apelora-fabric/$TAG
   curl -fsSLo /etc/systemd/system/apelora-control-plane.service     "$RAW/infra/systemd/apelora-control-plane.service"
   curl -fsSLo /etc/systemd/system/apelora-deployment-worker.service "$RAW/infra/systemd/apelora-deployment-worker.service"
   for f in apelora.conf api-proxy.conf web-security-headers.conf; do curl -fsSLo "/etc/apelora/serve/$f" "$RAW/infra/serve/$f"; done
   curl -fsSLo /usr/local/share/doc/apelora/installing-apelora.md "$RAW/docs/guides/installing-apelora.md"
   chmod 0644 /etc/systemd/system/apelora-*.service /etc/apelora/serve/*.conf
   ```

   Or clone the repository at the tag, `git clone --branch "$TAG" --depth 1 https://github.com/Apelora/apelora-fabric`, set `SRC` to the clone's directory and run the `install` lines above.

## 4. Put the Incus credentials on the host

Copy the files from [the project and identities](apelora-project.md#5-collect-what-apelora-needs) to `/etc/apelora/`. If you made them on this host, copy them from `/root/apelora-incus/`; otherwise, from your workstation with `scp` to `/root/apelora-incus/` first.

```sh
cd /root/apelora-incus
install -o root -g apelora -m 0640 cluster.crt deploy.crt admin.crt /etc/apelora/
install -o root -g apelora -m 0640 deploy.key admin.key /etc/apelora/
ls -l /etc/apelora/*.crt /etc/apelora/*.key
CERT_NAME=$(openssl x509 -in /etc/apelora/cluster.crt -noout -text | grep -o 'DNS:[^,]*' | head -1 | cut -d: -f2)
echo "$CERT_NAME"
```

Good: five files, `-rw-r----- root apelora`, and the name, for example `srv1`. The services run as the `apelora` account (`User=apelora`, `Group=apelora` in the units), so the group must read the files; nobody else may. They live under `/etc/apelora`, not in a home directory, because the units set `ProtectHome=true`.

When the files are in place, delete the copies in `/root/apelora-incus` (`shred -u` the keys) unless you keep them in a safe place.

Then make the key that encrypts the secrets of applications, such as a database password, before they go into Apelora's database. The command keeps a key that is already there:

```sh
[ -s /etc/apelora/secret.key ] || (umask 077; openssl rand -base64 32 >/etc/apelora/secret.key)
chown root:apelora /etc/apelora/secret.key && chmod 0640 /etc/apelora/secret.key
stat -c '%U:%G %a %s bytes' /etc/apelora/secret.key
```

Good: `root:apelora 640 45 bytes`.

> **Warning:** without this file nobody can read the secrets of the applications again, not even from a backup of the database. Copy it into your secret store now, apart from the database's backups.

## 5. Configure

Both services read their settings from environment variables, which systemd loads from two files. A third file holds the database owner's connection for the `migrate` command:

- `/etc/apelora/apelora.env` holds the settings both services read. Both units load it.
- `/etc/apelora/control-plane.env` holds the settings only the control plane reads, among them the unrestricted admin identity. Only the control plane's unit loads it, so the worker never receives them.
- `/etc/apelora/migrate.env` holds the database owner's connection, for `apelora-control-plane migrate`. No unit loads it, so the services never receive the owner's password.

systemd reads the files as root before it starts a service. So they belong to `root`, with mode `0600`: the `apelora` account never needs to read them.

1. Write the three files. Run this in the shell where you set `DB_OWNER_PASSWORD` and `DB_PASSWORD` (step 2) and `CERT_NAME` (step 4): the files are written from them. `DB_HOST` is `127.0.0.1` and `DB_TLS` is empty unless you set them for [PostgreSQL on another server](#on-another-server-over-tls).

   ```sh
   DB_HOST=${DB_HOST:-127.0.0.1} DB_NAME=${DB_NAME:-apelora} DB_OWNER=${DB_OWNER:-apelora} DB_USER=${DB_USER:-apelora_service}
   INCUS_URL=https://10.0.10.11:8443,https://10.0.10.12:8443,https://10.0.10.13:8443
   PROJECT=apelora UPLINK=uplink SERVICE_RANGE=10.0.20.160/28
   umask 077
   cat >/etc/apelora/apelora.env <<EOF
   # Read by both services
   DATABASE_URL="postgres://$DB_USER:$DB_PASSWORD@$DB_HOST:5432/$DB_NAME$DB_TLS"
   APELORA_DATABASE_MIGRATE_ON_START=0
   APELORA_INCUS_URL=$INCUS_URL
   APELORA_INCUS_CLIENT_CERT=/etc/apelora/deploy.crt
   APELORA_INCUS_CLIENT_KEY=/etc/apelora/deploy.key
   APELORA_INCUS_SERVER_CERT=/etc/apelora/cluster.crt
   APELORA_INCUS_TLS_SERVER_NAME=$CERT_NAME
   APELORA_LOG_FORMAT=json
   APELORA_PLANE_PROJECT=$PROJECT
   APELORA_SECRET_KEY_FILE=/etc/apelora/secret.key
   EOF
   cat >/etc/apelora/control-plane.env <<EOF
   # Read by the control plane only. The worker's unit does not load this file.
   APELORA_INCUS_ADMIN_CLIENT_CERT=/etc/apelora/admin.crt
   APELORA_INCUS_ADMIN_CLIENT_KEY=/etc/apelora/admin.key
   APELORA_API_ADDR=127.0.0.1:8080
   APELORA_DEPLOY_PROJECTS=$PROJECT
   APELORA_NETWORK_UPLINK=$UPLINK
   APELORA_SERVICE_ADDRESSES=$SERVICE_RANGE
   APELORA_VOLUME_POOL=local
   EOF
   cat >/etc/apelora/migrate.env <<EOF
   # Read by apelora-control-plane migrate only. No unit loads this file.
   DATABASE_URL="postgres://$DB_OWNER:$DB_OWNER_PASSWORD@$DB_HOST:5432/$DB_NAME$DB_TLS"
   APELORA_DATABASE_SERVICE_ROLE=$DB_USER
   EOF
   chown root:root /etc/apelora/apelora.env /etc/apelora/control-plane.env /etc/apelora/migrate.env
   chmod 0600 /etc/apelora/apelora.env /etc/apelora/control-plane.env /etc/apelora/migrate.env
   grep -c = /etc/apelora/apelora.env /etc/apelora/control-plane.env /etc/apelora/migrate.env
   ```

   Good: `/etc/apelora/apelora.env:10`, `/etc/apelora/control-plane.env:7` and `/etc/apelora/migrate.env:2` (lines with a setting). Check that no `$` is left: `grep -n '\$' /etc/apelora/*.env` prints nothing. Check that no value came out empty: `grep -nE '=$|=""|:@|@:|//:' /etc/apelora/*.env` prints nothing. An empty `DB_PASSWORD`, `DB_OWNER_PASSWORD`, `DB_HOST` or `CERT_NAME` in this shell would leave a gap there, and both services would then stop at start. The value of `DATABASE_URL` is in double quotes because the TLS settings contain `&`. systemd removes the quotes, and the shell in steps 6 and 8 reads the files correctly too.

2. Make sure the control plane's unit loads the second file. Units from `v0.1.0-alpha.12` and earlier load only `apelora.env`. For those, this adds the second file with a drop-in. For newer units it does nothing:

   ```sh
   grep -q control-plane.env /etc/systemd/system/apelora-control-plane.service || {
     mkdir -p /etc/systemd/system/apelora-control-plane.service.d
     printf '[Service]\nEnvironmentFile=/etc/apelora/control-plane.env\n' \
       >/etc/systemd/system/apelora-control-plane.service.d/control-plane-env.conf
   }
   systemctl daemon-reload
   systemctl show apelora-control-plane -p EnvironmentFiles
   ```

   Good: the line names both `/etc/apelora/apelora.env` and `/etc/apelora/control-plane.env`.

| Setting | Needed | Default | What it does |
|---|---|---|---|
| `DATABASE_URL` | **Yes** | none | PostgreSQL connection. Both services read it, and sign in as the service role. In `migrate.env`, the owner's connection instead. Without it the control plane runs in development mode: no sign-in, loopback only. Holds a password: never shown by the Console or the API. To a database on another server, it ends in `?sslmode=verify-full`, with `&sslrootcert=` and the path of your authority's certificate. |
| `APELORA_DATABASE_MIGRATE_ON_START` | Recommended: `0` | `1` | `0`: only `apelora-control-plane migrate` changes the tables, and a service whose database needs a newer schema stops and says to run it. `1`, the old behaviour, is deprecated: a service that signs in as the owner upgrades the tables when it starts. While it is not set, each start logs a warning. |
| `APELORA_DATABASE_SERVICE_ROLE` | In `migrate.env` | none | The role `migrate` gives the services' rights to: the user in `apelora.env`'s `DATABASE_URL`. Only `migrate` reads it. |
| `APELORA_DATABASE_ALLOW_PLAINTEXT` | No | `0` | `1` lets both services reach PostgreSQL on another server without a verified certificate, with a warning at every start. Only on a network you trust. |
| `APELORA_DATABASE_MAX_CONNECTIONS` | No | `10` | The most connections each service opens to PostgreSQL, besides one to watch the database's standby (up to four while the standby is away). Keep the total over every service, plus a few for backups and `migrate`, below PostgreSQL's `max_connections`, which is 100 unless you changed it. With more than about 500 people who have Apelora open at the same time, set `40` for the control plane. |
| `APELORA_DATABASE_STATEMENT_TIMEOUT_SECS` | No | `30` | PostgreSQL cancels a statement of either service that runs longer than this. Schema changes by `migrate` are never cut off. `0` turns the limit off. |
| `APELORA_INVENTORY_CACHE_SECS` | No | `2` | How long the control plane shows the same reading of what the cluster runs before it asks Incus again. However many people look, one reading serves them. Changes always read Incus first. `0` to `60`; `0` asks Incus for every page. |
| `APELORA_CACHE_URL` | No | none | Only with several control planes: a Redis or Valkey server through which they share that reading. On another server the address starts with `rediss://`. It holds a password, so keep it in a file only the service can read. Apelora works without the server. |
| `APELORA_INCUS_URL` | **Yes** | none | The API addresses of the cluster's members, separated by commas, tried in that order. Give at least two: Apelora talks to one member at a time and moves to the next when that member stops answering, so losing it does not stop Apelora. Each member must answer on the address you give (its `core.https_address`). Without the setting, Apelora uses a simulated cluster. |
| `APELORA_INCUS_MEMBER_DISCOVERY` | No | `on` | `on`: Apelora also reads the members' addresses from Incus and tries them after the ones in `APELORA_INCUS_URL`. Set `off` when those addresses are on a network Apelora must not reach. |
| `APELORA_INCUS_CLIENT_CERT`, `_KEY` | **Yes** | none | The restricted deploy identity. Both services use it. |
| `APELORA_INCUS_SERVER_CERT` | **Yes** | none | The cluster's certificate. Apelora accepts that exact certificate and nothing else. Every member presents it, so the one file is right for every address in `APELORA_INCUS_URL`. |
| `APELORA_INCUS_TLS_SERVER_NAME` | **Yes** when `APELORA_INCUS_URL` is an address | the URL's host | The name to check inside the cluster's certificate, which names the first member's host, not its address. |
| `APELORA_DEPLOY_PROJECTS` | Recommended | `apelora` | The Incus projects Apelora may deploy into. Control plane only. |
| `APELORA_PLANE_PROJECT` | Recommended | the first of `APELORA_DEPLOY_PROJECTS`, else `apelora` | The Incus project that holds this plane's record: its id and epoch, which stop a second copy of Apelora, such as one restored from a backup, from changing the cluster ([ADR 0027](../adr/0027-one-plane-drives-a-cluster.md)). Both services read it, so it belongs in `apelora.env`; the worker does not load `control-plane.env`. The deploy identity must reach the project. |
| `APELORA_INCUS_ADMIN_CLIENT_CERT`, `_KEY` | Recommended | none | The unrestricted admin identity, control plane only: join tokens, evacuation, moves, preparing projects. Without it, those actions are refused. The worker never reads these settings. |
| `APELORA_API_ADDR` | No | `127.0.0.1:8080` | Where the API listens. Keep loopback with the web server on the same host. Any other address needs TLS of its own or a declared proxy (below). |
| `APELORA_NETWORK_UPLINK` | With OVN | none | The uplink for per-application OVN networks. Without it, applications share their project's network and the connections you draw are not enforced. Control plane only. |
| `APELORA_SERVICE_ADDRESSES` | With OVN | none | The service-address ranges: IPv4 /16 to /30, or IPv6 /112 to /126, separated by commas. Without it, modules get no service addresses. Control plane only. |
| `APELORA_VOLUME_POOL` | Recommended | none | The pool for `data-local` volumes. Without it, designs with volumes are refused (preflight warns). |
| `APELORA_SHARED_POOL` | For replicated volumes | none | The `lvmcluster` pool for `data-replicated` volumes ([storage pools](incus-storage.md)). |
| `APELORA_BACKUP_POOL` | For backups | none | The pool volume backups are copied to ([a pool for backups](incus-storage.md#2-a-pool-for-backups-optional)). Both services read it: the control plane for backups people start and before a restore, the worker for scheduled backups. Without it, backups are refused. |
| `APELORA_EXPORT_DIR` or `APELORA_EXPORT_STORE_URL`, `APELORA_EXPORT_AGE_RECIPIENTS`, `APELORA_IMPORT_DIR` | For exports of volume backups | none | The mounted directory on your organisation's storage, or the object store with object lock (with `APELORA_EXPORT_STORE_BUCKET`, the two key files and `APELORA_EXPORT_RETAIN_DAYS`), that backups are exported to, encrypted with `age` to the public keys in the recipients file, and the worker's directory of decrypted exports to import. Both services read `APELORA_EXPORT_DIR`; the other two are the worker's. The set-up, including the `age` program and the worker's `ReadWritePaths=` drop-in, is in the [volumes runbook](../runbooks/volumes.md#export-backups-to-your-organisations-storage). |
| `APELORA_IMAGE_SERVERS` | Recommended | `any` | Where instances may get their images. With `any`, the default, image sources are **unrestricted**: a design may use any image server its module classes name, on the internet included. Set `mirrors-only`, with `APELORA_IMAGE_MIRRORS`, so that images come only from your own mirrors ([running without internet access](../architecture/DISCONNECTED.md)). Both services read it. |
| `APELORA_IMAGE_REGISTRIES` | No | Docker Hub, `ghcr.io`, `quay.io` | The container registries in which people can look up [images of their own](deploying-applications.md#run-an-image-of-your-own), as `https://` addresses separated by commas, or `none`. For a lookup, the control plane asks only these and your mirrors, and the token services and file stores they name. An organisation can keep an account only at one of these. The list does not limit what may be deployed: `APELORA_IMAGE_SERVERS` does. Control plane only. |
| `APELORA_IMAGE_CHECK_HOURS` | No | `24` | How often the control plane asks the registries whether deployed images of your own have a [newer build](deploying-applications.md#take-a-newer-image). Hours, 1 to 720. `0` turns it off. |
| `APELORA_LOG_FORMAT` | No | `text` | `json` for structured logs. |
| `APELORA_TLS_CERT`, `APELORA_TLS_KEY` | Only without the web server | none | HTTPS served by the control plane itself. |
| `APELORA_BEHIND_PROXY`, `APELORA_TRUSTED_PROXIES` | Only when the web server is on another host | `0`, this host itself | Declares the TLS-terminating proxy, and which proxy's `X-Forwarded-For` to believe for rate limits. A web server on this host is believed without a setting. |

Every other setting, with its default, is in the [settings reference](../architecture/SETTINGS.md); `apelora-control-plane settings` prints the same list. Sign-in with an identity provider is set up later in the Console ([signing in](signing-in.md)).

The worker never reads the admin settings, and with them in `control-plane.env` its unit does not load them at all. It still runs as the same account as the control plane, so it could open the admin key file itself. To hide that file from the worker, add a drop-in for the worker only (tried with `v0.1.0-alpha.16` in a container on a workstation; not yet on the lab or a production host):

```sh
mkdir -p /etc/systemd/system/apelora-deployment-worker.service.d
printf '[Service]\nInaccessiblePaths=/etc/apelora/admin.key\n' >/etc/systemd/system/apelora-deployment-worker.service.d/no-admin.conf
```

## 6. Create the tables and start the services

1. **Create Apelora's tables** and give the service role its rights. `migrate` signs in as the owner with the settings from `migrate.env`, so the owner's password appears neither on a command line nor in your shell history:

   ```sh
   bash -c 'set -a; . /etc/apelora/migrate.env; set +a; exec /usr/local/bin/apelora-control-plane migrate'
   ```

   Good:

   ```text
   Applied <n> migration(s), 1 to <m>. The database schema is now at migration <m> (apelora 0.1.0-alpha.37).
   New installation: changes to infrastructure and security need a sign-in with a second factor (access policy administrators-need-a-second-factor). API tokens are exempt.
   Granted the services' privileges to apelora_service: read and write Apelora's tables, append to the audit trail, no schema changes.
   ```

   The numbers and the version are those of your release. The line *New installation* comes only the first time, from `v0.1.0-alpha.25`. Administrators then need [two-step sign-in](signing-in.md#two-step-sign-in) or a provider with multi-factor sign-in; the API token of step 8 does not. Running the command again is safe: it applies nothing and gives the rights again.

   Releases up to `v0.1.0-alpha.13` have no `migrate` command. They print `error: unknown arguments: migrate`. Those releases create the tables themselves when they start, and they need the owner's rights to do it. With such a release, put the owner in `apelora.env` instead: in `DATABASE_URL`, replace `apelora_service` and its password with `apelora` and `DB_OWNER_PASSWORD`. Later, after you upgrade to a newer release, [give the services their own role](#give-the-services-a-role-of-their-own).

2. **Start the services.** The units (from step 3.6) run each program as `apelora`, load the environment files from step 5, restart it after a failure, and confine it (read-only system, no access to home directories, private `/tmp`, no new privileges).

   ```sh
   systemctl daemon-reload
   systemctl enable --now apelora-control-plane apelora-deployment-worker
   sleep 3
   systemctl is-active apelora-control-plane apelora-deployment-worker
   curl -fsS http://127.0.0.1:8080/api/v1/health; echo
   ```

   Good: `active` twice, and an answer with `"status":"ok"`, `"provider":"incus"`, `"auth":"tokens"` and `"incus":{"connected":true}`. If Incus is not connected yet, wait 15 seconds (the answer is cached) and ask again. `journalctl -u apelora-control-plane -n 20` should show `control plane listening`.

If `systemctl is-active` says `activating` or `failed`, read `journalctl -u apelora-control-plane -n 20`, and see [if something goes wrong](#if-something-goes-wrong).

Releases after `v0.1.0-alpha.13` also answer readiness, for a load balancer or a service manager:

```sh
curl -fsS http://127.0.0.1:8080/api/v1/ready; echo
curl -fsS http://127.0.0.1:9471/readyz; echo
```

Good: `{"status":"ready"}` twice. Each answers `503` with `"code":"not_ready"` while its database does not answer or while it is stopping. `/api/v1/health` answers whenever the control plane runs: use it to see that the process is alive, and `/api/v1/ready` to decide whether to send it requests. On `v0.1.0-alpha.13` and earlier both readiness addresses answer `404`.

You can run several workers at once (on this host or others): they share the job queue safely. On another host, a worker needs `apelora.env`, the deploy identity, `cluster.crt`, and `db-ca.crt` if PostgreSQL uses TLS. Never copy `control-plane.env` or the admin key to it.

## 7. Serve the Studio and the Console

The two screens are static files. NGINX serves them over HTTPS, each on its own host name, and passes `/api/` on each to the control plane, so every browser talks to one origin.

1. **Install NGINX and the screens:**

   ```sh
   apt-get install -y nginx
   cd /root/apelora-$TAG
   tar -xzf apelora-studio-$TAG.tar.gz -C /srv/apelora/studio
   tar -xzf apelora-fabric-console-$TAG.tar.gz -C /srv/apelora/console
   ls /srv/apelora/studio/index.html /srv/apelora/console/index.html
   ```

2. **Your host names.** The example configuration uses `studio.example.internal` and `console.example.internal`. Set your two names, and put them in the file. With the example names, the `sed` line changes nothing:

   ```sh
   STUDIO_HOST=studio.example.internal CONSOLE_HOST=console.example.internal
   sed -i "s/studio\.example\.internal/$STUDIO_HOST/g; s/console\.example\.internal/$CONSOLE_HOST/g" /etc/apelora/serve/apelora.conf
   grep -n 'server_name\|ssl_certificate' /etc/apelora/serve/apelora.conf
   ```

   Good: your names after `server_name`, and certificate files named after them, for example `/etc/apelora/tls/console.example.internal.crt`.

3. **The TLS certificates.** Put each name's certificate and key in `/etc/apelora/tls/`, named after the host name, as the configuration now expects:

   ```text
   /etc/apelora/tls/<STUDIO_HOST>.crt     root:root 0644   the certificate, then any intermediate certificates
   /etc/apelora/tls/<STUDIO_HOST>.key     root:root 0600
   /etc/apelora/tls/<CONSOLE_HOST>.crt    root:root 0644
   /etc/apelora/tls/<CONSOLE_HOST>.key    root:root 0600
   ```

   With your **organisation's own certificate authority**: the `.crt` file holds the server certificate followed by the intermediate certificates (not the root), and people's browsers must trust your root, as they do for your other internal sites. Apelora itself does not need it. NGINX reads these files; Apelora does not manage or renew them. [Certificates and names](certificates-and-names.md) covers renewing them, and making Apelora trust your authority for its own connections. For a trial only, a self-signed certificate (browsers will warn), in the same shell as step 2:

   ```sh
   for h in "$STUDIO_HOST" "$CONSOLE_HOST"; do
     openssl req -x509 -newkey ec -pkeyopt ec_paramgen_curve:prime256v1 -nodes -days 30 -subj "/CN=$h" \
       -addext "subjectAltName=DNS:$h" -keyout /etc/apelora/tls/$h.key -out /etc/apelora/tls/$h.crt
   done
   chmod 0644 /etc/apelora/tls/*.crt; chmod 0600 /etc/apelora/tls/*.key
   ls -l /etc/apelora/tls
   ```

4. **Turn the site on.** Debian's NGINX reads every file in `/etc/nginx/sites-enabled/` (its `nginx.conf` has `include /etc/nginx/sites-enabled/*;`). Link Apelora's file there and remove the default site:

   ```sh
   ln -sfn /etc/apelora/serve/apelora.conf /etc/nginx/sites-enabled/apelora.conf
   rm -f /etc/nginx/sites-enabled/default
   nginx -t && systemctl reload nginx
   ```

   Good: `syntax is ok` and `test is successful`. Reload even if NGINX was already running: the package starts its default site when it is installed, and only a reload brings port 443 up. If `nginx -t` says `cannot load certificate "/etc/apelora/tls/….crt"`, the certificate files are not named after your host names: go back to steps 2 and 3.

   If this host is a cluster member with the host firewall from [install Incus, step 3.4](install-incus.md#34-firewall), that firewall drops ports 80 and 443. Add the line for the Apelora host that the step gives, then `nft -c -f /etc/nftables.conf && systemctl reload nftables`.

5. **DNS.** Create `A` (and `AAAA`, if you use IPv6) records for both names pointing at the Apelora host's address, in your DNS. Check: `getent hosts $CONSOLE_HOST`. For a trial without DNS records, add a line with the host's address and both names to `/etc/hosts` on each machine whose browser will be used, for example `10.0.10.5 studio.example.internal console.example.internal`.

What the three files do:

- `apelora.conf`: port 80 only redirects to HTTPS. One `server` block per screen, each with its certificate, serving its directory: files under `/assets/` carry a content hash in their name and are cached for a year; everything else is the application, never cached, so an upgrade takes effect at once. `$apelora_sign_in_origins` lists identity-provider origins the browser may contact (empty until you add one: [signing in](signing-in.md)).
- `api-proxy.conf`: passes `/api/`, and exactly `/metrics` for a metrics collector (it still needs a token), to `127.0.0.1:8080`. It sets `Host`, replaces `X-Forwarded-For` with the client's address (a client cannot add its own), passes websocket upgrades for terminal sessions with a timeout above their one-hour limit, never buffers or caches answers, and limits request bodies to 4 MB. A file copied into a module may be larger: the control plane limits it (`APELORA_CONSOLE_FILE_MAX_MIB`), and the proxy passes it on without keeping it.
- `web-security-headers.conf`: a content security policy that lets the screens load nothing from anywhere but their own origin (so they work without internet access), plus `nosniff`, no referrer, no framing and HSTS. Keep these headers.

**Check** from any machine whose browser will be used:

```sh
curl -fsS "https://$CONSOLE_HOST/api/v1/health"; echo
curl -fsS -o /dev/null -w '%{http_code}\n' "https://$STUDIO_HOST/"
```

Good: the same health answer as in step 6, and `200`. Add `--cacert <your root>.crt` if the machine does not trust your CA yet, or `-k` for a self-signed trial certificate.

## 8. Create the first administrator and sign in

The first administrator signs in with an **API token** made on the host. Make it with the settings loaded from the environment file, so that the database password appears neither on a command line nor in your shell history:

```sh
bash -c 'set -a; . /etc/apelora/apelora.env; set +a; exec /usr/local/bin/apelora-control-plane token create --name first-admin --role fabric-admin --expires-in-days 30'
```

Good:

```text
Created token 6f1c… (first-admin, role fabric-admin (legacy), expires in 30 days). It is shown only once:
apl_…
```

With `APELORA_LOG_FORMAT=json`, a log line in JSON may come first; the token is still the last line. Copy it straight into the sign-in page; it is not shown again. (Loading the file with `.` works because step 5 used a password with no characters the shell treats specially.)

1. Open `https://console.example.internal/` (your `CONSOLE_HOST`). The sign-in page asks for an **API token**:

   <p align="center">
     <img src="../screenshots/22-console-sign-in-1440x900.png" alt="Fabric Console sign-in page with an API token field and a Sign in button" width="720">
   </p>

2. Paste the token and choose **Sign in**. The Console opens on its overview. The header says **Connected**, and the overview's **Incus cluster** row says **Connected · Incus 7.7** (your release). The **Cluster members** table lists every member as **Online**.

Keep the token for steps 9 and 10. Step 10 ends with revoking it.

## 9. Run preflight

Preflight checks, read-only, that the cluster is ready for Apelora. Open **Servers → Preflight** in the Console (`https://console.example.internal/#/servers/preflight`), or ask the API with your token:

```sh
read -rs -p 'Token: ' TOKEN; echo
curl -fsS -H "Authorization: Bearer $TOKEN" "https://$CONSOLE_HOST/api/v1/preflight" | jq -r '.overall, (.checks[] | "\(.status)\t\(.id)\t\(.detail)")'
```

Good: overall `pass`, or `warn` only for checks you expect, and `not-checked` for the two that cannot be measured through Incus. With internet access and no image mirrors, the overall answer is `warn` because of `image-mirrors`. Add `-k` to `curl` for a self-signed trial certificate, as in step 7.

| Check | Passes when | If not |
|---|---|---|
| `incus-version` | The server runs Incus 7.7 or later | **Warn** below 7.7 (published security advisories): upgrade every member. **Fail** below 7.0. |
| `kernel-version` | Linux 6.12 or later | **Fail**: upgrade the kernel or the operating system. |
| `api-extensions` | Incus offers `instance_create_start` and `operation_wait` | **Fail**: the Incus release is too old. |
| `oci` | Incus offers `instance_oci` | **Warn**: modules that run as OCI application containers cannot be deployed. |
| `members` | The cluster lists members, all online | **Warn** for a single server (no failover) or a member not online: [cluster list](form-the-cluster.md#4-check-the-cluster). |
| `project-<name>` | Each project in `APELORA_DEPLOY_PROJECTS` is visible to the deploy identity and restricted | **Fail**: create it, or grant it to the deploy certificate ([the project](apelora-project.md)); **warn** when it is not restricted. |
| `storage` | At least one pool is ready | **Fail**: [storage pools](incus-storage.md). |
| `volume-pool` | `APELORA_VOLUME_POOL` names a ready pool | **Warn** when unset (designs with volumes are refused); **fail** when it names a pool that is not ready. |
| `network` | At least one managed network is ready | **Warn**: instances need a network from a profile. |
| `image-mirrors` | Mirrors are set and only mirrors may be used | **Warn** with no mirrors: fine with internet access. Without internet access, see [running without internet access](../architecture/DISCONNECTED.md). |
| `clock`, `latency` | never: always `not-checked` | Incus does not report them. Check `timedatectl` on each member, and keep members within 10 ms. |

## 10. Deploy a first application

Prove the whole chain, Studio to Incus, by deploying NGINX. Follow [your first application](first-application.md) on `https://studio.example.internal/studio/applications` (your `STUDIO_HOST`), signed in with your token, through **step 8, Watch it run**. In short: connect with the header chip **This browser · not connected** and your token; **New application** named `hello-web` from **A blank canvas**; drag **NGINX** onto the canvas; set its **Replicas** to `2`; publish a version; **Deploy…**, **Review deployment**, **Preview changes**, **Deploy 2 changes**.

Good: both jobs `succeeded`, and the application **Running**. Check it from Incus too, on any member:

```sh
incus list --project apelora -c nsL4
```

Good: `hello-web-nginx-01` and `hello-web-nginx-01-r2`, both `RUNNING`, on two different members, each with an address. Then shut it down and archive it, as in the tutorial's step 10. Archiving keeps its two instances in Incus, stopped.

Then hand over to personal accounts:

1. **Set up how people sign in** from now on (an identity provider, a directory or local accounts), and give yourself a personal account with the administrator role: [signing in](signing-in.md).
2. **Check that you can make changes** with that account. Sign in with it and open the overview. If it says **Set up two-step sign-in to make changes**, do that now. If it says **Sign in with a second factor to make changes**, see [the first administrator who signs in with a provider](signing-in.md#the-first-administrator-who-signs-in-with-a-provider), or, for a directory, [section 7 there](signing-in.md#7-directories-ldap-over-tls). Keep the bootstrap token until neither message shows.
3. **Revoke the bootstrap token.** Find its id, then revoke it, with the settings loaded the same way as `token create`:

   ```sh
   bash -c 'set -a; . /etc/apelora/apelora.env; set +a; exec /usr/local/bin/apelora-control-plane token list'
   ID=885518ca-5144-40ac-b357-d5fc3073757d     # the id on the first-admin line
   bash -c "set -a; . /etc/apelora/apelora.env; set +a; exec /usr/local/bin/apelora-control-plane token revoke $ID"
   ```

   Good: `Revoked token <id>`. The token is refused from then on (`401`).

If a job fails with an Incus error, the deploy identity cannot use its project or a pool is missing: run preflight again, and see [troubleshooting](#if-something-goes-wrong).

## 11. Add servers later

1. In the Console, open **Servers → Machines and join tokens**. Register the machine and approve it. The Console shows a single-use join token.
2. On the new server, after [install Incus](install-incus.md) and the OVN packages, run `scripts/enrol/enrol-member.sh` with that token. It joins the cluster and keeps the server out of placement.
3. Admit the server in the Console after its checks pass.

The full procedure: [add a server to the cluster](../runbooks/member-join.md).

## 12. Harden the installation

Before the installation runs anything you depend on, work through [harden an Apelora installation](hardening-apelora.md). It takes you in order through the host firewall, the services' confinement, TLS on every connection, the two database roles, sign-in with a second factor, turning API tokens off, approvals, terminal sessions, the audit trail, backups, metrics, image mirrors and Incus, with a check for each. It also lists what Apelora cannot protect yet.

## Upgrading Apelora

**Use the upgrade command.** From `v0.1.0-alpha.24`, `apelora-upgrade` does everything in this section: it downloads and checks the release, backs up the database, installs it, checks that it works, and puts the previous release back if it does not. It can also run every night. See [upgrade Apelora](../runbooks/upgrade-apelora.md).

The rest of this section does the same by hand, in two ways. Both replace the two programs and the two screens, and both start with a database backup: `apelora-control-plane migrate` upgrades the database's tables before the services start, and that cannot be undone. Every release's notes say what changed and whether a setting changed.

Both routes run `migrate` with the owner's connection from `/etc/apelora/migrate.env`. An installation made before that file existed has none. Its services sign in as the owner, so load `/etc/apelora/apelora.env` in that command instead, and after the upgrade [give the services a role of their own](#give-the-services-a-role-of-their-own).

**Going back without a restore.** From the first release after `v0.1.0-alpha.16`, every change to the tables follows one rule: a release only adds to them, and something is removed only in a later release, once the release before it no longer uses it. A release made with this rule therefore keeps working on tables that the next release upgraded. If you go back to it and it starts, you need no restore, and nothing written since the upgrade is lost. If it stops with `the database's schema is newer than this program`, the newer release removed something it uses, and you restore the backup as the steps below say. Releases up to `v0.1.0-alpha.16` refuse any newer tables, so going back to one of them always needs the restore. The release notes say when an upgrade removes something.

**The plane record.** From the first release after `v0.1.0-alpha.17`, the worker records this installation in Incus at its first start: an id and an epoch in the profile `apelora-plane` of one project ([ADR 0027](../adr/0027-one-plane-drives-a-cluster.md)). Nothing needs doing when your deploy project is `apelora`. When it is another project, add `APELORA_PLANE_PROJECT=<that project>` to `/etc/apelora/apelora.env` before you start the upgraded services. The worker does not load `control-plane.env`, so it would otherwise look for the record in `apelora`, which the deploy identity cannot reach, and change nothing until the setting is there.

- **With the upgrade bundle.** Releases after `v0.1.0-alpha.12` carry one bundle per architecture, `apelora-bundle-<tag>-<arch>.tar.gz`, with the programs and the screens in one archive. A maintainer signs it after the release is published, and the signature is attached next to it as `apelora-bundle-<tag>-<arch>.sig`. `scripts/ops/upgrade.sh` checks that signature against the release keys you trust before it unpacks anything, installs the files, and keeps the previous ones so you can put them back. The same route works without internet access: [update without internet access](../runbooks/offline-update.md).
- **By hand from the release archives.** This works for every release, including one whose bundle is not signed yet and releases up to `v0.1.0-alpha.12`, which have no bundle.

### Trust the release keys

Do this once. The bundle route needs it.

**No release key is published yet.** The lines below are placeholders, and `verify.sh` refuses them. Until the keys are published in `SECURITY.md`, upgrade by hand.

1. **Copy the release keys** into `/etc/apelora/allowed_signers`. These are the keys that may sign Apelora's bundles, in OpenSSH's `allowed_signers` format:

   <!-- apelora-release-signers:start -->
   ```text
   apelora-release-1 namespaces="apelora-release" sk-ssh-ed25519@openssh.com PLACEHOLDER-NOT-A-KEY-primary-release-key-not-published-yet
   apelora-release-2 namespaces="apelora-release" sk-ssh-ed25519@openssh.com PLACEHOLDER-NOT-A-KEY-backup-release-key-not-published-yet
   ```
   <!-- apelora-release-signers:end -->

   The first line is the key the maintainers use. The second is its backup.
2. **Compare them with `SECURITY.md` in the repository.** This page and that file are published separately, so one changed copy cannot change both:

   ```sh
   curl -fsS https://raw.githubusercontent.com/Apelora/apelora-fabric/main/SECURITY.md | sed -n '/apelora-release-signers:start/,/apelora-release-signers:end/p'
   cat /etc/apelora/allowed_signers
   ```

   Good: the same two key lines. Stop if they differ.
3. **Install the upgrade scripts.** They are in the install files archive (step 3.6) of releases after `v0.1.0-alpha.12`. Take them from the release you run now. If that is `v0.1.0-alpha.12` or earlier, take them from the new release's install files, after the checks of steps 3.3 and 3.4.

   ```sh
   SRC=/root/apelora-$TAG/apelora-install-files-$TAG
   install -D -m 0755 "$SRC/scripts/ops/upgrade.sh" /usr/local/lib/apelora/scripts/ops/upgrade.sh
   install -D -m 0755 "$SRC/scripts/release/verify.sh" /usr/local/lib/apelora/scripts/release/verify.sh
   ```

   `upgrade.sh` runs `verify.sh` from the same tree, so keep the two paths as they are.

### With the upgrade bundle

1. **Set the values,** with the new release's tag:

   ```sh
   TAG=v0.1.0-alpha.37
   ARCH=$(uname -m)
   SCRIPTS=/usr/local/lib/apelora/scripts
   BUNDLE=/srv/apelora-releases/apelora-bundle-$TAG-$ARCH.tar.gz
   PREFIX=/usr/local/share/apelora
   APELORA_SIGNERS=/etc/apelora/allowed_signers
   mkdir -p /srv/apelora-releases "$PREFIX"
   ```

   `PREFIX` is where `upgrade.sh` keeps the installed files and the previous ones. It is not where the services run from.
2. **Back up the database** ([back up and restore](../runbooks/apelora-database-backup.md)), and set `BACKUP` to the dump's full path, for example `BACKUP=/srv/apelora-backups/apelora-before-$TAG.dump`.
3. **Download the bundle, its signature and the checksum file:**

   ```sh
   cd /srv/apelora-releases
   BASE=https://github.com/Apelora/apelora-fabric/releases/download/$TAG
   for f in apelora-bundle-$TAG-$ARCH.tar.gz apelora-bundle-$TAG-$ARCH.sig SHA256SUMS-services-$ARCH; do curl -fLO "$BASE/$f"; done
   ```

   If `curl` reports `404` for the `.sig`, the maintainers have not signed this release yet. Wait for the signature, or upgrade by hand.
4. **Check the checksum and where it was built:**

   ```sh
   sha256sum --check --ignore-missing SHA256SUMS-services-$ARCH
   gh attestation verify apelora-bundle-$TAG-$ARCH.tar.gz --repo Apelora/apelora-fabric
   ```

   Good: `apelora-bundle-…: OK` and `Verification succeeded!`. The `gh` check is the same as in step 3.4.
5. **Check the signature:**

   ```sh
   "$SCRIPTS/release/verify.sh" "$BUNDLE" "$APELORA_SIGNERS"
   ```

   Good: `VERIFIED: <n> files match SHA256SUMS, signed by apelora-release-1 (apelora-release)`. Stop if it says `NOT VERIFIED`: the message names what failed.
6. **See the plan.** This dry run changes nothing:

   ```sh
   BUNDLE=$BUNDLE PREFIX=$PREFIX BACKUP=$BACKUP "$SCRIPTS/ops/upgrade.sh"
   ```

   Good: the steps in order and `version in this bundle: v0.1.0-alpha.37`.
7. **Stop the worker, then the control plane:**

   ```sh
   systemctl stop apelora-deployment-worker
   systemctl stop apelora-control-plane
   ```

   Running instances are not affected. From the first release after `v0.1.0-alpha.13`, the control plane stops cleanly on `systemctl stop`: it stops taking connections, ends open terminal sessions with the reason "the control plane is stopping", and gives requests in progress up to 20 seconds, within the unit's 30-second stop timeout.
8. **Install the bundle under `PREFIX`:**

   ```sh
   APPLY=1 APELORA_SIGNERS=$APELORA_SIGNERS BUNDLE=$BUNDLE PREFIX=$PREFIX BACKUP=$BACKUP "$SCRIPTS/ops/upgrade.sh"
   ```

   It checks the bundle again, on its own copy, and copies nothing if that check fails. Good: `upgrade: installed v0.1.0-alpha.37 under /usr/local/share/apelora …`.
9. **Put the programs and the screens in place:**

   ```sh
   install -m 0755 "$PREFIX/bin/apelora-control-plane" "$PREFIX/bin/apelora-deployment-worker" "$PREFIX/bin/apelora-dns" /usr/local/bin/
   find /srv/apelora/studio /srv/apelora/console -mindepth 1 -delete
   cp -R "$PREFIX/web/studio/." /srv/apelora/studio/
   cp -R "$PREFIX/web/console/." /srv/apelora/console/
   ```

10. **Compare the units and web server files** with the new release's install files, as in step 5 of the route by hand.
11. **Upgrade the tables,** as in step 6 of the route by hand.
12. **Start the control plane, then the worker, and check the version,** as in steps 7 and 8 of the route by hand.

**To go back:** stop the worker, then the control plane. Restore the database from step 2's backup, with the owner's connection ([update without internet access](../runbooks/offline-update.md), section 7). Run `APPLY=1 ROLLBACK=1 PREFIX=$PREFIX "$SCRIPTS/ops/upgrade.sh"`, which puts the previous files back under `PREFIX`, and repeat step 9. If the previous release is `v0.1.0-alpha.13` or earlier, put the owner's `DATABASE_URL` line from `migrate.env` into `apelora.env`: those releases change the tables when they start, and the service role may not. Then start the control plane and the worker. Restore the database first, unless the previous release is one that keeps working on the upgraded tables (see [going back without a restore](#upgrading-apelora)): an older control plane otherwise refuses a database that a newer one has upgraded.

### By hand from the release archives

1. **Back up the database** ([back up and restore](../runbooks/apelora-database-backup.md)), and keep the previous release's archives.
2. **Download and check** the new release: steps 3.1 to 3.4 with the new `TAG`.
3. **Stop the worker, then the control plane:**

   ```sh
   systemctl stop apelora-deployment-worker
   systemctl stop apelora-control-plane
   ```

   Running instances are not affected.
4. **Install** the new programs and screens (step 3.5, then replace the screens' files):

   ```sh
   find /srv/apelora/studio /srv/apelora/console -mindepth 1 -delete
   tar -xzf apelora-studio-$TAG.tar.gz -C /srv/apelora/studio
   tar -xzf apelora-fabric-console-$TAG.tar.gz -C /srv/apelora/console
   ```

5. **Compare the units and web server files** of the new release with yours:

   ```sh
   tar -xzf apelora-install-files-$TAG.tar.gz
   SRC=/root/apelora-$TAG/apelora-install-files-$TAG
   for f in apelora-control-plane.service apelora-deployment-worker.service; do diff -u "/etc/systemd/system/$f" "$SRC/infra/systemd/$f"; done
   for f in apelora.conf api-proxy.conf web-security-headers.conf; do diff -u "/etc/apelora/serve/$f" "$SRC/infra/serve/$f"; done
   ```

   No output means nothing changed. `apelora.conf` always differs by the host names you set in step 7.2. Where a file changed, install the new one as in step 3.6, and for `apelora.conf` set your host names again (step 7.2). After a unit changed, run `systemctl daemon-reload`. For releases up to `v0.1.0-alpha.12`, take the files from the raw URLs in step 3.6 into a directory of your own and compare against that.
6. **Upgrade the tables** with the new control plane, signed in as the database owner:

   ```sh
   bash -c 'set -a; . /etc/apelora/migrate.env; set +a; exec /usr/local/bin/apelora-control-plane migrate'
   ```

   Good: `Applied <n> migration(s) …`, or `The database schema is current …` when the release has no new migrations, then `Granted the services' privileges to apelora_service …`. If a migration fails, `migrate` stops with the error, and the services must not be started: go back (below). The release `v0.1.0-alpha.13` and earlier have no `migrate`: they upgrade the tables when they start, so skip this step for them.
7. **Start the control plane, then the worker**, and check them (step 6.2). Reload the browser tabs. A service that finds tables older than it needs stops at start, and its log says to run `apelora-control-plane migrate`.
8. **Check the version** the control plane reports:

   ```sh
   curl -fsS http://127.0.0.1:8080/api/v1/health | jq -r .version
   echo "${TAG#v}"
   ```

   Good: the same line twice, for example `0.1.0-alpha.37`. The Console shows the same version under **Administration → System**, on the **Apelora control plane** row. A release up to `v0.1.0-alpha.12` always reports `0.0.0`; for those, the `TAG` you installed is the record of the version.

To go back: stop both, put back the previous programs and screens, restore the database from step 1's backup with the owner's connection (not needed when the previous release keeps working on the upgraded tables, see [going back without a restore](#upgrading-apelora)) ([update without internet access](../runbooks/offline-update.md), section 7), and start them. If the previous release is `v0.1.0-alpha.13` or earlier, first put the owner's `DATABASE_URL` line from `migrate.env` into `apelora.env`, as for the bundle route.

### Give the services a role of their own

Installations made with `v0.1.0-alpha.13` or earlier have one database role, which owns the database, and both services sign in as it. Each start then logs `APELORA_DATABASE_MIGRATE_ON_START is not set …`. This section moves the services to a role that cannot change the tables or the audit trail, as step 2 now sets up. Do it once, after you have upgraded to a release that has `apelora-control-plane migrate`. The services keep running until step 5. The commands are for Debian 13 with PostgreSQL on the Apelora host. With PostgreSQL on another server, run step 1 there, and add `apelora_service` to the `hostssl` line in `pg_hba.conf`.

1. **Create the service role** as the PostgreSQL superuser. Its password goes to `psql` on standard input:

   ```sh
   DB_USER=apelora_service
   DB_PASSWORD=$(openssl rand -hex 24)
   sudo -u postgres psql -v ON_ERROR_STOP=1 <<EOF
   CREATE ROLE $DB_USER LOGIN PASSWORD '$DB_PASSWORD';
   EOF
   ```

   Good: `CREATE ROLE`. Keep this shell open until step 4.
2. **Write `/etc/apelora/migrate.env`** from the owner's connection, which is in `apelora.env` today:

   ```sh
   umask 077
   { echo '# Read by apelora-control-plane migrate only. No unit loads this file.'
     grep '^DATABASE_URL=' /etc/apelora/apelora.env
     echo "APELORA_DATABASE_SERVICE_ROLE=$DB_USER"; } >/etc/apelora/migrate.env
   chown root:root /etc/apelora/migrate.env && chmod 0600 /etc/apelora/migrate.env
   grep -c = /etc/apelora/migrate.env
   ```

   Good: `2`.
3. **Give the service role its rights:**

   ```sh
   bash -c 'set -a; . /etc/apelora/migrate.env; set +a; exec /usr/local/bin/apelora-control-plane migrate'
   ```

   Good: `The database schema is current …`, then `Granted the services' privileges to apelora_service …`.
4. **Point the services at the new role.** This replaces the user and password in `DATABASE_URL` and keeps the rest of the line. It then turns off schema changes at start:

   ```sh
   cp -p /etc/apelora/apelora.env /etc/apelora/apelora.env.before-service-role
   sed -i -E "s#^DATABASE_URL=(\"?)postgres://[^@]*@#DATABASE_URL=\1postgres://$DB_USER:$DB_PASSWORD@#" /etc/apelora/apelora.env
   grep -q '^APELORA_DATABASE_MIGRATE_ON_START=' /etc/apelora/apelora.env || echo 'APELORA_DATABASE_MIGRATE_ON_START=0' >>/etc/apelora/apelora.env
   grep -c "postgres://$DB_USER:" /etc/apelora/apelora.env
   ```

   Good: `1`. If `apelora.env` already had `APELORA_DATABASE_MIGRATE_ON_START`, set it to `0` by hand.
5. **Restart the control plane, then the worker,** and check them:

   ```sh
   systemctl restart apelora-control-plane
   systemctl restart apelora-deployment-worker
   sleep 3
   systemctl is-active apelora-control-plane apelora-deployment-worker
   journalctl -u apelora-control-plane -n 20 | grep -c MIGRATE_ON_START
   ```

   Good: `active` twice, and `0`: the deprecation warning is gone. If a service does not start, its log names the reason. To go back, copy `/etc/apelora/apelora.env.before-service-role` over `apelora.env` and restart both.
6. **Remove the copy** once both run: `shred -u /etc/apelora/apelora.env.before-service-role`. It holds the owner's password.

## Backups

Back up Apelora's own database from the first day: a daily `pg_dump` with the provided scripts and systemd timers, a weekly restore drill, and optional continuous archiving. The runbook has every step: [back up and restore Apelora's own database](../runbooks/apelora-database-backup.md). Your applications' volumes are backed up by Apelora itself into `APELORA_BACKUP_POOL`, and their backups can be exported, encrypted, to your own storage ([volumes](../runbooks/volumes.md)).

## Uninstalling

Removing Apelora leaves your applications running on Incus; they are then no longer supervised.

If you set up [the upgrade command](../runbooks/upgrade-apelora.md), remove it first, with its nightly timer and the release it kept. Without the timer, the first line prints an error that you can ignore:

```sh
systemctl disable --now apelora-upgrade.timer
rm -f /etc/systemd/system/apelora-upgrade.service /etc/systemd/system/apelora-upgrade.timer /usr/local/sbin/apelora-upgrade
rm -rf /usr/local/lib/apelora /var/lib/apelora-upgrade /var/lib/apelora-upgrade-last.json
```

If you scheduled [the database backups](../runbooks/apelora-database-backup.md#5-schedule-backups-and-drills), run `systemctl disable --now apelora-db-backup.timer apelora-db-restore-drill.timer`, then delete the four `apelora-db-*` files in `/etc/systemd/system/` and the scripts in `/opt/apelora/ops/`. The backups themselves stay in `/srv/apelora-backups`.

Then remove Apelora:

```sh
systemctl disable --now apelora-deployment-worker apelora-control-plane
rm -f /etc/systemd/system/apelora-control-plane.service /etc/systemd/system/apelora-deployment-worker.service
rm -rf /etc/systemd/system/apelora-control-plane.service.d /etc/systemd/system/apelora-deployment-worker.service.d
systemctl daemon-reload
rm -f /etc/nginx/sites-enabled/apelora.conf && systemctl reload nginx
rm -f /usr/local/bin/apelora-control-plane /usr/local/bin/apelora-deployment-worker /usr/local/bin/apelora-dns
rm -rf /srv/apelora /usr/local/share/doc/apelora
shred -u /etc/apelora/*.key && rm -rf /etc/apelora
userdel apelora
```

Delete Apelora's records, on the machine that runs PostgreSQL. **This cannot be undone:** make a last backup first if you may need them.

```sh
sudo -u postgres psql -c 'DROP DATABASE apelora;' -c 'DROP ROLE IF EXISTS apelora_service;' -c 'DROP ROLE apelora;'
```

If that is another server, also delete `/etc/postgresql/17/main/conf.d/apelora.conf` and the `hostssl` line for Apelora in `pg_hba.conf`, and restart PostgreSQL.

Then, on a cluster member, remove Apelora's identities from Incus (`incus config trust list` shows their fingerprints):

```sh
incus config trust remove <fingerprint of apelora-deploy>
incus config trust remove <fingerprint of apelora-admin>
```

Deleting the Incus project (`incus project delete apelora`) is refused while it holds instances, networks or volumes: delete those first, only if you want the applications gone too.

## If something goes wrong

| What you see | Why | What to do |
|---|---|---|
| `refusing to serve plain HTTP on 0.0.0.0:8080: bearer tokens would cross the network unencrypted …`, and the control plane does not start | `APELORA_API_ADDR` is not a loopback address, and neither TLS nor a proxy is declared | With the web server on this host, set `APELORA_API_ADDR=127.0.0.1:8080`. Otherwise set `APELORA_TLS_CERT` and `APELORA_TLS_KEY`, or `APELORA_BEHIND_PROXY=1` with `APELORA_TRUSTED_PROXIES`. |
| `Address already in use` for 8080 | Another program has the port (often a second control plane) | `ss -ltnp 'sport = :8080'` names it. Stop it, or move the API with `APELORA_API_ADDR` and change `api-proxy.conf`'s upstream to match. |
| `refusing to connect to PostgreSQL at … with sslmode=…`, and the service does not start | PostgreSQL is on another server, and `DATABASE_URL` does not ask for a verified certificate | Add `?sslmode=verify-full&sslrootcert=/etc/apelora/db-ca.crt` to `DATABASE_URL` ([on another server](#on-another-server-over-tls)). |
| `sslrootcert … cannot be read` | The authority's file is missing, mistyped, or unreadable by `apelora` | `ls -l /etc/apelora/db-ca.crt`: mode `0644`, under `/etc/apelora`. |
| `InvalidCertificate(UnknownIssuer)` | The server's certificate is not signed by the authority in `sslrootcert`, or an intermediate is missing | Put the issuing authority's certificate in `sslrootcert`. Put the intermediates after the server certificate in `server.crt`. |
| `InvalidCertificate(NotValidForName…)` | The certificate does not name the host in `DATABASE_URL` | Use the name on the certificate in `DATABASE_URL`, or get a certificate with that name or address. |
| `InvalidCertificate(UnsupportedSignatureAlgorithm…)` | The certificate is signed with SHA-1, or its EC key has explicit curve parameters. The `openssl` on macOS makes such certificates by default. | Make the certificate again with `-sha256`, and an RSA key or a named curve. |
| `Tls("server does not support TLS")` | PostgreSQL has `ssl = off` | Step 2 of [on another server](#on-another-server-over-tls). |
| `TLS upgrade required by connect options but SQLx was built without TLS support enabled` | The release is `v0.1.0-alpha.12` or earlier, which cannot encrypt this connection | Install a newer release. Or keep PostgreSQL on the Apelora host and remove `sslmode` ([step 2](#2-postgresql)). |
| Both services stay `activating` and the log says `Error: Database(Configuration(EmptyHost))` | `DATABASE_URL` has no host (`…@:5432/…`), for example after a hand edit or from an older copy of step 5 | Edit `/etc/apelora/apelora.env` and put the host between `@` and `:5432`, for example `@127.0.0.1:5432/`. Then `systemctl restart apelora-control-plane apelora-deployment-worker`. |
| A service stops at start with `the database's schema is older than this program needs …` or `the database has no Apelora schema yet` | `migrate` has not run for this release | Run `migrate` ([step 6.1](#6-create-the-tables-and-start-the-services), or step 6 of an upgrade), then start the service. |
| A service stops at start with `the database's schema is newer than this program …` | An older release was started on a database that a newer one upgraded, for example after going back without restoring the database | Start the newer release again, or restore the backup taken before the upgrade, then start the older one. |
| A service logs `the database's schema is newer than this program: migration(s) … only add to it …` as a warning, and keeps running | A newer release upgraded the tables, and this one still works on them ([going back without a restore](#upgrading-apelora)) | Nothing at once. Upgrade this host's programs to the newer release. |
| A running service stops and logs `stopping: the database's schema changed to one this control plane cannot use` (or `… this worker …`), then exits with status 1 | Another host ran a newer release's `migrate`, and that release removed something this one uses. The service looks at the tables every 15 seconds | Upgrade this host's programs to that release, then start the service. |
| A service stops at start with `the database role apelora_service cannot read and write the table(s) …` | `migrate` ran without `APELORA_DATABASE_SERVICE_ROLE`, or with another role | Check that line in `/etc/apelora/migrate.env`, then run `migrate` again. |
| `migrate` stops with `the database role … may not create tables` | It was run with `apelora.env`, the services' connection | Load `/etc/apelora/migrate.env`, the owner's connection. |
| `migrate` stops with `the role … is a superuser or a member of the database owner's role` | The service role could change the tables, so the separation would mean nothing | Use a plain login role, made as in step 2. |
| `permission denied for schema public` with `v0.1.0-alpha.13` or earlier | Those releases create and upgrade the tables when they start, and the service role may not | Put the owner's `DATABASE_URL` line from `migrate.env` into `apelora.env` while you run them ([step 6.1](#6-create-the-tables-and-start-the-services)). |
| Every start logs `APELORA_DATABASE_MIGRATE_ON_START is not set …` | The installation predates the service role, and the services sign in as the owner | [Give the services a role of their own](#give-the-services-a-role-of-their-own). |
| `503 store_unavailable`, or `the database is not reachable` in the log | PostgreSQL is down, refuses the connection, or the password is wrong | `systemctl status postgresql`; the `psql` check in step 2; percent-encode special characters in the password. |
| Health says `"incus":{"connected":false}` | Apelora cannot reach Incus or is refused | Signed in, **Administration → System** shows the reason; also `journalctl -u apelora-control-plane | grep -i incus`. Then the rows below. |
| `HTTP 401` or `403` from Incus, or the project is "not visible" in preflight | The deploy certificate is not trusted, or not granted the project | `incus config trust list -c ntrp` on a member ([the project and identities](apelora-project.md#4-trust-them)); [deploy identity runbook](../runbooks/deploy-identity.md). |
| `the server certificate is not valid for …`, or `… is valid neither for … nor for "unspecified"; set the TLS server name explicitly` | `APELORA_INCUS_TLS_SERVER_NAME` is missing or does not match the name inside `cluster.crt` | Read the name again ([step 4](#4-put-the-incus-credentials-on-the-host)) and set it. |
| Permission denied reading `/etc/apelora/…` | The `apelora` group cannot read a certificate or key | `chown root:apelora` and `chmod 0640` them (step 4). The environment files stay `root:root`, `0600` (step 5). |
| The service fails reading a file under `/home` or `/root` | The units set `ProtectHome=true` | Keep every file the services read under `/etc/apelora`. |
| Port 443 refuses connections after installing NGINX | NGINX started its default site before Apelora's was linked | `nginx -t && systemctl reload nginx`. |
| `token create` prints `--role is required` or `unknown role` | Roles are the built-in keys `fabric-administrator`, `application-operator`, `application-designer` and `auditor`, and the older names `fabric-admin`, `operator` and `studio-designer` | Give `--role fabric-admin` for the first administrator: it is the role that can also create tokens and manage people. A `fabric-administrator` token holds only the built-in Fabric Administrator role, which cannot. |
| The sign-in page refuses the token | Mistyped, revoked or expired | Make another one (step 8). |
| Every browser hits `429 rate_limited` together | The control plane sees only the proxy's address | Only when the proxy is on another host: set `APELORA_TRUSTED_PROXIES` to its address. |
| Jobs stay *queued* | No worker is running | `systemctl status apelora-deployment-worker`. |

More, with the log lines to look for: [troubleshooting with logs](../runbooks/troubleshooting.md). For the cluster itself: [Incus troubleshooting](incus-troubleshooting.md).

## Keep it healthy

- Keep Apelora current: [upgrade it with one command, or every night by itself](../runbooks/upgrade-apelora.md).
- [Rotate Apelora's Incus certificates](../runbooks/certificates.md) before they expire (90 days, as made in [the project and identities](apelora-project.md)).
- Upgrade Incus one server at a time: [rolling upgrade](../runbooks/incus-rolling-upgrade.md).
- Keep the [runbooks](../runbooks/README.md) at hand.
- Without internet access: [running without internet access](../architecture/DISCONNECTED.md).

## Before you rely on it

- **This page as written, on x86-64:** an automatic test installs the newest published release on a clean Debian 13 virtual machine. The cluster is one Incus server with OVN, and the virtual machine runs on that server, so this is a trial layout, not the recommended one. It types the commands of this page and of the two pages before it, and runs every week and whenever one of the pages changes ([how it works](../development/CI.md#the-installation-guides-as-written)). `v0.1.0-alpha.37` passed twice, once with PostgreSQL 17 on the Apelora host and once with it [on another server](#on-another-server-over-tls): the two database roles, the attestations (checked on another machine), sign-in, preflight apart from the image-mirrors warning, the first application, and [uninstalling](#uninstalling). The certificates were self-signed and the names stood in the hosts file.
- **What has run on the lab:** the control plane and worker against the four-server lab. These units, with one environment file (`root:apelora`, `0640`), and the NGINX example were started on one lab member from the October draft release with Debian 13's PostgreSQL 17 (`scripts/test-cluster/install-units.sh`): both units active under `apelora`, health connected to Incus, the Studio and Console answering over TLS through the proxy. CI also parses the units (`systemd-analyze verify`) and the NGINX files (`nginx -t`). Steps 8 to 10 match what the lab's screen test does through the Studio and the Console.
- **`v0.1.0-alpha.14` on a lab member (11 December 2026):** the published release was installed over that October installation with the same script, as an upgrade: the archives' checksums and attestations checked, the units and NGINX files the same as in the release's install-files archive, the two environment files (`root:root`, `0600`), and one database role that owns the database, so the services applied the schema changes themselves when they started and logged the deprecation warning. Both units ran under `apelora` and reported `0.1.0-alpha.14`; health and readiness answered through the proxy, and the Studio and Console over TLS. `systemctl stop` stopped each service cleanly within a second (exit status 0, the drain in the journal), and each was ready again within a second of `systemctl start`. Nothing was running when they stopped.
- **A published release, by this page:** `v0.1.0-alpha.12` was installed by following steps 1 to 10 as written on a fresh two-server Debian 13 arm64 trial cluster (virtual machines built with the Incus pages), with Apelora on one of the members, Debian's PostgreSQL 17, the step 3.6 files from the tag's raw URLs, and self-signed trial certificates. The attestations were checked on a workstation. Both units ran under `apelora`, the first administrator signed in to the Console in a browser, preflight passed apart from the image-mirrors warning, NGINX ran as two replicas on two members and answered, and everything came back after both machines restarted. The worker's drop-in kept the admin key out of the worker's reach, and the worker ran normally with it.
- **Published `v0.1.0-alpha.22` on an ARM64 lab member.** The running programs, systemd units, NGINX files and both sites' entry pages matched the release archives. Both processes ran as `apelora`. Studio and Console each served their own page and reached the API over HTTPS with the lab certificates. This was an existing installation with one database role.
- **The two database roles:** `migrate`, the service role's rights and the services' start-up checks have run against PostgreSQL 18 on a workstation, with a build from source: the steps 2, 5 and 6.1 commands, `token list` as the service role, and both services started as it. The service role was refused when it tried to delete audit entries or turn off the audit table's protection. A published release has since run with the two roles on Debian's PostgreSQL 17, in the x86-64 test above. Not yet on the lab. [Give the services a role of their own](#give-the-services-a-role-of-their-own) has been checked only in its file edits.
- **The worker's drop-in** (step 5) ran with `v0.1.0-alpha.16` in a privileged container on a workstation, while writing [harden an Apelora installation](hardening-apelora.md): the admin key was an empty, unreadable file inside the worker's namespace, and a path that does not exist stopped the worker with `226/NAMESPACE`. Not yet on the lab or a production host.
- **TLS to PostgreSQL:** the control plane and the worker have connected with `verify-full` to PostgreSQL 18 on another address, with a certificate from a private authority, in a test setup on a workstation. A wrong authority and a wrong name were refused. With a published release and these units, both roles have also connected over TLS 1.3 to PostgreSQL 17 on another machine, in the x86-64 test above. That machine was a container on the same server, and its certificate came from an authority made for the test.
- **What has not:** a production host (issue #17): a machine of its own, certificates from a real authority, real DNS names. Also a database on a physical server of its own, the control plane's drop-in for older units, a stop while requests or a job are running, and an upgrade on such a host (upgrades, going back and restoring the database have been done on the lab and in the x86-64 test, see [upgrade Apelora](../runbooks/upgrade-apelora.md#before-you-rely-on-it)).
- `"version"` in the health answer, and `--version`, give the release without its `v` from the first release after `v0.1.0-alpha.12`. Earlier releases report `0.0.0`; the release you run is then the `TAG` you installed. A build from source that is not a release reports `0.0.0-dev`.
- Releases so far are early previews (alpha versions). Treat your first installation as an evaluation and report what you find.

What has been tested, release by release: [what works today](../architecture/current-state.md).
