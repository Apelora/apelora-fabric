# The control plane or the worker is down

Use this page when the Apelora API does not answer, when deployments stay queued, or when Apelora's PostgreSQL database is down. It says what still works, and how to bring each part back.

## Before you start

- A shell on the host that runs the control plane and the worker, with permission to restart their services.
- For the database: access to the PostgreSQL server, and to Apelora's database backups.

## What still works

Running applications are not affected. Incus runs the instances, and Apelora is not in the path of their traffic. Service addresses keep working, because they are load balancers inside the cluster's network (OVN).

## Find which part is down

| What you see | Which part is down |
|---|---|
| The Studio and the Fabric Console say the API is not reachable | The control plane |
| Deployments are accepted but stay queued, and lost replicas are not replaced | The worker |
| Both services fail requests that need stored data | PostgreSQL |

The Studio and the Fabric Console show the error. They never fill in data they could not read.

From a shell on the host, readiness says the same in one request each (releases after `v0.1.0-alpha.13`):

```sh
curl -s http://127.0.0.1:8080/api/v1/ready; echo   # the control plane
curl -s http://127.0.0.1:9471/readyz; echo         # the worker
```

`{"status":"ready"}` means that part answers and reaches PostgreSQL. `"the database does not answer"` from both points at PostgreSQL. No answer at all means that process is not running. The example collector's rule `ApeloraControlPlaneNotReady` fires on the same condition ([monitoring](../architecture/MONITORING.md#example-alert-rules-infraobservealertsyml)).

## The control plane is down

While it is down, nothing new can be deployed.

1. **Restart the control plane.** On the Apelora host: `sudo systemctl restart apelora-control-plane`. A restart ends open terminal sessions, and requests in progress get up to 20 seconds to finish (see Details).
2. **Check its settings if it does not start.** It needs the database address (`DATABASE_URL`) and its Incus settings. Its log says what is missing (see [troubleshooting](troubleshooting.md)).
3. **Check.** The Fabric Console loads, and **Health** shows the control plane.

## The worker is down

While it is down, deployments are accepted and queued, but nothing carries them out. The replica supervisor, the part of the worker that replaces lost replicas, does not run either.

1. **Restart the worker.** On the host that runs it: `sudo systemctl restart apelora-deployment-worker`.
2. **Check.** **Health** shows **Deployment workers** as healthy. **Workloads → Operations** shows the queued jobs starting: the worker picks them up by itself.

A job that a stopped worker was running is safe. See Details.

## PostgreSQL is down

While it is down, both services fail every request that needs the database. Incus keeps running everything.

1. **With a standby, let it take over** when the first server does not come back soon: [when the first server is lost](../guides/database-standby.md#when-the-first-server-is-lost). Nothing that Apelora confirmed is lost.
2. **Without one, bring PostgreSQL back.** Check the server, its disk space and its log.
3. **If the database is lost, restore it from a backup.** Job and revision history live there. Follow [back up and restore Apelora's own database](apelora-database-backup.md).
4. **Check.** **Health** shows the database as healthy, and queued jobs complete.

## Changes wait for the database's standby

This happens only when PostgreSQL has [a standby](../guides/database-standby.md). PostgreSQL confirms a change once the standby has it too, so while the standby is away nothing can be changed. **Health** shows the database as **Down** with the reason. Reading goes on. Changes and sign-ins answer `503 changes_wait`. Jobs and recovery wait. Incus keeps running everything.

1. **Look at the standby server.** Is it running, and does it reach the first server? Its PostgreSQL log says why it is not connected.
2. **Bring it back.** Apelora notices within a few seconds, and everything that waited goes on by itself.
3. **If it stays away, let the first server go on alone.** On the first server, as `root`:

   ```sh
   /opt/apelora/ops/db-standby.sh go-on-alone
   ```

   From then on a change is on one server only. If that server is lost, the standby lacks those changes, so do not promote it. Once the standby is back and follows again, run `db-standby.sh require-standby` there.

   If your PostgreSQL does not come from Debian's or Ubuntu's packages, run `ALTER SYSTEM RESET synchronous_standby_names;` and `SELECT pg_reload_conf();` as its administrator instead.
4. **Check.** **Health** shows the database as healthy, and a change goes through.

If you are not signed in, you cannot sign in to see **Health** now. The log of each service says `changes are refused until the standby is back`, and the metric `apelora_db_changes_held` is 1.

## Details

**What happens to a job when its worker stops.**

- *A clean stop* (`systemctl stop` or `restart`, SIGTERM, Ctrl-C; releases after `v0.1.0-alpha.13`): the worker takes no new job and gives the running job 20 seconds to finish. If it does not finish, the worker hands it back to the queue without counting an attempt, and another worker, or this one after its restart, takes it at once. The worker also gives up its leader roles (supervisor, alerts, outbox, retention), so another worker takes them over within 5 seconds. It exits within the unit's 30-second stop timeout.
- *A crash or a lost host:* each running job has a lease, renewed by its worker. When the lease is not renewed for 30 seconds, another worker takes the job over. A lost worker counts as a failed attempt. A job whose workers stop without a result on every attempt fails ([troubleshooting](troubleshooting.md#a-job-fails-or-keeps-being-retried)) instead of being taken over for ever.
- In both cases the new worker carries a higher generation number, so the old one can no longer write. It waits for any Incus operation the earlier attempt started, so nothing is created twice.

**What to expect when one of two workers crashes.** Measured on the test cluster with two workers, the one holding the supervisor's role killed in the middle of creating a replica:

| What | How long after the crash |
|---|---|
| The other worker holds the leader roles (supervisor, alerts, outbox, retention) | 11 to 16 seconds |
| It takes over the jobs the crashed worker was running | 30 to 50 seconds |
| Every job of the change has finished, each exactly once | about 1 minute |

A crashed worker's job can wait longer than its 30-second lease: the replicas of one module are created one at a time, so a taken-over create may wait for the module's other creates to finish first. The crash itself did not interrupt the application: the workers only make changes. A few requests did fail for 10 to 20 seconds while several new replicas joined the service address at once, which is a cost of the change, not of the crash.

**What happens when the control plane stops cleanly** (releases after `v0.1.0-alpha.13`). Readiness (`/api/v1/ready`) answers 503 at once, so a load balancer stops sending requests. It takes no new connection, ends open terminal and remote-desktop sessions with the reason `server-stopping` (recorded in the audit trail), refuses new ones with "the control plane is stopping; open the session again in a moment", gives requests in progress up to 20 seconds, and exits within the unit's 30-second stop timeout.

**A request sent twice.** A deployment request sent twice queues its jobs once.

## Before you rely on it

- A worker stopped in the middle of a job has been tried on a test cluster: another worker finished the job without creating anything twice.
- Two workers sharing the work, and one of them killed while it held jobs and the leader roles, has been tried on the test cluster in seven runs, on a heavily loaded workstation. The times above come from those runs.
- The clean stop of the worker and of the control plane has been tried with the programs on a workstation, against a real PostgreSQL. It has not yet been tried under systemd on the test cluster.
- A longer outage under load has not been tried.
