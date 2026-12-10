# ADR 0019 — Certificates and TLS: issuers, an encrypted store, an edge per application, one trust bundle

Status: **accepted** (2026-12-10; the owner took the recommended answers to the design's open questions, §1.6; slice 1 built: the trust bundle, Incus CA mode, the web certificate reload and the certificate list with its alerts) · Design: [certificates and names](../design/certificates-and-names.md)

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

## Alternatives

- **Keys pushed into every module.** Most classes have no TLS settings, and keys would spread to every replica. Kept only as passthrough.
- **One shared edge for the cluster.** One failure point, and every tenant's keys in one instance. A shared edge *per project* is the scale-up path.
- **Apelora as an intermediate CA.** Easiest renewals, but it makes Apelora part of the organisation's PKI. Deferred until a customer's CA can do neither ACME nor CSRs at short lifetimes.
- **Certificates in instance environment or cloud-init.** Readable by anyone who can read the project's configuration.
- **An external secret manager from the start.** Another dependency every installation would need. The store's interface allows one to be added later.
