# The deploy identity cannot see its project

Use this page when Apelora can no longer use an Incus project it deploys into. You give Apelora's deploy identity access to the project again, without widening what it may do.

The deploy identity is the client certificate the control plane and the worker use to reach Incus. It is restricted to a list of projects.

## Before you start

- A root shell on a cluster member.
- `jq`, to read the certificate's current project list.

## What you see

Any of these:

- **Servers → Preflight** reports "project `<name>` is not visible to Apelora's Incus identity".
- Deployments fail with "User does not have permission for project".
- Instance lists are empty, although the instances exist in Incus.

## Why it happens

A common cause is that the project was deleted and created again. When Incus deletes a project, it removes that project from the list of every restricted certificate. A running Incus server can go on allowing access by the project's name for a while. Access disappears when it rebuilds its list of identities, for example when a member goes offline.

## Give the project back

1. **Set the variables.** Use the deploy identity's fingerprint and the project to restore:

   ```sh
   FP=<deploy identity fingerprint>     # incus config trust list shows it, under the name apelora-deploy
   PROJECT=apelora
   ```

2. **Look at the certificate's projects.**

   ```sh
   incus config trust show "$FP"
   ```

   You should see the `projects:` list. If it already contains `$PROJECT`, this page does not apply: see [troubleshooting](troubleshooting.md).

3. **Add the project back, and keep the others.** This command reads the current list, adds the project and writes the list back:

   ```sh
   PROJECTS=$(incus query "/1.0/certificates/$FP" | jq -c --arg p "$PROJECT" '.projects + [$p] | unique')
   incus query -X PATCH "/1.0/certificates/$FP" --data "{\"projects\": $PROJECTS}"
   ```

4. **Check.** **Servers → Preflight** passes the project check. **Workloads → Instances** (or `GET /api/v1/instances`) lists the project's instances again.

Never make the deploy identity unrestricted to work around this. A restricted certificate cannot see or change anything outside its projects, and the worker, which uses it most, must not hold full control of the cluster.

## If the project is an environment's project

For a project that Apelora created for an environment, look at the environment on **Identity & Access → Tenancy & quotas**. If it shows as not prepared, **Prepare Incus project** adds the grant again. See [tenancy and quotas](tenancy-quotas.md).

## Before you rely on it

- The fix has been used on a test cluster. The cause was seen there too: a project deleted and created again, and access lost when a member went offline.

## Further reading

- [ADR 0003](../adr/0003-incus-identities-and-cluster-join.md): why the deploy identity is restricted.
