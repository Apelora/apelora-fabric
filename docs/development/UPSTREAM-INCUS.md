# Staying in sync with upstream Incus

Status: in place (Phase 02) · Related: [ADR 0001](../adr/0001-incus-first.md), `upstream.lock.yaml`, `scripts/upstream/`, skills `upstream-maintenance` and `upstream-reference`

## How Apelora is linked to Incus

```text
lxc/incus (upstream, Apache-2.0)
   │  releases: v7.x feature releases (we track the newest), v7.0.x LTS (still works)
   │
   ├── pinned in this repo ── upstream.lock.yaml  (tag + commit, verified)
   │                          scripts/upstream/*   (status, check, verify, update, checkout)
   │                          .github/workflows/upstream-check.yml (weekly PR on new release)
   │                          .github/workflows/real-incus.yml (nightly: pinned channel and daily build)
   │
   └── forked to Apelora/incus
          main          mirrors upstream main (incus-fork-sync.yml, every six hours)
          apelora/7     = pinned tag + our patches (empty today)
```

- **Runtime:** hosts install Incus as a normal package from the `stable` channel (see [ADR 0017](../adr/0017-follow-the-newest-incus-release.md)). Apelora talks to it only over its REST API.
- **Our features** (HA, evacuation, replica management, network intents, publishing) live in Apelora's Rust services, not in Incus, so upstream updates never conflict with them.
- **Patches to Incus itself** go on `apelora/7` in the fork, only when a feature cannot be built through the API. They are Apache-2.0 (they become part of Incus, not of our AGPL code) and are offered upstream.

## Everyday commands

```sh
bash scripts/upstream/status.sh          # pinned vs upstream releases, local checkout
bash scripts/upstream/verify.sh          # pinned tag still resolves to the pinned commit
bash scripts/upstream/check-tested.sh    # the pinned release is the one the lab tested (CI)
bash scripts/upstream/check-updates.sh   # is there a newer 7.x release?
bash scripts/upstream/bootstrap.sh       # optional read-only source in upstream/incus (git-ignored)
bash scripts/upstream/prepare-update.sh v7.6.0   # move the pin (for an update PR)
bash scripts/test-cluster/upgrade-incus.sh        # lab: dry run of the staged package upgrade (APPLY=1 to do it)
```

## Seeing upstream changes before a release

Two jobs watch upstream `main` between releases:

| Job | When | What it shows |
|---|---|---|
| `incus-fork-sync.yml` | Every six hours, and by hand | Fast-forwards the fork's `main` to upstream `main`. The run's summary lists the new commits, a compare link and any new API extensions (from upstream's `internal/version/api.go`) |
| `real-incus.yml`, job *upstream daily build* | Nightly, and by hand | Installs the daily build of upstream `main` (package channel `daily`) on the CI runner and runs the same one-member real Incus tests as the pinned channel. A scheduled failure opens an issue titled *Real Incus tests fail on upstream's daily build*, or comments on the open one |

When the daily-build job fails, compare it with the pinned-channel job of the same run. If only the daily build fails, an upstream change breaks Apelora: find the commit in the fork sync's summaries, then fix Apelora or report it upstream before the release reaches the stable channel. If the failing step is the package install or a download, it is a mirror or runner problem, not an upstream change: run the job again.

Upstream's own test suite also runs in the fork after each sync, because the fork carries upstream's workflow files. It tests upstream's code on GitHub's runners, not Apelora; a failure there is upstream's (or the runner's) and needs no action from us.

### Keeping the fork in step

The sync needs a token that may write to the fork. Without it the job fails every six hours and says so.

1. On GitHub, open **Settings → Developer settings → Personal access tokens → Fine-grained tokens** and choose **Generate new token**.
2. Set **Resource owner** to **Apelora** and pick an expiry. Under **Repository access**, choose **Only select repositories** and pick **Apelora/incus**.
3. Under **Repository permissions**, set **Contents** to **Read and write** and **Workflows** to **Read and write**. Upstream changes its own workflow files, and GitHub refuses to write those without the Workflows permission.
4. Generate the token and copy it.
5. On your workstation, store it as a secret of this repository. The command reads the token from standard input:

   ```sh
   gh secret set APELORA_FORK_TOKEN -R Apelora/apelora-fabric
   ```

6. Run the sync once:

   ```sh
   gh workflow run incus-fork-sync.yml -R Apelora/apelora-fabric
   gh run watch -R Apelora/apelora-fabric "$(gh run list -R Apelora/apelora-fabric --workflow incus-fork-sync.yml --limit 1 --json databaseId --jq '.[0].databaseId')"
   ```

   Good: the run succeeds and its summary says the fork was fast-forwarded, or that it was already at upstream `main`.

| What you see | Why | What to do |
|---|---|---|
| *The secret APELORA_FORK_TOKEN is not set* | No token, or it was removed | Steps 1 to 5 |
| `HTTP 401` or `Bad credentials` | The token expired or was revoked | Make a new one (steps 1 to 5); the secret is replaced |
| An error that names a file under `.github/workflows` | The token lacks the Workflows permission, and upstream changed one of its workflow files | Make a new token with step 3 |
| *main has commits that lxc/incus main does not* | Someone committed to the fork's `main` | Move those commits to a branch of their own, then reset the fork's `main` to upstream's. The job never overwrites them itself |

## When upstream releases a fix

1. The weekly workflow (or `check-updates.sh`) finds the new 7.x tag and opens a draft pull request that moves the pin, with a compare link. CI fails on it until step 4 is done: `scripts/upstream/check-tested.sh` refuses a pin that is not the tested release.
2. A human reads the release notes: security fixes, API extension changes, host minimums.
3. If `apelora/7` carries patches: rebase them onto the new tag (below) and re-run their tests.
4. Upgrade the lab (`upgrade-incus.sh`, once the package is in the channel), run the adapter contract tests, `real_incus`, `demo.sh` and `ui-e2e.sh`, and record the evidence in `tested_with` and `tested_release`.
5. Mark the pull request ready and merge it. If the release breaks Apelora, keep the old pin and record what breaks in `tested_with`. Hosts are upgraded by operators through their package manager, never by this repository.

Moving to a new major version (e.g. 8.0) is a deliberate decision with its own ADR, not an automatic update.

## Carrying a patch in the fork

```sh
bash scripts/upstream/bootstrap.sh
cd upstream/incus
git fetch --unshallow origin && git fetch apelora
git switch -c apelora/7 apelora/apelora/7
# commit the change with a human Signed-off-by (DCO), Apache-2.0, no AI credit
git push apelora apelora/7
```

On a new upstream tag: `git rebase --onto v7.<new> v7.<old> apelora/7`, resolve, test, push with lease. Keep the patch set small and send each patch upstream; a patch that upstream accepts is dropped from the branch at the next rebase.

Incus contribution rules (from its own policy): Apache-2.0 compatible code only, a human DCO sign-off on every commit, no AI tool credited, and AI agents must not run on machines holding Incus repository credentials. Agents never open upstream issues or pull requests.

## Capabilities to evaluate (from the earlier design)

Things the earlier hypervisor-based plan offered that Incus may not provide directly. Each needs verification against the pinned Incus release before any work; most should be built in Apelora's layer, not by patching Incus.

| Capability | Where it would live | Note |
|---|---|---|
| Continuous VM checkpoint replication (warm standby with near-zero data loss) | Evaluate; possibly storage-level replication plus Apelora recovery policy | No equivalent assumed in Incus; the earlier plan relied on it for VMs |
| Driver or service isolation in separate privileged-but-small domains | Not planned | Incus VMs give a strong boundary; containers rely on kernel namespaces |
| Live migration of running stateful workloads | Apelora mobility (replace-then-retire for stateless; planned stop-and-move otherwise); Incus VM live migration where supported | Ordinary LXC live migration is limited upstream |
| Very small single-purpose guests (unikernels) | Not planned | OCI application containers cover most lightweight cases |

Record outcomes in `.agents/skills/upstream-reference/SKILL.md` and, for decisions, as ADRs.
