# Revoke access

Use this page to cut off access: a person, a script, a join token for a new server, Apelora's own Incus identities, or a server. Find what you want to revoke in the table, do it, then check the audit log.

For a stolen credential or a misused account, follow [a security incident](security-incident.md) instead. It starts with the same actions and adds what to do next.

## Before you start

- To revoke API tokens and sign-ins: an administrator who may manage tokens and users (the Fabric Administrator role, for example).
- To revoke join tokens: a Fabric Administrator.
- To rotate Incus identities: a root shell on a cluster member.

## What to revoke, and how

| What | In the Fabric Console | Through the API | Takes effect |
|---|---|---|---|
| A person's or a script's API token | **Administration → API tokens → Revoke** | `DELETE /api/v1/tokens/<id>` | On the next request |
| A person's sign-in to Apelora (local account or directory) | **Identity & Access → Sign-ins & tokens → Sign out**. Or reset their password, or disable the person on **Identity & Access → Users** | — | On the next request. A terminal or PowerShell session they opened with it closes within 30 seconds |
| A person's membership of a group that comes from an identity provider or a directory | Remove them from the group in that provider or directory. **Identity & Access → Groups** shows the source each group takes its members from | — | At their next sign-in |
| An unused join token for a new server | **Servers → Machines and join tokens → Revoke**, then **Revoke token** | `DELETE /api/v1/cluster/join-tokens/<member>` | At once |
| Apelora's Incus identities (the deploy or admin certificate) | Rotate them: [rotate Apelora's Incus certificates](certificates.md) | — | When the old certificate leaves the trust store |
| A server that left the cluster | See [a server fails](member-failure.md), section *A member that will not return* | — | — |

## Afterwards

1. **Open the audit log.** In the Fabric Console, open **Audit log**.
2. **Filter by the revoked person or token.** Read every action since the time you became concerned.
3. **If you find actions you did not expect,** follow [a security incident](security-incident.md).

## Details

| Action | Audit action | Shown when a session ends |
|---|---|---|
| Revoking an API token | `token.revoke` | — |
| A terminal session closed because its access was revoked | — | `access-revoked` |

## Before you rely on it

- Revoking an API token, revoking an unused join token and rotating Apelora's Incus identities have been tried on a test cluster.
- Revoking access for a server that left the cluster has not been tried.
