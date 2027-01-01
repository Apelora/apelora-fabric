# Continuous integration

CI has to be fast enough that nobody waits on it and strict enough that main stays releasable. It does that with tiers: a quick gate on every change, the whole browser suite every night, a real Incus on the runner itself, the installation guides run as written, and code scanning. No tier has secrets, and none touches infrastructure outside the runner. The real Incus tier installs Incus on the throwaway runner and generates its identities there; they never leave it. The installation tier does the same, with OVN and one virtual machine. Tests that need several members or shared storage run only on the disposable lab (see [TEST-CLUSTER.md](TEST-CLUSTER.md)).

## Tiers

| Workflow | When | What | Typical time |
|---|---|---|---|
| `ci.yml` | every pull request and push to main, by hand | the areas the change touches: frontend (typecheck, lint, unit, build, release packing of the screens and the install files, generated files), Rust lint (fmt, clippy) and Rust test (with PostgreSQL and the database backup drill) as separate jobs, the previous release on the new schema ([below](#previous-release-on-the-new-schema)), dependencies, secrets and workflow files (actionlint), example systemd units and the NGINX configuration (`scripts/ci/verify-install-examples.sh`), the example collector compose file (`scripts/ci/verify-observe-examples.sh`), signing and checking release bundles and the published release keys (`scripts/release/test-sign.sh`, every change), the `@smoke` browser tests, and, on every change, API compatibility ([below](#api-compatibility)); `CI passed` sums them up | a few minutes; the smoke tests take about 35 s locally |
| `e2e-full.yml` | nightly on main, by hand, on a pull request labelled `full-e2e` | the whole Playwright suite, split by test over four runners | about a quarter of the single-runner time |
| `real-incus.yml` | pull requests that touch the Incus adapter, domain, persistence, worker, lab setup, or the workspace/toolchain files; nightly; by hand | Incus on the runner, from the channel in `upstream.lock.yaml` (`scripts/test-cluster/install-incus.sh`, then `up.sh` with `APELORA_TEST_LOCAL=1`), then the one-member REAL INCUS TESTED tests: container and OCI lifecycle, refused architecture, join tokens, volumes, in-place resize, logs, a cluster setting. The step fails unless those 9 tests actually ran. Nightly and by hand, the same tests also run on the daily build of upstream Incus main (channel `daily`); a scheduled failure there opens or comments on an issue. | about 3 minutes (9 tests in 49 s after a cold compile) |
| `install-guide.yml` | weekly; by hand; pull requests and pushes to main that change an installation guide it follows or a file of the test | Installs the newest published release on x86-64 with the commands of [private networks between servers](../guides/ovn-networking.md), [the project and identities](../guides/apelora-project.md) and [install Apelora Fabric](../guides/installing-apelora.md), then does the [first application](../guides/first-application.md) in a browser and uninstalls. Another job upgrades to that release and goes back ([below](#the-installation-guides-as-written)) | about 5 minutes |
| `codeql.yml` | pull requests, main, weekly | CodeQL for Rust, TypeScript and the workflows, shipping code only | |
| `code-scanning-alerts.yml` | daily, after each CodeQL run on main, by hand | `scripts/security/code-scanning.sh` lists the open alerts on main; one issue titled "Open code scanning alerts on main", labelled `security`, stays open and up to date while a critical, high or error alert is open, and closes when none is left | under a minute |
| `dependency-review.yml` | pull requests | refuses new dependencies with high-severity advisories | |
| `dependabot-auto-merge.yml` | after CI finishes on a Dependabot pull request | merges passing patch and minor updates of CI actions | |
| `incus-fork-sync.yml` | every six hours; by hand | Fast-forwards `Apelora/incus` main to `lxc/incus` main with the `APELORA_FORK_TOKEN` secret and lists the new commits and API extensions in the run's summary. Fails when the secret is missing or the fork's main has commits of its own ([staying in sync with upstream](UPSTREAM-INCUS.md#seeing-upstream-changes-before-a-release)) | under a minute |
| `mutation.yml` | weekly; by hand; the Rust job also on pull requests and pushes to main that touch the authorisation, access, lifecycle or telemetry rules | Mutation testing of the rules code: one Rust job, which fails on any missed mutant, and the TypeScript files in five parts side by side. The TypeScript score is a trend, not a gate, but a part that does not finish is a failure to act on ([mutation testing](MUTATION-TESTING.md)) | each TypeScript part under 45 minutes |
| `upstream-check.yml` | as described in the file | | |
| `release.yml` | a version tag (`v*`) | checks the tag, that it is on `main` and that CI passed; builds each service for both architectures and each screen, plus one archive of install files, with checksums and a provenance attestation; publishes pre-releases, drafts final versions | [releasing](RELEASING.md) |

Which areas run is decided by `scripts/ci/changed-areas.sh`: a pull request compares with its base, a push with the newest commit on main whose CI passed (`scripts/ci/last-passed-commit.sh`). A change whose own run failed or was cancelled is therefore tested again by the next push. A change to `.github/workflows/`, `.github/actions/` or `scripts/ci/` runs everything, and so does a manual run or an unknown base. A documentation-only change runs only the API compatibility job and the dependency and secret job, which also checks that counts stated in the documentation (built-in alert rules, module classes, deployable classes, API operations) match the code.

## The smoke set

`@smoke` marks one or two tests per area that open the main page and do its main job: each Console area, the Studio canvas and its module card (including resizing), deploy, sign-in, sessions, volumes and the web serving policy. Tag a test with the details argument, not in its title:

```ts
test("lists directories with their status in words", { tag: "@smoke" }, async ({ page }) => {
```

Add a smoke test when a new area or page appears. Keep the set small (about 30 tests). Everything else runs in the nightly full suite, and before a push locally (`npm run test:e2e`). To run the full suite on a pull request, add the `full-e2e` label. To run only the smoke set locally: `npx playwright test --grep @smoke`.

## API compatibility

The `api-compatibility` job in `ci.yml` runs on every change. It enforces the API rule of [ADR 0024](../adr/0024-enterprise-roadmap-decisions.md), decision 7, and checks that our own scripts and guides call the API as it is. It runs three steps, all plain Node.js with no packages:

1. `npm run test:scripts`: the checks' own tests (`scripts/api/*.test.mjs`, `node:test`).
2. `node scripts/api/check-compat.mjs`: the breaking changes since the last release.
3. `node scripts/api/check-callers.mjs`: our own callers.

Run the same three commands locally before pushing a change to the API, to `current-state.md`, or to a script or guide that calls the API.

### Breaking changes since the last release

`check-compat.mjs` compares `packages/api-client/openapi.json` in the working tree with the same file at the newest release tag merged into `HEAD`. It orders tags itself (alpha, beta, rc, then the final version), because `git tag --sort=-v:refname` puts `v0.1.0` before `v0.1.0-rc.1`.

It reports a change as breaking when a client written for the release could fail:

| Part | Reported |
|---|---|
| Operations | A method and path that is gone. Renaming a path parameter (`{id}` to `{name}`) is not a change |
| Request | A parameter or body property that was removed, moved between the JSON body, the query string and the headers, became required, or is new and required. A body that is now required. A type that accepts less. An enum value or one-of form that is no longer accepted |
| Response | A property that was removed or may now be absent. A type that may now hold more, `null` included. An enum value or one-of form that is no longer answered. A success status that changed or was added |
| Errors | An `error.code` (as each response's description lists it) that moved to another status, or is no longer answered |

`$ref`s are followed, and `allOf` parts are merged. Additions an existing client does not notice are not reported: new operations, optional inputs, response properties, enum values in answers, and new error statuses. A change in behaviour that leaves the document as it was is not reported either. List such a change by hand when it breaks clients, as was done for the role of a token named `fabric-administrator`.

What happens next depends on the newest tag:

- **An alpha (now).** Breaking changes are allowed, and each must be listed in [current-state](../architecture/current-state.md) under **API changes in the next release that clients must make**. That list becomes the release notes' list ([releasing](RELEASING.md#release-notes)). An unlisted change fails the job and names the operation.
- **A beta, rc or final version.** `/api/v1` is frozen, and any breaking change fails the job, with one exception. The change may ship when all of these hold:
  - the newest release marks the operation, parameter or property `deprecated: true` in its document;
  - the first release that marked it so, counting back without a gap, is at least six months older than the commit being checked;
  - that release is at least two minor versions behind the newest release;
  - the change is listed in current-state.

  With utoipa, Rust's `#[deprecated]` on the handler, the field or the parameter writes that mark. A renamed path therefore stays in the document, marked deprecated, until the window has passed. The middleware that answers the old remote-session paths does not put them in the document, so it does not meet this rule. This part is tested with throwaway repositories in `check-compat.test.mjs`. It has not yet run on a real beta.

**List a change.** In the client-changes section of current-state, name the operation by its method and path in backticks, for example `` `DELETE /api/v1/sessions/{id}` ``. Say what a client must change. The path alone, without a method, covers every method on it. Parameter names do not matter: `<id>`, `{id}` and `{name}` are the same. A change inside a shared schema can also be listed by the schema's name in the document, in backticks. Only that section counts. Keep paths you do not mean to list out of its introduction, because every path there counts as listed.

Other ways to run it:

| Command | What it does |
|---|---|
| `node scripts/api/check-compat.mjs --report` | Lists every breaking change with its verdict, and never fails |
| `node scripts/api/check-compat.mjs --markdown` | Prints the changes grouped by operation, for the release notes |
| `--base <tag>` | Compares with that release tag instead of the newest one |
| `--now <date>` | Sets the date the six months are counted to. By default it is the date of `HEAD`'s commit, so a run gives the same answer tomorrow |

### Our own callers

`check-callers.mjs` reads every `/api/v1/...` use in `scripts/`, `tests/lab`, `docs/runbooks` and `docs/guides`, and checks it against `openapi.json`. It reports each problem as `file:line`:

- a path that no operation has;
- a method the path does not take;
- a DELETE that sends a body (`-d`, `--data`, `--json`, `-F`). Clients and proxies drop such a body, and the API takes a typed confirmation as `?confirm=<name>`.

How it reads each kind of file:

| Where | What counts as a call |
|---|---|
| Shell scripts, `sh` blocks in Markdown, inline code that starts with `curl` | A command run by `curl`, or by a shell function in the same file whose body runs `curl` (`api`, `json`). The method is `-X`; without it, POST when data is sent without `-G`, else GET. `$API/...` is under `/api/v1`, unless the file sets `API` to an address without it. Comments and heredoc bodies are not commands |
| `tests/lab` | `api(...)` and `api<T>(...)` with a literal path, as GET under `/api/v1` |
| Any text | `/api/v1/...` with the method just before it (`` `GET /api/v1/jobs/{id}` ``). Without a method, any method will do. A path with `…` is an abbreviation and is skipped |

`$x`, `${x}`, `$(...)`, `<x>` and `{x}` each stand for one path segment. `GET /api/v1/openapi.json` and the terminal websocket `/api/v1/remote-sessions/connect` are served but are not in the document, and are accepted. A line that names an old path on purpose can carry `api-check: ignore` (in a `#` comment, or `<!-- api-check: ignore -->` in Markdown).

The check does not compare JSON field names with the document: a body or `jq` filter that uses a renamed field still passes.

## Previous release on the new schema

The job `previous-release` runs when Rust code changes. It checks the expand-then-contract rule for schema changes ([ADR 0025](../adr/0025-schema-changes-expand-then-contract.md), [changing the schema](SCHEMA-CHANGES.md)) with the programs administrators actually run:

1. It takes the newest release tag in the history, in the same order as the API compatibility check, and downloads that release's control plane and worker for Linux on x86_64 with `gh release download`.
2. It checks both archives against the release's `SHA256SUMS-services-x86_64` and verifies their build-provenance attestations (`gh attestation verify`). The job has `attestations: read` for this and nothing else beyond `contents: read`.
3. It migrates a fresh database with this change's `apelora-control-plane migrate`, as the database's owner, granting a least-privilege service role.
4. It runs the previous release as the service role, with `APELORA_DATABASE_MIGRATE_ON_START=0`: `token create`, both services until ready, `GET /api/v1/whoami` with the token, `POST /api/v1/instances` (mock provider) until its job has succeeded, and `SIGTERM` to both, which must exit 0.

A released migration that is gone or renumbered fails the job before anything runs. Releases up to v0.1.0-alpha.16 were made before the rule and refuse every newer schema: while one of them is the newest release and the change adds a migration, the job only checks that refusal and reports it as a notice. The script is `scripts/ci/previous-release-schema.sh`; [changing the schema](SCHEMA-CHANGES.md) says how to run it locally.

## The installation guides as written

`install-guide.yml` finds a guide that no longer matches the newest release, and a release that does not install on x86-64. The runner becomes a cluster of one Incus server with OVN, and Debian 13 in a virtual machine (2 CPUs, 4 GiB of memory) becomes the Apelora host. Three jobs run side by side:

| Job (`LAYOUT`) | What it does |
|---|---|
| `same-host` | PostgreSQL is on the Apelora host |
| `another-server` | PostgreSQL is in a Debian 13 container of its own, reached over TLS with a certificate from an authority made for the run |
| `upgrade` | Installs the newest earlier release whose tables differ from the newest one's, and deploys the first application. Then it follows [upgrade Apelora](../runbooks/upgrade-apelora.md) to the newest release, goes back with `apelora-upgrade rollback`, goes back again by [restoring the database](../runbooks/offline-update.md#7-roll-back-only-if-the-check-fails), and upgrades once more |

- `scripts/ci/guide-blocks.mjs` reads the shell blocks out of the guides, so the test types what the page says. It holds no copy of a command.
- `scripts/ci/install-guide-plan.mjs` has one step for every block of the sections it covers: run it, or skip it with the reason. `on` names the machine, and `only` a step that belongs to one of the jobs. The plan `UPGRADE` is what the job `upgrade` does while the first application runs. Only the example values (names, addresses, passwords) are replaced.
- `scripts/ci/install-guide.mjs` runs the blocks in one root shell per machine, in the order of the page. A command that fails inside a block fails the run, even when the block goes on.

**When you add, remove or reorder a shell block in one of these guides**, change its step in the plan. `npm run test:scripts` fails until every block has one.

The test installs the newest published release, not the change's own code. A guide that describes something not yet released therefore fails here until the release is out. Run it only on a machine that may be thrown away: it needs root and `APELORA_THROWAWAY=1`, and it changes the whole machine.

The `same-host` job also measures the memory of the installation and of twenty idle containers, and prints both in the run's summary ([figures](../design/capacity-lab-sizing.md#x86-64-one-server-in-ci-measured-2026-12-31)). The weekly run and a run by hand also put NGINX, Valkey and PostgreSQL [under load](../design/capacity-lab-sizing.md#modules-under-load-on-x86-64-measured-2026-12-31) (`scripts/ci/busy-modules.mjs`), about two minutes more. Any failed request fails the run.

What it does not show: DNS names and certificates from a real authority, more than one server, a server's own network cards, or how fast a real server is.

The `upgrade` job checks after every step that the right release runs, that it is connected to Incus, and that the application's two instances are still the same processes. It also compares how many changes the tables have with the number before the upgrade. A change made after the upgrade must survive `rollback` and must be gone after the restore. The run's summary has the seconds each step took. The job installs the older release with today's guide, so a release that changes the installation steps makes this job fail until the release after it is out.

## Speed rules

- Pin every third-party action to a full commit SHA with the version in a comment (`uses: owner/action@<sha> # v1.2.3`). Dependabot moves the SHA and the comment together.
- Pin the runner image (`ubuntu-24.04`), not `ubuntu-latest`, so an image change is a deliberate edit.
- Cargo: `Swatinem/rust-cache` keyed by job; only main writes the cache (`save-if`), so pull requests do not fill the 10 GB budget. `CARGO_INCREMENTAL=0` and no debug info in CI builds.
- Playwright: Chromium is cached per Playwright version (`.github/actions/playwright-browsers`); the system libraries are installed every run.
- Every job has a `timeout-minutes`. Pull request runs cancel the previous run of the same pull request; each commit on main keeps its own result.
- `npm ci --no-audit --no-fund`; the audit runs once, in the dependency job, against shipped packages only.

## Dependabot

`.github/dependabot.yml` checks GitHub Actions, npm and Cargo weekly, with a three-day cooldown on version updates (a fresh release settles before it is proposed; security updates are not delayed). Minor and patch updates are grouped per ecosystem. The hash and MAC crates (`sha1`, `sha2`, `hmac`, `digest`) form their own group because they only build together. `tokio-tungstenite` stays at the version axum uses and is moved by hand with axum.

`dependabot-auto-merge.yml` runs when CI completes. It merges a Dependabot pull request when:

- CI succeeded on the pull request's exact head commit,
- the pull request comes from Dependabot in this repository,
- it updates CI actions only (its branch starts with `dependabot/github_actions/`), and
- every action in it moves by a patch or minor version, read from Dependabot's commit metadata (`update-type: version-update:semver-…`).

It never checks out or runs the pull request's code. A major version (and anything without metadata) stays open for review. So does every Rust crate and npm package update, because those build the code that ships: a person reviews and merges each one ([ADR 0024](../adr/0024-enterprise-roadmap-decisions.md), decision 14). Dependabot proposes an update only three days after its release (`cooldown` in `.github/dependabot.yml`); security updates are not delayed. After merging it starts CI on main, because a merge made with the workflow's token starts no workflows by itself. For 0.x crates Dependabot calls `0.29 → 0.30` a minor update; the reviewer should read such an update as a breaking one.

Repository settings (enabled through the API): Dependabot alerts and Dependabot security updates.

**Branch protection is not enabled**, because maintainers push straight to main. If that changes, require the single `CI passed` check: it passes when every job passed or was skipped because its area did not change.

## Code scanning

CodeQL runs from `codeql.yml` with `.github/codeql/codeql-config.yml` (advanced setup; the repository's default setup is off, because both cannot upload results). Test code is left out by file name: `tests.rs`, `*_tests.rs`, `tests/`, `*.test.ts(x)`. Tests use fixed passwords and print values in assertion messages on purpose, which the secret-handling queries report. An inline `mod tests { … }` is scanned with its module; when one of its fixtures is reported, move it to `<module>/tests.rs` with `#[cfg(test)] mod tests;`.

A finding in shipping code is fixed in the code. The exception is a finding that describes intended behaviour; dismiss it in the Security tab with the reason, for example the `token create` command that prints the new token once, to the person who created it.

The secret-handling queries decide what is secret by **name**: a variable, parameter or field whose name contains `cert`, `secret`, `password`, `passphrase`, `api_key` or `auth_key` is treated as the secret itself, whatever it holds, and so is every message built from it. Names containing `path`, `file`, `url` or `hash` are not, and for `cert` neither is a name with `name` or `format` after it. So a value that holds a setting's name or a file's path is named for what it holds (`cert_file_var`, `cert_path`), never `cert` (alerts #61–#65 were `cert` holding `APELORA_INCUS_CLIENT_CERT`). `cargo test -p apelora-telemetry --test sensitive_logging` (part of `cargo test --workspace`) checks the files CodeQL reads for those names in log, print, panic and assertion messages, for configurations printed with `Debug`, and for credential-named text that is used like a setting name or a path; the scan on main stays the backstop for flows through calls.

**Open alerts.** `bash scripts/security/code-scanning.sh` lists the open alerts on main, most severe first, and exits 1 while a critical, high or error alert is open; when GitHub cannot be asked it says so and exits 0. `code-scanning-alerts.yml` runs it every day and after each CodeQL run on main, and keeps one tracking issue, labelled `security`, open while such alerts exist. Alerts close by themselves when the next analysis of main no longer finds them.

## Changing CI

Read `.agents/skills/ci-pipeline/SKILL.md` first. Measure before and after: `gh run view <id> --json jobs` gives each job's start and end.
