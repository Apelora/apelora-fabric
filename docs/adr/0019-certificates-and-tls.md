# ADR 0019 — Certificates and TLS: issuers, an encrypted store, an edge per application, one trust bundle

Status: **accepted** (2026-12-10; the owner took the recommended answers to the design's open questions, §1.6; slice 1 built: the trust bundle, Incus CA mode, the web certificate reload and the certificate list with its alerts) · Built: TLS to PostgreSQL (amendment 1) · Design: [certificates and names](../design/certificates-and-names.md)

## Context

Published applications are reached over layer 4 today. Nothing gives a deployed module a TLS certificate: the NGINX class's certificate setting and the gateway's *Terminate TLS* are kept in the design only. Apelora's own certificates are files read at start. The Incus server certificate is pinned. Each integration has its own private-CA setting, and there is no encrypted store for keys.

Organisations bring their own CAs. Some speak ACME; some only sign requests; some installations have no internet access. Certificate lifetimes are shrinking: the public baseline is 200 days from March 2026, 100 from March 2027 and 47 from March 2029. Renewal therefore has to be automatic wherever the CA allows it.

## Decision

1. **Three kinds of issuer, registered by administrators:**
   - **ACME** (any directory URL, external account binding, the trust bundle for a private CA);
   - **CSR** (Apelora generates the key and the request, and a person returns the signed chain);
   - **import** (PEM or PKCS #12).
   
   Certificates renew at two thirds of their lifetime, or when the CA's renewal information says so. Certificates that cannot renew automatically alert at 30, 21 and 7 days.
2. **Keys are stored encrypted in PostgreSQL** with envelope encryption (AES-256-GCM).
   - The key-encryption key comes from a file (`APELORA_SECRET_KEY_FILE`, typically a systemd credential), is never stored in the database, and is rotatable by key ID.
   - Keys are never returned by the API, never put in `environment.*` or cloud-init, and never logged.
3. **TLS ends at an edge per application.** For an `http` port published in *terminate* mode, Apelora adds two or more stateless reverse-proxy replicas to the application, from the deployable NGINX runtime with a generated configuration, behind the published service address.
   - Certificates reach the edge through the Incus instance files API (mode 0600), followed by a graceful reload through `exec`.
   - *Passthrough* stays available. A class that declares where it reads a certificate receives it in its own instances instead.
4. **One trust bundle** (`APELORA_CA_BUNDLE`) is added to the system roots for every outbound TLS connection. Per-integration settings override it.
5. **Incus may be trusted by CA** (`APELORA_INCUS_TRUST=ca`: chain plus name) as an alternative to pinning, so certificates renewed by the organisation's CA need no change in Apelora. Pinning stays the default.
6. **The web and API certificate reloads** on `SIGHUP` and on file change. A bad file is refused and the old certificate stays in use.
7. **Apelora's Incus client certificates may come from the organisation's CA**, but each stays an explicit, restricted trust entry. Incus's option to trust every certificate a CA signs is never enabled.
8. **Names on a certificate must fall under a domain the project was granted** (ADR 0020). Wildcards need an explicit grant.

## Consequences

- A published web application needs no TLS code of its own. The cost is two small edge replicas per published application.
- A project can never hold a certificate for another project's names.
- Losing the key-encryption key loses every stored key. ACME certificates are re-issued automatically; the others need a person. The key file must be backed up separately from the database.
- New permissions: `certificate.view`, `certificate.manage` and `domain.manage`. There are new migrations, a new runtime field (`tls`) for passthrough classes, and one new dependency: an ACME client library, chosen in the ACME slice after a licence check. Key generation and parsing use crates already in the tree.
- Installations that register no issuer see no change.

## Amendment 1 (2026-12-10): TLS to PostgreSQL, built

The first built piece of decision 4. The PostgreSQL connection carries all of Apelora's state and the database password, and could not use TLS at all.

- **sqlx gains `tls-rustls-aws-lc-rs`.** It uses rustls with aws-lc-rs, the provider everything else in the tree uses. It adds two crates, `webpki-roots` 0.26 and 1.0 (CDLA-Permissive-2.0, data only, already allowed in `deny.toml`). The `ring` variants add no crate, but they turn on rustls's second provider. rustls then cannot choose a process default, and every `ServerConfig::builder()` without a provider panics; the Incus adapter's tests did. The cost: certificates verify against the bundled public roots plus one file, not the system store. That file is `sslrootcert` when the URL names one, else the trust bundle (`APELORA_CA_BUNDLE`), as design §3.5 decided for PostgreSQL: the connection's own setting replaces the bundle, like `APELORA_MAAS_CA`.
- **The policy, checked before connecting** (`crates/persistence/src/transport.rs`):
  - a Unix socket, `localhost` or a loopback address: any `sslmode`, so the default installation, the lab, CI and development are unchanged;
  - another host: `sslmode=verify-full` only. `require` checks no certificate. `verify-ca` checks no name, and with the public roots always trusted, any publicly issued certificate would pass;
  - anything else refuses to start, unless `APELORA_DATABASE_ALLOW_PLAINTEXT=1`, which logs a warning at every start. This mirrors the refusal to serve bearer tokens over plain HTTP (`serve.rs`).
  - An `sslrootcert` that cannot be read stops the start with its path.
- **Refusing breaks no documented setup.** Every `DATABASE_URL` in the scripts, CI, the lab and the development configuration is on loopback. The install guide's only remote setup was a database on another server without TLS, which it described as unsupported. The guide now gives the TLS procedure.
- Evidence: unit tests for the policy, and an integration test against PostgreSQL 18 with a throwaway CA (`crates/persistence/tests/postgres_tls.rs`, needs docker).

## Alternatives

- **Keys pushed into every module.** Most classes have no TLS settings, and keys would spread to every replica. Kept only as passthrough.
- **One shared edge for the cluster.** One failure point, and every tenant's keys in one instance. A shared edge *per project* is the scale-up path.
- **Apelora as an intermediate CA.** Easiest renewals, but it makes Apelora part of the organisation's PKI. Deferred until a customer's CA can do neither ACME nor CSRs at short lifetimes.
- **Certificates in instance environment or cloud-init.** Readable by anyone who can read the project's configuration.
- **An external secret manager from the start.** Another dependency every installation would need. The store's interface allows one to be added later.
