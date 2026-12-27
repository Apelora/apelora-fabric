# Automating with the API

This page is for people who script Apelora: deploy from CI, read state, export the audit log. You need a running control plane, a token, and `curl` and `jq` (or Node.js for the TypeScript client).

Everything the Studio and the Fabric Console do goes through the same HTTP API, so a script can do it too. This page first sets up your shell. It then walks through a complete deployment with `curl`, the same flow with the TypeScript client, and a few recipes. The [reference](#reference) at the end lists the conventions every operation follows. Every operation, with its fields and error codes, is in the OpenAPI document ([base address and versions](#base-address-and-versions)).

## Set up your shell

Do this once in each shell you use. The token is read without showing it on screen.

**Set the API's address and your token:**

```sh
export APELORA_URL=https://apelora.example.internal   # your API origin
read -r -s -p "API token: " APELORA_TOKEN && export APELORA_TOKEN
```

**Define two small helpers.** Every example on this page uses them:

```sh
api() {
  local path=$1; shift
  curl --fail-with-body -sS "$APELORA_URL$path" -H "Authorization: Bearer $APELORA_TOKEN" "$@"
}
json() { api "$@" -H "Content-Type: application/json"; }
```

`--fail-with-body` needs curl 7.76 or later. It makes curl exit with an error on an error status, and still print the error body.

**Check the token:**

```sh
api /api/v1/whoami | jq '{name, kind, role}'
```

Expected: your name and the kind of credential. The full answer also lists every permission in force.

Which token to use for a script: a **service identity's** token. See [a least-privilege identity for CI](#a-least-privilege-identity-for-ci), and the [token kinds](#tokens) in the reference.

## Following the work: jobs and operations

A request that changes something does not do the work itself. It queues the work for the deployment worker, and the answer says how to follow it:

| You started | The answer holds | Follow it with |
|---|---|---|
| A deployment | `jobs[].jobId` (one per instance), `networkJob`, and `operation` when replicas are replaced one at a time | `GET /api/v1/jobs/{id}`; the operation as below |
| Start, shut down, stop, restart, migrate | `operation.id` | `GET /api/v1/applications/{name}/operations/{id}` |
| Anything on one instance, a job retry, a volume backup or restore | `jobId` | `GET /api/v1/jobs/{id}` |

- The final states are `succeeded`, `failed` and `cancelled`.
- Until then, a job is `pending` or `running`.
- The worker retries a failing job with backoff, so a job can stay `pending` for a while. `attempts` and `lastError` say what happened so far.
- An operation also reports `stepsDone`, `stepsTotal` and its `phases`.

Define two shell functions that wait, with a timeout. The deployment below uses them:

```sh
wait_job() {   # wait_job <job id> [seconds]
  local id=$1 deadline=$((SECONDS + ${2:-600})) status
  while :; do
    status=$(api "/api/v1/jobs/$id" | jq -r '.status')
    case $status in
      succeeded) return 0 ;;
      failed|cancelled) api "/api/v1/jobs/$id" | jq '{kind, status, lastError}' >&2; return 1 ;;
    esac
    if (( SECONDS > deadline )); then echo "job $id still $status" >&2; return 2; fi
    sleep 2
  done
}

wait_operation() {   # wait_operation <application> <operation id> [seconds]
  local app=$1 id=$2 deadline=$((SECONDS + ${3:-900})) state
  while :; do
    state=$(api "/api/v1/applications/$app/operations/$id" | jq -r '.state')
    case $state in
      succeeded) return 0 ;;
      failed|cancelled) api "/api/v1/applications/$app/operations/$id" | jq '{kind, state, error}' >&2; return 1 ;;
    esac
    if (( SECONDS > deadline )); then echo "operation $id still $state" >&2; return 2; fi
    sleep 2
  done
}
```

A timeout stops your script from waiting. It does not stop the job.

**Retrying and cancelling a job:**

- **Retry** a failed job with `POST /api/v1/jobs/{id}/retry`. It queues a new job linked to the old one (`retryOf`). The failed job is kept as it was. The retry is refused when the job:
  - did not fail (`not_failed`);
  - was retried already (`already_retried`);
  - was overtaken by a newer job for the same target (`superseded`);
  - is an application operation (`not_retryable`). Start the operation again instead.
- **Cancel** with `POST /api/v1/jobs/{id}/cancel`. A waiting job ends at once. A running one stops at its next safe point, never in the middle of an Incus change. A finished job answers `409 job_finished`.
- `GET /api/v1/jobs/{id}/detail` adds every attempt, the Incus operations behind it and linked jobs. The Console shows the same under **Operations** ([troubleshooting](../runbooks/troubleshooting.md)).

## Retrying a request safely

A request can time out after the server received it. To repeat it without doing the work twice, send an `Idempotency-Key` header.

1. Make one key per change, for example with `uuidgen`.
2. Send it with the request.
3. If you retry that change after a timeout or a lost connection, send the same key and the same body.

What a repeat answers:

- A repeat never queues the work twice.
- Depending on where the first request got to, it answers the first result (`"created": false`).
- Or it answers a `409` that describes the state the first request produced. For example `operation_in_progress` while an operation runs, or `already_stopped` once a stop is done.
- Treat both as "the first request was received".

Which requests take a key, and the other rules, are in [idempotency keys](#idempotency-keys) in the reference.

## A complete deployment with curl

This walks one NGINX module from nothing to running, then stops, starts and removes it. How the same steps look in the Studio: [deploying and updating applications](deploying-applications.md).

The token must be allowed to create, design, deploy and operate applications in the project. For example: the *Application Designer* and *Application Operator* roles there, or a `fabric-admin` token.

### 1. Find the environment

An application lives in an environment of a project. Each environment deploys into its own Incus project. List the environments of the project `default`:

```sh
PROJECT_ID=$(api /api/v1/identity/projects | jq -r '.items[] | select(.slug == "default") | .id')
api "/api/v1/identity/projects/$PROJECT_ID/environments" | jq '.items[] | {id, slug, kind, incusProject}'
```

Expected: one entry per environment. Pick one, and keep its `id` and `incusProject`:

```sh
ENV_ID="<environment id>"
INCUS_PROJECT="<its incusProject>"
```

### 2. Create the application with its design

The design is the document the Studio imports and exports. The easiest way to get one is to draw it in the Studio and choose **Export JSON**. It is in the canvas header, and in an application's menu on the Applications list. Save it as `design.json`. Then create the application:

```sh
APP=hello
json /api/v1/applications -X POST -d "$(jq -n --arg name "$APP" --arg env "$ENV_ID" --slurpfile doc design.json \
  '{name: $name, environmentId: $env, description: "Created from a script", icon: "nginx", document: $doc[0]}')" \
  | jq '{name, design}'
```

Expected: `201`, with `design.status` `validated` and `draftVersion: 1`.

The name is fixed for the life of the application, because its instances are named after it. It uses lowercase letters, digits and hyphens, at most 40 characters.

### 3. Save a changed draft

Every save names the draft version it started from. If someone saved in between, nothing is overwritten. Save the changed `design.json`:

```sh
BASE=$(api "/api/v1/applications/$APP/draft" | jq '.version')
json "/api/v1/applications/$APP/draft" -X PUT \
  -d "$(jq -n --slurpfile doc design.json --argjson base "$BASE" '{document: $doc[0], baseVersion: $base}')" \
  | jq '{version, validationErrors}'
```

Expected: the new draft `version`. If someone saved in between, you get `409 draft_conflict` with `currentVersion`. Read the draft again, apply your change to it, and save with that version.

### 4. Publish a version

Only published versions can be deployed. Publishing freezes the current draft:

```sh
VERSION=$(json "/api/v1/applications/$APP/versions" -X POST -d '{"label": "first release"}' | jq '.revision')
```

Expected: `$VERSION` holds the new version's number.

- A draft with structural problems answers `422 draft_invalid`, with the problems.
- Publishing the same draft twice answers `409 already_published`.

### 5. Describe what to run

The deploy request lists the modules to run. The Studio computes this list from the design: the class's image, resources, replicas and settings. [The TypeScript version below](#the-same-deployment-from-typescript) computes it the same way from a design file. Written by hand for one NGINX module, `modules.json` looks like this:

```json
{
  "project": "<incus project>",
  "modules": [
    {
      "module": "nginx-01",
      "replicas": 1,
      "availability": "stateless",
      "internet": "none",
      "guestOs": "linux",
      "spec": {
        "project": "<incus project>",
        "name": "nginx-01",
        "kind": "container",
        "source": {
          "protocol": "oci",
          "server": "https://docker.io",
          "alias": "library/nginx@sha256:eb1c896deef834f4e056829fd6dadac8305501f16cc71ba65fb252c8d0aa168e"
        },
        "architectures": ["x86_64", "aarch64"],
        "start": true,
        "config": {
          "limits.cpu": "1",
          "limits.memory": "512MiB",
          "environment.SETUP_SERVER_NAME": "_"
        }
      }
    }
  ],
  "connections": [],
  "published": []
}
```

- `module` is the module's id in the design.
- The image is the one the module catalog pins for NGINX. The release you run lists its images in `packages/module-catalog/catalog-images.json`.
- `connections` turns the design's cables into allowed traffic.
- `published` makes ports reachable from outside.
- `connections` and `published` both need an installation that enforces connections.

#### A module that needs a secret

A module such as PostgreSQL reads its password from a file. Set the secret in the application first. Its value never appears in a request that deploys. Either let Apelora make a value that nobody sees:

```sh
json "/api/v1/applications/$APP/secrets/db-password/generate" -X POST -d '{"replace": false}' | jq '{name, version}'
```

Or send your own from a file, so that it does not appear in the list of processes:

```sh
jq -Rs '{value: rtrimstr("\n")}' password.txt \
  | json "/api/v1/applications/$APP/secrets/db-password" -X PUT -d @- | jq '{name, version}'
```

Expected: the name and `"version": 1`. No request returns the value. `409 secret_exists` means that the secret is set: send `{"replace": true}` to generate a new value.

Then name the secret in the module's `spec`, with the file and the user inside the container who may read it, and tell the program where the file is:

```json
{
  "secrets": [{ "secret": "db-password", "file": "postgres-password", "uid": 999, "gid": 999 }],
  "config": { "environment.POSTGRES_PASSWORD_FILE": "/etc/apelora/secrets/postgres-password" }
}
```

A plan or deployment that names a secret without a value answers `409 secret_not_set`.

### 6. Read the plan

Ask what deploying would change. Nothing changes yet:

```sh
jq --arg p "$INCUS_PROJECT" '.project = $p | .modules[].spec.project = $p' modules.json > request.json
json "/api/v1/applications/$APP/plan" -X POST -d @request.json \
  | jq '{items: [.items[] | {module, instance, action, reason}], warnings}'
```

Expected: one item, `action: "create"`, instance `hello-nginx-01`. A warning says that `nginx-01` runs as one instance.

Each item's `action` is one of `create`, `keep`, `resize`, `replace`, `rebuild`, `remove` or `conflict`. A `conflict` blocks the deployment, for example an instance of that name that Apelora did not create.

### 7. Deploy the version

```sh
KEY=$(uuidgen)
jq --argjson version "$VERSION" '.version = $version | .document = {}' request.json > deploy.json
json "/api/v1/applications/$APP/deployments" -X POST -H "Idempotency-Key: $KEY" -d @deploy.json > deployed.json
jq '{revision, jobs: [.jobs[] | {instance, action, jobId}], operation, networkJob}' deployed.json
```

Expected: `202`, with one `create` job. Keep `$KEY` while you might retry.

With `version` set, the stored document of that version is deployed. The request's `document` field must still be present and is ignored, hence `{}`.

Other answers you may meet:

| Answer | Meaning | What to do |
|---|---|---|
| `409 plan_conflict` | The plan has a conflict. Nothing was deployed | Fix the conflict (step 6) |
| `409 confirmation_required` | The plan rebuilds a single-instance or stateful module, which stops meanwhile | Send `"confirmDisruption": true` once you accept that |
| `409 quota_exceeded` | The deployment would go over a quota | Ask for a larger quota, or deploy less |
| `409 operation_in_progress` | A rolling update is still running | Wait for it, then repeat |
| `403 project_not_allowed` | The Incus project is not one Apelora may change | Add it to `APELORA_DEPLOY_PROJECTS` on the control plane |
| `409 sector_mismatch` | The request names another sector than the one the application was first deployed in | Leave `sector` out, or name its sector. Moving between sectors is not built yet |

To run the application in another Incus cluster registered as a sector, add `"sector": "<name>"` to the plan and deploy requests. `GET /api/v1/applications/{name}/sectors?project=<incus project>` lists the sectors that admit the project. The first deployment fixes the choice.

### 8. Wait for the jobs, then read the status

```sh
for id in $(jq -r '.jobs[].jobId' deployed.json); do wait_job "$id" && echo "$id succeeded"; done
api "/api/v1/applications/$APP" | jq '.application.deployment | {status, replicas}'
api "/api/v1/applications/$APP/status" | jq '.items[] | {module, instance, status, location}'
```

Expected: `status` is `running`, with one replica desired, running and healthy. The instance is `Running` on a server.

### 9. Stop and start it

```sh
operate() {   # operate <application> <action>: prints the operation id
  json "/api/v1/applications/$1/operations" -X POST -H "Idempotency-Key: $(uuidgen)" \
    -d "$(jq -n --arg action "$2" '{action: $action}')" | jq -r '.operation.id'
}
OP=$(operate "$APP" stop) && wait_operation "$APP" "$OP" && echo stopped
OP=$(operate "$APP" start) && wait_operation "$APP" "$OP" && echo started
```

Expected: `stopped`, then `started`. The actions:

| Action | What it does |
|---|---|
| `start` | Starts every instance |
| `shutdown` | Asks each guest to shut down, and gives it time |
| `stop` | Powers every instance off at once |
| `restart` | Stops and starts again |
| `migrate` | Moves every instance to one server, given as `"target": "<server>"`. Preview it first with `GET /api/v1/applications/{name}/migration?target=<server>` |

- An application with single-instance or stateful modules needs `"confirmDisruption": true` to stop or restart.
- `GET /api/v1/applications/{name}` lists, under `application.actions`, which actions you may take now, and why not.
- A refused action answers `409` with a code such as `already_running`, `not_deployed` or `operation_in_progress`.

### 10. Remove it

Deploying a design with no modules, with `removeMissing`, deletes the application's instances. Volumes are kept until you delete them ([volumes](../runbooks/volumes.md)). `empty.json` is the design with its modules removed; an export of an empty canvas will do.

```sh
jq --slurpfile doc empty.json '.modules = [] | del(.version) | .document = $doc[0] | .removeMissing = true' request.json > remove.json
json "/api/v1/applications/$APP/deployments" -X POST -H "Idempotency-Key: $(uuidgen)" -d @remove.json > removed.json
for id in $(jq -r '.jobs[].jobId' removed.json); do wait_job "$id"; done
api "/api/v1/applications/$APP/archive" -X POST -o /dev/null -w '%{http_code}\n'
```

Expected: one `remove` job that succeeds, then `204`.

An archived application leaves the default list. `GET /api/v1/applications?includeArchived=true` shows it. `POST …/restore` brings it back.

## The same deployment from TypeScript

The screens use the typed client in `packages/api-client`. It is generated from the OpenAPI document. It is not published as a separate package: use it from a checkout of the repository at the tag you run, after `npm ci`.

| Part | What it does |
|---|---|
| `createClient({ baseUrl, token })` | Returns `request(operation, { params, query, body, idempotencyKey, approvalId })`, and `get(operation)` for operations without parameters. Operation names are the OpenAPI operation ids (`deploy_application`, `jobs`, …). Parameters and bodies are type-checked |
| `followJob(client, id, onUpdate, { timeoutMs })` | Polls a job until a final state. At the timeout it stops watching, not the work |
| `followOperation(client, application, id, onUpdate, { timeoutMs })` | The same for an application operation |
| `newIdempotencyKey()` | Makes an idempotency key |
| `approvalId` | Sent as the `Apelora-Approval` header |
| `ApiRequestError` | What errors are thrown as, with `status`, `code` and `message`. A network failure has status `0` and code `network_error` |

A short example: list failed jobs, then restart an application and follow it.

```ts
import { ApiRequestError, createClient, followOperation, newIdempotencyKey } from "@apelora/api-client";

const client = createClient({ baseUrl: process.env.APELORA_URL, token: () => process.env.APELORA_TOKEN ?? null });

const me = await client.get("whoami");
const failed = await client.request("jobs", { query: { status: "failed", limit: 20 } });

try {
  const { operation } = await client.request("operate_application", {
    params: { name: "shop" },
    body: { action: "restart", confirmDisruption: true },
    idempotencyKey: newIdempotencyKey(),
  });
  const done = await followOperation(client, "shop", operation.id, (op) => console.log(op.state, `${op.stepsDone}/${op.stepsTotal}`));
  if (done.state !== "succeeded") process.exitCode = 1;
} catch (e) {
  if (e instanceof ApiRequestError) console.error(e.status, e.code, e.message);
  else throw e;
}
```

The script below publishes a design file as the next version of an existing application, and deploys it. It computes the modules, connections and published ports with the same functions the Studio's Deploy dialog uses: `deploymentModules`, `compileNetwork` and `publishedPorts` from `packages/assembly-model`, with the module catalog.

1. Save it in the repository checkout as `deploy-design.mts`.
2. Run it with `npx tsx deploy-design.mts <application> <design.json>`.
3. Expected: the plan's lines, then `version <n> deployed as revision <m>`. It exits with an error when the plan has a conflict or a job fails.

```ts
import { readFileSync } from "node:fs";
import { createClient, followJob, followOperation, newIdempotencyKey, ApiRequestError } from "@apelora/api-client";
import { compileNetwork, deploymentModules, parseAssembly, publishedPorts, type ApplicationAssembly } from "@apelora/assembly-model";
import { lookupClass } from "@apelora/module-catalog/src/classes";

const [name, file] = process.argv.slice(2);
const client = createClient({ baseUrl: process.env.APELORA_URL, token: () => process.env.APELORA_TOKEN ?? null });

// 1. Read the design the way the Studio's Import does: refused unless it is a valid design.
const parsed = parseAssembly(readFileSync(file, "utf8"));
if (!parsed.ok) throw new Error(`${file}: ${parsed.errors.join("; ")}`);

// 2. Save it as the draft, starting from the draft that is there now, and publish it.
const draft = await client.request("application_draft", { params: { name } }).catch((e) => {
  if (e instanceof ApiRequestError && e.status === 404) return null;
  throw e;
});
await client.request("save_application_draft", { params: { name }, body: { document: parsed.assembly, baseVersion: draft?.version ?? null } });
const { revision: version } = await client.request("publish_application", { params: { name }, body: { label: process.env.CI_COMMIT ?? null } });

// 3. The modules to run, the connections and the published ports, as the Studio computes them.
const app = await client.request("application", { params: { name } });
const project = app.application.environment?.incusProject;
if (!project) throw new Error(`${name} has no Incus project yet`);
const { document } = await client.request("application_version", { params: { name, revision: String(version) } });
const design = document as ApplicationAssembly;
const { deployable, designOnly } = deploymentModules(design, lookupClass, project);
for (const m of designOnly) console.log(`design only: ${m.module} (${m.reason})`);
const deployed = new Set(deployable.map((d) => d.module));
const network = compileNetwork(design, name, lookupClass);
const gateways = new Set(design.spec.modules.filter((m) => m.classRef.name === "gateway").map((m) => m.id));
const body = {
  project,
  document: {},
  version,
  modules: deployable.map((d) => ({ module: d.module, spec: d.spec, replicas: d.replicas, availability: d.availability, internet: d.internet, guestOs: d.guestOs, readiness: d.readiness, ...(d.dnsResolver ? { dnsResolver: true } : {}) })),
  connections: network.intents.filter((i) => deployed.has(i.from) && deployed.has(i.to)).map((i) => ({ from: i.from, to: i.to, transport: i.transport, port: i.number })),
  published: publishedPorts(network, gateways, deployed),
};

// 4. Read the plan; stop on a conflict, as the Studio does.
const plan = await client.request("plan_application", { params: { name }, body });
for (const item of plan.items) console.log(`${item.action.padEnd(8)} ${item.instance}  ${item.reason}`);
for (const w of plan.warnings) console.log(`warning: ${w}`);
if (plan.items.some((i) => i.action === "conflict")) throw new Error("the plan has conflicts; nothing was deployed");

// 5. Deploy that version and follow every job, and the rolling update if there is one.
const res = await client.request("deploy_application", { params: { name }, body, idempotencyKey: newIdempotencyKey() });
const jobs = await Promise.all(res.jobs.map((j) => followJob(client, j.jobId, () => {}, { timeoutMs: 10 * 60_000 })));
const update = res.operation ? await followOperation(client, name, res.operation, () => {}) : null;
const failed = jobs.filter((j) => j.status !== "succeeded");
for (const j of failed) console.error(`${j.kind} ${j.status}: ${j.lastError ?? "still running"}`);
if (failed.length || (update && update.state !== "succeeded")) process.exit(1);
console.log(`version ${version} deployed as revision ${res.revision}`);
```

What to know about the script:

- Every run publishes a new version, even when the design did not change. Deploying it then keeps what already runs (`keep`).
- A deploy-time setting is a value the Studio's Deploy dialog asks for. The script takes the value in the design, or the class's default. Set it in the design before you export.
- A module whose class has no runtime yet is reported as *design only* and skipped, as in the Studio.

To use the API from another language, generate a client from the OpenAPI document.

## Recipes

### Deploy from CI

1. Create a service identity for the pipeline (next recipe). Store its token in the CI system's secret store, never in the repository.
2. Keep the design in the repository, as the file the Studio exports. Review changes to it like code.
3. On a merge, run `deploy-design.mts` with `APELORA_URL` and `APELORA_TOKEN` set. Set `CI_COMMIT` to the commit: it becomes the version's label. Expected: the script exits with an error when the plan has a conflict or a job fails.
4. Look at the result in the Studio's Applications list, or with `GET /api/v1/applications/{name}`.

A version that changes a stateless module's image, settings or storage is rolled out one replica at a time. The deploy answer then carries an `operation` (kind `update`), which the script follows. Nothing else can be deployed to that application until it ends ([deploying and updating applications](deploying-applications.md)).

### A least-privilege identity for CI

Run this as someone who may manage service identities and assign roles in the project. It creates the identity, then gives it two roles on the project:

```sh
CREATED=$(json /api/v1/identity/service-identities -X POST \
  -d '{"name": "ci-deployer", "kind": "automation", "expiresInDays": 90}')
SERVICE_ID=$(jq -r '.identity.id' <<<"$CREATED")
CI_TOKEN=$(jq -r '.token' <<<"$CREATED")   # shown only now: put it in your CI secret store

for role in application-designer application-operator; do
  json /api/v1/identity/assignments -X POST -d "$(jq -n --arg svc "$SERVICE_ID" --arg project "$PROJECT_ID" --arg role "$role" \
    '{principal: {type: "service", id: $svc}, role: {type: "builtin", key: $role}, scope: {type: "project", id: $project}, reason: "CI deploys this project"}')" \
    | jq -c '{roleName, scope}'
done
```

Expected: one line per role, with the project as its scope.

- The identity can now create, design, publish, deploy and operate the project's applications, and nothing else. Reading the cluster's servers, for example, answers `403`.
- To deploy to one application only, give the roles at `{"type": "application", "id": "<application id>"}` instead. The API does not list application ids yet. The application's audit events carry its id as `scope.application`.
- `POST /api/v1/identity/assignments/preview`, with the same body, shows what an assignment would grant before you save it.
- When the pipeline is retired, call `POST /api/v1/identity/service-identities/{id}/disable`. Its token is refused at once (`401`).

### Read the state of everything

```sh
api /api/v1/applications | jq '.items[] | {name, status: .deployment.status, version: .design.publishedVersion}'
api /api/v1/jobs -G --data-urlencode status=failed --data-urlencode limit=20 | jq '.items[] | {id, kind, lastError}'
api /api/v1/health/components | jq '{overall, incus: .incus.state, workers: .workers.state, jobQueue: .jobQueue.state}'
api /api/v1/capacity | jq '{totals, connectedArchitecture, architectures: [.architectures[] | {architecture, servers, free: .totals.memoryFreeBytes}], servers: [.servers[] | {label, architecture, acceptsModules, cpuThreads}]}'
api /api/v1/alerts | jq '{counts, firing: [.alerts[] | {rule, severity, summary}]}'
```

| Request | What it answers |
|---|---|
| `GET /api/v1/health` | Whether the control plane runs and reaches Incus. It needs no token. It answers while the process runs, so it is a liveness check |
| `GET /api/v1/ready` | Whether this control plane should be sent requests: `200 {"status":"ready"}` while its database answers and it is not stopping, otherwise `503` with `not_ready`. It needs no token: use it for a load balancer's check. Releases after `v0.1.0-alpha.13` |
| `GET /api/v1/health/components` | The Console's Health page ([the Health page](../runbooks/health-page.md)) |
| `GET /metrics` | Metrics for a monitoring system. Scrape it with an identity that holds the *Metrics Reader* role ([monitoring](../architecture/MONITORING.md)) |

### Page through the audit log

```sh
AFTER=""
while :; do
  PAGE=$(api /api/v1/audit -G --data-urlencode "action=application." --data-urlencode limit=100 ${AFTER:+--data-urlencode "after=$AFTER"})
  jq -r '.items[] | [.at, (.actorName // .actor), .action, .target, .outcome] | @tsv' <<<"$PAGE"
  AFTER=$(jq -r '.next // empty' <<<"$PAGE")
  [ -n "$AFTER" ] || break
done
```

Expected: one line per event, newest first, until no `next` is left.

- Filters: `actor`, `target`, `action`, `outcome` (`success`, `denied`, `failed`), `from` and `to` (RFC 3339 times).
- `action` is a prefix, such as `application.` or `role.`.
- Reading the audit log needs permission to read the audit trail (`audit.read`), for example the *Auditor* role.
- An application's events (`GET /api/v1/applications/{name}/events`) need only `application.view`. Without `audit.read` on the application they hold only its own actions (`application.*`) that were carried out or failed, with an empty `detail`.

### Export yesterday's audit events every day

The export takes the same filters as the list. It returns every match without paging, and is itself audited (`audit.exported`):

```sh
FROM=$(date -u -d yesterday +%Y-%m-%dT00:00:00Z)   # GNU date
TO=$(date -u +%Y-%m-%dT00:00:00Z)
api /api/v1/audit/export -G --data-urlencode format=jsonl --data-urlencode "from=$FROM" --data-urlencode "to=$TO" \
  -o "audit-${FROM%%T*}.jsonl"
```

Expected: a file `audit-<date>.jsonl`, one event per line. `format=csv` gives a spreadsheet instead.

Run it from a scheduler with an *Auditor* identity. Keep the files where the people who investigate incidents can read them ([access revocation](../runbooks/access-revocation.md)).

### An action that needs approval

An access policy can ask for another person's approval before a risky action. The call then answers `409 approval_required`, naming the permission and the target.

A policy may name only actions that every route carrying them out asks an approval for (`approvalPolicy` in `GET /api/v1/identity/permissions`). Saving one on another action answers `400 approval_not_enforceable`.

1. Ask for the approval: `json /api/v1/approvals -X POST -d '{"action": "<permission>", "target": "<target>", "reason": "<why>"}'`. Expected: the request, with its `id`. Keep the `id`.
2. Someone else approves it. They must hold permission to approve (`approval.grant`) and be signed in as a person. They use the Console under **Identity & Access → Policies & approvals → Approvals**, or `POST /api/v1/approvals/{id}/approve`.
3. Repeat the original call with the header `Apelora-Approval: <id>`. In TypeScript, pass `approvalId`. Expected: the call succeeds.

- An approval works once, for that action and target only, until it expires.
- A used, expired or mismatched approval answers `409 approval_invalid`.
- Creating a `fabric-admin` API token always needs an approval of `token.create_admin` on `token:fabric-admin`. It cannot be done with an API token.

## When it goes wrong

| You see | Why | What to do |
|---|---|---|
| `401 unauthenticated` | No token, or one that is unknown, expired, revoked or disabled | Check the variable; make a new token. Different refused tokens from one address are slowed down (`429`) |
| `401 invalid_token` | An identity provider's token that failed verification | Get a fresh token from the provider ([signing in](signing-in.md)) |
| `403 forbidden` | The caller lacks the permission named in the message, at that scope | `GET /api/v1/whoami` shows what you hold. Ask for a role there |
| `403 people_only` | A route only a signed-in person may use | Use a personal token, or sign in |
| `403 project_not_allowed` | The Incus project is not on the allow-list | Add it to `APELORA_DEPLOY_PROJECTS` on the control plane |
| `403 sector_not_admitted` | The sector named in the request does not admit the project | An infrastructure administrator adds the project to the sector (`PATCH /api/v1/sectors/{name}`) |
| `409 sector_not_ready` | The sector's Incus does not show the project to Apelora's certificate as a restricted project | The sector's administrator creates the project there and gives the certificate access ([the deploy identity](../runbooks/deploy-identity.md)) |
| `409 already_exists` | Something with that name exists already | Choose another name, or change the one that exists |
| `409 draft_conflict` | Someone saved the draft since your `baseVersion` | Read the draft again, and save with `currentVersion` |
| `409 plan_conflict` | An instance of that name exists and Apelora did not create it | Rename the module or remove that instance. Nothing was deployed |
| `409 operation_in_progress` | Another operation or a rolling update is running | Wait for it ([following the work](#following-the-work-jobs-and-operations)), then repeat |
| `409 approval_required` | An access policy asks for another person's approval | [An action that needs approval](#an-action-that-needs-approval) |
| `422 draft_invalid` | The draft has structural problems | Fix them in the Studio. The message lists them |
| `429 rate_limited` | Too many requests | Wait `Retry-After` seconds |
| `502` with `incus_…` | Incus did not answer, or refused Apelora's certificate | Health page; [the deploy identity](../runbooks/deploy-identity.md), [certificates](../runbooks/certificates.md) |
| `503` | Something the request needs is not set up or not reachable: the database, Incus, the environment's Incus project | The code says what; [the control plane or the worker is down](../runbooks/api-outage.md) |
| A job stays `pending` | No worker is running, or it keeps retrying | Console → Operations; [troubleshooting](../runbooks/troubleshooting.md) |

When you report a problem, include the `x-request-id` of the failing answer. It leads to the log lines and audit events of that request.

## Reference

### Base address and versions

- Every path starts with `/api/v1`, except the metrics endpoint (`/metrics`).
- Behind the example proxy, the API shares the host of the screens: `https://<console host>/api/v1/…`.
- A control plane on its own listens on `127.0.0.1:8080`, unless `APELORA_API_ADDR` says otherwise ([install Apelora](installing-apelora.md)).
- Request and response bodies are JSON. The exceptions are metrics (text), audit exports (CSV or JSON lines) and the support bundle (a tar archive). A `204` answer has no body.
- The contract is the OpenAPI document:
  - the running control plane serves it without a token at `GET /api/v1/openapi.json`;
  - the program prints it with `apelora-control-plane openapi`;
  - the repository keeps a copy in `packages/api-client/openapi.json`.
- `GET /api/v1/health` is public and reports `apiVersion` (`v1`) and Apelora's release (`version`, such as `0.1.0-alpha.16`). `GET /api/v1/system` also reports the version of Incus and of each member, and Incus's errors; it is for callers who may read the inventory.

Apelora is a pre-release. `/api/v1` has changed between pre-releases, for example in paging, confirmations and the names of some paths and error codes. Check your scripts against the OpenAPI document of the version you run, and read the release notes before you upgrade.

How long things stay stable ([ADR 0024](../adr/0024-enterprise-roadmap-decisions.md)):

- **Until the first beta**, `/api/v1` may still change in ways that break a client. Every such change is listed in the release notes, with what a client must change.
- **From the first beta**, `/api/v1` is frozen. A field or operation that is deprecated keeps working for at least two minor releases or six months, whichever is longer.
- A renamed path keeps working under its old name for a while, and its answers carry the header `Deprecation: true`. Move to the new path when you see it.

### Tokens

Send a credential as `Authorization: Bearer <token>`. Apelora tells the kinds apart by their prefix:

| Prefix | What it is | How you get one |
|---|---|---|
| `aps_` | A **service identity's** token, for automation. It holds only the roles assigned to the identity | Console: **Identity & Access → Service identities**, kind *automation*; or `POST /api/v1/identity/service-identities` |
| `apt_` | A **personal token**. It acts as the person who made it, with what they hold when it is used | Console user menu → **Your tokens**; or `POST /api/v1/me/tokens` |
| `apl_` | A legacy **API token**, platform-wide. Named by a built-in role key (`fabric-administrator`, `application-operator`, `application-designer`, `auditor`), it holds exactly that built-in role. Named by an older name (`fabric-admin`, `operator`, `studio-designer`), it holds the wider older role, and its record says `legacy: true`. Legacy tokens are being retired: use a service identity for new automation | Console: **Administration → API tokens**; `POST /api/v1/tokens`; or on the server, `apelora-control-plane token create --name <name> --role <role>` |
| `apu_` | A session after a password sign-in | `POST /api/v1/sign-in/password` |
| (none) | An access token from your identity provider | Your provider |

- Every token expires. Service and API tokens last 1 to 365 days, 90 unless you choose. A personal token lasts the 1 to 365 days you choose.
- Each token is shown once, when it is made. Apelora keeps only a hash of it.
- A token never carries more than its creator holds.
- Legacy API tokens are platform-wide. They are not subject to approvals or multi-factor rules. An administrator can turn them off under **Identity & Access → Sign-in methods → API tokens**, or with `APELORA_LEGACY_TOKENS=disabled`.

Some things only a person can do, whatever the token's role:

- The `/api/v1/me/…` routes (your tokens, password and sign-ins) answer `403 people_only` to a service or legacy token.
- Approving or rejecting someone else's request needs a signed-in person.
- Terminal and remote desktop sessions are never opened for API tokens or automation identities ([terminal sessions](terminal-sessions.md)).

Roles and scopes are explained in [identity and authorization](../architecture/IDENTITY-AND-AUTHORIZATION.md).

### Conventions

The OpenAPI document states these at the top. They hold for every operation.

| Topic | Rule |
|---|---|
| Lists | Answer `{"items": [...]}`, newest first unless the operation says otherwise |
| Paging | A list that pages also answers `next` while older entries remain. Pass it back as `after` for the next page. The last page has no `next`. The jobs list, the audit log (and its identity view) and the alert history page this way |
| Status codes | Something created at once answers `201` with what was created. Something queued answers `202` with how to follow it: a job id, or an application operation. A change or removal with nothing to return answers `204` |
| Removing | `DELETE` removes a record at once. `POST …/<verb>` acts on a record that stays, such as `…/archive` and `…/cancel`, or queues work, such as `POST …/cluster/members/{member}/remove` |
| Typing a name again | A deletion that asks for the name takes it as the `confirm` query parameter: `DELETE …/volumes/{volume}?confirm=<volume>`. Actions sent with `POST` that ask for it take `confirm` in the JSON body: evacuating, restoring or removing a server, restoring a snapshot or a backup, moving an instance. A name that does not match answers `400 confirmation_mismatch` |
| Dry runs | Change nothing, and have noun paths: `…/evacuation`, `…/removal`, `…/migration`, `…/restoration`, `…/admission`. The plan of a deployment is `POST /api/v1/applications/{name}/plan` |
| Errors | A status and a body `{"error": {"code": …, "message": …}}`. `code` is stable and meant for programs. `message` is for people and may change. Each code belongs to exactly one status. Each operation in the OpenAPI document lists the codes it can return |
| Conflicts | A name that is taken answers `409 already_exists`. A record that is still in use answers `409 conflict`. A limit on how many things you hold (tokens, sessions, waiting approval requests) answers `409` with its own code: waiting does not lift it. `429` means only that you sent requests too fast |
| Request ids | Every answer carries an `x-request-id` header. Send your own and it is used instead: up to 64 characters of letters, digits, `.`, `_` and `-`. The id is on every log line of the request, in the audit events it records, and on the jobs it queues (`requestId`) |
| Rate limits | Requests without a token are limited per client address. Refused credentials and sign-in attempts are limited per address. Changes (`POST`, `PUT`, `PATCH`, `DELETE`) are limited per signed-in caller. Over a limit you get `429 rate_limited` with a `Retry-After` header in seconds: wait that long, then retry. The limits are settings (`APELORA_RATE_LIMIT_*`, [settings reference](../architecture/SETTINGS.md)) |

Treat `next` as opaque, and URL-encode it:

```sh
api /api/v1/jobs -G --data-urlencode "status=failed" --data-urlencode "limit=50" --data-urlencode "after=$NEXT"
```

A value that is not a `next` from an earlier page is refused with `400 invalid_request`.

An error body looks like this:

```json
{"error": {"code": "not_found", "message": "not found: application storefront"}}
```

### Idempotency keys

- Requests that queue work accept an `Idempotency-Key` header: deploying, operating an application (start, stop, …), creating, changing, moving and deleting single instances, retrying a job, and backing up or restoring a volume. Other requests ignore the header.
- Keys belong to the caller: two callers can never collide.
- Reads (`GET`) are always safe to repeat. A dry run is a read.
- Without a key, retry a write only after checking that the first one did not happen. Read the application, its operations or the jobs list.

## Before you rely on it

- The curl flow and the TypeScript script on this page were run against a control plane with the mock Incus provider, not against a real cluster. Try them on a test application first.
- The hand-written NGINX module above pins the image of one release. Take the image from the release you run, or let the TypeScript script compute it.
- The scripts in this repository's packages are the Studio's own code, not a supported library. They can change between releases, like the API.
