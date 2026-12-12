# Network incidents (OVN)

Use this page when the application networks misbehave: the OVN central database is down, one server's OVN controller or tunnel is down, or the uplink cannot be reached. It says what keeps working, what stops, and what to do.

**OVN** (Open Virtual Network) is the software network that connects the modules. Apelora's application networks, access rules (ACLs), address sets and service addresses are OVN objects, and Incus manages them. OVN has a **central database** that holds this configuration, and an **OVN controller** on every member. Each controller keeps the network flows it has already installed, which is why running traffic often survives an outage.

## Before you start

- A root shell on the cluster members.
- The Fabric Console, with access to **Operations**. To evacuate a member you need `cluster.evacuate` (the Fabric Administrator role).

## The OVN central database is down

What you can expect while it is down:

- **Running applications keep working.** Requests to service addresses and connections between modules keep succeeding for the whole outage. Names keep resolving (`<instance>.incus`).
- **Changes wait.** A deployment is accepted, but creating its instances stalls: Incus waits on OVN for their network interfaces. The network sync stays queued. Nothing fails for good.
- **Recovery is automatic.** Once the database is back, the queued jobs finish within seconds, and new replicas start and join their service.

Steps:

1. **Check the database service.** On each member that runs the OVN central database:

   ```sh
   systemctl status ovn-central
   ```

   On Debian, `ovn-central` does nothing by itself. Check the two database services instead:

   ```sh
   systemctl status ovn-ovsdb-server-nb ovn-ovsdb-server-sb
   ```

2. **Check disk space and the logs** on that member, and fix what stopped the database.
3. **Start the database again.** On Debian:

   ```sh
   systemctl restart ovn-ovsdb-server-nb ovn-ovsdb-server-sb
   ```

   Elsewhere, `systemctl restart ovn-central`.
4. **Watch the queued jobs finish.** In the Fabric Console, open **Operations**. Queued instance and network jobs should finish by themselves within seconds.
5. **If a job ran out of attempts while OVN was down,** deploy the application again with the same design. The plan creates only what is missing.

To prevent this in production, run the OVN central database as a cluster on three members, with TLS. See [OVN networking](../guides/ovn-networking.md).

## One member's OVN controller or tunnel is down

The member's instances lose their connections to the other members. The member itself stays Online in Incus. The port checks of its service backends may still pass, because they run on the same member, so requests sent to its replicas can fail.

What Apelora does on its own: it keeps checking each replica in a service address from instances on other members. When they get no answer from a replica on this member, but still reach another replica, Apelora takes that replica out of its service address, so requests go to the others. The audit trail records `application.replica.unreachable`, naming the checking instance, its member, the port and the reason. Apelora never takes out the last replica that answers. The replica goes back by itself (`application.replica.reachable`) once the other members reach it again. [A server fails, Details](member-failure.md#details) has the exact rules.

1. **Check Open vSwitch on the member.**

   ```sh
   ovs-vsctl show
   ```

2. **Check the OVN controller service on the member.**

   ```sh
   systemctl status ovn-host
   ```

3. **If you cannot fix it quickly, evacuate the member** so its replicas move to other members. See [Maintenance on a server](member-maintenance.md). Restore the member once its controller and tunnel work again.

## Requests to a service address are refused while replicas join or leave

Clients of a service address get `Connection refused` for a share of their requests, while each replica answers on its own address and the Fabric Console shows every replica healthy.

What Apelora does on its own:

- A new replica joins a service address that other replicas already serve only 10 s after its address first appears. Until then the other replicas take all requests. On Incus 7.7, OVN refused every request it sent to a backend added two to three seconds after the backend's network came up, until the next change of the load balancer.
- A replica that is about to be deleted (for example when you scale down) leaves its service addresses first, then is deleted. The last replica of a service is deleted at once.
- A change that takes replicas out of a service address can still refuse new connections for up to half a second while OVN applies it.

If requests are still refused:

1. **Find which address refuses.** From an instance on the same network, request the service address and then each replica's own address. If every replica answers on its own address, the service address is at fault.

2. **Look at who sends the refusal.** On every member, capture the connection attempts to the service port (here port 80) for half a minute:

   ```sh
   timeout 30 tcpdump -ni any -e 'tcp port 80 and tcp[tcpflags] & (tcp-syn|tcp-rst) != 0'
   ```

   A reset sent from the service address within a millisecond of the client's SYN, on the client's own member, with no SYN reaching any replica, comes from OVN, not from the module.

3. **Make OVN apply the load balancer again.** Any change of the service's backends does that, and in the lab runs it ended the refusals. In Studio, raise the module's replicas by one and deploy. When the new replica has joined (10 s after it runs), lower the replicas again and deploy.

## The uplink is unreachable

The **uplink** is the network that connects the OVN networks to the outside.

- Traffic between modules, inside OVN, continues.
- Internet access, published applications, and anything else routed through the uplink stop.

Restore the uplink network. Apelora needs no action.

## Before you rely on it

- Only the central database outage has been tried, on a test cluster with one central database. The controller, tunnel and uplink cases are written from how OVN works.
- The refusals while replicas join or leave were reproduced and their fix tried on the four-member test cluster with Incus 7.7 (2026-12-12, scaling from two replicas to eight and back, with the members kept busy). The capture in step 2 was used there; step 3 is how those refusals ended, not a procedure tried on its own.

## Further reading

- [OVN networking](../guides/ovn-networking.md): setting up OVN with a clustered central database and TLS.
- [Service discovery](../adr/0004-service-discovery.md)
