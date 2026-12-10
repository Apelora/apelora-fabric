# ADR 0020 — Names for published applications: granted domains, fed to the organisation's DNS

Status: **accepted** (2026-12-10; the owner took the recommended answers to the design's open questions, §1.6; not built yet: names are slice 4) · Extends [ADR 0004](0004-service-discovery.md) (names inside an application) · Design: [certificates and names](../design/certificates-and-names.md)

## Context

Inside an application, modules find each other through the `APELORA_SERVICE_<MODULE>` environment and the optional resolver (ADR 0004). Outside, nothing gives a published application a name: users need someone to create DNS records by hand, and to change them when a service address changes. ACME's DNS-01 challenge also needs TXT records written on demand.

Facts (Incus 7.7 documentation):
- Incus network zones hold generated and manual records. They are served by a built-in DNS server (`core.dns_address`) that answers **only zone transfers** (AXFR), to peers authenticated by address and TSIG key.
- Incus sends NOTIFY to the peers on every change. The serial is time-based, and secondaries also refresh on the SOA timer (15 minutes).
- Tenant projects have `restricted.networks.zones=block` (tenancy design).

## Decision

1. **Administrators register domains** (name suffixes such as `apps.example.org`). Each has a certificate issuer (ADR 0019), a DNS method, and grants to projects, optionally narrowed to a sub-suffix per project and optionally allowing wildcards. A published name must fall under a granted domain, and belongs to one published port in the whole installation.
2. **The recommended DNS method is an Incus network zone** for the domain, kept in a project of Apelora's own and managed by a dedicated restricted identity. Tenant projects keep zones blocked.
   - Apelora writes A/AAAA records for published names (TTL 60 s), and TXT records for ACME DNS-01.
   - The organisation's authoritative DNS servers are added as peers with TSIG keys and act as secondaries. They answer clients; Incus only feeds them.
3. **Two other methods per domain:**
   - **RFC 2136 dynamic update** (TSIG) to the organisation's primary, for organisations that will not add a secondary zone;
   - **manual**, where Apelora shows the records to create and checks them, and ACME is limited to HTTP-01.
4. **DNS-01 waits until every authoritative server of the domain returns the TXT record,** queried directly, before the challenge is answered.
5. **Names inside an application are unchanged** (ADR 0004).

## Consequences

- Published names follow service addresses without anyone editing DNS, and the organisation's DNS stays the authority and the place clients ask.
- Nothing new runs a DNS service: Incus already provides zones, transfers and NOTIFY (ADR 0001).
- The organisation's DNS team configures a secondary zone and a TSIG key once per domain. Apelora shows the exact values to use.
- A new restricted Incus identity and project hold the zones. Preflight checks them like the deploy identity.
- Split-horizon, CAA records and keeping published names apart from server names are the organisation's DNS settings. The guides recommend them.

## Alternatives

- **Apelora runs its own authoritative DNS.** Another service to keep available and secure, while Incus already has zones. Rejected.
- **Records in the tenant's own project.** Tenants would need zone rights, and could then publish any name. Rejected: domains are granted by administrators.
- **Only RFC 2136.** Works with any primary, but needs write access to the organisation's DNS. Kept as the second method; which comes first depends on customers' answers.
- **Provider-specific DNS APIs.** Many integrations to maintain, and against the standards-first rule. Not planned.
