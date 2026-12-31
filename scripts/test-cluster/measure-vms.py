#!/usr/bin/env python3
# SPDX-License-Identifier: AGPL-3.0-only
"""What virtual machines cost on the disposable test cluster (T2 in
docs/development/PRODUCTION-LIKE-TESTS.md, issue #16): deploys COUNT of them as one application
through the installed Apelora, waits until each has started and has an address, reads their
memory, disk and CPU while they are idle, and deletes them again. The application itself stays,
archived.

  measure-vms.py                      # what would be done, and whether there is room; changes nothing
  measure-vms.py --apply [--count 10] [--idle 60] [--save FILE]

It uses the environment of the application named by --beside (default module-uses), and the lab
and the token that soak.py uses. It refuses when a member would keep less than 2 GiB of memory
or 5 GiB of disk with a fair share of the machines.
"""

import argparse
import importlib
import json
import math
import subprocess
import sys
import time
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

import soak

load = importlib.import_module("measure-load")
HERE = Path(__file__).resolve().parent
APP = "vm-size"
MIB = 1048576
LIMIT = 512  # MiB of memory of each: the module's default

ROOM = "echo $(awk '/MemAvailable/ {print int($2 / 1024)}' /proc/meminfo) $(df -m --output=avail /var/lib/incus | tail -1)"
# Of every machine of the application: where it is, its state, whether its agent gave an address, disk in bytes.
SEEN = r"""
incus query "/1.0/instances?recursion=2&project=$1" </dev/null | python3 -c '
import json, sys
for i in json.load(sys.stdin):
    if i["config"].get("user.apelora.application") != sys.argv[1]: continue
    s = i.get("state") or {}
    net = [a["address"] for n, c in (s.get("network") or {}).items() if n != "lo" for a in c["addresses"] if a["family"] == "inet" and a["scope"] == "global"]
    print(json.dumps([i["name"], i["location"], i["status"], (net or [None])[0] if (s.get("processes") or -1) > 0 else None, ((s.get("disk") or {}).get("root") or {}).get("usage")]))
' "$2"
"""


def every_member(script):
    with ThreadPoolExecutor(len(soak.MEMBERS)) as pool:
        return dict(zip(soak.MEMBERS, pool.map(lambda v: soak.on(v, script), soak.MEMBERS)))


def room():
    return {vm: tuple(map(int, text.split())) for vm, text in every_member(ROOM).items()}


def machines(project):
    return [json.loads(line) for line in soak.on(soak.PLANE, SEEN, project, APP).splitlines()]


def open_jobs():
    return [j for j in soak.api("GET", "/jobs?limit=100")["items"] if j["status"] in ("pending", "running")]


def settle(seconds):
    end = time.time() + seconds
    while time.time() < end:
        if not open_jobs():
            return
        time.sleep(3)
    sys.exit(f"jobs still run after {seconds} s: " + ", ".join(sorted({j['kind'] for j in open_jobs()})))


def deploy(body):
    soak.api("POST", f"/applications/{APP}/deployments", body)


def main():
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    p.add_argument("--apply", action="store_true")
    p.add_argument("--count", type=int, default=10)
    p.add_argument("--idle", type=int, default=60, help="seconds between the two readings")
    p.add_argument("--beside", default="module-uses")
    p.add_argument("--save")
    o = p.parse_args()
    beside = soak.api("GET", f"/applications/{o.beside}")["application"]["environment"]
    project = beside["incusProject"]
    share = math.ceil(o.count / len(soak.MEMBERS))
    before = room()
    print(f"{o.count} virtual machines of {LIMIT} MiB in {project}, about {share} on each member")
    for vm, (memory, disk) in before.items():
        print(f"  {vm}: {memory} MiB of memory and {disk} MiB of disk free")
        if memory - share * (LIMIT + 50) < 2048 or disk - share * 1024 < 5120:
            sys.exit(f"{vm} has no room for {share}")
    if machines(project):
        sys.exit(f"{APP} has instances already: an earlier run was not cleaned up")
    if not o.apply:
        print("dry run: --apply deploys, measures and deletes them")
        return
    if open_jobs():
        sys.exit("Apelora is working on something else; try again when no job runs")
    known = {a["name"]: a for a in soak.api("GET", "/applications?includeArchived=true")["items"]}
    if APP not in known:
        soak.api("POST", "/applications", {"name": APP, "environmentId": beside["id"], "description": "Virtual machines, measured and deleted (measure-vms.py)"})
    elif known[APP]["archived"]:
        soak.api("POST", f"/applications/{APP}/restore")
    body = json.loads(subprocess.run(["npx", "tsx", str(HERE / "measure-vms.ts"), APP, project, str(o.count)], cwd=HERE.parents[1], check=True, capture_output=True, text=True).stdout)
    result = {"before": before}
    try:
        began, up, seen = time.time(), {}, []
        deploy(body)
        while time.time() - began < 900 and len(up) < o.count:
            seen = machines(project)
            for name, _, status, address, _ in seen:
                if status == "Running" and address and name not in up:
                    up[name] = round(time.time() - began, 1)
            time.sleep(2)
        if len(up) < o.count:
            sys.exit(f"only {len(up)} of {o.count} had an address after 900 s: " + json.dumps(seen))
        times = sorted(up.values())
        print(f"with an address and a running agent: first after {times[0]:.0f} s, half after {times[len(times) // 2]:.0f} s, all after {times[-1]:.0f} s")
        settle(300)
        time.sleep(30)
        first = {vm: json.loads(t) for vm, t in every_member(load.READ).items()}
        time.sleep(o.idle)
        last = {vm: json.loads(t) for vm, t in every_member(load.READ).items()}
        after, seen = room(), machines(project)
        disk = {name: usage for name, _, _, _, usage in seen}
        rows = []
        for vm, r in last.items():
            for name, now in r["containers"].items():
                short = name.split("_", 1)[-1]
                was = first[vm]["containers"].get(name)
                if short in disk and was:
                    rows.append((vm, short, now["own"] / MIB, (now["cpu"] - was["cpu"]) / 1000 / (r["at"] - first[vm]["at"]), (disk[short] or 0) / MIB))
        print(f"\n{'member':18}{'machine':20}{'memory MiB':>11}{'CPU, 1/1000':>13}{'disk MiB':>10}")
        for row in sorted(rows):
            print(f"{row[0]:18}{row[1]:20}{row[2]:>11.0f}{row[3]:>13.1f}{row[4]:>10.0f}")
        print()
        for vm in soak.MEMBERS:
            n = sum(r[0] == vm for r in rows)
            print(f"{vm}: {n} machines, {before[vm][0] - after[vm][0]} MiB of memory less available than before, {before[vm][1] - after[vm][1]} MiB of disk")
        result |= {"up": up, "rows": rows, "after": after}
        if o.save:
            Path(o.save).write_text(json.dumps(result, indent=1))
        if len(rows) != o.count:
            sys.exit(f"measured {len(rows)} of {o.count}")
    finally:
        settle(300)
        began = time.time()
        deploy(body | {"modules": []})
        settle(600)
        left = machines(project)
        print(f"deleted in {time.time() - began:.0f} s" if not left else f"STILL THERE: {[m[0] for m in left]}")
        if not left:
            soak.api("POST", f"/applications/{APP}/archive")


if __name__ == "__main__":
    main()
