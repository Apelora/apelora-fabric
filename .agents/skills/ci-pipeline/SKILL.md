---
name: ci-pipeline
description: Change Apelora's GitHub Actions CI — the fast gate (ci.yml), the nightly full browser suite (e2e-full.yml), the real Incus run on the runner (real-incus.yml), CodeQL, Dependabot and its auto-merge — while keeping it fast, pinned and secret-free. Use when editing anything under .github/, scripts/ci/, the @smoke tags, or when CI is slow, flaky or failing.
---

# CI pipeline

**Read first:** `docs/development/CI.md` (tiers, smoke set, Dependabot, code scanning). Releases: `release-management` and `docs/development/RELEASING.md`.

## Rules

| Area | Rule |
|---|---|
| Tiers | Every change: `ci.yml`, only the areas changed since the newest commit on main that passed (`scripts/ci/changed-areas.sh`, `last-passed-commit.sh`). The whole Playwright suite runs in `e2e-full.yml` (nightly, by hand, `full-e2e` label), never on every push |
| Smoke | `{ tag: "@smoke" }` on one or two tests per area (main page, main job). New area → one smoke test. Keep it near 30 tests |
| Actions | Full commit SHA + `# vX.Y.Z` comment; resolve with `gh api repos/<owner>/<action>/commits/<tag> --jq .sha`. Runner `ubuntu-24.04` (or `-arm`), never `-latest` |
| Jobs | `timeout-minutes` on every job; least `permissions` (workflow default `contents: read`, widen per job); add new jobs to `ci-ok.needs` |
| Caches | `Swatinem/rust-cache` with `save-if: main`; Playwright browsers through `.github/actions/playwright-browsers`; `setup-node` `cache: npm` |
| Secrets | None in CI; no `pull_request_target`. Nothing outside the runner is touched. The only Incus is the one that `real-incus.yml` and `install-guide.yml` each install on their own throwaway runner, with identities generated there that never leave it; never give CI credentials for the lab or any other Incus. A `workflow_run` job with write permissions never checks out pull request code |
| Dependabot | Groups: per ecosystem minor/patch; crates that only build together in their own group (`rustcrypto`); a pin that follows another crate goes under `ignore` with the reason. Auto-merge only patch/minor updates of CI actions after CI passed on the exact head commit; crate and npm updates build shipping code and wait for a person (ADR 0024, decision 14) |
| API compatibility | `api-compatibility` (every change, no `npm ci`): `npm run test:scripts`, `scripts/api/check-compat.mjs` (breaking changes in `openapi.json` since the newest release tag; while that is an alpha each must be named by operation in current-state's *API changes in the next release that clients must make*, from the first beta only a long-enough deprecation may break, ADR 0024 decision 7) and `scripts/api/check-callers.mjs` (every `/api/v1` call in scripts, tests/lab, runbooks and guides exists; no DELETE with a body). The scripts use Node's standard library only; their tests are `node:test` (`scripts/api/*.test.mjs`), written first for each new rule. It needs `fetch-depth: 0` for the tags |
| Previous release | `previous-release` (Rust changes; `contents: read` + `attestations: read`; `GH_TOKEN: ${{ github.token }}`): `scripts/ci/previous-release-schema.sh` downloads the newest release's control plane and worker (checksums, `gh attestation verify`), migrates a fresh database with this checkout's `migrate`, and runs that release on it as the service role (token, readiness, whoami, a mock job, clean SIGTERM). ADR 0025; a release before the rule (≤ alpha.16) is only checked to refuse a newer schema, reported as a notice. Needs `fetch-depth: 0` |
| Install guide | `install-guide.yml` runs the shell blocks of the install, project and OVN guides as written, with the newest published release, on x86-64 (`scripts/ci/install-guide.mjs`). A changed block in one of those guides needs its step in `scripts/ci/install-guide-plan.mjs` (`npm run test:scripts` checks). Never copy a command from a guide into the test |
| CodeQL | Advanced setup only (`codeql.yml`); test code is excluded by file name (`codeql-config.yml`). Fix shipping-code findings in code; dismiss only intended behaviour, with the reason. `code-scanning-alerts.yml` (daily and after CodeQL on main) keeps one `security` issue open while a critical/high/error alert is open, using `scripts/security/code-scanning.sh` |

## Procedure

1. Note the current job times: `gh run list --workflow ci.yml --limit 5`, then `gh run view <id> --json jobs --jq '.jobs[]|"\(.name) \(.startedAt) \(.completedAt)"'`.
2. Make the change. A new area or path: extend `changed-areas.sh` and check it with `printf 'path\n' | bash scripts/ci/changed-areas.sh -`.
3. Locally: `npx playwright test --grep @smoke`; for sharding, `npx playwright test --list --fully-parallel --shard=1/4`.
4. Push, then watch: `gh run watch` or `gh run view --log-failed`. Compare the job times with step 1 and record the result in `docs/development/CI.md` when it changes the table.

## Acceptance

- Every `uses:` is SHA-pinned; no `ubuntu-latest`; every job has a timeout.
- actionlint passes (it runs in `ci.yml`; before pushing a workflow run the same pinned image locally, a newer installed version accepts more), and a new job shows up in `gh pr checks` — an invalid file is refused without any job reporting red.
- A documentation-only change runs only the dependency and API compatibility jobs; a workflow change runs everything.
- `npm run test:scripts`, `node scripts/api/check-compat.mjs` and `node scripts/api/check-callers.mjs` pass locally before a push that touches the API, current-state's client-changes list, or a script or guide that calls the API.
- `CI passed` is green, and the nightly full suite passes on main.
