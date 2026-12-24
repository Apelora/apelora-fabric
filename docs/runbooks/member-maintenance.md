# Maintenance on a server

Use this page to take one server out of service for updates, a reboot or hardware work, and then put it back. You evacuate the server, do the work, then restore it. While it is evacuated, its instances run on other servers, or stay stopped until you restore it.

A container on local storage typically moves in about ten seconds and keeps its addresses.

## Before you start

- You hold the `cluster.evacuate` permission: the Fabric Administrator role, or an API token with `manage-infrastructure`.
- At least one other server is Online and has the same architecture as the instances on this one.
- You know which applications have a single instance, or keep data on this server. They are down while they move, or until you restore the server. Plan that downtime.

**On Incus 7.8, move each module separately.** Incus can stop a module in a restricted project and then refuse to move it. In Apelora `v0.1.0-alpha.22` and earlier, the dry run can miss this problem. Builds from `main` after that release block the evacuation before taking replicas out of service. The same check applies in the upgrade assistant. Even an approved request with `force` cannot override it.

Pause deployments and [move each module separately](#move-one-module-first). Check that the server is empty and the applications still answer before starting maintenance. If you skip evacuation, the server stays Online and can receive new instances. Keep deployments paused during the work. Skip **Restore…** and go to [Check](#check) when the server is back.

The names in the pictures are examples.

## Evacuate the server

1. **Open the evacuation dialog.** In the Fabric Console, open **Servers → Members** and choose **Evacuate…** on the server. The server must be Online.

   <p align="center">
     <img src="../screenshots/47-console-evacuate-1440x900.png" alt="Evacuate node-2 dialog. shop-web-01-r2 moves and the shop service stays up on its other replica. shop-db-01 stops on this server until restore. A warning says the shop replicas will share node-1 until restore, and that shop-db-01 is down during the evacuation. The name node-2 is typed and Evacuate member is available." width="720">
   </p>

2. **Read the dry run before you type anything.** It lists each instance with **What Incus does** and the **Effect**:

   | Part of the dry run | What it tells you |
   |---|---|
   | **What Incus does** | Whether the instance moves to another server, or stops here until you restore the server |
   | **Effect** | Whether the service stays up. Replicas on other servers keep a service running. A single instance, or a module that keeps data, is down while it moves, or until restore if it only stops |
   | Blocked | No suitable server can take an instance, or Incus 7.8 could leave a module stopped |
   | Warnings | For example, that replicas will share the remaining servers until you restore this one |

   If the dry run says the evacuation is blocked, fix that first. Apelora refuses the evacuation while anything blocks it.

3. **Confirm.** Type the server's name and choose **Evacuate member**. You should see "Taking its replicas out of their service addresses first…", and then a confirmation such as "Took 2 replicas of 1 application out of their service addresses first".
4. **Wait for the server to show Evacuated.** It shows **Evacuating** while Incus moves the instances, then **Evacuated**.

## Do the work

Install updates, reboot, or work on the hardware. The instances stay where the evacuation put them.

## Restore the server

1. **Open the restore dialog.** On the evacuated server, choose **Restore…**.

   <p align="center">
     <img src="../screenshots/48-console-restore-1440x900.png" alt="Restore node-2 dialog. The text says Incus moves the evacuated instances back and starts them, and that new instances may be placed on it again. The name node-2 is typed and Restore member is available." width="720">
   </p>

2. **Confirm.** Type the server's name and choose **Restore member**. Incus moves the evacuated instances back and starts them. New instances may be placed on the server again.
3. **Wait for the server to show Online.**

## Check

1. **The server is Online** on **Servers → Members**.
2. **Each application's instances are on the servers you expect.**
3. **Each application's service addresses answer.**

## Move one module first

You can move a single module before an evacuation, or instead of one.

- **A virtual machine with "Keep running when moved"** (Studio, Properties, Availability) moves to another server while it runs. Open its instance in **Workloads → Instances** and choose **Move…**, or let the evacuation move it.
- **A container, or a virtual machine whose volumes are on its own server,** stops for the move. Choose **Move…** and tick **Allow a short stop**. Apelora copies the volumes and starts it on the new server.

## Spread replicas again

After an evacuation and a restore, or after a failure, two replicas of a stateless module can end up on the same server. Incus does not move them back apart. Apelora can.

1. **See what would move.** Open **Servers → Members**. Under the members, **Replica spread** lists each replica Apelora would move, from which server to which, and why. It is a dry run: nothing moves yet. If the list is not there, every module's replicas are already on servers of their own.
2. **Decide whether a short stop is acceptable.** A container, or a virtual machine without **Keep running when moved**, stops while it moves and starts on the other server (a few seconds for a container on the test cluster, about 25 seconds for a virtual machine). The module's other replicas keep serving. A virtual machine with **Keep running when moved** moves while it runs.
3. **Turn the moves on.** On the host that runs the worker, as root, add the setting to `/etc/apelora/apelora.env` and restart the worker:

   ```sh
   echo 'APELORA_REBALANCE=1' >>/etc/apelora/apelora.env
   systemctl restart apelora-deployment-worker
   ```

   Good: `systemctl is-active apelora-deployment-worker` says `active`. The worker that leads supervision now moves one replica per pass (every 30 seconds by default). It waits while a move is running, and for five minutes after a move failed.
4. **Watch it.** **Workloads → Operations** shows each `instance.move` job, and the audit trail records `application.replica.rebalance`. Good: **Replica spread** empties.
5. **Leave it on, or turn it off again** by removing the line and restarting the worker. With it on, Apelora spreads replicas again whenever they come to share a server.

## If something goes wrong

| What you see | Why | What to do |
|---|---|---|
| The dry run says no other member can take an instance | No other server is Online, or none has the instance's architecture | Bring another server with that architecture online, then try again. |
| “Incus 7.8 can leave instances in restricted projects stopped during evacuation.” | The server has an instance in a restricted project. Apelora has left it in place. | [Move each module separately](#move-one-module-first), then repeat the dry run. |
| The confirmation says the replicas were not taken out of their service addresses first | The wait ran out (see Details), or Apelora could not read the instances | Expect failed requests to those replicas for up to about ten seconds, until the load balancer's health check removes them. |
| After **Evacuate…** the server stays **Online** and its modules are stopped or still on it. On the server, `incus cluster evacuate` fails with `Setting "volatile.eth0.host_name" … is forbidden` | The cluster runs Incus 7.8. That release refuses to move an instance out of a restricted project during an evacuation, and Apelora's projects are restricted. | In **Workloads → Instances**, restart only the modules that were running before the evacuation. Then move each module off the server yourself, as in [Move one module first](#move-one-module-first), and do the work without evacuating. Apelora is tested with Incus 7.7. |
| A moved replica is still stopped | Incus moved it but has not started it yet | Wait. If it is still stopped 60 seconds later, the replica supervisor starts it. |
| The `network.sync` job says `waiting for <replica> on <member> to answer <instance> on <member> at port <port>` | The moved replica runs, but an instance on another server cannot reach it yet. It stays out of its service address, and the other replicas serve | Wait up to two minutes. If it keeps appearing, check the network path between the two servers named ([A network incident](network-incident.md)). |

## Details

**Taking replicas out of service first.** Before Incus moves anything, Apelora removes this server's replicas from their service addresses, so that no request goes to a replica that is about to stop. A replica whose service has no other replica keeps serving until it stops. This takes a few seconds per application. Restoring does the same for the replicas that will move back. A moved replica rejoins its service address once it runs on its new server, has its address, and answers an instance on another server that connects to it. It waits at most 120 s for that answer, then rejoins anyway. After it rejoins, the instances on other servers keep checking it, every 10 s for five minutes and then once per supervision pass; a replica they stop reaching while its own server still does is taken out until it answers again (`application.replica.unreachable` in the audit log). The member-failure page, Details, "Joining a service address", has how both checks work.

| Setting or timing | Default | What it does |
|---|---|---|
| `APELORA_DRAIN_WAIT_SECS` | 30 s | The longest Apelora waits for replicas to leave their service addresses. `0` skips this step. If time runs out, the evacuation goes ahead and says so |
| `APELORA_SUPERVISE_SECS` | 30 s | How often the worker checks whether a moved replica runs and has its address |
| Start after a move | 60 s | How long a moved but stopped replica is left for Incus to start, before the supervisor starts it |
| Health check removal | about 10 s | How long requests to a stopped replica can fail if it was not taken out first |

**How Incus decides.** What Incus does with each instance comes from the instance's `cluster.evacuate` mode. With `auto`, Incus moves the instance while it is stopped. A volume that cannot move makes Incus stop the instance on this server until restore. The replica supervisor does not start a replacement for an instance on a server that is not Online.

**Through the API.** Set the variables first:

```sh
API=https://apelora.example        # the control plane
TOKEN=...                          # an API token
MEMBER=node-2
```

| Action | Command |
|---|---|
| Dry run | `curl -sS -H "Authorization: Bearer $TOKEN" "$API/api/v1/cluster/members/$MEMBER/evacuation"` |
| Evacuate | `curl -sS -H "Authorization: Bearer $TOKEN" -H "Content-Type: application/json" -d "{\"confirm\":\"$MEMBER\"}" -X POST "$API/api/v1/cluster/members/$MEMBER/evacuate"` |
| Restore | `curl -sS -H "Authorization: Bearer $TOKEN" -H "Content-Type: application/json" -d "{\"confirm\":\"$MEMBER\"}" -X POST "$API/api/v1/cluster/members/$MEMBER/restore"` |

**Permissions and audit.** Evacuate and restore both need `cluster.evacuate`. They are audited as `cluster.member.evacuate` and `cluster.member.restore`.

**The whole sequence.**

```mermaid
sequenceDiagram
  autonumber
  actor A as Administrator
  participant C as Control plane
  participant W as Worker (network sync, supervisor)
  participant L as Load balancer (OVN)
  participant I as Incus
  A->>C: Evacuate node-2 (typed name)
  C->>W: record drains, queue a network sync per application
  W->>L: leave node-2's replicas out of the service addresses
  C-->>C: wait until synced (at most APELORA_DRAIN_WAIT_SECS)
  C->>I: evacuate node-2
  I->>I: move each instance to another member (a container stops first) and start it
  Note over W,I: a moved replica that is still stopped is Incus's to start for 60 s
  W->>I: next pass: replica runs on its new member with its address
  W->>L: replica rejoins its service address
  A->>C: Restore node-2 (typed name)
  C->>W: drain the replicas that will move back, sync
  C->>I: restore node-2
  I->>I: move the evacuated instances back and start them
  W->>L: returning replicas rejoin once they run
```

## Before you rely on it

- Evacuating and restoring a server has been done on a test cluster of two servers, through the Fabric Console. Containers on local storage moved in about ten seconds and kept their addresses.
- Moving one module first has also been done on a test cluster.
- With Incus 7.8, the evacuation failed on a test cluster of four servers for every module in Apelora's projects (see the troubleshooting table). On the same cluster, the new check refused both an ordinary and a forced evacuation. The test container kept running on the same server. The full evacuation and restore procedure was tested with Incus 7.7 and earlier releases.

## Further reading

- [Moving modules and surviving failures](../design/mobility-and-ha.md).
