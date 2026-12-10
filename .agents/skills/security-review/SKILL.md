---
name: security-review
description: Review Apelora changes for security — authentication, authorization, secrets handling, input validation, and the Incus trust boundary. Use before merging code that touches the API, the deployment worker, the Incus adapter, imports, or secrets, and for threat-modeling new features.
---

# Security review

## Trust boundaries

Browser (Studio / Fabric Console) -> Apelora API -> deployment worker -> Incus adapter (mTLS) -> Incus cluster -> instances. Everything crossing a boundary is untrusted until validated. The Incus client certificate held by the backend is the highest-value secret: it must never reach the browser, logs or the repository (see `security-tenancy`).

## Review checklist

- **AuthN**: every route authenticated; tokens short-lived; Controller<->Node uses mutual TLS or equivalent, with node identity enrolled explicitly.
- **AuthZ**: object-level checks on every resource id (no IDOR); roles enforced server-side, never in Studio only.
- **Input**: assembly imports, manifests, names and paths validated; size/depth limits; no path traversal; no shell string-building; no injection into Incus instance config, profiles or `raw.*` keys.
- **Secrets**: never in manifests, assemblies, logs, errors, or domain configs on disk with loose permissions; stored encrypted; redacted in API responses.
- **Logging and code scanning** (CodeQL `rust/cleartext-logging`, which decides what is secret by name): never put a value named `*cert*`, `*secret*`, key material (`private_key`, `client_key`, `key_pem`), `*token*`, `*password*`/`passphrase`, `api_key` or `auth_key` into `tracing`/`log` macros, `println!`/`eprintln!`, `panic!`/`expect` text or an `assert!` message; never print a configuration struct with `{:?}`/`?cfg` (a derived `Debug` prints every key: write a redacting `Debug`, like `IncusConfig`'s); a value that holds a setting's *name* or a file's *path* is named for that (`cert_file_var`, `cert_path`, `env_var`), never `cert` or `secret`, because the scan treats every message built from it as the secret; errors name the setting and the path, never the file's contents. Prove it with a test that plants a marker in the secret and asserts the message lacks it (`identity_errors_name_the_problem_and_never_repeat_the_file_contents` in `crates/incus-adapter/tests/mtls.rs`). `cargo test -p apelora-telemetry --test sensitive_logging` checks these names in the files CodeQL reads.
- **Privilege**: tenant workloads are unprivileged containers in restricted Incus projects; instances cannot reach the Incus API or the management network (`fabric-networking`, `security-tenancy`); image sources verified by digest/signature.
- **Outbound TLS** (`crates/tls`): build every HTTPS client through `apelora_tls::outbound` (system roots plus `APELORA_CA_BUNDLE`) or `outbound_with` when an integration has its own CA setting (that CA replaces the bundle; system roots stay). Never `danger_accept_invalid_certs`, never a client built straight from `reqwest::Client::builder()` for a remote service. Incus in CA mode trusts the bundle alone. The bundle refuses a private key at start.
- **Supply chain**: pinned dependencies, `cargo audit`/`npm audit` clean, lockfiles committed.
- **Web**: CSP, CSRF protection for cookie auth, sanitized SVG (catalog logos), no `dangerouslySetInnerHTML` with user data. The web apps' policy lives in `infra/serve/web-security-headers.conf` and is proven by `tests/e2e/web-serving.spec.ts` (production build, no violation, no request outside the origin); a change that needs a wider policy changes both, with the reason. No `eval`/`new Function` (zod runs `jitless`).
- **Public surface**: every API response carries `api/headers.rs`'s headers; a route without authentication goes into `rate_limit::PUBLIC_PATHS` (a test compares it with the OpenAPI document) and must not reach Incus or the database per request (cache it, like `/health`); versions and upstream error text stay behind sign-in. Non-loopback listening needs TLS or `APELORA_BEHIND_PROXY=1` (`serve.rs`). A database on another host needs `sslmode=verify-full` (`apelora_persistence::transport`); never weaken that to `require` or `verify-ca`. `X-Forwarded-For` is believed only from `APELORA_TRUSTED_PROXIES`; anything keyed or recorded per client address (limits, audit rows, sessions) uses that one answer (`rate_limit::client_ip`, extractor `sessions::ClientAddress`), never the raw socket peer.
- **Outbound requests to addresses someone else chose** (alert webhooks, identity-provider discovery): resolve and check the address yourself and connect to what you checked (`apelora_domain::outbound::forbidden_address`, which also unwraps IPv4 inside IPv6 forms; `resolve_to_addrs`; `apelora_identity::fetch_json` is the pattern), follow no redirects, cap what you read (256 KiB for discovery and key sets), parse URLs instead of matching prefixes (`apelora_identity::secure_url`), and report coarse reasons to the caller with the detail in the log, never echoing the URL or what the other side said. Private ranges stay allowed (on-premises receivers and providers live there). Error text from HTTP clients names the URL: strip it (`reqwest::Error::without_url`) before it reaches a response.
- **Audit**: security-relevant actions logged with actor and resource.
- **Hardware**: every route that wipes, powers off or reinstalls a machine (inventory removal, MAAS release and install) refuses a live Incus member (`409 still_a_member`) and asks for the same approval (`hardware.delete` on `machine:<host>` to erase); list every path to the effect, not only the obvious one.
- **Enrolment**: a join token is returned once (`Cache-Control: no-store`), never stored, logged or audited, and reaches the server on standard input or a hidden prompt, never a command line; a new member stays held from placement until it is admitted after checks; BMC credentials stay in the provisioner (ADR 0002).

- **Authorization model**: route gate + exact-resource checks, escalation guard, approvals, emergency access and append-only audit — see `identity-authorization`. A rule that only some handlers enforce (an approval policy, any `guard` call) must not be accepted where no handler asks for it: fail closed at save (`authz::POLICY_APPROVALS`, `400 approval_not_enforceable`), and when a route starts carrying out a listed action, add its `guard` and list it. Interactive access to instances (terminal, PowerShell, RDP) must follow `secure-remote-access`. A view that reads `audit_events` (an application's events, a session's history) shows whole rows, refusals and `detail` only with `audit.read` on that resource; with a lesser permission it filters and blanks them (`manage::events`).

## Output

List findings by severity with file/line, exploit scenario, and a concrete fix. Report vulnerabilities privately per `SECURITY.md`, not in public issues.

## Automated secret check

`bash scripts/security/scan-secrets.sh` (also in CI) fails on private keys, Apelora API tokens (`apl_` + 64 hex) and Incus join tokens in tracked files, printing only file and line. If it fires on a pushed commit: rotate the secret first, then remove it from history.

## Code scanning alerts

`bash scripts/security/code-scanning.sh` lists the open alerts on main by severity and exits 1 while a critical, high or error one is open (0, with a note, when GitHub cannot be asked). `code-scanning-alerts.yml` runs it daily and after each CodeQL run on main, and keeps one issue labelled `security` open until they are gone. For each alert, trace the real flow: a true positive (a secret, or a value derived from one, reaches a log, a logged error or a panic) is fixed in code with a test that shows the secret absent from the message; a false positive (only a setting name or a path reaches it) is restructured so the scan sees no flow, usually by naming the value for what it holds. Dismiss through the Security tab with a one-sentence reason only when restructuring is not sensible, and never dismiss a true positive. Procedure and naming rules: `docs/development/CI.md`, Code scanning.
