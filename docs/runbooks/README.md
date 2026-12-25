# Runbooks

Step-by-step procedures for running an Apelora installation. They are written for the administrators who look after the servers, including those new to Incus. Find your situation in the table and follow its page.

Each page starts with what you need before you begin. It ends with a short list, *Before you rely on it*, that says which parts have been tried in practice and which have not.

For an overview of every failure, what keeps working during it, what Apelora does by itself and how long recovery took on the test cluster, see [availability and recovery](../architecture/AVAILABILITY-AND-RECOVERY.md). It links to the runbook for each case.

Incus runs the instances and owns the cluster: its members, where instances are placed, evacuation and migration. Apelora asks Incus to do these things, shows you a preview first, and records each one in its audit log. It never writes Incus's database. It moves an instance only by asking Incus.

| Situation |
|---|
| [Add a server to the cluster](member-join.md) |
| [Maintenance on a server](member-maintenance.md) |
| [A server fails](member-failure.md) |
| [Remove a server for good](member-removal.md) |
| [The cluster loses quorum](quorum-loss.md) |
| [Read quorum; upgrade Incus one member at a time](incus-rolling-upgrade.md) |
| [OVN or the uplink fails](network-incident.md) |
| [A replica fails its health check](replica-unhealthy.md) |
| [A volume is kept, missing or to be deleted](volumes.md) |
| [A pool is filling up or down, or backups stop](storage-incident.md) |
| [The deploy identity cannot see its project](deploy-identity.md) |
| [Raise a quota; an environment's Incus project is not prepared](tenancy-quotas.md) |
| [Revoke access (people, automation, servers)](access-revocation.md) |
| [A credential is stolen or an account or session is misused](security-incident.md) |
| [The control plane or worker is down](api-outage.md) |
| [Find out why something failed (logs, request ids, audit)](troubleshooting.md) |
| [Read the Health page (components, servers, what each state means)](health-page.md) |
| [Set up and respond to alerts (webhooks, acknowledge, silence, each rule)](alerts.md) |
| [Rotate Apelora's Incus certificates](certificates.md) |
| [Back up Apelora's own database, drill a restore, restore the plane onto a new host](apelora-database-backup.md) |
| [Upgrade Apelora with one command, or every night by itself](upgrade-apelora.md) |
| [Update Apelora without internet access](offline-update.md) |
