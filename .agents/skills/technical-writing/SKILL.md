---
name: technical-writing
description: Write and review Apelora's documentation — guides, runbooks, concept pages, reference pages, ADRs and design notes — so a junior administrator can follow them without guessing, every fact matches the code, and nothing claims more than was run. Use when adding or changing anything under docs/, when a feature lands (its guide, runbook, glossary entry and current-state row), when auditing the docs for gaps, or before pushing a change the website imports.
---

# Technical writing

The pages people follow are part of the product. A step that does not work, a setting that does not exist or a result nobody saw costs an administrator an afternoon or a cluster. This skill turns [WRITING.md](../../../docs/development/WRITING.md) into a procedure an agent can run.

**Read first:** `docs/development/WRITING.md` (the standard; it wins over this skill where they differ, and AGENTS.md wins over both), the *Documentation* and *Secrets and evidence* sections of `docs/development/LESSONS-LEARNED.md`, `docs/guides/glossary.md` (the words we use), and the page you are changing from top to bottom.

**Models to copy the shape of:**

- `docs/runbooks/member-join.md`: a runbook. Who it is for, *Before you start*, numbered single-action steps with the exact Console labels and the state the reader should see, a three-column troubleshooting table, reference detail in *Details*, one *Before you rely on it* list.
- `docs/guides/installing-apelora.md`: a long guide. A *Values* table that defines every variable once, commands that set their variables first, a `Good:` line after each command, text that depends on the release ("Releases up to `v0.1.0-alpha.12` …"), and a troubleshooting table that quotes each error exactly.
- `docs/runbooks/troubleshooting.md`: a reference runbook. Each problem quotes the log line the reader will see, says why it happens and what to do.

## Rules

| Area | Rule |
|---|---|
| Reader | A junior system administrator who knows Linux and a shell, not Apelora's insides. Write so they never have to guess or leave the page to finish the task |
| Operating system | Say which one. Servers and the Apelora host: **Debian 13**. Workstations: macOS or Linux, and say where a command differs between them (`sed -i ''` on macOS, `sed -i` on Linux) |
| Original wording | Our own words only (AGENTS.md No. 9). Never copy or quote third-party documents; never name other products except dependencies we use (Incus, PostgreSQL, OVN, NGINX, systemd …). Upstream pages go in *Further reading*, never in a step |
| Legal | Never edit `LICENSE`, `COMMERCIAL-LICENSE.md`, `COMMERCIAL-AGREEMENT-DRAFT.md`, `COPYRIGHT.md`, `TRADEMARKS.md` or any other legal agreement unless the owner asks |
| Sentences | Short, one idea each. No semicolon chains, no parentheses inside parentheses. Plain word first, technical name second: "the server leaves the database voters (`database` role)" |
| Terms | Use the glossary's word and keep it for the whole page (*server* in the Console's sense, *member* when Incus is meant; *module*, never the old *appliance*). A new term gets a glossary row in the same change |
| No marketing | No "seamless", "powerful", "simply", "just", "easily", "best-in-class", "enterprise-grade". Say what it does and what it does not |
| Steps | Numbered, one action each. Exact command, or the exact on-screen label in bold (**Evacuate…**). Then what the reader should see. A choice is in the step: "If it is still Offline, go to step 6" |
| Commands | Copy-pasteable. Say where it runs (the Apelora host, a cluster member, a workstation) and as whom (root, `sudo`, the `apelora` account). Set variables first with example values (`NAME=node-4`), then use them. Secrets on standard input or from a file, never on a command line. A warning line before anything that deletes or overwrites |
| Expected result | After every command: `Good:` and the exact output or a recognisable part of it. Then what to do when it differs, or a link to the troubleshooting row |
| Failure | Every procedure has an *If something goes wrong* table: what you see (exact text), why, what to do. Quote messages from the code, not from memory |
| Reference detail | Limits, timings, environment variables, API paths, audit actions and Incus internals go in a table or a *Details* section, not in the steps |
| Facts | Each command, flag, setting, label, API path and audit action is checked against the code (see Procedure step 3). Rewording never drops a step, limit, warning or caveat |
| Generated pages | `docs/architecture/SETTINGS.md` (`npm run settings:doc`), `docs/architecture/CATALOG.md` (`npm run catalog:doc`), `packages/api-client/openapi.json` and `src/generated.ts` (`npm run api:generate`), `packages/assembly-model/schema/*.json` (`npm run schema`). Change the source and regenerate; never edit them by hand |
| Evidence | Labels: **REAL INCUS TESTED** (on the disposable test cluster, with date and cluster size), **MOCK VERIFIED** (against the mock provider), **CONTRACT VERIFIED** (against recorded Incus responses), **NOT YET VERIFIED**. The labels and dates live in `docs/architecture/current-state.md` (and in design notes, ADRs and skills). Guides and runbooks say the same thing in plain words in one closing *Before you rely on it* list |
| Dates | A published page states what is true now, in the present tense. Where behaviour depends on a version, name the version (Incus 7.7, `v0.1.0-alpha.14`), not the day it was found. Dates and evidence labels live in `current-state.md` (and the evidence column of `AVAILABILITY-AND-RECOVERY.md`); ADRs and design notes keep their `Status · Date` lines. `LESSONS-LEARNED.md` is a dated log for contributors and agents and is not published on the website |
| Never round up | Claim only what was run. "Tested against a simulated cluster" is not "works". A unit test is not a real Incus run. A command you did not run is written as such ("not tried") |
| Versions | Text that depends on the release names it: "from `v0.1.0-alpha.14`", "releases up to `v0.1.0-alpha.12` have no …", "releases after `v0.1.0-alpha.13`". Keep the older-release branch while people can still run that release. Example tags (`TAG=`) name the newest release |
| Counts | Do not write counts the code can change (rules, classes, operations) unless a test reads them (`packages/module-catalog/src/stated-counts.test.ts`) |
| Links | Relative links between pages; every link and anchor resolves. Link a setting by its own anchor (`SETTINGS.md#apelora_job_retention_days`); for a name with `<…>`, link its group heading. Keep headings other pages link to; if you must rename one, update every link, including the website's `content/docs.json` |
| Keep in step | A feature change updates, in the same push: the guide or runbook a user follows, the glossary for new words, `current-state.md` (its row and *Evidence behind the guides*), `docs/README.md` or `docs/runbooks/README.md` for a new page, and the website import (below) |

## Page types

| Type | Where | For whom, and what it holds | Shape |
|---|---|---|---|
| Guide | `docs/guides/` | Someone setting something up or doing a task once: install, sign in, deploy | Purpose, *Before you start*, numbered sections and steps with `Good:` lines, *If something goes wrong*, *Before you rely on it*, *Further reading* |
| Runbook | `docs/runbooks/` | An administrator in a situation, often under pressure: a server fails, a job loops | WRITING.md's *Page shape*: the situation, what still works, steps, troubleshooting table, *Details*, *Before you rely on it* |
| Concept | `docs/architecture/` (imported as *Concepts*) | Someone deciding or learning how Apelora works: architecture, storage, access, monitoring | Plain explanation with diagrams and tables, links to the guides for doing it. No procedures |
| Reference | `SETTINGS.md`, `CATALOG.md`, `MODULE-PORTS.md`, the glossary, the API reference | Someone looking one thing up | Generated where possible; one entry per item, each with its own anchor |
| ADR | `docs/adr/NNNN-<slug>.md` | Maintainers: why a choice was made | Title, `Status: … · Date: …`, Context, Decision, Consequences, Alternatives. Never rewritten after acceptance; amend with a dated section or supersede with a new ADR |
| Design note | `docs/design/` | Maintainers and reviewers: how a feature works and its evidence | `Status: … · Date: … · Related: …`, problem and scope, design, failure handling, evidence and open points, with evidence labels |
| Current state | `docs/architecture/current-state.md` | Everyone: what is built, how it was tested, known limits | One row per area with its evidence label and date; *Evidence behind the guides* per page |

## Procedure

1. **Find the reader's page.** For a feature, list where a user would look: the guide or runbook for the task, the Console tour (`docs/guides/fabric-console.md`), the glossary, the troubleshooting table, the settings reference. `grep -rn '<setting or label>' docs/guides docs/runbooks docs/architecture` shows what exists. Prefer extending an existing page to adding one; add a page only for a task no page covers.
2. **Write to the standard.** Use the page shape of its type. Start from the nearest model page.
3. **Check every fact against the code.**
   - Commands and flags: the script or the program's argument parser (`services/control-plane/src/main.rs`, `scripts/**`). Run `--help` or the dry run where you can.
   - Settings: `docs/architecture/SETTINGS.md` (generated from `services/control-plane/src/api/settings.rs`); defaults and allowed values come from there.
   - Labels on screen: `grep -rn '<label>' apps/fabric-console/src apps/studio/src`, spelt exactly.
   - API paths, fields and error codes: `packages/api-client/openapi.json`.
   - Log lines and error messages: `grep -rn '<message>' services crates`.
   - Timings and limits: the constant in the code (for example `DRAIN`, `LEADER_LEASE_SECS`), not another page.
   If a fact was wrong, fix it and say so in the commit message.
4. **State the evidence.** Read the feature's row in `current-state.md`. Write *Before you rely on it* from it in plain words. If you ran something new, add it there with its label and date.
5. **Keep the other pages in step.** Update the glossary, the indexes (`docs/README.md`, `docs/runbooks/README.md`), `current-state.md`'s *Evidence behind the guides*, and contradicting statements elsewhere (`grep` the old wording).
6. **Run the checks** in the checklist below.
7. **Commit** as the user, with a subject that says what changed for the reader. No AI attribution.
8. **Update the website** right after the push (memory rule): in the website repository, `git pull`, `node scripts/import-docs.mjs <clean checkout of origin/main>`, `node build.mjs`, `npm test`, `REPO=<checkout> node scripts/check.mjs`. A new page needs an entry in its `content/docs.json` (`imports`, and a summary). If the import refuses because API examples are stale, record them (`uv run scripts/verify-api-examples.py <checkout> --record`, with PostgreSQL from `infra/dev/compose.yaml` and the control plane built with `--features dev-worker`). Before you commit, read every page the import changed against WRITING.md: a passing `check.mjs` proves links, not writing. After recording API examples, search them for workstation paths (`/var/folders`, `/Users/`) and key material. Commit only what the import changed, `git pull --rebase`, push.

## Checklist before pushing

- [ ] The page opens with who it is for and what they can do after it; *Before you start* lists role, access and tools.
- [ ] Every step is one action, with a command or a bold label, and what the reader should see.
- [ ] Every command says where it runs and as whom, sets its variables first, and has a `Good:` line.
- [ ] Every procedure says what to do when it fails, with the exact message.
- [ ] Every command, flag, setting, label, API path and message was found in the code. Generated pages were regenerated, not edited.
- [ ] Release-dependent text names the release; example tags are the newest release.
- [ ] *Before you rely on it* claims no more than `current-state.md` records.
- [ ] No marketing words; no third-party text; no product names beyond the dependencies we use.
- [ ] New terms are in the glossary; new pages are in the indexes and the website's `content/docs.json`.
- [ ] No dates in the page's prose (outside current-state, ADRs, design notes and the availability table's evidence column); facts in the present tense.
- [ ] Links resolve, anchors included (`node scripts/check.mjs` in the website repository checks the imported pages; for the rest, check by hand or with a script).
- [ ] `npm test` passes (some tests read the docs, for example stated counts). `bash -n` passes on any edited script; shell blocks on a guide pass `bash -n` (the website's check runs them).

## Acceptance

- A junior administrator on Debian 13 can follow the page top to bottom in a new shell without asking anyone.
- Every fact on the page matches the code at the commit that changes it.
- The evidence on the page matches `current-state.md`, and nothing is claimed that was not run.
- The website shows the change after the same push.
