# Certificates and names

Status: **accepted** (open questions decided, §1.6); slice 1 built (§3.5), and TLS to PostgreSQL (§3.4 item 1) · Date: 2026-12-10 · Decisions: [ADR 0019](../adr/0019-certificates-and-tls.md), [ADR 0020](../adr/0020-names-for-published-applications.md)

How Apelora gets, stores, renews and uses TLS certificates, both for the applications it deploys and for itself, including when an organisation runs its own certificate authority (CA) or PKI. Also how published applications get DNS names. Slice 1, Apelora on your PKI, is built: §3.5 says how, and which questions the design left open were decided while building it. TLS to PostgreSQL is built too (§3.4). Nothing else on this page is built yet, except what §1.3 lists as existing.

## 1. Problem and scope

### 1.1 Goals

1. **Applications reached over the web get valid TLS** without anyone copying keys by hand: a published module answers HTTPS for its name, with a certificate from a CA the organisation chose.
2. **The organisation's own PKI works first, not as an afterthought.** Three ways to get a certificate cover the CAs we expect to meet:
   - **ACME** (RFC 8555), against any directory URL: a public CA, or an internal CA that speaks ACME, with external account binding (EAB) and a private trust bundle when the CA needs them.
   - **Certificate signing request (CSR)**, for CAs that only sign requests: Apelora makes the key and the CSR, a person has the CSR signed, and Apelora takes the signed chain back. The key never leaves Apelora.
   - **Import**, for a certificate and key issued elsewhere (PEM or PKCS #12).
3. **Renewal is automatic wherever it can be,** and visible and alerted where it cannot. Lifetimes are getting shorter: the public CA baseline drops the maximum to 200 days in March 2026, 100 days in March 2027 and 47 days in March 2029. Manual renewal does not scale to that.
4. **Apelora's own certificates follow the same rules:**
   - the web and API certificate;
   - trust in the organisation's CA for every outbound connection;
   - Incus server and client certificates.
5. **Published applications get DNS names** that Apelora keeps pointing at the right service address. The organisation's DNS stays the authority.

### 1.2 Non-goals for now

Each has a trigger for reconsidering it in §4.5.

- Mutual TLS between modules inside an application. The application network's deny-by-default policy is the boundary today.
- Client-certificate authentication of people reaching a published application.
- Apelora acting as a CA, including holding an intermediate CA (§5, alternative C).
- Managing records in a cloud provider's DNS through its proprietary API. The standard ways in §3.3 cover any DNS server we can expect.
- Certificates for non-HTTP protocols terminated by Apelora, such as SMTP or IMAP. A module that speaks them can still receive a certificate as files (passthrough, §3.2).

### 1.3 What exists today (2026-12-10)

| Area | Today |
|---|---|
| Apelora web and API | `APELORA_TLS_CERT` / `APELORA_TLS_KEY` PEM files (`services/control-plane/src/serve.rs`), or `APELORA_BEHIND_PROXY=1` with the example proxy in `infra/serve/`. Before slice 1: read once at start, no reload without a restart. Since slice 1: reloaded on file change and `SIGHUP` (§3.5). |
| Incus server certificate | Pinned: the file in `APELORA_INCUS_SERVER_CERT` is the only trusted root (`crates/incus-adapter`), with `APELORA_INCUS_TLS_SERVER_NAME` for the name. Since slice 1, also `APELORA_INCUS_TRUST=ca` (§3.5). |
| Incus client certificates | Deploy and admin identities (ADR 0003), 90 days, rotated by hand ([runbook](../runbooks/certificates.md)). Administration → System warns 30 days ahead. |
| Private CAs for other services | One setting per integration: MAAS (`APELORA_MAAS_CA`), the directory, a BMC's `ca`. Before slice 1, no shared trust bundle; since slice 1, `APELORA_CA_BUNDLE` (§3.5). |
| PostgreSQL | Built 2026-12-10: TLS with `sslmode=verify-full`, required for a database on another host (ADR 0019, amendment 1). Verified against the bundled public roots plus `sslrootcert`, or the trust bundle when `sslrootcert` is not given. |
| Secrets | References only. A secret is the name of an environment variable on the control plane or worker (alert channels, sectors). There is no encrypted store. |
| Certificates for deployed applications | None. The NGINX class's `cert-secret` and the gateway's *Terminate TLS* are kept in the design. The certificate reference reaches the instance only as the variable `SECRET_CERT_SECRET=<name>`, which the image does not read. |
| Publishing | Layer 4. A gateway connection opens a module's port through an OVN load balancer or network forward on a service address. TLS, if any, passes through to the module. |
| Names | Inside an application: the `APELORA_SERVICE_<MODULE>` environment and the optional resolver (ADR 0004). Outside: none. Tenant projects have `restricted.networks.zones=block`. |

### 1.4 Users and scale (assumptions)

- One to a few hundred published names per installation in the first year; a large installation up to about 1,000.
- At 90-day certificates renewed at two thirds of their lifetime (day 60), 1,000 names make about 17 renewals a day. At 47-day certificates renewed at day 31, about 32 a day. Either is negligible load. The real limits are the CA's rate limits: public CAs limit issuance per registered domain per week, so renewals are spread out and never retried in a tight loop.
- Organisations run all kinds of CAs. Some expose ACME, some only sign CSRs, and some are offline roots with an online issuing CA. Some installations have no internet access at all (ADR 0010), so nothing may depend on reaching a public CA.

### 1.5 Constraints

- **Incus first (ADR 0001).** Everything Apelora does to instances goes through the Incus API:
  - pushing files into an instance (`/1.0/instances/{name}/files`);
  - running a reload command (`exec`);
  - managing a DNS zone (`/1.0/network-zones`).
  
  Apelora does not log into guests and does not run its own DNS server.
- **Original work (AGENTS.md No. 9).** Protocols are named by their standards (ACME, RFC 2136, AXFR), not by product.
- **No secrets in the browser, logs or repository (No. 7).** Private keys never cross the API after upload, and never appear in instance configuration (`environment.*` is readable by anyone who can read the project).

### 1.6 Decisions on the former open questions (2026-12-10)

The owner accepted the recommended defaults. Each is revisited when the first customers say otherwise.

1. **Which CAs come first: all of them, by hand before ACME.** Importing a certificate or signing a CSR works with every CA, including sign-only enterprise CAs, which are common in on-premises installations. So slice 2 (CSR and import) comes before slice 3 (ACME).
2. **DNS method: the Incus zone first, RFC 2136 later.** A secondary zone fed from Incus by AXFR with TSIG stays within Incus (ADR 0001) and needs no write access to the organisation's primary. The manual method covers teams that accept neither. RFC 2136 stays in slice 5.
3. **Who reaches published applications: internal users first.** The default ACME challenge is DNS-01, which needs no port reachable from the CA. HTTP-01 through the edge is used when a domain is marked internet-facing. This also fits installations without internet access, which use an internal ACME CA or import.

## 2. High-level design

```mermaid
flowchart LR
  subgraph Org["Organisation"]
    CA["CA: ACME directory,\nor signs CSRs"]
    DNS["Authoritative DNS\n(secondary for the zone,\nor accepts RFC 2136)"]
    U["Users' browsers"]
  end
  subgraph Apelora["Apelora control plane + worker"]
    CM["Certificate manager:\nissue, renew, import, CSR"]
    SS[("Secret store:\nkeys encrypted in PostgreSQL")]
    NM["Name manager:\ndomains, records"]
  end
  subgraph Incus["Incus cluster"]
    Z["Network zone\n(Apelora's own project)"]
    subgraph App["Application network"]
      E["Edge: TLS-terminating\nproxy replicas"]
      M["Module (e.g. web)"]
    end
    LB["Service address\n(OVN load balancer)"]
  end
  CM <-->|"ACME, or CSR by hand"| CA
  CM --> SS
  CM -->|"files API + exec reload"| E
  NM -->|"network zone records API"| Z
  Z -->|"AXFR + NOTIFY, TSIG"| DNS
  NM -.->|"or RFC 2136 update, TSIG"| DNS
  U -->|"name → service address"| DNS
  U -->|"HTTPS"| LB --> E -->|"HTTP or HTTPS"| M
```

### 2.1 Use cases

**A. Publish a web application with an automatic certificate (internal ACME CA, DNS through an Incus zone).**

1. The administrator, once:
   - registers the CA as an *issuer*: its ACME directory URL, EAB key ID and HMAC as a secret, and the CA's root in the trust bundle;
   - registers the domain `apps.example.org` with that issuer, and with the Incus zone method;
   - adds the organisation's DNS servers as zone peers (Apelora shows the TSIG key and the lines to add to their configuration);
   - grants project *shop* the right to use names under `shop.apps.example.org`.
2. In Studio, the designer connects a gateway to the web module, sets *Public name* to `www.shop.apps.example.org`, and turns *Terminate TLS* on, with the certificate set to *Automatic*.
3. The deployment plan shows:
   - "edge: create 2 replicas";
   - "name `www.shop.apps.example.org` → service address 198.18.100.7";
   - "certificate: request from issuer *corp-acme*".
   
   Validation refuses a name outside the project's grant.
4. The worker carries the plan out:
   1. it creates the edge replicas and the service address;
   2. it adds the A/AAAA record to the zone (Incus sends NOTIFY, and the secondaries transfer the zone);
   3. it runs the ACME order with an HTTP-01 challenge, served by the edge, or DNS-01 through a TXT record in the same zone;
   4. it stores the key encrypted;
   5. it pushes the certificate and key into each edge replica (mode 0600) and reloads them.
5. At two thirds of its lifetime, or when the CA's renewal information (RFC 9773) says so, the certificate is renewed the same way. The edges reload without dropping connections.

**B. Sign-only enterprise CA.**

1. The issuer is of kind *CSR*.
2. When the deployment needs a certificate, Apelora generates the key and shows the CSR. The plan stops at "waiting for a signed certificate". The rest of the application is deployed and served without TLS only if the designer allowed that; otherwise the gateway stays closed.
3. The administrator downloads the CSR, has it signed, and uploads the chain.
4. Apelora checks the chain:
   - it matches the key;
   - its names cover the request;
   - it chains to the trust bundle;
   - it is within its validity dates.
5. Then Apelora pushes the certificate and opens the gateway.
6. Thirty days before expiry (or at two thirds of the lifetime, whichever is earlier), Apelora makes a fresh CSR, alerts, and keeps serving the old certificate until the new one arrives.

**C. Apelora itself on the organisation's PKI.**

1. The organisation issues the web certificate for `apelora.example.org`, and the Incus servers' certificates, from its CA. The CA's root goes in `APELORA_CA_BUNDLE`.
2. The control plane trusts that bundle for every outbound connection:
   - identity providers, directories, MAAS, Redfish, webhooks and ACME directories;
   - Incus, when it is set to *CA mode* instead of pinning, so Incus certificates renewed by the same CA need no change in Apelora.
3. The web certificate is replaced on disk and picked up without a restart.
4. Every certificate Apelora depends on is listed on Administration → System with its expiry. The 30-day warning becomes an alert.

### 2.2 Contracts (first cut)

| Call | Purpose | Permission |
|---|---|---|
| `GET/POST /api/v1/certificate-issuers`, `DELETE …/{name}?confirm=` | ACME (directory URL, EAB kid + secret reference, contact, challenge preference), CSR, or import-only | `certificate.manage` (administrators) |
| `GET/POST /api/v1/domains`, `DELETE …/{name}?confirm=` | A name suffix, its issuer, its DNS method (Incus zone, RFC 2136, manual) and the projects allowed to use it, optionally with a sub-suffix per project | `domain.manage` (administrators) |
| `GET /api/v1/certificates` | Inventory: names, issuer, not-after, status (valid, renewing, waiting for chain, failed), what uses it. Never the key. | `certificate.view` |
| `POST /api/v1/certificates` | Request (names + issuer), or import (PEM / PKCS #12 body, key included once) | `certificate.manage`, scoped to the project's granted domains |
| `GET /api/v1/certificates/{id}/csr`, `POST …/{id}/chain` | CSR flow | `certificate.manage` |
| `POST /api/v1/certificates/{id}/renew`, `DELETE /api/v1/certificates/{id}?confirm=` | Renew now; delete (refused while in use) | `certificate.manage` |

Notes:
- Every change is audited, and production follows the existing approval rules.
- Studio: on the gateway, *Public name* already exists and is asked again at deployment. *Terminate TLS* exists. New: *Certificate*, either Automatic or an existing certificate, chosen from those the project may use.

**Data:**
- **`certificates`** (id, project, names, issuer, encrypted key reference, chain PEM, not-before, not-after, status, renewal state, last error);
- **`certificate_issuers`**;
- **`domains`** (suffix, issuer, DNS method, project grants);
- **`published_names`** (application, module, port, name, certificate, mode `terminate` | `passthrough`).

These are new migrations. Desired state for names and certificates lives with the application's desired state, so the reconcile loop owns them like any other resource.

## 3. Deep dive

### 3.1 Secret store (keys at rest)

- **Built in:** private keys, EAB HMACs and TSIG keys are encrypted in PostgreSQL with AES-256-GCM (envelope encryption: a data key per secret, wrapped by a key-encryption key).
  - The key-encryption key comes from a file named by `APELORA_SECRET_KEY_FILE`, typically delivered as a systemd credential (`LoadCredential=`), never stored in the database.
  - A key ID on each row lets the key-encryption key be rotated: a new key wraps new secrets, a background job re-wraps the old ones, and then the old key is retired.
  - Database backups therefore hold only ciphertext. The existing warning about unencrypted backups stays, because backups also hold the audit trail.
- **Later, if asked for:** an external secret backend over HTTPS (§4.5). The interface is *put / get / delete by reference*, so the backend can change without the certificate manager noticing.
- **Losing the key-encryption key** makes every stored key unreadable:
  - ACME certificates are simply re-issued;
  - CSR and imported certificates need a person.
  
  The installation guide must say to back the key file up separately from the database.

### 3.2 Where TLS ends: the edge

Two modes per published port:

| Mode | How | When |
|---|---|---|
| **terminate** (default for `http`) | Apelora adds an *edge* to the application: two or more stateless replicas of an HTTP reverse proxy, from the catalog's already-deployable NGINX runtime with a configuration Apelora generates. The edge sits behind the published service address, holds the certificates, and forwards to the module over the application network. Plain HTTP on port 80 only redirects to HTTPS and answers ACME HTTP-01 challenges. | Web applications; the module needs no TLS code. |
| **passthrough** | As today: layer 4 to the module. If the module's class declares where it reads a certificate (new runtime field `tls: {cert, key, reload}`), the same certificate is pushed into the module's own instances instead of an edge. | Non-HTTP protocols, or software that must hold its own key. |

Why an edge per application rather than one shared edge per cluster:
- each application already has its own network and service address;
- a per-application edge keeps tenant isolation as it is, so one application's certificate never sits in another's instance;
- a failure stays within one application.

The cost is two small replicas per published application (128 MiB each is plenty). A shared edge is the scale-up path if the number of service addresses becomes the limit (§4.5).

**Delivery to the edge:**
1. Files go through the Incus instance files API into a directory only the proxy user can read, with mode 0600.
2. The configuration is checked, then reloaded through `exec`. The reload is graceful: existing connections finish on the old certificate.
3. An edge replica created later, whether a replacement or a scale-up, gets the current files before it is added to the load balancer.
4. The restricted deploy identity can do all of this in its own project, so no new Incus privilege is needed. **To verify on the lab:** file push and exec for OCI containers under the restricted identity.

### 3.3 Names (DNS)

Inside an application nothing changes: the environment contract and the optional resolver (ADR 0004).

For published names the organisation's DNS stays authoritative, and Apelora feeds it by one of three methods, chosen per domain:

| Method | How | Fits |
|---|---|---|
| **Incus zone (recommended)** | Apelora creates an Incus network zone for the domain (e.g. `apps.example.org`) in a project of its own: not a tenant project, which keep `restricted.networks.zones=block`. A dedicated restricted identity manages it. Apelora writes A/AAAA records for published names, and TXT records for ACME DNS-01. The organisation's DNS servers are configured as secondaries. Each is a zone *peer* with its address and a TSIG key. Incus sends NOTIFY on every change, and the secondaries also refresh every 15 minutes. Incus's built-in DNS answers only zone transfers, so the organisation's servers answer clients. | Organisations that can delegate a subdomain or add a secondary zone. Stays entirely within Incus (ADR 0001). |
| **RFC 2136 dynamic update** | Apelora sends signed (TSIG) updates to the organisation's primary DNS server for the same records. | Organisations that will not add a secondary zone but allow updates to a dedicated zone. |
| **Manual** | Apelora shows the records to create, and checks them by querying the domain's authoritative servers. ACME is limited to HTTP-01. | Strict change control; small installations. |

**Rules:**
- **A name belongs to exactly one published port in the whole installation.** It must fall under a domain the project has been granted. This stops one tenant from claiming, or obtaining a certificate for, another's name.
- **Wildcard names** are allowed only when the domain's grant allows them, and need DNS-01.
- **Short TTLs** for published records (60 s), so a re-allocated service address takes effect quickly. The zone's own SOA timers are Incus's.
- **Before ACME starts a DNS-01 challenge**, Apelora asks each of the domain's authoritative servers directly for the TXT record and waits until all return it. It does not rely on a resolver's cache.
- **The docs recommend:**
  - CAA records on the parent domain, naming the CAs allowed to issue for it;
  - one zone for published names, separate from the zone that names the servers themselves;
  - split-horizon handled by the organisation's DNS when the internal service address differs from an internet-facing one (NAT).
- **Reverse DNS:** Incus can generate reverse zones for a network's subnet. Offered as an option, not on by default.

### 3.4 Apelora's own certificates and trust

1. **One trust bundle.** `APELORA_CA_BUNDLE` is a PEM file of extra roots, added to the system roots, for every outbound TLS connection:
   - identity providers and directories;
   - MAAS, Redfish and IPMI-over-LAN endpoints that use TLS;
   - webhooks and ACME directories;
   - PostgreSQL (`verify-full`);
   - other sectors' Incus servers.
   
   The per-integration settings stay, and override the bundle for that integration.

   **Built for PostgreSQL** (ADR 0019, amendment 1): the services connect with `sslmode=verify-full`, and refuse a database on another host without it. The authority is `sslrootcert` in `DATABASE_URL` when it is given, else the trust bundle (§3.5, decision 3).
2. **Incus in CA mode.** As an alternative to pinning, `APELORA_INCUS_TRUST=ca` verifies the chain against the bundle and the name against `APELORA_INCUS_TLS_SERVER_NAME`, or against the member's address. Incus certificates renewed by the organisation's CA, or by Incus's own ACME support, then need no change in Apelora. Pinning stays the default for the lab and for single-server installations.

   The expiry Apelora shows is the expiry of the certificate actually presented in the handshake, not of the file.
3. **Web and API certificate reload.** The control plane re-reads `APELORA_TLS_CERT`/`KEY` on `SIGHUP`, and when the files change. New handshakes use the new certificate; existing connections continue. A file that does not parse, or does not match its key, is refused, and the old certificate stays in use, with an error in the log and an alert.

   Getting the web certificate itself through ACME is possible later with the same certificate manager. It is not in the first slices, because most installations put a proxy or the organisation's own tooling in front.
4. **Incus client certificates from the organisation's CA.** Incus accepts any client certificate placed in its trust store, so the deploy and admin identities may be issued by the organisation's CA. Each stays an explicit, restricted trust entry.

   Never enable Incus's option to trust every certificate the CA signs (`core.trust_ca_certificates`). It would make any certificate the CA ever issued an unrestricted Incus administrator.

   Automated rotation of Apelora's own client certificates, using the admin identity to add the new trust entry before removing the old, is a later slice. The runbook stays the procedure until then.
5. **Expiry everywhere.** Every certificate Apelora holds or depends on is in one list on Administration → System:
   - the web certificate;
   - the Incus client certificates;
   - each Incus server certificate presented;
   - each application certificate.
   
   Alert rules at 21 and 7 days fire when automatic renewal has not succeeded by then. Slice 1 has no automatic renewal, so it warns at 30 days instead (§3.5).

### 3.5 Slice 1 as built (2026-12-10)

What slice 1 built, and the decisions this design left open that were made while building it. The administrator's procedures are in [certificates and names](../guides/certificates-and-names.md); the evidence is in [current state](../architecture/current-state.md).

**Code.** A new internal crate, `crates/tls` (`apelora-tls`), holds the trust bundle, its process-wide installation, and reading what a certificate says about itself (subject, issuer, names, dates, SHA-256). It uses only crates already in the tree (rustls, reqwest, x509-parser, sha2), so it adds no external dependency. Every outbound HTTPS client is built through it.

**Trust bundle (`APELORA_CA_BUNDLE`).**

1. Read once, at start, by both services. A set file must be readable and hold 1 to 500 certificates and no private key; otherwise the service does not start. Unset or empty means no bundle. A changed bundle needs a restart; a certificate renewed under an authority already in it needs nothing.
2. Which roots each connection trusts:

   | Connection | Roots |
   |---|---|
   | Identity providers (OIDC discovery, keys), alert webhooks, image mirror probes, traces (OTLP), a directory without a pasted CA | System roots and the bundle |
   | MAAS with `APELORA_MAAS_CA`, a BMC with its own `ca` | System roots and that CA, not the bundle: the specific setting overrides the bundle |
   | A directory with a pasted CA | Only the pasted CA, as before |
   | Incus and sectors in CA mode | Only the bundle: no public authority can vouch for an Incus server |
   | Incus and sectors pinned (the default) | Only the pinned certificate; the bundle never widens a pin |

3. PostgreSQL: `sslrootcert` overrides the bundle like `APELORA_MAAS_CA`, and the bundle is its default. Built with the PostgreSQL TLS piece (ADR 0019, amendment 1), next to the public roots built into Apelora rather than the system store.

**Incus CA mode (`APELORA_INCUS_TRUST=ca`, per sector `APELORA_SECTOR_<C>_TRUST`).**

1. The name checked is `APELORA_INCUS_TLS_SERVER_NAME` when set, else the host in the URL. Unlike pinning, there is no fallback to `unspecified`: that name belongs to Incus's own self-signed certificates, never to an authority's.
2. `ca` together with a pinned server certificate is refused at start, so nobody believes a pin is still in force. `ca` without a bundle is refused at start.
3. The expiry shown is that of the certificate presented in the latest handshake. When none has been seen yet, the certificate list asks Incus once, with a 4-second limit.
4. Found while testing: webpki cannot pin an authority-issued leaf on its own (the chain does not end in a trust anchor: `UnknownIssuer`). Pinning works only for self-signed certificates, which is why an organisation-issued Incus certificate needs CA mode.

**Web certificate reload.**

1. Every new handshake asks a certificate resolver for the current certificate, so a reload takes effect for the next connection while open connections, including terminal websockets, finish on the old one.
2. The files are checked every 5 seconds by the SHA-256 of their contents, and a change is loaded only when two checks in a row read the same, so a key and certificate written one after the other are taken together. `SIGHUP` reloads at once; the example unit gains `ExecReload`, and `SIGHUP` is always caught, also without TLS, so `systemctl reload` never stops the process.
3. A new pair is refused when it does not parse, the key does not match, the certificate has expired, or it is not valid until more than 5 minutes from now. The old certificate stays. At start an expired certificate only warns, as before, because there is nothing older to keep.
4. Every reload and refusal is logged, audited as `tls.certificate.reload` (outcome `success` or `failed`, actor `control-plane`, target the certificate file, with the subjects, issuers, expiry dates and fingerprints, or the error) and reported to the certificate list. A refused content is reported once, not every 5 seconds. Changing the setting itself (another path) still needs a restart.

**Certificate list and alerts.**

1. `GET /api/v1/system` lists, under `certificates`, every certificate the control plane uses or trusts: the web chain, the Incus deploy and admin identities and server certificate, the same per sector, each bundle authority, the MAAS CA and directories' pasted CAs. Each entry has a title, where it is used, the setting that names it, subject, issuer, names, SHA-256, expiry, days left, state (`ok`, `expiring` within 30 days, `expired`, `unreadable`) and a note. It lives on Administration → System; the Servers → Certificates tab is gone and its address leads there.
2. The task asked for 30 and 7 days; this design said 21 and 7 for when automatic renewal exists. With no automatic renewal in slice 1, the existing `certificate-expiry` rule (warning, 30 days) now covers every certificate, and a new `certificate-expiry-urgent` rule (critical, 7 days, adjustable from 1 to 30) is added. When automatic renewal arrives, the warning's default moves to 21 days.
3. The worker evaluates alerts but cannot read the control plane's files. Each control plane therefore writes its list to `certificate_reports` (migration 0038) every 10 minutes and after each reload, keyed by `control-plane@<host>`. The worker merges those rows with its own Incus certificates and keeps the soonest expiry per id. Rows older than a day are ignored and deleted, so a stopped control plane stops raising alerts.

## 4. Wrap-up

### 4.1 Failure handling

| Component | Failure | Detection | Behaviour | Recovery |
|---|---|---|---|---|
| CA (ACME) | Unreachable or refusing | Order fails | The current certificate keeps serving. Retry with exponential backoff, capped, within the CA's rate limits. | Automatic. Alert at 21 and 7 days before expiry. |
| CA (CSR) | Nobody uploads the chain | Status *waiting for chain* | Old certificate keeps serving | Alert at 30, 21 and 7 days |
| DNS secondaries | Not transferring | Apelora queries authoritative servers; DNS-01 waits time out | Fall back to HTTP-01 if the domain allows it; otherwise retry | Alert names the server that does not answer with the record |
| Edge replica | Lost | Replica health, as today | Replaced. The new replica gets files before joining the load balancer. | Automatic |
| Control plane or worker | Down | Existing alerts | Edges keep serving their current certificates; renewals wait | Renewal resumes; the 60-day margin absorbs outages |
| Key-encryption key | Lost | Decrypt fails | Existing edges keep serving; renewals and new replicas fail | ACME re-issue automatically. CSR and imported certificates need a person. |
| A certificate whose key leaked | — | A person | Renew with a new key, push, and revoke (ACME revoke, or tell the CA) | Runbook |

### 4.2 Bottlenecks and single points of failure

- The secret store is in PostgreSQL. This is accepted: Apelora already depends on it, and edges keep serving without it.
- The key-encryption key file is a single point of loss. It is mitigated by backing it up separately (documented). An external backend is the later option.
- The CA is outside our control. This is mitigated by renewing at two thirds of the lifetime, which leaves weeks of margin.

### 4.3 Operations

- **Metrics:** certificates by status, the days to the nearest expiry, renewal failures by issuer, DNS-01 propagation time.
- **Audit:** issue, renew, import, delete, push, issuer and domain changes, approval decisions.
- **Support bundle:** certificate inventory without keys.
- **Rollout:** every slice is off until an issuer or domain is registered, so installations that do not use it see no change.
- **Rollback:** the edge mode is per port, and switching a port back to passthrough removes the edge on the next deployment.

### 4.4 Security

- Keys exist in exactly three places: encrypted in the store, in memory while being used, and as 0600 files inside the edge (or passthrough module) that serves them. They are never in `environment.*`, cloud-init, logs, the API or the browser.
- Name grants per project prevent cross-tenant certificate theft. Wildcards are an explicit grant.
- **Defaults:**
  - ECDSA P-256 keys, with RSA 2048 or 3072 for clients that need it;
  - TLS 1.2 and 1.3 only on edges, with the same header set as `infra/serve/web-security-headers.conf`;
  - imported keys weaker than RSA 2048 or P-256 are refused.
- ACME account keys are per issuer, stored like other keys.
- TSIG and EAB secrets are stored the same way. A secret is shown once, when Apelora generates it.
- **New dependency:** an ACME client library, decided in slice 3 (candidate `instant-acme`, Apache-2.0; `license-compliance` check first). Key generation, CSRs and certificate parsing use crates already in the tree: `rcgen`, `x509-parser`, `rustls`.

### 4.5 Scale-up path and later triggers

| Later item | Trigger |
|---|---|
| Shared edge per project | Service-address range exhaustion, or more than about 200 published applications per cluster |
| External secret backend | A customer requirement, or a compliance rule against keys in the application database |
| Apelora holding a name-constrained intermediate CA, signing leaf certificates itself | Customers whose CA can neither do ACME nor tolerate manual CSRs at short lifetimes |
| Mutual TLS between modules | A customer requirement for encryption on the application network |
| RFC 2136 before Incus zones | Answer to §1.6 question 2 |

## 5. Decisions and alternatives

- [ADR 0019 — Certificates and TLS](../adr/0019-certificates-and-tls.md): issuers (ACME, CSR, import), the encrypted secret store, the per-application edge, a single trust bundle, Incus CA mode, and certificate reload.
- [ADR 0020 — Names for published applications](../adr/0020-names-for-published-applications.md): domains with project grants, Incus network zones fed to the organisation's DNS as secondaries, RFC 2136 and manual as alternatives.

**Alternatives considered:**
- **A. Keys pushed only into modules (no edge).** Every image would need its own TLS settings, most catalog classes have none, and keys would spread to every replica of every module. Kept only as passthrough.
- **B. One shared edge for the whole cluster.** Fewer instances, but one failure point for every application, and every tenant's keys in one place. Kept as the scale-up path, per project, not per cluster.
- **C. Apelora as a CA (an intermediate from the organisation).** The simplest renewals, but it makes Apelora part of the organisation's PKI, with the audit and key-protection duties that brings. Deferred (§4.5).
- **D. Apelora runs its own authoritative DNS.** Rejected: Incus already has zones with transfers and NOTIFY (ADR 0001), and the organisation's DNS should stay the authority clients ask.
- **E. Certificates in `environment.*` or cloud-init.** Rejected: readable by anyone who can read the project's instance configuration.

## 6. Next steps: slices

Each slice is reviewable on its own and testable on the lab.

1. **Apelora on your PKI** (built 2026-12-10, §3.5):
   - `APELORA_CA_BUNDLE`;
   - Incus CA mode;
   - web certificate reload;
   - one certificate list on System, with alert rules.
   
   Lab: issue the lab's certificates from a throwaway CA, renew one, and check that nothing needs a restart.
2. **Certificates for applications, by hand:**
   - the secret store;
   - issuers of kind CSR and import;
   - the certificate inventory API and Console page;
   - the terminate-mode edge for `http` ports, with Studio's *Certificate* choice.
   
   Lab: publish NGINX behind an edge with an imported certificate, replace the certificate, and confirm no failed requests during the reload.
3. **ACME:**
   - issuers of kind ACME, with EAB and the trust bundle;
   - HTTP-01 through the edge;
   - renewal at two thirds of the lifetime, and RFC 9773 where offered.
   
   Lab: the catalog's certificate authority module as an internal ACME CA.
4. **Names:**
   - domains with project grants;
   - the Incus zone method with peers and TSIG;
   - DNS-01;
   - the manual method.
   
   Lab: a secondary DNS module in the catalog transferring the zone, and a client resolving a published name.
5. **Later:** RFC 2136, automated rotation of Apelora's Incus client certificates, and the §4.5 items when their triggers happen.
