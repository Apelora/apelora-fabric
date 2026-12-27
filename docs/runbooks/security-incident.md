# A security incident: a stolen credential, a misused account or a session you did not expect

Use this page when a credential may have been stolen, when an account or a session is being misused, or when a session appears that you did not expect. It takes you through five stages, in this order: **contain, keep the evidence, find out what was done, recover, learn.**

Contain first, and quickly. Every containment step on this page can be undone, and every one is recorded in the audit trail.

## Before you start

- You are a Fabric Administrator or Platform Super Admin in the Fabric Console. Some steps need a narrower permission, named in the table in step 1.
- For the steps that change a setting, you can edit the control plane's environment on its host and restart it.
- Keep at least one trusted super administrator enabled and able to sign in. Apelora refuses to disable the last enabled one.

## What Apelora can and cannot tell you

Read this first. It decides where you look for evidence.

- **Every change and every refusal is in the audit trail.** The trail is append-only, and each row is written in the same database transaction as the change it records.
- **Sessions are recorded, their content is not.** For each terminal session, Apelora records who opened it, on which instance, when, from which address, why it ended and how many bytes moved. It does not record what was typed. To learn what happened inside, read what the instance itself logged (**Instances →** the instance **→ Logs**, or on the server) and look at what changed afterwards.
- **Identity-provider tokens cannot be revoked by Apelora** before they expire, which is at most an hour. To cut a person off at once, disable the person in Apelora, and disable the account at the provider too.
- **Terminal tickets and running sessions live in the control plane's memory.** Restarting the control plane ends them all.
- **Legacy API tokens (`apl_…`) are platform-wide and skip approvals.** If any exist, list them under **Administration → API tokens** and revoke the ones that are not needed. Once everyone signs in, turn them off with `APELORA_LEGACY_TOKENS=disabled`.

## 1. Contain

Pick what fits. You will often do several.

| What is suspect | Do this | Takes effect |
|---|---|---|
| A person's account | **Identity & Access → Users → Disable…**, then **Disable account**. Their Apelora sessions are revoked with it. | Next request. A running terminal ends within 30 s (`access-revoked`). |
| A person's open terminal | **Identity & Access → Sessions → End session**, or `DELETE /api/v1/remote-sessions/{id}` | At once |
| Someone's role | **Identity & Access → Project memberships → Revoke…** on the assignment, or remove them from the group that grants the role | Next request. A running terminal ends within 30 s. |
| An API token | **Administration → API tokens → Revoke**, or `DELETE /api/v1/tokens/{id}` | Next request |
| A personal token (`apt_…`) | The person revokes it on **Your tokens**. An administrator revokes it under **Identity & Access → Sign-ins & tokens**. A personal token is checked against its person's roles on every request, so disabling the person also stops it. | Next request |
| A service identity (automation) | **Identity & Access → Service identities → Disable…**. There is no action to replace a service identity's token: create a new service identity for the automation, and leave the old one disabled. | Next request |
| An emergency-access grant | Revoke the assignment (**Project memberships → Revoke…**). Grants also end by themselves within 4 hours. | Next request |
| A sign-in method | **Identity & Access → Sign-in**: turn off the identity provider, the directory, local accounts (**Turn off local accounts…**) or API tokens (**Turn off API tokens…**). The server refuses a change that would lock everyone out. | At once |
| All terminal access | Set `APELORA_CONSOLE_ACCESS=disabled` on the control plane and restart it. This also ends every running session. | On restart |
| A person's pending approvals | **Identity & Access → Policies & approvals → Approvals**: **Cancel request** or **Reject** | At once |
| An Incus certificate (deploy or admin identity) | Rotate it: [Rotate Apelora's Incus certificates](certificates.md) | After the rotation |
| A server | Remove it ([Remove a server](member-removal.md)), or switch it off and treat it as failed ([A server fails](member-failure.md)) | — |

## 2. Keep the evidence

1. **Export the audit trail for the period of concern.** Open **Audit log**, set the filters, and choose **Export** (**CSV** or **JSON lines**). The API equivalent is `GET /api/v1/audit/export`. The export is itself audited as `audit.exported`. Store the file outside the control plane's host.
2. **Download a support bundle.** Open **Administration → Support bundle** and choose **Download support bundle**. Secrets are removed from it, and the download is audited.
3. **Write down the request id of anything suspicious.** One request id links the audit row, the log lines, the job and the Incus operation. See [Troubleshooting with logs and the audit trail](troubleshooting.md).
4. **Delete nothing to "clean up".** Apelora refuses `TRUNCATE` on the audit table. Treat the logs on the servers with the same care.

## 3. Find out what was done

1. **Filter the audit trail by the actor** (**Audit → Who**).
2. **Read the events in time order.** Use the table below to find the actions that matter most.
3. **For each terminal session, look at its effect.** The instance's own logs, and the changes that follow the session, show what was done.
4. **If an instance may have been altered, rebuild it instead of trusting it.** Redeploy it from its design, and restore its volumes from a backup taken before the incident ([A storage problem](storage-incident.md)).

| Question | Audit actions to look for |
|---|---|
| Did they get in? | `auth.oidc.signed_in`, `auth.password.succeeded`, `auth.second_factor.enabled` (they may have added their own phone), `auth.password.failed`, `auth.directory.*`, `auth.locked`, `auth.refused` (a disabled account) |
| Did they try things they were not allowed to do? | `access.denied`, `session.denied`, refused approvals (`approval.reject`) |
| Did they give themselves or others more access? | `role.assign`, `role.revoke`, `role.create`, `group.member.add`, `group.member.remove`, `emergency_access.request`, `emergency_access.grant`, `token.create`, `token.create_admin`, `personal_token.create`, `service_identity.create` |
| Did they get a shell? | `session.request`, `session.open`, `session.close` (instance, source address, duration) |
| Did they copy files into or out of a module? | `file.copy` (instance, path, `direction` `in` or `out`, size, SHA-256), `file.request` (also for a copy that never ended), `file.denied` |
| Did they change or remove workloads? | `application.deploy.requested`, `application.<operation>.requested` (start, stop, shutdown, restart, migrate, update), `application.archive`, `application.volume.delete`, `application.volume.restore` (from a snapshot), `application.volume.restore.requested` (from a backup), `instance.<action>.requested` (create, start, stop, delete, move), `cluster.member.evacuate`, `cluster.member.remove` |
| Did they read data out? | `audit.exported`, `support.bundle.downloaded` |
| Did they change security settings? | Changes to sign-in providers, directories, access policies and approval rules |

## 4. Recover

1. **Rotate what the person or script could reach.** This includes service tokens, their personal tokens, and the identity provider's client secret. Rotate the Incus certificates if the control plane's host was involved ([Rotate Apelora's Incus certificates](certificates.md)). Rotate webhook secrets too: the alert receiver's signing secret lives on the workers.
2. **If the control plane's host itself is suspect, move to a clean host.** Restore Apelora onto it from the database backup and issue every credential again ([Back up and restore Apelora's own database](apelora-database-backup.md)). Treat every secret on the old host as lost.
3. **Turn back on what you turned off, one thing at a time.** Watch the audit trail as you do.
4. **Give access back only through a normal assignment.** A person who needs access again gets it with the approval that production asks for, not through a shortcut.

## 5. Learn

1. **Write down what happened:** when, how it was found, and how long containment took.
2. **Close the gap.** For example:
   - shorter terminal session limits (`APELORA_CONSOLE_IDLE_SECS`, `APELORA_CONSOLE_MAX_SECS`, see Details);
   - an approval rule or a multi-factor requirement under **Identity & Access → Policies & approvals**;
   - a narrower role;
   - fewer legacy tokens.
3. **Correct this page** if it missed a step or got one wrong.

## Details

| Setting | Read by | Default | What it does |
|---|---|---|---|
| `APELORA_CONSOLE_ACCESS` | control plane | `enabled` | `disabled` turns terminal sessions off |
| `APELORA_CONSOLE_IDLE_SECS` | control plane | `900` | A session with no typing for this long ends |
| `APELORA_CONSOLE_MAX_SECS` | control plane | `3600` | The absolute limit of a session |
| `APELORA_LEGACY_TOKENS` | control plane | `enabled` | `disabled` refuses legacy `apl_` API tokens |

## Before you rely on it

- Each control on this page has been tested on its own. The procedure as a whole has not been rehearsed, and not with an identity provider, a directory or MAAS involved. Rehearse it once with your team before you need it.

## Further reading

- [Revoke access](access-revocation.md)
- [Access, roles and security](../architecture/ACCESS-AND-ROLES.md)
- [Identity and authorization](../architecture/IDENTITY-AND-AUTHORIZATION.md)
