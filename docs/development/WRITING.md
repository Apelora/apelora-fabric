# Writing documentation

How we write the pages people follow: runbooks, guides, and anything published on the website. The reader we write for is a junior system administrator. They know Linux and a shell. They do not know how Apelora works inside, and they must be able to follow a page without guessing.

Rules in [AGENTS.md](../../AGENTS.md) come first. In particular, write in your own words (No. 9) and never invent results (No. 1).

Coding agents apply this standard through the `technical-writing` skill (`.agents/skills/technical-writing/SKILL.md`), which adds the page types, the checks against the code and a checklist to run before pushing.

## The standard

1. **Start with the reader's situation.** The first lines say who the page is for and what they can do once they finish it. A short **Before you start** list follows: the role or permission they need, the access (a shell on a member, the Fabric Console), and the tools.
2. **Write short sentences with one idea each.** Do not chain clauses with semicolons. Do not put parentheses inside parentheses. If a sentence carries four facts, make it four sentences or a list.
3. **Use the plain word first and the technical name second.** For example: "the server leaves the cluster's database voters (`database` role)". Explain each term once, where it first appears, and use the same word for it from then on.
4. **Number the steps. Each step holds one action.** Give the exact command, or the exact label on screen in bold (**Evacuate…**). Then say what the reader should see. Where the reader has to choose, say so in the step: "If the member is still Offline, go to step 6."
5. **Keep reference detail out of the steps.** Limits, timings, environment variables, API paths, audit action names and Incus internals go in a table or in a **Details** section near the end. A step may point there: "(see Details for the timings)".
6. **Explain how Apelora works inside only when the reader needs it** to decide or to act, and then in one sentence.
7. **Put troubleshooting in a table** with three columns: what you see (the exact text), why it happens, and what to do.
8. **End with one "Before you rely on it" list.** It says in plain words what has been tried and what has not. Evidence labels (MOCK VERIFIED, REAL INCUS TESTED) and dates stay in [current-state.md](../architecture/current-state.md), not on the page.
9. **Make commands copyable.** Set variables first, with example values, then use them. Put a warning line before any command that deletes or overwrites something.
10. **Keep every fact.** Rewording a page must not drop a step, a limit, a setting, a warning or a caveat. Check each fact you reword against the code: commands and flags (the script itself), labels on screen (`apps/fabric-console`, `apps/studio`), API paths (`packages/api-client/openapi.json`) and settings ([SETTINGS.md](../architecture/SETTINGS.md), which is generated). If a fact turns out to be wrong, fix it and say so in the commit message.
11. **Do not send the reader elsewhere to finish the task.** Upstream documentation goes in a **Further reading** list at the end, never in a step. Links to our own design notes and ADRs also go there, unless the reader needs them to act.

## Page shape

Most runbooks fit this outline. Leave out a section that has nothing to say.

```markdown
# <What the reader is doing, or the situation they are in>

<Who this page is for and what they can do after it, in one or two sentences.>

## Before you start

- <Role or permission>
- <Access: a shell on a member, the Fabric Console>
- <Tools>

## <The procedure, or one section per situation>

1. **<Action>.** <Command or bold label.> You should see <result>.
2. ...

## If something goes wrong

| What you see | Why | What to do |
|---|---|---|

## Details

<Tables: settings, limits, timings, API paths, audit actions.>

## Before you rely on it

- <What has and has not been tried, in plain words.>

## Further reading

- <Design notes, ADRs, upstream documentation.>
```

Keep the file name, the title and every heading that other pages or the code link to (`grep -rn 'runbooks/<file>.md#' docs crates services apps tests`). If you must rename one, update every link, including the website's `content/docs.json` in the website repository.

## Before and after

From the runbook for adding a server, before:

> 3. **Enrol the server:** copy `scripts/enrol/enrol-member.sh` to it and run, as root, `bash enrol-member.sh --name <name> --address <its cluster address> --pool-size <size>`. `--pool-size 20GiB` is the sized loop pool named `local`: it answers `size` and an empty `source`, so Incus creates the loop file. A pool on a disk uses `--member-config <file>` instead (one YAML item per key; do not pass both). With OVN, add `--ovn-remote tcp:<ovn-db>:6642 --ovn-encap-ip <its address>`. Paste the token when asked (it is not echoed; pass it on standard input in automation — never on the command line). The script checks Incus ≥ 7.0 and kernel ≥ 6.12, configures the OVN controller, joins, and holds the member out of automatic placement (`scheduler.instance=manual`). State: *Joined, not admitted*.

After:

> 4. **Copy the enrolment script to the new server.** The script is `scripts/enrol/enrol-member.sh` in the Apelora repository.
> 5. **Run the script as root.** On the new server, set the member name and its cluster address, then run the script:
>
>    ```sh
>    NAME=node-4
>    ADDRESS=10.0.0.14
>    sudo bash enrol-member.sh --name "$NAME" --address "$ADDRESS" --pool-size 20GiB
>    ```
>
>    If the cluster uses OVN networks, add `--ovn-remote tcp:<OVN database address>:6642 --ovn-encap-ip "$ADDRESS"`. If the storage pool is on a disk rather than a file, use `--member-config <file>` instead of `--pool-size` (see Details).
> 6. **Paste the join token when the script asks for it.** The token is not shown as you paste it. You should see `enrol: joined the cluster as node-4`. In the Fabric Console, the machine's state is now **Joined, not admitted**.

And in the Details section, once: what the script checks (Incus 7.0 or later, kernel 6.12 or later), that it keeps the new server out of automatic placement until you admit it (`scheduler.instance=manual`), and how to pass the token in automation (on standard input, never on the command line).

## Checking a page before you commit

- Every link resolves, anchors included.
- Every label in bold appears in the Console or Studio source, spelt the same way.
- Every command, flag and API path exists in the code.
- `npm test` passes. Some tests read the documentation, for example stated counts of alert rules.
- The website imports runbooks and guides from this repository. Its page titles come from each page's first heading. See the website repository's `content/docs.json` for slugs, labels and summaries.
