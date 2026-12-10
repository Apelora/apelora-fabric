# Add a server to the cluster

Use this page to add a new server to a running cluster. You register the server in Apelora, approve it, run the enrolment script on it, and then admit it once its checks pass. After that, Incus can place instances on it.

## Before you start

- You are a Fabric Administrator in the Fabric Console, or you have an API token with the `fabric-admin` role.
- The control plane has Apelora's administrator identity for Incus (`APELORA_INCUS_ADMIN_CLIENT_CERT` and `APELORA_INCUS_ADMIN_CLIENT_KEY`).
- You have a root shell on the new server.
- The new server:
  - runs the same Incus release as the cluster (the pin is in `upstream.lock.yaml`);
  - has not been initialised (`incus admin init` has not been run) and has no instances;
  - can reach the cluster address of every member on port 8443.

The server's state is shown on **Servers → Machines and join tokens**. It moves through **Not approved**, **Waiting to join**, **Joined, not admitted** and **In service**.

## Add the server

1. **Register the machine.** In the Fabric Console, open **Servers → Machines and join tokens**. Type the server's name in the cluster, add a note if you like (for example "Rack 2, slot 7"), and choose **Add machine**. You should see the machine listed as **Not approved**.
2. **Approve it.** Choose **Approve** on the machine's row. Apelora shows the join token and the command to run, once. Use **Copy token** and keep it ready for step 6. The state is now **Waiting to join**.
3. **Check the token's lifetime.** The token works once and expires after the cluster's `cluster.join_token_expiry`. Keep that setting at 1 hour or less. If the token expires before you use it, the state shows **Token expired**: choose **Approve again** for a new one.
4. **Copy the enrolment script to the new server.** The script is `scripts/enrol/enrol-member.sh` in the Apelora repository.
5. **Run the script as root.** On the new server, set the member name and its cluster address, then run the script:

   ```sh
   NAME=node-4
   ADDRESS=10.0.0.14
   sudo bash enrol-member.sh --name "$NAME" --address "$ADDRESS" --pool-size 20GiB
   ```

   - If the cluster uses OVN networks, add `--ovn-remote tcp:<OVN database address>:6642 --ovn-encap-ip "$ADDRESS"`.
   - If the storage pool is on a disk rather than a file, use `--member-config <file>` instead of `--pool-size`. Do not pass both (see Details).
6. **Paste the join token when the script asks for it.** The token is not shown as you paste it. You should see `enrol: joined the cluster as node-4`. In the Fabric Console, the machine is now **Joined, not admitted**. Incus places nothing on it yet.
7. **Run the admission checks.** Choose **Check and admit…** on the machine's row. Apelora lists each check as **Passed**, **Warning**, **Failed** or **Not checked**. If a check failed, fix it on the server and choose **Check again**.
8. **Admit the server.** When no check has failed, choose **Admit server**. The state is now **In service**, and Incus may place new instances on it.
9. **If the cluster uses OVN networks, test a connection between servers.** Start a test instance on the new member, on the application network, with `incus launch <image> <test-name> --target "$NAME"`. From it, `ping` an instance on another member, and resolve `<instance>.incus`. Delete the test instance afterwards.

## If the server never joins

| What you see | What to do |
|---|---|
| The machine stays **Waiting to join** and you will not enrol it now | Choose **Withdraw approval**. The token stops working. |
| You no longer want the machine at all | Choose **Remove…** on its row. |
| The machine shows the warning "it joined without being held from placement" | The server joined without being held out of placement, so Incus may already place instances on it. Run the admission checks at once with `GET /api/v1/machines/<name>/admission`. The Console offers no button for a server that is already in service. |
| The script stops with `enrol: this server is already a cluster member` or `enrol: this server already has instances; a joining server must be empty` | Use a freshly installed server. |
| The script stops with `Incus … is too old` or `kernel … is too old` | Upgrade Incus or the kernel (see Details for the minimum versions). |

## Details

**What the enrolment script does.** It checks that Incus is 7.0 or later and the kernel is 6.12 or later. It points the server's OVN controller at the OVN database (when you pass `--ovn-remote`). It joins the cluster with the token. Then it holds the new member out of automatic placement (`scheduler.instance=manual`) until you admit it.

**The join token.** The script reads the token from standard input. At a terminal it asks for it and does not echo it. In automation, pass it on standard input, never on the command line. Apelora never stores, logs or audits the token.

**Storage pool options.**

| Option | Use it when | What it does |
|---|---|---|
| `--pool-size 20GiB` | The cluster's `local` pool is a file on the server's disk (a loop pool) | Answers Incus's two questions for the `local` pool: the size, and an empty source, so Incus creates the file |
| `--member-config <file>` | The pool is on a disk | Passes your answers as YAML, one list item per key (for example `source: /dev/nvme1n1` for the pool `local`) |

**Admission checks.** Member online, Incus version, kernel version, architecture, storage pools and networks created on the member. The Incus version is a warning when it is older than the release that fixed the published security advisories. OVN on the member and the clock are shown as **Not checked**: Incus does not report them.

**The same steps through the API.**

| Step | Request |
|---|---|
| Register | `POST /api/v1/machines` with `{"name": "<name>"}` |
| Approve | `POST /api/v1/machines/<name>/approve` |
| Run the checks | `GET /api/v1/machines/<name>/admission` |
| Admit | `POST /api/v1/machines/<name>/admit` |
| Withdraw approval | `DELETE /api/v1/machines/<name>/approval` |
| Remove the machine | `DELETE /api/v1/machines/<name>` |

**Audit.** Each step is recorded: `machine.register`, `machine.approve`, `machine.approval.withdraw`, `machine.admit` and `machine.remove`.

## Before you rely on it

- This procedure has added a fourth server to a test cluster of virtual machines. Two other servers joined with a bare join token, without the machine record.
- The OVN test in step 9 is the one the test cluster uses.

## Further reading

- [Node enrolment](../design/node-enrolment.md): the design behind these steps.
- [ADR 0003](../adr/0003-incus-identities-and-cluster-join.md): Incus identities and join tokens.
