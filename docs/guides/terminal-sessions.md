# Terminal sessions into instances

Open a terminal into a running module from the Fabric Console or the Studio, get approval in production, and see or end open sessions. You need to be signed in with permission to open terminals.

That permission is called `instance.console`. The **Instance Access** role includes it, and so do the project administrator and organisation owner roles. Automation identities and API tokens never get a session: only a signed-in person does. The full rules are in [Identity and authorization, section 7](../architecture/IDENTITY-AND-AUTHORIZATION.md#7-interactive-access-to-modules-terminal-powershell).

## Open a terminal

1. In the Fabric Console, find the instance in one of two places:
   - **Applications**: choose **Show details** on the application, then **Terminal…** on the instance. This needs only permission to see the application.
   - **Instances**: choose **Terminal…** on any instance Apelora created for an application. Seeing this list needs permission to view the cluster (`cluster.view`).

   The terminal dialog opens and says *Checking what you may open…*.
2. Read the dialog. When you may open a terminal, it lists how the session is limited and offers **Open terminal**. When you may not, it shows **Not available** and the reason (see [troubleshooting](#troubleshooting)).
3. Choose **Open terminal**. The dialog says *Connecting…*, then **Connected**.
4. Work in the terminal. It has the keyboard focus, and Tab and Escape go to the program running in it. To reach the dialog's buttons with the keyboard, press **Ctrl+Shift+X** (on a Mac too: Control, not Command). Focus moves to **End session** and the session keeps running; Shift+Tab goes back into the terminal.
5. Choose **End session** when you are done. The dialog shows why the session ended, and **Close** closes it.

From the Studio, open an application that is deployed and right-click one of its modules. Choose **Open terminal… (*instance*)**. When the module has several replicas, choose the instance from the submenu. The application's **Monitoring** tab offers the same entry for each instance. Both open the same kind of session, with the same rules, as the Console.

## Production: ask for approval first

In a production environment another person approves each terminal session before you open it. An approval works once, within 30 minutes, for that one instance.

1. Open the terminal dialog as above. It shows **Approval needed**.
2. Type why you need access in **Why do you need access?**, then choose **Request approval**. The dialog shows *Waiting for approval*.
3. Ask a person who may approve to open Identity & Access → **Access policies** → Approvals, where your request appears.
4. Wait. The dialog checks again every few seconds. Choose **Check now** to check at once. When it says **Approved**, **Open terminal** becomes available.
5. Choose **Open terminal**. The approval is sent with the request and is then used up.

If you already have an approved request for that instance that has not been used, the dialog picks it up.

In the Studio, an entry that needs approval says *· needs approval*.

## The Sessions page

Identity & Access → **Sessions** shows who is inside which instance now, and lets you end a session. The page is offered to people who may open terminals (`instance.console`) or remote desktops (`instance.desktop`), or who may operate an application (`application.operate`), anywhere.

- **Open now** lists your own sessions and those on applications you operate: who, which instance, when it started, when they last typed, and how long it has left. The time left is the idle limit unless they type, or the absolute limit. The list refreshes every 10 seconds.
- **End session** closes a session at once, after you confirm. The person sees *Ended by an administrator or from the sessions list.* You may end your own sessions, and any session on an application you may operate.
- **History from the audit trail** shows past sessions: requested, opened, ended with the reason and how long it lasted, and refused. It is read-only. It needs permission to read the audit trail (`audit.read`) for the application.

## How it is protected

- You open a session only through Apelora. The browser never connects to the server the instance runs on.
- The shell runs as an ordinary user (uid 1000), not as root.
- A session ends after 15 minutes without typing, and after 60 minutes in any case.
- Your access is checked again every 30 seconds. If your role is removed, the session ends.
- Each person may have at most 3 sessions or unused tickets at a time.
- The audit trail records who, which instance, when, why the session ended and how many bytes moved. What you type or see is never recorded.

These limits are settings; see [settings and details](#settings-and-details).

## Remote desktop (Windows modules)

Remote desktop is off unless an administrator turns it on (`APELORA_RDP_GATEWAY=enabled`). You need permission to open remote desktops (`instance.desktop`) on the application. In production, another person approves first, as for a terminal.

1. Install `apelora-desktop-tunnel` on your computer. It is the `apelora-desktop-tunnel-…` archive of a release. On other systems, build it with `cargo build --release -p apelora-desktop-tunnel`.
2. In the Fabric Console, choose **Terminal…** on the Windows instance. Pick **Remote desktop**, then choose **Connect with RDP**. The dialog shows a command and a ticket.
3. Run the command the dialog shows. When it asks, paste the ticket. The ticket works once, for about a minute.
4. Connect your remote desktop client to the address the tunnel prints. It is a free port on `127.0.0.1`.
5. Check the certificate Windows presents before you sign in. Your client and Windows encrypt the session between them, and Apelora passes it on without decrypting it. If you accept a certificate you have not checked, your protection depends on everything in between being trustworthy.

Do not run the tunnel on a computer other people are signed in to. Until your client connects, anyone on that computer could connect to the port first and take your session.

The session ends when you disconnect, after 15 minutes without input, or at 60 minutes, like a terminal. It appears on the Sessions page. The module's remote desktop port is never published: the control plane reaches it from inside the Windows guest.

In the Studio, the right-click menu lists the remote desktop with the hint *Open it from the Fabric Console: it uses the desktop tunnel on your computer*.

## Settings and details

| What | Default | Setting |
|---|---|---|
| Terminal sessions on or off | on | `APELORA_CONSOLE_ACCESS` (`disabled` turns them off) |
| User and group the shell runs as | 1000 and 1000 | `APELORA_CONSOLE_UID`, `APELORA_CONSOLE_GID` |
| No typing for this long ends a session | 900 s (15 min), 30 s to 1 day | `APELORA_CONSOLE_IDLE_SECS` |
| Absolute limit of a session | 3600 s (60 min), 60 s to 8 h | `APELORA_CONSOLE_MAX_SECS` |
| Sessions and unused tickets per person | 3, 1 to 20 | `APELORA_CONSOLE_MAX_SESSIONS` |
| PowerShell for Windows modules | off | `APELORA_CONSOLE_POWERSHELL=enabled` |
| Remote desktop for Windows modules | off | `APELORA_RDP_GATEWAY=enabled` |
| Browser origins besides the API's own host | none | `APELORA_ALLOWED_ORIGINS` |
| A ticket is valid for | 60 s, once, from the page that asked | fixed |
| Access is checked again every | 30 s | fixed |
| An approval is valid for | 30 min, once, for one instance | fixed |

**API.** A session starts with a single-use ticket from `POST /api/v1/applications/{name}/instances/{instance}/remote-sessions`, then a websocket to `/api/v1/remote-sessions/connect`. The Studio and the Console use the same two requests.

**Browser origins.** The websocket accepts a page only from the control plane's own host name, or from an origin listed in `APELORA_ALLOWED_ORIGINS`. There is no wildcard.

- **Recommended:** serve each screen on its own host name, and pass `/api/` to the control plane with the browser's `Host` header kept (`infra/serve/apelora.conf`). Each page's origin is then the host the control plane sees, and nothing needs listing.
- **When the API is reached under another host name**, for example because the proxy rewrites `Host` or a load balancer sits in between, list both screens by origin:

  ```sh
  APELORA_ALLOWED_ORIGINS=https://studio.example.internal,https://console.example.internal
  ```

- **Development:** the development servers of the Studio (`http://127.0.0.1:5173`) and the Console (`http://127.0.0.1:5174`) pass `/api` on, websockets included, with `Host` kept. They work without configuration. To list them explicitly, as for a proxy that rewrites `Host`:

  ```sh
  APELORA_ALLOWED_ORIGINS=http://127.0.0.1:5173,http://127.0.0.1:5174
  ```

  Any other origin, such as `http://127.0.0.1:5175` or `http://localhost:5174`, is refused with `403 origin_not_allowed`.

**For administrators:**

- Sessions are kept in the control plane's memory. A restart ends them all, and with several control plane replicas each lists only its own.
- Sessions need sign-in. A control plane in development mode (`DATABASE_URL=`) checks origins and tickets but never opens a shell.
- The terminal writes `<style>` elements while it runs, so both screens' content security policy sets `$apelora_style_elements` to `'unsafe-inline'` in `infra/serve/apelora.conf`. Scripts stay limited to the site's own files.

## Troubleshooting

| What you see | Why | What to do |
|---|---|---|
| *Not available: You do not have instance.console on this application.* | No role with permission to open terminals on that application | Ask for the Instance Access role on its project or application |
| *Not allowed: …* after **Request approval** | You lack permission to request approvals (`approval.request`) on that application | Ask for a role that includes it. Instance Access does |
| *Not available: The instance is stopped; start the application first.* | Sessions open only into running instances | Start the application |
| *The control plane cannot read Incus right now, so it cannot tell whether the instance is running. Try again in a moment.* | Incus cannot be reached, so the instance's state is unknown | Try again. Check the [Health page](../runbooks/health-page.md) |
| *Not available: Its cluster member cannot be reached.* | The server the instance runs on is offline | See [a server fails](../runbooks/member-failure.md) |
| *you already have the most sessions allowed; close one first* | You have 3 sessions or unused tickets open | End one on the Sessions page |
| *Not available: The remote desktop gateway is not set up on this control plane.* | Remote desktop is off | Ask an administrator to set `APELORA_RDP_GATEWAY=enabled` |
| The terminal never connects | The websocket was refused, usually by the origin check | Check that the proxy passes `Upgrade` and `Host`, or list the origin in `APELORA_ALLOWED_ORIGINS` |
| The tunnel says *Apelora refused the session (401 …)* | The ticket was used, expired, or issued to another page | Ask for a new one in the Console and paste it within a minute. Keep `--origin` as the dialog shows it |
| The tunnel says *--listen must be a loopback address: the tunnel is for this computer only* | The tunnel only serves this computer | Use `127.0.0.1:<port>` |
| **Mock · no real instance** in the dialog | The control plane runs with a simulated cluster, as in development | The shell is a labelled fake. Nothing runs on a server |

## Before you rely on it

- Terminal sessions have been tested against a simulated Incus. They have not yet been opened into a real instance, a Windows guest or through a live identity provider.
- Remote desktop has never reached a Windows guest.
- Open a session on a test application before you rely on it.
