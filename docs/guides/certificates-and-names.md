# Certificates and names

For administrators: serve Apelora over HTTPS with your own certificate authority, make every connection Apelora opens trust that authority, see every certificate and when it expires, and how modules find each other. You need a finished installation.

The installation itself is in [install Apelora](installing-apelora.md). This page gathers what exists today about certificates and names. Each part links to the page with the full procedure.

## At a glance

| What | Setting | Where it is read | Changing it |
|---|---|---|---|
| HTTPS for the Studio and the Console | Your web server's configuration (example: `infra/serve/apelora.conf`) | The proxy in front of the control plane | Reload the proxy |
| HTTPS served by the control plane itself | `APELORA_TLS_CERT`, `APELORA_TLS_KEY` | Control plane, at start, and again when the files change or on `SIGHUP` | Replace the files: no restart |
| Your organisation's authorities, for every connection Apelora opens | `APELORA_CA_BUNDLE` | Control plane and worker, at start | Restart both |
| The Incus cluster Apelora talks to | `APELORA_INCUS_TRUST` (`pin` or `ca`), `APELORA_INCUS_SERVER_CERT` (pinned), `APELORA_INCUS_TLS_SERVER_NAME` | Control plane and worker, at start | Pinned: restart both. By authority: nothing |
| The connection to PostgreSQL | `DATABASE_URL` with `sslmode=verify-full`; the authority from `sslrootcert` or the trust bundle | Control plane and worker, at start | Restart both (see [PostgreSQL over TLS](#postgresql-over-tls)) |
| Apelora's own Incus identities | `APELORA_INCUS_CLIENT_CERT`/`_KEY`, `APELORA_INCUS_ADMIN_CLIENT_CERT`/`_KEY` | Control plane (both), worker (deploy only) | [Rotate Apelora's Incus certificates](../runbooks/certificates.md) |
| Every certificate above, with its expiry | **Administration → System → Certificates**, and two built-in alerts | Control plane, every time the page loads | Nothing to change |
| Names of the modules an application uses | `APELORA_SERVICE_<MODULE>`, `APELORA_SERVICE_NAME_<MODULE>` | Each module's environment | Set when an instance is created (see [Names inside an application](#names-inside-an-application)) |

## HTTPS for the API and the screens

Browsers reach the Studio, the Console and the API over HTTPS. Sign-in tokens cross that connection. So the control plane refuses to serve plain HTTP on any address other than loopback (`127.0.0.1`). There are two ways to give it a certificate from your organisation's authority.

**A proxy in front (recommended).** Your web server handles HTTPS for both screens. It passes `/api/` on to the control plane.

- The repository's example is [`infra/serve/apelora.conf`](../../infra/serve/apelora.conf). Its certificate files are `/etc/apelora/tls/<host>.crt` and `/etc/apelora/tls/<host>.key`, one pair for each host name.
- The proxy adds the header that tells browsers to use HTTPS only (`Strict-Transport-Security`).
- On the same host, the control plane listens on `127.0.0.1`, where plain HTTP is allowed.
- On another host, set `APELORA_BEHIND_PROXY=1`, and set `APELORA_TRUSTED_PROXIES` to the proxy's address. Put the control plane behind a firewall that lets only the proxy reach it.

**TLS in the control plane itself.** Set both `APELORA_TLS_CERT` and `APELORA_TLS_KEY` to PEM files.

- The control plane then serves TLS 1.2 and 1.3 with HTTP/1.1. Terminal websockets use the same connection.
- It sends `Strict-Transport-Security` itself.
- If both TLS files and `APELORA_BEHIND_PROXY=1` are set, it serves TLS.

### The files

- **Certificate file (`APELORA_TLS_CERT`):** every `BEGIN CERTIFICATE` block in the file is read, in order, as the chain. Put the server's own certificate first, then the intermediate authorities that signed it. The root is not needed: clients already hold it.
- **Key file (`APELORA_TLS_KEY`):** one PEM private key that matches the first certificate.
- **Where to keep them:** under `/etc/apelora`, not in a home directory. The example units run the control plane as the `apelora` account and hide home directories from it (`ProtectHome=true`). The process opens both files itself.
- **Permissions:** the key must be readable by `apelora` and nobody else. For example, owner `root`, group `apelora`, mode `0640`. Or owner `apelora`, mode `0600`.
- **The environment files** `/etc/apelora/apelora.env` and `/etc/apelora/control-plane.env` stay owner `root:root`, mode `0600`. systemd reads them as root; the `apelora` account never needs them ([install Apelora](installing-apelora.md#5-configure)).
- The **Administration → Settings** page lists both settings but never shows their values.

### Install a certificate in the control plane

1. Put the chain and the key in place:

   ```sh
   install -d -m 0750 -o root -g apelora /etc/apelora/tls
   install -m 0644 -o root -g apelora $CERT_DIR/api-chain.pem /etc/apelora/tls/api-chain.pem
   install -m 0640 -o root -g apelora $CERT_DIR/api.key /etc/apelora/tls/api.key
   ```

2. Add to `/etc/apelora/control-plane.env`, the file only the control plane reads:

   ```sh
   APELORA_TLS_CERT=/etc/apelora/tls/api-chain.pem
   APELORA_TLS_KEY=/etc/apelora/tls/api.key
   APELORA_API_ADDR=<address>:<port>
   ```

3. Restart the control plane: `systemctl restart apelora-control-plane`. Expected: `systemctl is-active apelora-control-plane` prints `active`. If the files are wrong, the control plane does not start. Its log says why (see [If it goes wrong](#if-it-goes-wrong)).

4. Check from another machine that trusts your authority:

   ```sh
   curl --cacert $CA_FILE https://<host>:<port>/api/v1/health
   ```

   Expected: a JSON answer, with no certificate error.

### Replace a certificate before it expires

The control plane checks its two files every few seconds. When they change, it loads the new certificate without a restart. New connections get the new certificate. Connections already open, such as terminal sessions, carry on with the old one until they close.

1. Put the new key in place first, then the new chain, with the same names and permissions. Replace each file in one move, so the control plane never reads half a file:

   ```sh
   install -m 0640 -o root -g apelora $CERT_DIR/api.key /etc/apelora/tls/api.key.new
   mv /etc/apelora/tls/api.key.new /etc/apelora/tls/api.key
   install -m 0644 -o root -g apelora $CERT_DIR/api-chain.pem /etc/apelora/tls/api-chain.pem.new
   mv /etc/apelora/tls/api-chain.pem.new /etc/apelora/tls/api-chain.pem
   ```

   Until both files match, the control plane keeps serving the old certificate. It loads the pair as soon as they match.
2. **With a proxy:** check and reload the web server. For the example: `nginx -t && systemctl reload nginx`. Apelora does not need a restart.
3. **With TLS in the control plane:** wait about ten seconds, or ask for the reload at once with `systemctl reload apelora-control-plane`. That sends the control plane the `SIGHUP` signal. It does not restart it.
4. Check the log: `journalctl -u apelora-control-plane --since -5min | grep 'web certificate'`. Expected: *web certificate reloaded*, with the new subject and expiry date. If it says *web certificate refused*, see [If it goes wrong](#if-it-goes-wrong): the old certificate is still in use.
5. Repeat the `curl` check above. Expected: no certificate error.
6. Read the new expiry date: `openssl s_client -connect <host>:<port> </dev/null 2>/dev/null | openssl x509 -noout -enddate`. Expected: the new certificate's date. **Administration → System → Certificates** shows the same date under **Web and API certificate**.

The control plane refuses a new certificate that has expired, that is not valid yet, or whose key does not match. It then keeps the old one, logs the reason, records a failed `tls.certificate.reload` in the audit trail and shows the reason on the certificate list. Each reload it does is recorded as `tls.certificate.reload` too.

The control plane reads a changed `APELORA_TLS_CERT` or `APELORA_TLS_KEY` setting only at start. To move to files with other names, restart it. A restart ends every open terminal session ([terminal sessions](terminal-sessions.md)). Running applications are not affected.

## Trusting your own certificate authority

Every connection Apelora opens to another machine checks the other side's certificate. There is one exception, for PostgreSQL: `APELORA_DATABASE_ALLOW_PLAINTEXT=1` lets the services reach it on another server without the check ([PostgreSQL over TLS](#postgresql-over-tls)). A database on the Apelora host itself needs no TLS.

- By default a connection trusts the operating system's store of trusted authorities, on the host where the service runs.
- `APELORA_CA_BUNDLE` adds your organisation's authorities to that store, for every connection at once. This file is called the *trust bundle*.
- Where a setting names an authority for one connection, that connection trusts that authority instead of the trust bundle.
- PostgreSQL is different: see its row.

| Connection | Who opens it | What it trusts | Setting |
|---|---|---|---|
| **Incus** (API, terminal sessions) | Control plane, worker | Pinned (the default): exactly the certificate in the file, no authority. By authority: any certificate an authority in the trust bundle issued for the expected name, and no other authority | `APELORA_INCUS_TRUST`, `APELORA_INCUS_SERVER_CERT`, and `APELORA_INCUS_TLS_SERVER_NAME` for the name to check |
| **Other Incus clusters registered as sectors** | Control plane, worker | As for Incus, set per sector | `APELORA_SECTOR_<NAME>_TRUST`, `APELORA_SECTOR_<NAME>_SERVER_CERT` ([settings](../architecture/SETTINGS.md)) |
| **MAAS** | Control plane, worker | The authority in the file and the system store. Without the file: the system store and the trust bundle | `APELORA_MAAS_CA` |
| **Directory** (sign-in over LDAP with TLS) | Control plane | Only the authority pasted into the directory's settings (up to 16 certificates). Without one: the system store and the trust bundle | Identity & Access → Sign-in → the directory's **Certificate authority (optional, a PEM certificate file's text)** ([signing in](signing-in.md#7-directories-ldap-over-tls)) |
| **Identity provider** (OpenID Connect discovery and keys) | Control plane | The system store and the trust bundle | None. The issuer must be an `https://` address; plain `http://` is accepted only on this computer |
| **Alert webhooks** | Worker | The system store and the trust bundle | None. Webhooks go to `https://` addresses only ([alerts](../runbooks/alerts.md)) |
| **Image mirrors** (the preflight check) | Control plane | The system store and the trust bundle | `APELORA_IMAGE_MIRRORS` |
| **BMC** (Redfish fencing) | Worker | The `ca` file named in that server's entry and the system store. Without it: the system store and the trust bundle | `"ca"` in the `APELORA_BMC_MAP` file ([a server fails](../runbooks/member-failure.md)) |
| **Fence probe** (SSH to members) | Worker | Pinned host keys | `APELORA_FENCE_PROBE_KNOWN_HOSTS` |
| **Traces** | Control plane, worker | The system store and the trust bundle, when the address is `https://` | `APELORA_OTLP_ENDPOINT` |
| **Remote desktop tunnel** | The person's computer | The authority in the file, otherwise that computer's system store | `apelora-desktop-tunnel --ca <file>` ([terminal sessions](terminal-sessions.md)) |
| **PostgreSQL** | Control plane, worker | The authority in the `sslrootcert` file or, without one, the trust bundle; plus a list of public authorities built into Apelora. Not the system store. On the Apelora host, the connection may be plain | `sslmode=verify-full`, and `sslrootcert=<file>`, in `DATABASE_URL` ([PostgreSQL over TLS](#postgresql-over-tls)) |

### Trust your authorities everywhere

1. Collect the certificates of the authorities that issue your servers' certificates in one PEM file: the root, and the intermediates if your servers do not send them. Up to 500 certificates. The file must hold no private key.
2. Put it in place on every host that runs the control plane or a worker:

   ```sh
   install -m 0644 -o root -g apelora $CERT_DIR/ca-bundle.pem /etc/apelora/ca-bundle.pem
   ```

3. Add to `/etc/apelora/apelora.env`, on every such host:

   ```sh
   APELORA_CA_BUNDLE=/etc/apelora/ca-bundle.pem
   ```

4. Restart both services: `systemctl restart apelora-control-plane apelora-deployment-worker`. Expected: both are `active`, and each log says *outbound connections also trust the authorities in APELORA_CA_BUNDLE* with the number of certificates. If the file is wrong, the service does not start and its log says why.
5. Open **Administration → System → Certificates**. Expected: one row **Trusted authority (trust bundle)** for each certificate in the file, with its subject and expiry date.

The services read the trust bundle only at start. Restart both after you change the file. Certificates that an authority already in the file renews need no change and no restart.

### Incus: the pinned certificate

By default, Apelora does not trust an authority for Incus. It trusts exactly one certificate, the one in the file `APELORA_INCUS_SERVER_CERT` names. This is called pinning (`APELORA_INCUS_TRUST=pin`, the default).

Pinning works only with a self-signed certificate, such as the one Incus makes for itself. A certificate your authority issued cannot be pinned: every connection fails with *invalid peer certificate: UnknownIssuer*. For such a certificate, trust Incus by authority instead ([below](#incus-trusted-by-authority)).

- That certificate is the cluster certificate: `/var/lib/incus/cluster.crt` on a member, the same on every member ([collect what Apelora needs](apelora-project.md#5-collect-what-apelora-needs)).
- Apelora checks it against the host name in `APELORA_INCUS_URL`.
- Incus certificates often carry only the name `unspecified`. Apelora then tries that name by itself.
- If the certificate carries another name, set `APELORA_INCUS_TLS_SERVER_NAME` to it.

What that means when the cluster certificate changes, for example because it was renewed or replaced with one from your authority:

1. From that moment Apelora refuses the cluster's new certificate, and cannot reach Incus. Running instances keep running; deployments and changes wait.
2. Copy the new `/var/lib/incus/cluster.crt` from a member to the file `APELORA_INCUS_SERVER_CERT` names, on every host that runs the control plane or a worker.
3. If its name changed, update `APELORA_INCUS_TLS_SERVER_NAME` (`openssl x509 -in cluster.crt -noout -text | grep DNS:`).
4. Restart the control plane and every worker. Expected: Health shows Incus reachable, and Preflight passes.

Plan the cluster certificate change and these steps together. **Administration → System → Certificates** shows when the pinned certificate expires, as **Incus server certificate**.

### Incus trusted by authority

With `APELORA_INCUS_TRUST=ca`, Apelora trusts any certificate Incus presents that an authority in the trust bundle issued for the expected name. The system's own authorities are not trusted for Incus. When your authority renews the Incus certificates, Apelora needs no change and no restart.

Before you start: the trust bundle is set up ([above](#trust-your-authorities-everywhere)), and each Incus member serves a certificate from one of its authorities. The certificate must name the host in `APELORA_INCUS_URL`, or the name you set in `APELORA_INCUS_TLS_SERVER_NAME`. An address in the URL needs that address in the certificate.

1. Check what a member presents, from the host that runs the control plane:

   ```sh
   INCUS=incus.example.org:8443
   openssl s_client -connect $INCUS -CAfile /etc/apelora/ca-bundle.pem </dev/null 2>/dev/null | grep 'Verify return code'
   ```

   Expected: `Verify return code: 0 (ok)`.
2. In `/etc/apelora/apelora.env`, on every host that runs the control plane or a worker, set `APELORA_INCUS_TRUST=ca` and remove the `APELORA_INCUS_SERVER_CERT` line. Apelora refuses to start with both, so a pin cannot be left behind by mistake.
3. Restart both services: `systemctl restart apelora-control-plane apelora-deployment-worker`. Expected: Health shows Incus reachable, and Preflight passes.
4. Open **Administration → System → Certificates**. Expected: **Incus server certificate** shows the certificate Incus presented, issued by your authority, and the setting `APELORA_INCUS_TRUST`.

A sector is set the same way, with `APELORA_SECTOR_<NAME>_TRUST=ca`.

To go back to pinning, set `APELORA_INCUS_TRUST=pin`, set `APELORA_INCUS_SERVER_CERT` to a self-signed certificate Incus serves, and restart both services.

## PostgreSQL over TLS

Everything Apelora keeps crosses the connection to PostgreSQL: designs, accounts, the audit trail, API token hashes and the database password. The control plane and the worker accept it in two forms:

- **PostgreSQL on the Apelora host** (`127.0.0.1`, `::1`, `localhost` or a Unix socket). The connection never leaves the host, and needs no TLS.
- **PostgreSQL on another server, over TLS with `sslmode=verify-full`.** The services check that the server's certificate chains to a trusted authority, and that it names the host written in `DATABASE_URL`.

Any other `DATABASE_URL` stops both services at start, with a message that says what to change. This includes `sslmode=require`, which encrypts without checking the certificate, and `sslmode=verify-ca`, which does not check the name. `APELORA_DATABASE_ALLOW_PLAINTEXT=1` accepts such a connection anyway, with a warning at every start. Use it only on a network you trust, while you set up TLS.

TLS to PostgreSQL needs `v0.1.0-alpha.13` or newer.

### What the connection trusts

- The authorities in the file that `sslrootcert` names.
- Without `sslrootcert`: the authorities in the trust bundle (`APELORA_CA_BUNDLE`, [above](#trusting-your-own-certificate-authority)). When your authority is in the bundle already, you need no `sslrootcert`. When you give one, the bundle is not used for PostgreSQL.
- A list of public authorities built into Apelora. A database certificate from a public authority needs no `sslrootcert`.
- Not the operating system's store. To use it, name its file: `sslrootcert=/etc/ssl/certs/ca-certificates.crt` on Debian.

The file is read again for each new connection, so a changed file is used without a restart. The services check the trust bundle only at start, though: a bundle that cannot be read then stops them.

### Turn it on

The full procedure, with the PostgreSQL server's side, is in [install Apelora](installing-apelora.md#on-another-server-over-tls). In short:

1. On the PostgreSQL server: install a server certificate that names the server, set `ssl = on`, and allow the Apelora host with a `hostssl` line in `pg_hba.conf`. Restart PostgreSQL.
2. On every host that runs the control plane or a worker, copy your authority's certificate to `/etc/apelora/db-ca.crt`, mode `0644`. If the trust bundle holds your authority already, skip this step and leave `&sslrootcert=…` out of the URL below.
3. In `/etc/apelora/apelora.env`, end `DATABASE_URL` with the TLS settings:

   ```text
   DATABASE_URL="postgres://apelora:PASSWORD@db.example.internal:5432/apelora?sslmode=verify-full&sslrootcert=/etc/apelora/db-ca.crt"
   ```

   Keep the double quotes: the value contains `&`, which a shell reading the file would otherwise take as the end of a command.

   The host in the URL must be a name on the certificate: a DNS name, or the IP address when you connect by address.
4. Restart both services: `systemctl restart apelora-control-plane apelora-deployment-worker`. Expected: both `active`, and `curl -fsS http://127.0.0.1:8080/api/v1/health` answers `"status":"ok"`.
5. Check from the database that Apelora's sessions are encrypted:

   ```sh
   sudo -u postgres psql -c "select a.application_name, s.ssl, s.version from pg_stat_ssl s join pg_stat_activity a using (pid) where a.usename = 'apelora_service';"
   ```

   Expected: `t` and `TLSv1.3` (or `TLSv1.2`) on every row.

### Replace the database certificate

- **Same authority:** replace the server's certificate and key on the PostgreSQL server, then `systemctl reload postgresql`. New connections get the new certificate; Apelora needs nothing.
- **New authority:** first add the new authority's certificate to `/etc/apelora/db-ca.crt` (or to the trust bundle, if you use it for PostgreSQL) on every Apelora host, next to the old one (one file can hold several). Then replace the server's certificate. Remove the old authority from the file afterwards.

Apelora does not warn before the database certificate expires; track its date yourself.

## Apelora's Incus client certificates

Apelora signs in to Incus with two client certificates:

- the **deploy identity**, restricted to the projects Apelora deploys into, used by the control plane and the worker;
- the **admin identity**, unrestricted, used by the control plane only.

They can come from your authority or be a self-signed pair ([make the two client certificates](apelora-project.md#3-make-the-two-client-certificates)). Incus trusts each one individually.

- They are on the certificate list ([below](#the-certificate-list-and-expiry-alerts)).
- Rotation without losing access, and what to do when a key may have leaked: [rotate Apelora's Incus certificates](../runbooks/certificates.md).

## The certificate list and expiry alerts

**Administration → System → Certificates** in the Fabric Console lists every certificate this control plane uses or trusts:

- the web certificate and its intermediate authorities;
- the Incus deploy identity, the admin identity and the Incus server certificate;
- the same for each registered sector;
- each authority in the trust bundle, in `APELORA_MAAS_CA`, and pasted into a directory.

Each row shows what the certificate is for, its subject, who issued it, the names it is valid for, the setting that names it and the days left. A certificate turns to a warning 30 days before it expires. The ones that need attention come first. The API answers the same in `GET /api/v1/system`, under `certificates`. The list shows no keys.

Two built-in alerts watch the same certificates ([alerts](../runbooks/alerts.md)):

- **A certificate expires soon** (`certificate-expiry`): a warning 30 days before.
- **A certificate expires within a week** (`certificate-expiry-urgent`): critical, 7 days before.

The worker evaluates them. It checks its own Incus certificates, and reads the rest from the control planes, which report their list every 10 minutes. Thresholds can be changed on the Alerts page.

## Names inside an application

Modules find the modules they are cabled to through environment variables, never through a fixed address ([service discovery](../adr/0004-service-discovery.md)). When a module's output is cabled to another module's input, the first module receives these variables for the second:

| Variable | Value |
|---|---|
| `APELORA_SERVICE_<MODULE>` | The module's **service address** when it has one (an address from `APELORA_SERVICE_ADDRESSES`, in front of all its replicas), otherwise its instance name, `<application>-<module>` |
| `APELORA_SERVICE_NAME_<MODULE>` | `<module>.<application>.internal`, only when the module has a service address |

`<MODULE>` is the module's name in upper case, with `-` written as `_`. A module `db-01` gives `APELORA_SERVICE_DB_01`. The address in `APELORA_SERVICE_<MODULE>` is the one to rely on: use it first.

- **Instance names** are answered by the application network's own DNS.
- **Service names** (`….internal`) are published on the application network. They are answered inside the application only when the design includes the **resolver** module. That module answers them and forwards every other name ([servers and network](servers-and-network.md#ip-addresses)). Without it, use the address.
- A module receives these variables when its instance is created. An instance keeps the environment and the DNS servers it was given then.

What a cable becomes, and publishing through a gateway: [designing in the Studio](studio.md#cables-and-what-they-become).

## Not built yet

- **Certificates for deployed applications.** A module's certificate setting, such as NGINX's *Certificate secret reference*, holds only the name of a secret. Apelora passes that name to the instance as a variable. The image does not read it, and no certificate is installed in the module. To serve HTTPS from an application today, end HTTPS outside Apelora, in front of the service address.
- **Automatic certificates** (ACME, or any other issuing protocol).
- **DNS names for published applications.** The gateway's *Public DNS name* is kept in the design; no record is created anywhere. Publish the service address under a name in your own DNS.
- **A changed trust bundle without a restart.** The services read `APELORA_CA_BUNDLE` only at start.

A design for certificates and names is in progress: [the design note](../design/certificates-and-names.md), [ADR 0019](../adr/0019-certificates-and-tls.md) and [ADR 0020](../adr/0020-names-for-published-applications.md). Its first part is built: the trust bundle, Incus trusted by authority, the web certificate's reload and the certificate list with its alerts. So is TLS to PostgreSQL.

## If it goes wrong

| You see | Why | What to do |
|---|---|---|
| The control plane does not start: *refusing to serve plain HTTP on …* | A non-loopback address with neither TLS files nor a declared proxy | Set `APELORA_TLS_CERT` and `APELORA_TLS_KEY`, or `APELORA_BEHIND_PROXY=1` behind a proxy, or listen on `127.0.0.1` |
| *APELORA_TLS_CERT is set but APELORA_TLS_KEY is not* (or the reverse) | Only one of the two is set | Set both, or neither |
| *APELORA_TLS_CERT (…): no certificate found* or *cannot read a PEM …* | Wrong file, or not PEM | Point it at the PEM chain; check the `apelora` account can read it |
| *APELORA_TLS_CERT/APELORA_TLS_KEY do not form a usable pair* | The key does not match the first certificate, or the chain's order is wrong | Put the server's certificate first; use its own key |
| The log says *web certificate refused* and the old one is still served | The new files did not load: the reason follows (an expired certificate, one not valid yet, or a key that does not match) | Fix the files. The control plane tries again when they change. The certificate list shows the reason until a good pair loads |
| Browsers warn about the certificate | The chain lacks an intermediate, or the browser does not trust your authority | Add the intermediates after the server certificate; distribute your authority to the browsers |
| Health shows Incus not reachable after a cluster certificate change | The pinned certificate no longer matches | [Incus: the pinned certificate](#incus-the-pinned-certificate) |
| *the server certificate is valid neither for … nor for "unspecified"* | The pinned certificate carries another name | Set `APELORA_INCUS_TLS_SERVER_NAME` to a name in it |
| Incus calls fail with *invalid peer certificate: UnknownIssuer* while pinning | The pinned certificate was issued by an authority: only a self-signed certificate can be pinned | Trust Incus by authority ([Incus trusted by authority](#incus-trusted-by-authority)) |
| With `APELORA_INCUS_TRUST=ca`, Incus calls fail with *UnknownIssuer* | No authority in the trust bundle issued the certificate Incus presents | Add the issuing authority to `APELORA_CA_BUNDLE`; restart both services |
| With `APELORA_INCUS_TRUST=ca`, Incus calls fail with *NotValidForName* | The certificate does not name the host in `APELORA_INCUS_URL` | Set `APELORA_INCUS_TLS_SERVER_NAME` to a name in it, or have the certificate issued for that name |
| A service does not start: *APELORA_INCUS_TRUST=ca trusts the authorities in APELORA_CA_BUNDLE, but APELORA_INCUS_SERVER_CERT pins one certificate* | Both are set | Remove `APELORA_INCUS_SERVER_CERT`, or set `APELORA_INCUS_TRUST=pin` |
| A service does not start: *APELORA_INCUS_TRUST=ca needs APELORA_CA_BUNDLE* | CA mode with no trust bundle | Set up the trust bundle first |
| A service does not start and names `APELORA_CA_BUNDLE` | The file is missing, holds no certificate, holds more than 500, or holds a private key | Point it at a PEM file of authority certificates only |
| A directory says *The certificate is not trusted* | The directory's authority is missing | Paste it into the directory's settings ([signing in](signing-in.md#troubleshooting-directories)) |
| An identity provider is *Not reachable*, or a webhook or MAAS call fails with a certificate error | Neither the host nor the trust bundle trusts that service's authority | Add the authority to `APELORA_CA_BUNDLE` (or `APELORA_MAAS_CA` for MAAS) and restart both services |
| A service does not start: *refusing to connect to PostgreSQL at … with sslmode=…* | PostgreSQL is on another server, without `sslmode=verify-full` | [Turn it on](#turn-it-on), or `APELORA_DATABASE_ALLOW_PLAINTEXT=1` on a network you trust |
| A service does not start: *InvalidCertificate(UnknownIssuer)* or *InvalidCertificate(NotValidForName…)* | The database's certificate is not from the authority in `sslrootcert` (or, without it, in the trust bundle), or does not name the host in `DATABASE_URL` | The PostgreSQL rows of [install Apelora's troubleshooting](installing-apelora.md#if-something-goes-wrong) |
| The certificate list says *renew it soon* | A certificate expires within 30 days | Renew it: the row's setting says which file. For the Incus identities, [rotate Apelora's Incus certificates](../runbooks/certificates.md) |

## Before you rely on it

- The control plane's own TLS, and its reload without a restart, have been tried in tests and on a development machine with a throwaway authority, not on a production host.
- Incus trusted by authority has been tried in tests and against one standalone Incus server, including a renewal of its certificate. It has not been tried on a cluster of several members.
- The example proxy with its certificates has run on a test server only.
- Trusting a private authority has been tried for MAAS and for a directory, in test setups. The trust bundle has been tried in tests against a local HTTPS server. For an identity provider, webhooks and a BMC, it has not been tried against a real one.
- TLS to PostgreSQL has been tried in a test setup: the control plane and the worker connected with `verify-full` to PostgreSQL 18 on another address, with a private authority's certificate, and a wrong authority and a wrong name were refused. The trust bundle as its authority has been tried in the same test setup. It has not run against a separate database server on the lab, and replacing the database certificate has not been rehearsed.
- Replacing a pinned Incus cluster certificate has not been rehearsed. Try it on a test cluster before you change the certificate of a cluster that runs applications.
