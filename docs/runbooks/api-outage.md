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

1. **Restart the control plane.** For example: `sudo systemctl restart apelora-control-plane`.
2. **Check its settings if it does not start.** It needs the database address (`DATABASE_URL`) and its Incus settings. Its log says what is missing (see [troubleshooting](troubleshooting.md)).
3. **Check.** The Fabric Console loads, and **Health** shows the control plane.

## The worker is down

While it is down, deployments are accepted and queued, but nothing carries them out. The replica supervisor, the part of the worker that replaces lost replicas, does not run either.

1. **Restart the worker.** For example: `sudo systemctl restart apelora-deployment-worker`.
2. **Check.** **Health** shows **Deployment workers** as healthy. **Workloads → Operations** shows the queued jobs starting: the worker picks them up by itself.

A job that a stopped worker was running is safe. See Details.

## PostgreSQL is down

While it is down, both services fail every request that needs the database. Incus keeps running everything.

1. **Bring PostgreSQL back.** Check the server, its disk space and its log.
2. **If the database is lost, restore it from a backup.** Job and revision history live there. Follow [back up and restore Apelora's own database](apelora-database-backup.md).
3. **Check.** **Health** shows the database as healthy, and queued jobs complete.

## Details

**What happens to a job when its worker stops.** Each running job has a lease, renewed by its worker. When the lease is not renewed for 30 seconds, another worker takes the job over. The new worker carries a higher generation number, so the old one can no longer write. It waits for any Incus operation the earlier attempt started, so nothing is created twice.

**A request sent twice.** A deployment request sent twice queues its jobs once.

## Before you rely on it

- A worker stopped in the middle of a job has been tried on a test cluster: another worker finished the job without creating anything twice.
- A longer outage under load has not been tried.
