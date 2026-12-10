# Certificates and names

For administrators: serve Apelora over HTTPS with your own certificate authority, see what each connection trusts, and how modules find each other. You need a finished installation.

The installation itself is in [install Apelora](installing-apelora.md). This page gathers what exists today about certificates and names. Each part links to the page with the full procedure.

## At a glance

| What | Setting | Where it is read | Changing it |
|---|---|---|---|
| HTTPS for the Studio and the Console | Your web server's configuration (example: `infra/serve/apelora.conf`) | The proxy in front of the control plane | Reload the proxy |
| HTTPS served by the control plane itself | `APELORA_TLS_CERT`, `APELORA_TLS_KEY` | Control plane, at start | Restart the control plane |
| The Incus cluster Apelora talks to | `APELORA_INCUS_SERVER_CERT` (pinned), `APELORA_INCUS_TLS_SERVER_NAME` | Control plane and worker, at start | Restart both |
| Apelora's own Incus identities | `APELORA_INCUS_CLIENT_CERT`/`_KEY`, `APELORA_INCUS_ADMIN_CLIENT_CERT`/`_KEY` | Control plane (both), worker (deploy only) | [Rotate Apelora's Incus certificates](../runbooks/certificates.md) |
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
- **The environment file** stays owner `root:root`, mode `0600` ([install Apelora](installing-apelora.md#4-run-the-services)).
- The **Administration → Settings** page lists both settings but never shows their values.

### Install a certificate in the control plane

1. Put the chain and the key in place:

   ```sh
   install -d -m 0750 -o root -g apelora /etc/apelora/tls
   install -m 0644 -o root -g apelora $CERT_DIR/api-chain.pem /etc/apelora/tls/api-chain.pem
   install -m 0640 -o root -g apelora $CERT_DIR/api.key /etc/apelora/tls/api.key
   ```

2. Add to `/etc/apelora/apelora.env`:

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

The control plane reads its certificate and key once, when it starts. It does not notice a changed file.

1. Put the new chain and key in place, with the same names and permissions. Or point the two settings at the new files.
2. **With a proxy:** check and reload the web server. For the example: `nginx -t && systemctl reload nginx`. Apelora does not need a restart.
3. **With TLS in the control plane:** restart it with `systemctl restart apelora-control-plane`. Pick a quiet moment: a restart ends every open terminal session ([terminal sessions](terminal-sessions.md)). Running applications are not affected.
4. Repeat the `curl` check above. Expected: no certificate error.
5. Read the new expiry date: `openssl s_client -connect <host>:<port> </dev/null 2>/dev/null | openssl x509 -noout -enddate`. Expected: the new certificate's date.

Apelora does not warn before this certificate expires; track its date yourself.

## Trusting your own certificate authority

Every connection Apelora opens checks the other side's certificate. No setting turns that check off.

- Where a setting names an authority, the connection trusts that file.
- Otherwise it trusts the operating system's store of trusted authorities, on the host where the service runs. Add your authority there, then restart the service.

| Connection | Who opens it | What it trusts | Setting |
|---|---|---|---|
| **Incus** (API, terminal sessions) | Control plane, worker | Exactly the certificate in the file (pinned); no other authority | `APELORA_INCUS_SERVER_CERT`, and `APELORA_INCUS_TLS_SERVER_NAME` for the name to check |
| **Other Incus clusters registered as sectors** | Control plane | The certificate in the file named for that sector (pinned) | `APELORA_SECTOR_<NAME>_SERVER_CERT` ([settings](../architecture/SETTINGS.md)) |
| **MAAS** | Control plane, worker | The authority in the file, otherwise the system store | `APELORA_MAAS_CA` |
| **Directory** (sign-in over LDAP with TLS) | Control plane | The authority pasted into the directory's settings (up to 16 certificates), otherwise the system store | Identity & Access → Sign-in → the directory's **Certificate authority (PEM, optional)** ([signing in](signing-in.md#7-directories-ldap-over-tls)) |
| **Identity provider** (OpenID Connect discovery and keys) | Control plane | The system store | None. The issuer must be an `https://` address; plain `http://` is accepted only on this computer |
| **Alert webhooks** | Worker | The system store | None. Webhooks go to `https://` addresses only ([alerts](../runbooks/alerts.md)) |
| **BMC** (Redfish fencing) | Worker | The `ca` file named in that server's entry, otherwise the system store | `"ca"` in the `APELORA_BMC_MAP` file ([a server fails](../runbooks/member-failure.md)) |
| **Fence probe** (SSH to members) | Worker | Pinned host keys | `APELORA_FENCE_PROBE_KNOWN_HOSTS` |
| **Traces** | Control plane, worker | The system store, when the address is `https://` | `APELORA_OTLP_ENDPOINT` |
| **Remote desktop tunnel** | The person's computer | The authority in the file, otherwise that computer's system store | `apelora-desktop-tunnel --ca <file>` ([terminal sessions](terminal-sessions.md)) |
| **PostgreSQL** | Control plane, worker | Not encrypted: the services are built without TLS for the database connection | None. Keep the database on the same host or a private network |

A single setting for one bundle of authorities across all these connections does not exist; see [Not built yet](#not-built-yet).

### Incus: the pinned certificate

Apelora does not trust an authority for Incus. It trusts exactly one certificate, the one in the file `APELORA_INCUS_SERVER_CERT` names. This is called pinning.

- That certificate is the cluster certificate: `/var/lib/incus/cluster.crt` on a member, the same on every member ([install Incus, step 5](install-incus.md#5-a-project-for-apelora-and-two-identities)).
- Apelora checks it against the host name in `APELORA_INCUS_URL`.
- Incus certificates often carry only the name `unspecified`. Apelora then tries that name by itself.
- If the certificate carries another name, set `APELORA_INCUS_TLS_SERVER_NAME` to it.

What that means when the cluster certificate changes, for example because it was renewed or replaced with one from your authority:

1. From that moment Apelora refuses the cluster's new certificate, and cannot reach Incus. Running instances keep running; deployments and changes wait.
2. Copy the new `/var/lib/incus/cluster.crt` from a member to the file `APELORA_INCUS_SERVER_CERT` names, on every host that runs the control plane or a worker.
3. If its name changed, update `APELORA_INCUS_TLS_SERVER_NAME` (`openssl x509 -in cluster.crt -noout -text | grep DNS:`).
4. Restart the control plane and every worker. Expected: Health shows Incus reachable, and Preflight passes.

Plan the cluster certificate change and these steps together. Servers → Certificates shows when the pinned certificate expires, as **Incus server (pinned)**.

## Apelora's Incus client certificates

Apelora signs in to Incus with two client certificates:

- the **deploy identity**, restricted to the projects Apelora deploys into, used by the control plane and the worker;
- the **admin identity**, unrestricted, used by the control plane only.

They can come from your authority or be a self-signed pair ([install Incus, step 5](install-incus.md#5-a-project-for-apelora-and-two-identities)). Incus trusts each one individually.

- **Servers → Certificates** in the Fabric Console lists the deploy identity, the admin identity and the pinned server certificate, with the days left. It turns to a warning 30 days before one expires. The API answers the same in `GET /api/v1/system`, under `certificates`.
- The built-in alert **A certificate expires soon** fires for the certificate the worker uses and the server certificate it trusts ([alerts](../runbooks/alerts.md#a-certificate-expires-soon)).
- Rotation without losing access, and what to do when a key may have leaked: [rotate Apelora's Incus certificates](../runbooks/certificates.md).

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
- **One trust bundle setting** for every outgoing connection; each connection has its own setting, or the system store, as in the table above.
- **TLS to PostgreSQL** from the control plane and the worker.

A design for certificates and names is in progress: [the design note](../design/certificates-and-names.md), [ADR 0019](../adr/0019-certificates-and-tls.md) and [ADR 0020](../adr/0020-names-for-published-applications.md). They are proposals, not agreed yet, and nothing in them is built.

## If it goes wrong

| You see | Why | What to do |
|---|---|---|
| The control plane does not start: *refusing to serve plain HTTP on …* | A non-loopback address with neither TLS files nor a declared proxy | Set `APELORA_TLS_CERT` and `APELORA_TLS_KEY`, or `APELORA_BEHIND_PROXY=1` behind a proxy, or listen on `127.0.0.1` |
| *APELORA_TLS_CERT is set but APELORA_TLS_KEY is not* (or the reverse) | Only one of the two is set | Set both, or neither |
| *APELORA_TLS_CERT (…): no certificate found* or *cannot read a PEM …* | Wrong file, or not PEM | Point it at the PEM chain; check the `apelora` account can read it |
| *APELORA_TLS_CERT/APELORA_TLS_KEY do not form a usable pair* | The key does not match the first certificate, or the chain's order is wrong | Put the server's certificate first; use its own key |
| Browsers warn about the certificate | The chain lacks an intermediate, or the browser does not trust your authority | Add the intermediates after the server certificate; distribute your authority to the browsers |
| Health shows Incus not reachable after a cluster certificate change | The pinned certificate no longer matches | [Incus: the pinned certificate](#incus-the-pinned-certificate) |
| *the server certificate is valid neither for … nor for "unspecified"* | The pinned certificate carries another name | Set `APELORA_INCUS_TLS_SERVER_NAME` to a name in it |
| A directory says *The certificate is not trusted* | The directory's authority is missing | Paste it into the directory's settings ([signing in](signing-in.md#troubleshooting-directories)) |
| An identity provider is *Not reachable*, or a webhook or MAAS call fails with a certificate error | The host does not trust that service's authority | Add the authority to the host's system store (or `APELORA_MAAS_CA`), restart the service |
| Servers → Certificates says *rotate it soon* | An Incus certificate expires within 30 days | [Rotate Apelora's Incus certificates](../runbooks/certificates.md) |

## Before you rely on it

- The control plane's own TLS has been tried in tests, not on a production host.
- The example proxy with its certificates has run on a test server only.
- Trusting a private authority has been tried for MAAS and for a directory, in test setups. For an identity provider, webhooks and a BMC, it has not been tried against a real one.
- Replacing a pinned Incus cluster certificate has not been rehearsed. Try it on a test cluster before you change the certificate of a cluster that runs applications.
