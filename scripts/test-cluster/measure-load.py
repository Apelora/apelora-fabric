#!/usr/bin/env python3
# SPDX-License-Identifier: AGPL-3.0-only
"""What the modules on the disposable test cluster use while they serve the traffic of soak.py
(T2 in docs/development/PRODUCTION-LIKE-TESTS.md, issue #16). Reads only: it changes nothing on
the members, and one reading takes each of them well under a second.

  measure-load.py [--minutes 10] [--every 60] [--save FILE]

Memory is what the kernel counts for the container's control group (for a virtual machine: its QEMU process): `own` is anonymous, shared and kernel
memory, which cannot be given back; `cache` is file cache, which can. CPU is the time used between
the first and the last reading, in thousandths of one CPU. Rates come from the test's own log.
"""

import argparse
import collections
import json
import re
import statistics
import sys
import time
from concurrent.futures import ThreadPoolExecutor

import soak

READ = r"""
python3 - <<'PY'
import glob, json, os, re, time
def table(path):
    return {k.rstrip(":"): int(v) for k, v, *_ in (l.split() for l in open(path)) if v.isdigit()}
found = {}
for d in glob.glob("/sys/fs/cgroup/lxc.payload.*"):
    try:
        m, c = table(d + "/memory.stat"), table(d + "/cpu.stat")
        found[d.split("lxc.payload.", 1)[1]] = {"own": m["anon"] + m["kernel"] + m["shmem"], "cache": m["file"] - m["shmem"], "cpu": c["usage_usec"]}
    except (OSError, KeyError):
        pass  # it stopped while it was read
# A virtual machine is one QEMU process: its guest's memory, as far as the guest touched it.
for p in glob.glob("/proc/[0-9]*/cmdline"):
    try:
        args = open(p).read().split("\0")
        if "qemu-system" in args[0]:
            s = dict(l.rstrip("\n").split(":\t", 1) for l in open(p.replace("cmdline", "status")) if ":\t" in l)
            t = open(p.replace("cmdline", "stat")).read().rsplit(")", 1)[1].split()
            found[args[args.index("-name") + 1]] = {"vm": True, "cache": 0,
                "own": (int(s["RssAnon"].split()[0]) + int(s["RssShmem"].split()[0])) * 1024,
                "cpu": (int(t[11]) + int(t[12])) * 1000000 // os.sysconf("SC_CLK_TCK")}
    except (OSError, KeyError, ValueError, IndexError):
        pass
daemons = {}
for p in glob.glob("/proc/[0-9]*/status"):
    try:
        s = dict(l.rstrip("\n").split(":\t", 1) for l in open(p) if ":\t" in l)
        if s["Name"] in ("incusd", "ovn-controller", "ovs-vswitchd", "ovn-northd", "ovsdb-server", "apelora-control", "apelora-deploym", "postgres", "nginx") and \
           "lxc.payload" not in open(p.replace("status", "cgroup")).read():
            daemons[s["Name"]] = daemons.get(s["Name"], 0) + int(s["RssAnon"].split()[0]) * 1024
    except (OSError, KeyError, ValueError):
        pass
mem = table("/proc/meminfo")
cpu = [int(x) for x in open("/proc/stat").readline().split()[1:9]]
print(json.dumps({"at": time.time(), "containers": found, "daemons": daemons, "total": mem["MemTotal"] * 1024,
                  "available": mem["MemAvailable"] * 1024, "busy": sum(cpu) - cpu[3] - cpu[4], "ticks": sum(cpu),
                  "cpus": os.cpu_count()}))
PY
"""
# Answered requests of each service in a time window, from the log of the test's own traffic.
ANSWERED = r"""
[ -f /var/lib/apelora-soak/requests.log ] || exit 0
awk -v a="$1" -v b="$2" 'NF == 4 && $1 >= a && $1 < b && $3 ~ /^[23]/ {n[$2]++} END {for (i in n) print i, n[i]}' /var/lib/apelora-soak/requests.log
"""
MIB = 1048576


def kind(container):
    """`harbor-live_shop-web-nginx-01-r2-s1` is a replica of the module `nginx`."""
    name = re.sub(r"(-[rs]\d+)+$", "", container.split("_", 1)[-1])
    return re.sub(r"-\d+$", "", name)


def main():
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    p.add_argument("--minutes", type=float, default=10)
    p.add_argument("--every", type=float, default=60)
    p.add_argument("--save")
    o = p.parse_args()
    readings = {vm: [] for vm in soak.MEMBERS}
    end = time.time() + o.minutes * 60
    with ThreadPoolExecutor(len(soak.MEMBERS)) as pool:
        while True:
            began = time.time()
            for vm, text in zip(soak.MEMBERS, pool.map(lambda v: soak.on(v, READ), soak.MEMBERS)):
                readings[vm].append(json.loads(text))
            if began + o.every > end:
                break
            time.sleep(max(0, o.every - (time.time() - began)))
    if o.save:
        with open(o.save, "w") as f:
            json.dump(readings, f)
    show(readings)
    rates(readings)


def rates(readings):
    """What the services answered meanwhile, from all members together."""
    rows = next(iter(readings.values()))
    slots = [int(rows[i]["at"] // soak.SLOT) for i in (0, -1)]
    answered = collections.Counter()
    for vm in soak.MEMBERS:
        for line in soak.on(vm, ANSWERED, *map(str, slots)).splitlines():
            n, count = line.split()
            answered[int(n)] += int(count)
    if answered:
        names = [t["name"] for t in json.loads((soak.newest() / "options.json").read_text())["targets"]]
        print("\nrequests answered per second:")
        for n, count in sorted(answered.items()):
            print(f"  {names[n]:40}{count / ((slots[1] - slots[0]) * soak.SLOT):>6.1f}")


def show(readings):
    apps = sorted({c.split("_", 1)[-1] for r in readings.values() for c in r[-1]["containers"]})
    kinds = collections.defaultdict(list)
    for rows in readings.values():
        first, last = rows[0], rows[-1]
        for name, now in last["containers"].items():
            seen = [r["containers"][name] for r in rows if name in r["containers"]]
            if name not in first["containers"] or now["cpu"] < seen[0]["cpu"]:
                continue  # started or restarted meanwhile
            used = (now["cpu"] - seen[0]["cpu"]) / 1000 / (last["at"] - first["at"])
            kinds[kind(name) + (" (virtual machine)" if now.get("vm") else "")].append((statistics.median(s["own"] for s in seen) / MIB, statistics.median(s["cache"] for s in seen) / MIB, used))
    if not kinds:
        sys.exit("no instance ran through the whole measurement")
    any_rows = next(iter(readings.values()))
    print(f"{len(apps)} instances, {len(any_rows)} readings over {(any_rows[-1]['at'] - any_rows[0]['at']) / 60:.0f} minutes\n")
    print(f"{'application and module':40}{'count':>6}{'own MiB':>9}{'cache MiB':>11}{'CPU, 1/1000':>13}")
    for k, v in sorted(kinds.items()):
        print(f"{k:40}{len(v):>6}{statistics.mean(x[0] for x in v):>9.0f}{statistics.mean(x[1] for x in v):>11.0f}{statistics.mean(x[2] for x in v):>13.1f}")
    print(f"\n{'member':18}{'instances':>11}{'their own MiB':>15}{'used MiB':>10}{'of MiB':>8}{'CPU busy':>10}  daemons, own MiB")
    for vm, rows in readings.items():
        first, last = rows[0], rows[-1]
        own = statistics.median(sum(c["own"] for c in r["containers"].values()) for r in rows) / MIB
        used = statistics.median(r["total"] - r["available"] for r in rows) / MIB
        busy = (last["busy"] - first["busy"]) / max(1, last["ticks"] - first["ticks"])
        daemons = ", ".join(f"{n} {b / MIB:.0f}" for n, b in sorted(last["daemons"].items()))
        print(f"{vm:18}{len(last['containers']):>11}{own:>15.0f}{used:>10.0f}{last['total'] / MIB:>8.0f}{busy:>10.1%}  {daemons}")


if __name__ == "__main__":
    main()
