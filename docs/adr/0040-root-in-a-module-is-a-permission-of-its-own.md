# ADR 0040 — Root in a module is a permission of its own

Status: **accepted** (2026-12-27, owner's standing instruction: decide by best practice and record it) · Date: 2026-12-27

## Context

A terminal in a Linux module runs as user 1000. That user cannot install a service, add an account or
read `/etc/apelora/secrets`, so nobody could set up a program of their own in a Linux module. The only
way out was `APELORA_CONSOLE_UID=0`, which makes every terminal of every person in the installation a
root terminal. We found this on the lab, by setting up a small web application as a customer would.

## Decision

1. **A terminal as root is a kind of session** (`root-terminal`), beside the terminal. It has the same
   tickets, limits, checks and audit trail (ADR 0036). It runs as user and group 0, starts in `/`, and
   reads no start-up file.
2. **It needs a permission of its own, `instance.root`.** Holding `instance.console` is not enough. In
   production it needs an approval of `instance.root`: the person who approves sees that it is for root,
   and an approval for a terminal does not open it. An access policy that asks for an approval of
   `instance.console` holds for root too.
3. **A file is copied as root** with `asRoot=true`, under the same permission and approval. A new file
   belongs to root. A file that is replaced keeps its owner and its permissions, or is not replaced.
   The copy enters the folder once and works on the open file, never on its name: whoever may write to
   that folder could otherwise put a link there and have root give away the file it leads to.
4. **Who holds it.** Project administrators and organisation owners, who hold every permission of their
   scope, the platform super administrator, and the new predefined role **Instance Administrator**:
   Instance Access and root. The first three get it with the upgrade, and need no approval outside
   production. Instance Access and custom roles stay as they were. Service identities, API tokens and
   personal tokens never hold it.
5. **The screens show it only to people who hold it.** For anybody else the menu has no such entry.
   Where `APELORA_CONSOLE_UID` is `0` there is no second entry either, because every terminal is root's.

## Alternatives

- **`sudo` in the module.** Most images have none, each would need its own rule, and the audit trail could
  not say who was root.
- **Root for everybody who may open a terminal.** Looking at a log would then need the most powerful
  right there is.
- **A setting for each module.** It would say where root is possible, not for whom.
- **Building an image with the program in it.** Better for a program that runs in many instances (ADR
  0034). It does not help the person who has one machine to set up.

## Consequences

- Root reads the secrets of the module it is in. People who may set secrets without seeing them, and who
  hold `instance.root`, can now read them in the modules that use them. In production a second person
  approves that.
- In a system container, root is an ordinary user of the server. In a virtual machine it is the root of
  that machine only.
- What is changed by hand is on the module's disk. A rebuild starts from the image again.
- A control plane of an earlier release refuses a ticket for a root terminal, because it does not know
  the kind. During a rolling upgrade the person asks again. It does not know `asRoot` either, and copies
  as the ordinary user.
- A new file has mode 0644, also when root copies it, so every user of the module can read it.
