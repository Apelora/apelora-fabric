# A replica fails its health check

Use this page when a replica (one of several identical instances of a module) fails its health check and stays unhealthy. It says what Apelora does on its own, and how you find and fix the cause.

## Before you start

- You can see the application in the Studio or the Fabric Console.
- To look inside the instance, you have a shell on a cluster member with the `incus` command, or you may open a terminal to the instance from the Fabric Console.

## What Apelora checks

- **The port check.** For a module with a service address (one address that spreads requests over the replicas), the load balancer tries to open a connection to each replica's service port. It does not send an application request. So it cannot see an application that hangs behind an open port.
- **The application check.** A module may also have a readiness command (Studio → Properties → **Application check**). Apelora runs it inside each instance, and the instance is ready when the command exits with 0. This catches a hung application.
- Instances with neither a service address nor an application check are not checked.

## What happens on its own

1. **The load balancer stops sending requests to the replica** within seconds of its port closing.
2. **Apelora marks the replica unhealthy** after it has failed for 20 seconds. The Studio shows the module as **Degraded**, or **Unhealthy** when no replica passes. The application's status in the API reports `health: unhealthy` with the reason.
3. **Apelora restarts a stateless replica once** when it has been unhealthy for 60 seconds. Stateless means the replica keeps no data of its own. Single-instance and stateful modules are never restarted automatically.
4. **The replica returns to service** once its check has passed for 20 seconds.

Apelora restarts only one replica of a module per pass, and does not restart the same replica again within five minutes. So a replica that stays broken is not restarted in a loop. The timings are settings (see Details).

## What to do when a replica stays unhealthy

1. **Read the reason.** Open the module in the Studio, or the application's status. The health detail says **port check failing**, **readiness command failing**, or **port check and readiness command failing**.
2. **Look at the instance's log.** On a cluster member, set the instance and its project, then read the log:

   ```sh
   INSTANCE=shop-web-01-r2
   PROJECT=apelora
   incus info "$INSTANCE" --project "$PROJECT" --show-log
   ```

3. **Look inside the instance.** Open a shell with `incus exec "$INSTANCE" --project "$PROJECT" -- bash`, or the terminal in the Fabric Console.
   - If the reason is **port check failing**, check that the service listens on its port.
   - If the reason is **readiness command failing** and the port answers, the application is hung. Read what it logs.
4. **Fix the cause.** Common causes are the configuration, a dependency the application waits for, or too few resources. You do not need to deploy again: the replica returns to service by itself once its check passes.
5. **If the image itself is broken,** deploy a corrected design with a new image digest. The plan replaces the instances.

## If something goes wrong

| What you see | Why | What to do |
|---|---|---|
| The worker logs `health: the readiness command could not be run` | Incus cannot run the command, for example because the program is missing from the image. Such a result decides nothing, and the replica is not restarted for it. | Fix the command in Studio → Properties → **Application check**, or fix the image. |
| The replica is restarted, then turns unhealthy again | The cause is still there. Apelora does not restart it again within five minutes. | Follow "What to do" above. |
| The replica passes its checks, but the audit trail shows `application.replica.unreachable` and it is out of its service address | Instances on other servers cannot reach it, although its own server can. This is a network problem between servers, not a health problem | Nothing at first: it goes back by itself once the other servers reach it. If it stays out, see [network incidents](network-incident.md#one-members-ovn-controller-or-tunnel-is-down) |
| A single-instance or stateful module is unhealthy and nothing restarts it | Apelora restarts only stateless replicas. | Find and fix the cause, then restart the module yourself if needed. |

## Details

| Setting | Default | What it does |
|---|---|---|
| `APELORA_HEALTH_FAIL_AFTER_SECS` | 20 | How long a check must fail before the replica counts as unhealthy |
| `APELORA_HEALTH_RESTART_AFTER_SECS` | 60 | How long a stateless replica stays unhealthy before it is restarted |

Fixed values: a replica counts as healthy again after its check has passed for 20 seconds. The same replica is not restarted again within five minutes. One replica per module is restarted per pass.

The readiness command runs as an unprivileged user inside the instance. It counts as failing if it has not finished after its time limit (5 seconds by default, 1 to 15 seconds in Studio).

| What | Where |
|---|---|
| The application's health | `GET /api/v1/applications/<name>/status` |
| The audit action for a restart | `application.replica.restart-unhealthy` |

## Before you rely on it

- The port check, the restart and the return to service have run on a test cluster, with one replica's port closed while it kept running.
- How Apelora acts on a failing readiness command has not yet been tried with a real failing application. Watch the first one closely.

## Further reading

- [Application readiness](../design/application-readiness.md): the design of the application check.
- [Alerts](alerts.md#a-replica-is-unhealthy): the alert raised for an unhealthy replica.
