# Your first application

Go from an empty canvas to NGINX running as two replicas, then stop it and tidy up. You need an Apelora installation you may deploy to, and a way to sign in, such as an API token.

The token needs a role that may deploy, such as `operator`. To create one, see [signing in](signing-in.md).

No cluster yet? You can follow along in two ways:

- **The test cluster.** [Testing without hardware](testing-without-hardware.md) starts a disposable Incus cluster on your workstation, with the control plane and the worker.
- **The simulated cluster.** Nothing is installed but the repository. Every step below works, but nothing really runs, and the screens say *mock*. The commands are in [running it on the simulated cluster](#running-it-on-the-simulated-cluster).

## 1. Sign in to the Studio

1. Open the Studio. The header chip says **This browser · not connected**.
2. Choose the chip. The dialog **Connect to a control plane** opens.
3. Sign in with your organisation's identity provider or your Apelora account. Or choose **Use an access token instead** and paste your token.
4. Choose **Connect**.

You see the chip turn green and say **Control plane · *your name***. The **Applications** list now comes from the control plane.

## 2. Create the application

1. Choose **New application**.
2. Type `hello-web` as the **Name**. Use lowercase letters, digits and hyphens. The name cannot change later, because the instances are named after it.
3. Under **Where it lives**, choose the project and environment to deploy into. A new installation has one: `default / Default · Default`.
4. Under **Start from**, choose **A blank canvas**.
5. Choose **Create application**.

You see the Designer open on an empty canvas. The breadcrumb says *Applications / hello-web / Designer*, with **All changes saved**.

If **Where it lives** is empty, you have no environment you may create applications in. Ask an administrator.

## 3. Add NGINX

1. Type `nginx` in **Search modules**, in the catalog on the left.
2. Drag the **NGINX** tile onto the canvas, or click it.

You see a module named `nginx-01`. It has an input `in` on the left and outputs on the right. The validation chip at the bottom left reports one error: *nginx-01: required input "in" is not connected.* Something must send NGINX its requests.

## 4. Connect a gateway

A gateway stands for the outside world. What a gateway is cabled to becomes reachable from outside the application.

1. Add a **Gateway** from the catalog.
2. Drag from the gateway's output `lan`, on its right, to the input `in` of `nginx-01`, on its left.

You see a cable labelled `http`, and the validation chip says **No issues**.

The gateway itself is never deployed. It only marks what is published. Publishing works only when the installation has a network uplink and a range of service addresses. Otherwise the review in step 7 says *not published*, and everything else works the same. See [designing in the Studio](studio.md#cables-and-what-they-become).

## 5. Give NGINX two replicas

1. Double-click `nginx-01`. The Properties window opens on **General**.
2. Set **Availability → Replicas** to `2` and press Enter.
3. Leave **Resources (request)** at 1 vCPU and 512 MiB, and close the window.

You see the header's capacity chip say whether two replicas fit: **Capacity: fits on one server** or **fits across servers**. On the simulated cluster it starts with *Mock ·*.

## 6. Publish a version

1. Choose **Publish version…** in the header.
2. Type a label, such as `first try`.
3. Choose **Publish**.

You see *Published version 1.* The draft is now frozen as version 1. Later edits do not change it.

## 7. Deploy it and read the plan

1. Choose **Applications** in the breadcrumb.
2. On the `hello-web` card, choose **Deploy…**. Keep **Version 1** and choose **Review deployment**.

   You see the dialog *Deploy version 1 of hello-web*. It lists `nginx-01` with *× 2 replicas*, and `gateway-01` as *Design only*. Under **Setup** it asks for `gateway-01 · Public DNS name` and `nginx-01 · Server name`. Leave them as they are.
3. Choose **Preview changes**.

   You see two rows, `hello-web-nginx-01` and `hello-web-nginx-01-r2`. Each says **Create** and *not deployed yet*. Nothing has changed yet.
4. Choose **Deploy 2 changes**.

   You see *Revision 1 saved*. The dialog follows both jobs until they succeed. A message says *Deployed version 1 of hello-web*.
5. Choose **Close**.

## 8. Watch it run

1. Look at the `hello-web` card on the list. Its status goes to **Running**, and its health counts the replicas.
2. Choose **Open**, then the **Designer** tab.

   You see the header say *Live · 2 running*. On the simulated cluster it says *Mock data*. `nginx-01` has a green dot.
3. Hover the dot. It lists each replica, the server it runs on and its service address.

The **Monitoring** tab lists both instances with their location and health.

## 9. Shut it down and start it again

1. On the list, choose **Shut down** on `hello-web`. The dialog explains that each instance is asked to shut down and its data is kept.
2. Choose **Shut down**.

   You see the status go through **Stopping** to **Stopped**. **Start** becomes available.
3. Choose **Start**.

   You see the status go back to **Running**.

## 10. Tidy up

1. Choose **Shut down** again and wait for **Stopped**.
2. Open the application and go to **Settings**.
3. Choose **Archive application…**, then **Archive**.

You see `hello-web` leave the list. **Show archived** finds it again.

Its drafts and versions are kept, and so are its stopped instances. **Restore application** on its Settings tab brings it back. A running application cannot be archived: you would see *stop the application before archiving it*.

## Next

- [Designing in the Studio](studio.md): modules, ports, cables, settings, volumes and validation.
- [Deploying and updating applications](deploying-applications.md): the plan in detail, updates and rollbacks, Restart, Stop and Migrate.

## If it goes wrong

| What you see | Why | What to do |
|---|---|---|
| The connect dialog refuses the token | It was mistyped, revoked or has expired | Create a new one ([signing in](signing-in.md)) |
| **Deploy…** is greyed out | You are not connected, or nothing is published yet. Its tooltip says which | Connect, then publish (step 6) |
| *The Apelora control plane is not reachable…* | The control plane is not running | Start it ([the control plane or the worker is down](../runbooks/api-outage.md)) |
| Jobs stay *queued* | No worker is running | Start the worker, or the control plane with its built-in worker as shown below |
| A job fails with an Incus error | The deploy identity cannot use its project, or the cluster is full | See [deploy identity](../runbooks/deploy-identity.md) and [troubleshooting](../runbooks/troubleshooting.md) |
| You may not deploy or operate | Your role does not include it | Ask for the Application Operator role on the project |

## Running it on the simulated cluster

Run each command from the repository's top folder, each long-lived one in its own terminal:

```sh
docker compose -f infra/dev/compose.yaml up -d                                    # the development database
APELORA_MOCK_WORKER=1 cargo run -p apelora-control-plane --features dev-worker    # the control plane, with a worker on a simulated Incus
npm run dev                                                                       # the Studio at http://127.0.0.1:5173
cargo run -p apelora-control-plane -- token create --name me --role fabric-admin  # a token, shown once
```

Nothing runs on a server. The screens say *mock* wherever they show the cluster.
