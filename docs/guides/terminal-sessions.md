# Terminal sessions into instances

Open a terminal into a running module from the Fabric Console or the Studio, copy a file into or out of it, get approval in production, and see or end open sessions. You need to be signed in with permission to open terminals.

That permission is called `instance.console`. The **Instance Access** role includes it, and so do the project administrator and organisation owner roles. A [terminal as root](#work-as-root) needs another one. Automation identities and API tokens never get a session: only a signed-in person does. The full rules are in [Identity and authorization, section 7](../architecture/IDENTITY-AND-AUTHORIZATION.md#7-interactive-access-to-modules-terminal-powershell).

## Open a terminal

1. In the Fabric Console, find the instance in one of two places:
   - **Applications**: choose **Show details** on the application, then **Terminal…** on the instance. This needs only permission to see the application.
   - **Instances**: choose **Terminal…** on any instance Apelora created for an application. Seeing this list needs permission to view the cluster (`cluster.view`).

   The terminal dialog opens and says *Checking what you may open…*.
2. Choose a session if the dialog lists several. It shows the limits for that session. If the choice is unavailable, the dialog shows **Not available** and the reason (see [troubleshooting](#troubleshooting)).
3. Choose **Open terminal** or the button for the [client you selected](#application-clients). The dialog says *Connecting…*, then **Connected**.
4. Work in the terminal. It has the keyboard focus, and Tab and Escape go to the program running in it. To reach the dialog's buttons with the keyboard, press **Ctrl+Shift+X** (on a Mac too: Control, not Command). Focus moves to **End session** and the session keeps running; Shift+Tab goes back into the terminal.
5. Choose **End session** when you are done. The dialog shows why the session ended, and **Close** closes it.

### From the Studio

1. Open the deployed application's **Designer** tab.
2. Right-click a module and look under **Instance access**. You can also choose the terminal icon in its header. The menu lists the sessions the control plane reports for that module. A disabled entry explains why you cannot use it.
3. Choose **Open terminal…** for a Linux shell, an [application client](#application-clients) or **Open PowerShell…** for a Windows guest with PowerShell enabled. If a submenu opens, choose the replica you need.
4. Check the instance name in the dialog before you open the session. If the entry says *needs approval*, follow the [approval steps](#production-ask-for-approval-first).

The **Monitoring** tab offers the same choices beside each replica. The same access rules apply in the Studio and the Console. Catalog tiles and undeployed modules have no instance to connect to.

### Application clients

Each Linux replica can have different programs. Apelora checks the files and their execute permissions for the session user. It checks again before issuing a ticket. A client can be available even when there is no shell.

| Studio menu | What opens |
|---|---|
| **Open Valkey CLI…** | `valkey-cli` connects to the instance on port 6379. Type `PING` and press Enter. A local server that accepts the request replies `PONG`. |
| **Open psql…** | `psql` asks for a password to connect to PostgreSQL on the same instance. |
| **Open MySQL client…** | `mysql` or the compatible `mariadb` client asks for a password to connect to the local server. |

An installed client does not guarantee a running service or a database account. The SQL clients use their default user and database settings. If you need a different user, open a shell and specify the user in the client. Enter passwords only at a trusted password prompt.

## Work as root

A terminal runs as an ordinary user, who cannot install a program or read the module's secrets. To set up a program in a Linux module, open a terminal as root.

**Before you start:** you need the permission `instance.root`. The **Instance Administrator** role has it, together with everything Instance Access allows. Project administrators and organisation owners have it too.

1. Right-click the module on the **Designer** tab and choose **Open terminal as root…**. The **Monitoring** tab has the same button beside each replica. In the Fabric Console, choose **Terminal as root** in the terminal dialog.
2. In production, ask for an [approval](#production-ask-for-approval-first). It is for root: an approval for an ordinary terminal does not open it.
3. Choose **Open terminal as root**. Type `id` and press Enter: the answer starts with `uid=0(root)`.

To copy a file as root, tick **Copy as root** in the [Copy a file](#copy-a-file) dialog. A new file then belongs to root, and a file that replaces another keeps its owner.

- Root can read the module's secrets. Give the role only to people who may know them.
- Every user of the module can read a new file that you copy as root. If it holds a password, change that in a terminal as root: `chmod 600 <file>`.
- What you change stays on the module's disk, also after a restart. A rebuild starts from the image again, so keep a note of what you did.
- If you do not see the entry, you do not have the permission, or every terminal runs as root already (`APELORA_CONSOLE_UID=0`).

## Copy a file

You can copy a file into or out of a running Linux module, from the Studio. Whoever may open a terminal in the module may copy files.

1. Open the application's **Monitoring** tab and choose **Copy a file** beside the instance. You can also right-click the module on the **Designer** tab and choose **Copy a file…**.
2. Choose the direction: **Into the module** or **Out of the module**.
3. For a file that goes in, choose it from your computer. The dialog says how large it may be.
4. Enter the path in the module, for example `/tmp/settings.conf`. For a file that goes in, the folder must exist.
5. In production, ask for an [approval](#production-ask-for-approval-first) in the same dialog. Each copy uses one. If the copy is refused before it starts, for example because the folder does not exist, the message ends with *the approval is still good*: correct the path and try again.
6. Choose **Copy into the module** or **Download the file**. The dialog says what was copied, and its size.

What to know:

- A copy has the rights of an ordinary terminal session. The default user can write to `/tmp`, but not to `/etc`. If you may [work as root](#work-as-root), tick **Copy as root** to write anywhere.
- A file that is there already is replaced only if you tick **Replace a file that is there already**.
- The new file appears only when all of it has arrived. If you choose **Stop** or the connection breaks, the module keeps what it had.
- The new file belongs to the session's user, or to root with **Copy as root**, with mode 0644. A file that replaces another keeps its permissions.
- You can copy three files at once by default, as many as you can have sessions open.
- To copy a folder, pack it into one file first, for example with `tar`.

## Production: ask for approval first

In a production environment another person approves each terminal session before you open it. An approval works once, within 30 minutes, for that one instance. It covers a shell and every application client on that instance, whichever one the request was made for, so approve it as you would approve a shell. A terminal or a copy as root needs an approval of its own (`instance.root`).

1. In the Fabric Console, open the terminal dialog. It shows **Approval needed**.
2. Type why you need access in **Why do you need access?**, then choose **Request approval**. The dialog shows *Waiting for approval*.
3. Ask a person who may approve to open Identity & Access → **Policies & approvals** → Approvals, where your request appears.
4. Wait. The dialog checks again every few seconds. Choose **Check now** to check at once. When it says **Approved**, **Open terminal** becomes available.
5. Choose **Open terminal**. The approval is sent with the request and is then used up.

If you already have an approved request for that instance that has not been used, the dialog picks it up.

In the Studio, look for *needs approval*. Enter a reason and choose **Request approval**. The Studio fills in **Approval id**. Ask a project administrator or organisation owner to approve the request. Once they confirm, choose **Open terminal** or **Open PowerShell**. If you already have approval for this instance, enter its ID in **Approval id**. If the approval was used or the request was rejected, choose **Ask again**.

## The Sessions page

Identity & Access → **Sessions** shows who is inside which instance now, and lets you end a session. The page is offered to people who may open terminals (`instance.console`, `instance.root`) or remote desktops (`instance.desktop`), or who may operate an application (`application.operate`), anywhere.

- **Open now** lists your own sessions and those on applications you operate: who, which instance, when it started, when they last typed, and how long it has left. The time left is the idle limit unless they type, or the absolute limit. The list refreshes every 10 seconds.
- **End session** closes a session at once, after you confirm. The person sees *Ended by an administrator or from the sessions list.* You may end your own sessions, and any session on an application you may operate.
- **History from the audit trail** shows past sessions: requested, opened, ended with the reason and how long it lasted, and refused. It is read-only. It needs permission to read the audit trail (`audit.read`) for the application.

## How it is protected

- You open a session only through Apelora. The browser never connects to the server the instance runs on.
- Linux shells and clients run as user 1000 and group 1000 by default. Check which permissions these IDs have in your image. Only a [terminal as root](#work-as-root) runs as user 0, and the audit trail says so (`runsAs`).
- A session reads no start-up file and keeps no history. Its home directory is its working directory (`/tmp` by default), which other programs in the instance can write, so the shell and the clients are started without key-binding files and with their history turned off.
- Asking for sessions is limited to 10 requests a minute for each person. A request refused because the program is missing counts too.
- A session ends after 15 minutes without typing, and after 60 minutes in any case.
- Your access is checked again every 30 seconds. If your role is removed, the session ends.
- Each person may have at most 3 sessions or unused tickets at a time.
- A file copy follows the same rules. It counts as one of the 10 requests, it stops when your access ends, and it may last at most as long as a session.
- For a file copy, the audit trail records who, which instance, the path, the direction, the size and a checksum (SHA-256). The content is never recorded.
- The audit trail records who, which instance, which program, when, why the session ended and how many bytes moved. What you type or see is never recorded.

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

When remote desktop is available, the Studio shows *Open the desktop tunnel from the Fabric Console.*

## Settings and details

| What | Default | Setting |
|---|---|---|
| Terminal sessions on or off | on | `APELORA_CONSOLE_ACCESS` (`disabled` turns them off) |
| User and group for Linux sessions, other than as root | 1000 and 1000 | `APELORA_CONSOLE_UID`, `APELORA_CONSOLE_GID` |
| No typing for this long ends a session | 900 s (15 min), 30 s to 1 day | `APELORA_CONSOLE_IDLE_SECS` |
| Absolute limit of a session | 3600 s (60 min), 60 s to 8 h | `APELORA_CONSOLE_MAX_SECS` |
| Sessions and unused tickets per person | 3, 1 to 20 | `APELORA_CONSOLE_MAX_SESSIONS` |
| The largest file that can be copied | 64 MiB, 0 to 1024 | `APELORA_CONSOLE_FILE_MAX_MIB` (`0` turns copying off) |
| PowerShell for Windows modules | off | `APELORA_CONSOLE_POWERSHELL=enabled` |
| Remote desktop for Windows modules | off | `APELORA_RDP_GATEWAY=enabled` |
| Browser origins besides the API's own host | none | `APELORA_ALLOWED_ORIGINS` |
| A ticket is valid for | 60 s, once, from the page that asked | fixed |
| Access is checked again every | 30 s | fixed |
| An approval is valid for | 30 min, once, for one instance | fixed |

**API.** A session starts with a single-use ticket from `POST /api/v1/applications/{name}/instances/{instance}/remote-sessions`, then a websocket to `/api/v1/remote-sessions/connect`. The Studio and the Console use the same two requests.

A file goes in with `PUT` and comes out with `GET` on `/api/v1/applications/{name}/instances/{instance}/file?path=…`. The body is the file itself. `PUT` needs a `Content-Length`, and takes `replace=true`. With `asRoot=true` either one runs as root. A terminal as root is the session kind `root-terminal`. In the audit trail, look for `file.request`, `file.copy` and `file.denied`.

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

- A session runs in the control plane process that opened it, and ends when that process stops. The Sessions page lists the sessions of every process and ends any of them within about a second. After a crash, a session can stay on the list for up to 45 seconds.
- A session ends within 30 seconds when its person loses the permission, when their account is disabled, or when the way they signed in is turned off. Groups from an identity provider or a directory are the exception: they keep the value they had at sign-in, so a person removed from such a group keeps the session until it reaches its maximum time. To cut them off at once, end the session or disable the account.
- Sessions need sign-in. A control plane in development mode (`DATABASE_URL=`) checks origins and tickets but never opens a shell.
- The terminal writes `<style>` elements while it runs, so both screens' content security policy sets `$apelora_style_elements` to `'unsafe-inline'` in `infra/serve/apelora.conf`. Scripts stay limited to the site's own files.

## Troubleshooting

| What you see | Why | What to do |
|---|---|---|
| *No supported shell is executable by the session user* | The image has no supported shell in a standard location or the user cannot run it | Choose an available client or use an image with an executable shell |
| *Cannot verify the program on this instance right now* | Incus cannot confirm the program’s file permissions in time | Check that the instance is reachable. For a virtual machine, wait for the guest agent to start. Try again |
| *The client is missing or the session user cannot run it* | The program changed after the menu opened | Reopen the session menu after the next refresh |
| *Not available: You do not have instance.console on this application.* | No role with permission to open terminals on that application | Ask for the Instance Access role on its project or application |
| *Not allowed: …* after **Request approval** | You lack permission to request approvals (`approval.request`) on that application | Ask for a role that includes it. Instance Access does |
| *Not available: The instance is stopped; start the application first.* | Sessions open only into running instances | Start the application |
| *The control plane cannot read Incus right now, so it cannot tell whether the instance is running. Try again in a moment.* | Incus cannot be reached, so the instance's state is unknown | Try again. Check the [Health page](../runbooks/health-page.md) |
| *Not available: Its cluster member cannot be reached.* | The server the instance runs on is offline | See [a server fails](../runbooks/member-failure.md) |
| *you already have the most sessions allowed; close one first* | You have 3 sessions or unused tickets open | End one on the Sessions page |
| There is no **Copy a file** button | Copying is turned off, the module runs Windows, or you may not open a terminal there | Ask an administrator about `APELORA_CONSOLE_FILE_MAX_MIB`, or for the Instance Access role |
| A copy is refused for the file or its folder | The session's user may not read the file or write to the folder | Use `/tmp`, or tick **Copy as root** |
| There is no **Open terminal as root…** | You do not have `instance.root` on that application | Ask for the Instance Administrator role on its project or application |
| *… exists already* | A file has that path | Choose another path, or tick **Replace a file that is there already** |
| A large file is refused with `413` by the web server | The proxy's files are from an earlier release, which limit every request to 4 MB | Install the current `api-proxy.conf` ([install Apelora, step 7](installing-apelora.md#7-serve-the-studio-and-the-console)) |
| *Not available: The remote desktop gateway is not set up on this control plane.* | Remote desktop is off | Ask an administrator to set `APELORA_RDP_GATEWAY=enabled` |
| The terminal never connects | The websocket was refused, usually by the origin check | Check that the proxy passes `Upgrade` and `Host`, or list the origin in `APELORA_ALLOWED_ORIGINS` |
| The tunnel says *Apelora refused the session (401 …)* | The ticket was used, expired, or issued to another page | Ask for a new one in the Console and paste it within a minute. Keep `--origin` as the dialog shows it |
| The tunnel says *--listen must be a loopback address: the tunnel is for this computer only* | The tunnel only serves this computer | Use `127.0.0.1:<port>` |
| **Mock · no real instance** in the dialog | The control plane runs with a simulated cluster, as in development | The shell is a labelled fake. Nothing runs on a server |

## Before you rely on it

- A local account has opened a Debian shell and Valkey CLI through the Studio on the Incus test cluster.
- The SQL clients have been checked with simulated instances only. No session has used sign-in through a live identity provider.
- PowerShell and remote desktop remain untested on Windows guests.
- Copying files has been used through the Studio on a real test cluster: into two Linux containers and a virtual machine, out of one, replaced, stopped halfway, with files of up to 60 MiB. The approval for a copy in production has been checked with simulated instances only.
- Open a session on a test application before you rely on it.
