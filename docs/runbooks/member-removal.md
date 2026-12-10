# Remove a server from the cluster for good

Use this page when a server is retired, replaced or reinstalled, and it can still be reached. You empty it, move or delete what is left on it, and then remove it from the cluster.

A server that is down and will not come back is a different case. Apelora does not remove an unreachable member, because Incus can only force that. See [A server fails](member-failure.md#a-member-that-will-not-return).

## Before you start

- You have the `cluster.manage` permission (the Fabric Administrator role). Evacuating needs `cluster.evacuate`, which the same role holds.
- The control plane has Apelora's administrator identity for Incus (`APELORA_INCUS_ADMIN_CLIENT_CERT` and `APELORA_INCUS_ADMIN_CLIENT_KEY`).
- For copying volumes, you have a root shell on a cluster member.
- The cluster has at least one other member that is Online.

The names in the picture are examples.

## Remove the server

1. **Evacuate the member.** Follow [Maintenance on a server](member-maintenance.md) up to the end of its evacuation. Incus moves the instances away. An instance whose volumes are on this member stops in place and stays there. You should see the member as **Evacuated** on **Servers → Members**.
2. **Open the removal check.** On **Servers → Members**, choose **Remove…** on the evacuated member. The dialog lists the instances still on the member, and the application volumes recorded on it.
   - If the dialog lists nothing, go to step 5.
   - If it lists instances or volumes, go to step 3.
3. **Copy any volume you need to keep.** On a member, set the pool, the volume, its Incus project, the member it is on and the file to write, then export it:

   ```sh
   POOL=local
   VOLUME=shop-db-data
   PROJECT=apelora
   MEMBER=node-4
   FILE=/srv/exports/shop-db-data.tar.gz
   incus storage volume export "$POOL" "$VOLUME" "$FILE" --project "$PROJECT" --target "$MEMBER"
   ```

4. **Remove the module from its design, then delete its kept volume.** See [An application's volumes](volumes.md). Then choose **Remove…** again. The check runs again.
5. **Read the warnings.** They name:
   - a cluster that would keep fewer than three database members ("the cluster keeps 2 database members (fewer than three): losing one more member can stop it");
   - replicas that would have fewer servers to spread over;
   - that the server must be reinstalled and enrolled to be used again.

   If the cluster would keep fewer than three database members, add a server first ([Add a server to the cluster](member-join.md)), unless you accept the risk.

<p align="center">
  <img src="../screenshots/49-console-remove-member-1440x900.png" alt="Remove node-4 from the cluster dialog. Warnings say the cluster would keep 2 database members, 2 members would remain for replicas, and the server must be reinstalled and enrolled to be used again. The name node-4 is typed and Remove member is available." width="720">
</p>

6. **Type the member's name and choose Remove member.**

   **Warning:** the server stops being a cluster member for good. This cannot be undone.

   You should see the member disappear from **Servers → Members**. On **Servers → Machines and join tokens**, its machine shows **Left the cluster**.

## Afterwards

Incus resets the removed server to a standalone server. To use it again:

1. Reinstall it first if its hardware was replaced or repaired.
2. Choose **Approve again** on its machine row, and enrol it. See [Add a server to the cluster](member-join.md).

## If something goes wrong

The removal is refused while anything blocks it. The dialog says why.

| What you see | Why | What to do |
|---|---|---|
| evacuate it first, so Incus moves its instances away | The member is still Online, not evacuated. | Evacuate it (step 1). |
| it is Offline: Incus can remove it only by force … | The member cannot be reached. | Follow [A server fails](member-failure.md#a-member-that-will-not-return). |
| … instances are still on it … | An evacuation leaves instances whose volumes are on the member stopped in place. | Move or delete them (steps 3 and 4). |
| application volumes are on it and would be lost … | Volumes recorded on the member. | Copy their data elsewhere and delete them first (steps 3 and 4). |
| it is the only member of the cluster | A cluster cannot remove its last member. | Nothing to remove. |
| no other member is online | There is nowhere for the cluster to continue. | Bring another member back first. |

## Details

**The same check and removal through the API.** Set the control plane's address, an API token and the member's name first:

```sh
API=https://apelora.example
TOKEN=<an API token>
MEMBER=node-4
```

The check (a dry run, changes nothing):

```sh
curl -sS -H "Authorization: Bearer $TOKEN" \
  "$API/api/v1/cluster/members/$MEMBER/removal"
```

**Warning:** the next command removes the member for good.

```sh
curl -sS -H "Authorization: Bearer $TOKEN" -H "Content-Type: application/json" \
  -d "{\"confirm\":\"$MEMBER\"}" \
  -X POST "$API/api/v1/cluster/members/$MEMBER/remove"
```

**Permissions and audit.** The check needs `cluster.view`. The removal needs `cluster.manage` and the administrator identity. It is audited as `cluster.member.remove`.

## Before you rely on it

- This procedure has removed a server from a test cluster of four virtual machines. The cluster kept three database members, and the same machine was approved, enrolled and admitted again.
- Removing a server that holds a database role (a voter) from the Console has not been tried yet. Read the warnings, and keep at least three database members.
