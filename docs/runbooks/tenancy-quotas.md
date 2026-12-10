# Tenancy: environments' Incus projects and quotas

Use this page when a deployment was refused because a quota is used up, or when an environment's Incus project shows **Not prepared**. After it, you can raise the right quota and get the environment's project ready to deploy into.

## Before you start

- To read quotas: you can see the organisation or project (`organization.view` or `project.view`), or you hold `quota.manage`.
- To change a quota, see step 2 below for who may change which one.
- To prepare an Incus project: `environment.manage`.
- For the Incus checks at the end: a shell on a cluster member with the `incus` command.

**How tenancy works, in short.** Each environment deploys into its own restricted Incus project, named `<organisation>-<project>-<environment>`. Apelora creates that project when the environment is created, using its administrator identity for Incus. It then adds the project to the list of projects its deploy identity may use. Quotas cap what an organisation, a project and an environment may use. A deployment over a quota is refused before anything is saved.

## Raise a quota

You see a refusal with the code `409 quota_exceeded` and a message like this:

```text
nothing was deployed; project Shop: 14 CPUs in use, this adds 4, quota 16
```

1. **Find which quota was hit.** The message names the scope (organisation, project or environment), the dimension (here CPUs), what is in use and the limit. In the Fabric Console, open **Identity & Access → Tenancy & quotas**. It shows each scope's use against its quota.
2. **Find out who may raise it.**

   | Quota of | Who may change it |
   |---|---|
   | An organisation | A platform administrator with `quota.manage` (Fabric Administrator, Platform Super Admin) |
   | A project | The organisation owner, within the organisation's quota; or anyone with `quota.manage` |
   | An environment | The project administrator or the organisation owner, within the quotas above it; or anyone with `quota.manage` |

   If the quota above is the limit, raise that one first. A tenant's change above it is refused with `400 quota_above_parent`.
3. **Check that the servers have room.** A quota is a promise, not capacity. Before you raise an organisation's quota beyond what the cluster has, compare it with the **Health** page's **Servers** section (CPU, memory, storage).
4. **Change the quota.** On **Tenancy & quotas**, choose **Set quota…** on the scope, enter the new limits and choose **Save quota**. To do the same through the API, see Details.
5. **Read the result.** The notice says, for each environment beneath the scope, what Incus did with the new limits:

   | Result | Meaning |
   |---|---|
   | `applied` or `unchanged` | Incus has the new limits. |
   | `skipped` | Incus was not asked: the project is not prepared yet, or there is no administrator identity. |
   | `failed` | Incus refused. The notice shows Incus's message. |

6. **Deploy again.** The plan preview (Studio → Applications → **Deploy…**) shows the quota use after the deployment.

### Lowering a quota below what is in use

Apelora allows it. New deployments are then refused. Incus, however, refuses a project limit below what is in use (for example "limits.cpu is too low"). The environment shows `failed` until enough has been removed. Then choose **Set quota…** again, or make any later quota change, and the limit is passed to Incus.

## An environment's Incus project is "Not prepared"

1. **Read the reason.** On **Identity & Access → Tenancy & quotas**, the environment shows **Not prepared** and the reason under it.
2. **Find the reason in the table below and do what it says.**
3. **Choose Prepare Incus project** on the environment. It is safe to repeat. You should see the state change to **Created by Apelora** or **Adopted**.

| Reason shown | What to do |
|---|---|
| No administrator identity is configured | Set `APELORA_INCUS_ADMIN_CLIENT_CERT` and `APELORA_INCUS_ADMIN_CLIENT_KEY` on the control plane. Never set them on the worker. Restart the control plane, then choose **Prepare Incus project**. |
| `Incus: …` (unreachable, refused) | Make Incus reachable again ([the control plane or the worker is down](api-outage.md)). Then choose **Prepare Incus project**. The first deployment also retries. |
| The project exists but is not restricted | Apelora adopts only restricted projects. On a member, run `incus project set <name> restricted=true` and review the project's `restricted.*` keys. Then choose **Prepare Incus project**. |
| `incus_project_exists`: the project exists and Apelora did not create it for this environment | Apelora does not take over a project just because its name matches. If the project is meant for this environment, a platform administrator creates the environment again and names that project in **Existing Incus project** (`incusProject` in the API). Otherwise choose another environment identifier. A project that belongs to another Apelora environment is never taken over. |
| The deploy identity cannot use the project | See [the deploy identity cannot see its project](deploy-identity.md). **Prepare Incus project** adds the grant again. |
| A platform deploy project (listed in `APELORA_DEPLOY_PROJECTS`) | The operator sets it up. **Prepare Incus project** checks it and adopts it as it is. |

Never make the deploy identity unrestricted to work around a missing grant.

## Check what Incus has

On a cluster member, set the project name and the deploy identity's certificate fingerprint, then read what Incus holds:

```sh
PROJECT=acme-shop-production
FINGERPRINT=<deploy identity's certificate fingerprint>
incus project show "$PROJECT"                     # restricted.*, features.* and limits.* keys
incus query "/1.0/projects/$PROJECT/state"        # use and limit per resource
incus config trust show "$FINGERPRINT"            # projects: must include $PROJECT
```

## Details

**Setting a quota through the API.** Set the API address and a token, then send the new limits:

```sh
API=https://apelora.example
TOKEN=<your API token>
PROJECT_ID=<project id>
curl -X PUT -H "Authorization: Bearer $TOKEN" -H 'Content-Type: application/json' \
  "$API/api/v1/identity/quotas/project/$PROJECT_ID" \
  -d '{"instances": 20, "cpu": 24, "memoryGib": 64, "diskGib": 500}'
```

- The scope in the path is `organization`, `project` or `environment`.
- An empty field, or `null`, means no limit in that dimension. `{}` removes the quota.
- The response holds the same per-environment results as the Console's notice.

| What | API | Permission | Audit action |
|---|---|---|---|
| Read tenancy and use | `GET /api/v1/identity/tenancy` | `organization.view`, `project.view` or `quota.manage` | — |
| Read one quota | `GET /api/v1/identity/quotas/{scope}/{id}` | same | — |
| Set a quota | `PUT /api/v1/identity/quotas/{scope}/{id}` | `quota.manage`, or `organization.update` / `project.update` for the scopes below | `quota.set`; each limit passed to Incus: `environment.incus_limits.apply` |
| Prepare an Incus project | `POST /api/v1/identity/environments/{id}/incus-project` | `environment.manage` | `environment.incus_project.prepare` |

## Before you rely on it

- The Incus side of this page has run on a test cluster: creating the restricted project and its profile, granting it to the deploy identity, the limits Incus enforces, and deleting the project.
- The Console and API steps have been tested with simulated data only. Raise a quota on a test environment first.

## Further reading

- [Tenancy isolation](../design/tenancy-isolation.md): the design.
- [ADR 0012](../adr/0012-tenancy-on-incus-projects.md): tenancy on Incus projects.
- [ADR 0003](../adr/0003-incus-identities-and-cluster-join.md): why the deploy identity stays restricted.
