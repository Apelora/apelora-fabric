# ADR 0039 — Packages and files inside a running module

Status: **accepted** (2026-12-26, owner's standing instruction: decide by best practice and record it) · Date: 2026-12-26

## Context

The Linux classes had a setting *Extra packages* that changed nothing, and the only way to bring a
file into a module was to paste it into a terminal. Both need a program to run inside the instance.

## Decision

**Packages**

1. **The class names the setting** (`runtime.packages`). The Studio sends the names as `packages` of the
   instance. The Studio and the control plane check them: at most 50, each of letters, digits and
   `. _ + -`, starting with a letter or a digit. So a name is never an option, a path or a package file. dnf reads a version in `a-1.2`, which cannot be told from a name; that changes only the module's own system.
2. **The worker installs them as root through Incus**, once the instance runs, with the guest's own
   package manager: `apt-get`, `dnf`, `apk` or `zypper`, whichever answers. Every argument is fixed or a
   checked name, and no shell reads them.
3. **What is installed is recorded on the instance** (`user.apelora.packages`) after the manager
   succeeded. The planner compares the design with it. A rebuild clears it first, so the packages are
   installed again.
4. **A longer list is applied in place** (plan action `install`, job `instance.packages`). A name that is
   taken out is not removed, and the plan says so. Removing a package can take others with it.
5. **Retries are safe.** Installing what is there changes nothing, and each step is fenced by the job's
   lease. An unknown name fails the job at once. A mirror that does not answer is tried again. The error
   ends with the manager's last lines, and the instance keeps running.

**Files**

6. **A copy is a terminal session in another form**, with the same rule at every point: `instance.console`,
   an approval of its own in production, people only, the same checks of the instance, the same limit of
   requests and of how many at once, the same off switch, and the access checked again while it runs.
7. **It runs as the session's user**, as a fixed script that gets the path as an argument. Incus's own
   file interface is not used, because it acts as root and follows links that the module may have placed.
8. **An incoming file is written under another name and renamed** once every byte is there. A copy that
   breaks off changes nothing. An existing file is replaced only when the person asks for it, and it keeps
   its permissions. What is at the path is looked at again just before the rename.
9. **The bytes are streamed and never stored.** The audit trail has the person, the instance, the path,
   the direction, the number of bytes and their SHA-256. `APELORA_CONSOLE_FILE_MAX_MIB` limits the size.

## Alternatives

- **Cloud-init.** Not every image has it, it runs only at the first start, and its errors stay inside.
- **Building an image with the packages.** Right for many instances, but it needs a place to build and
  keep images. An image of one's own (ADR 0034) already serves that.
- **Incus's file interface with a user id.** The id sets the owner of the file, not the rights of the copy.
- **File transfer inside the terminal.** It needs a program in every image, and the audit trail could not
  say which file moved.

## Consequences

- Two modules made on different days can have different versions of a package.
- The module needs *Web and DNS*, or a mirror that it can reach. The plan warns when it has neither.
- Files are copied one at a time. A folder is packed first, in a terminal.
- Windows modules have neither. The Fabric Console has no dialog for files yet.
- The host name setting is still kept in the design only.

## Amendment 1: a refused copy gives its approval back (2026-12-27)

A copy that the module refuses before a byte is stored or sent (the folder does not exist, the file
exists already, there is no such file, no permission, too large) gives its approval back. The approval
and the audit row that says so (`approvalGivenBack`) change together, and the approval still ends 30
minutes after it was given. A copy that broke off, or failed for another reason, has used it up.

The person can then learn with one approval which paths exist. The same approval would have opened a
terminal, which shows more. Each try is recorded, and the limit on requests holds.
