# Your first application

This tutorial takes you from an empty canvas to NGINX running as two replicas, then stops it and tidies up. You need an Apelora installation you may deploy to and a way to sign in, such as an API token with the operator role.

No cluster yet? Two ways to follow along:

- **The test cluster** on your workstation: [testing without hardware](testing-without-hardware.md) starts a disposable Incus cluster, the control plane and the worker.
- **The simulated cluster**, nothing installed but the repository: start the development database (`docker compose -f infra/dev/compose.yaml up -d`), then the control plane with a worker inside it on simulated Incus, `APELORA_MOCK_WORKER=1 cargo run -p apelora-control-plane --features dev-worker`, and the Studio, `npm run dev` (it opens at `http://127.0.0.1:5173`). Create a token with `cargo run -p apelora-control-plane -- token create --name me --role fabric-admin`; it is shown once. Every step below works, but nothing really runs, and the screens say *mock*.

## 1. Sign in to the Studio

Open the Studio. The header chip says **This browser · not connected**. Choose it; the dialog **Connect to a control plane** opens. Sign in with your organisation's identity provider or your Apelora account, or choose **Use an access token instead** and paste your token as `<token>`. Choose **Connect**.

Expected: the chip turns green and says **Control plane · *your name***. The **Applications** list now comes from the control plane. If the token is refused, see [signing in](signing-in.md).

## 2. Create the application

Choose **New application**. Fill in:

- **Name:** `hello-web` (lowercase letters, digits and hyphens; it cannot change later, because the instances are named after it);
- **Where it lives:** the project and environment to deploy into. A new installation has one, `default / Default · Default`;
- **Start from:** **A blank canvas**.

Choose **Create application**.

Expected: the Designer opens on an empty canvas, and the breadcrumb says *Applications / hello-web / Designer* with **All changes saved**. If **Where it lives** is empty, you have no environment you may create applications in; ask an administrator.

## 3. Add NGINX

Type `nginx` in **Search modules** in the catalog on the left, and drag the **NGINX** tile onto the canvas (or click it).

Expected: a module named `nginx-01` with an input `in` on the left and outputs on the right. The validation chip at the bottom left reports one error: *nginx-01: required input "in" is not connected.* Something must send it requests.

## 4. Connect a gateway

A gateway stands for the outside world: what it is cabled to becomes reachable from outside the application. Add a **Gateway** from the catalog, then drag from its output `lan` (right) to the input `in` of `nginx-01`. Inputs are on the left of a module, outputs on the right.

Expected: a cable labelled `http`, and the validation chip says **No issues**. The gateway itself is never deployed; it only marks what is published. Publishing works only where the installation has a network uplink and a range of service addresses; otherwise the review in step 7 says *not published* and everything else works the same. The details are in [designing in the Studio](studio.md#cables-and-what-they-become).

## 5. Give NGINX two replicas

Double-click `nginx-01`. In the Properties window, on **General**, set **Availability → Replicas** to `2` and press Enter. Leave **Resources (request)** at 1 vCPU and 512 MiB. Close the window.

Expected: the header's capacity chip says whether two replicas fit (**Capacity: fits on one server** or **fits across servers**). With the simulated cluster it starts with *Mock ·*.

## 6. Publish a version

Choose **Publish version…** in the header, give a label such as `first try`, and choose **Publish**.

Expected: *Published version 1.* The draft is now frozen as version 1; later edits do not change it.

## 7. Deploy it and read the plan

Choose **Applications** in the breadcrumb. On the `hello-web` card choose **Deploy…**, keep **Version 1**, and choose **Review deployment**.

Expected: the dialog *Deploy version 1 of hello-web* lists `nginx-01` with *× 2 replicas*, and `gateway-01` as *Design only*. Under **Setup**, `gateway-01 · Public DNS name` and `nginx-01 · Server name` are asked now; leave them as they are.

Choose **Preview changes**. Expected: two rows, `hello-web-nginx-01` and `hello-web-nginx-01-r2`, each **Create**, *not deployed yet*. Nothing has changed yet.

Choose **Deploy 2 changes**.

Expected: the dialog says *Revision 1 saved* and follows both jobs until they succeed. A toast says *Deployed version 1 of hello-web*. Choose **Close**.

## 8. Watch it run

On the list, the card's status goes to **Running** and its health counts the replicas. Choose **Open**, then the **Designer** tab.

Expected: the header says *Live · 2 running* (with the simulated cluster: *Mock data*), and `nginx-01` has a green dot. Hover the dot: each replica, the server it runs on, and its service address. The **Monitoring** tab lists both instances with their location and health.

## 9. Shut it down and start it again

On the list, choose **Shut down** on `hello-web`. The dialog explains that each instance is asked to shut down and its data is kept; choose **Shut down**.

Expected: the status goes through **Stopping** to **Stopped**, and **Start** becomes available. Choose **Start**: the status goes back to **Running**.

## 10. Tidy up

1. Choose **Shut down** again and wait for **Stopped**.
2. Open the application, go to **Settings**, choose **Archive application…**, then **Archive**.

Expected: `hello-web` leaves the list (**Show archived** finds it). Its drafts and versions are kept, and so are its stopped instances; **Restore application** on its Settings tab brings it back. Archiving a running application is refused with *stop the application before archiving it*.

## Next

- [Designing in the Studio](studio.md): modules, ports, cables, settings, volumes and validation.
- [Deploying and updating applications](deploying-applications.md): the plan in detail, updates and rollbacks, Restart, Stop and Migrate.

## If it goes wrong

| You see | Why | What to do |
|---|---|---|
| The connect dialog refuses the token | It was mistyped, revoked or has expired | Create a new one ([signing in](signing-in.md)) |
| **Deploy…** is greyed out | Not connected, or nothing published yet; its tooltip says which | Connect, then publish (step 6) |
| *The Apelora control plane is not reachable…* | The control plane is not running | Start it ([the control plane or the worker is down](../runbooks/api-outage.md)) |
| Jobs stay *queued* | No worker is running | Start the worker, or the control plane with `APELORA_MOCK_WORKER=1` as above |
| A job fails with an Incus error | The deploy identity cannot use its project, or the cluster is full | [Deploy identity](../runbooks/deploy-identity.md), [troubleshooting](../runbooks/troubleshooting.md) |
| You may not deploy or operate | Your role does not include it | Ask for the Application Operator role on the project |
