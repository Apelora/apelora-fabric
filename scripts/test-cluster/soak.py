#!/usr/bin/env python3
# SPDX-License-Identifier: AGPL-3.0-only
"""Runs the applications of the disposable test cluster under steady traffic for days, with a
failure injected at a fixed interval, and says what people would have noticed (T10 in
docs/development/PRODUCTION-LIKE-TESTS.md).

  soak.py plan               what would run; changes nothing (default)
  soak.py start --apply      start it, detached from this terminal
  soak.py status             how the newest run is doing
  soak.py stop               undo what is injected, stop the traffic, keep the results
  soak.py report [folder]    judge a run (also while it runs)

  --hours 72    how long          --every 360   minutes between two failures
  --first 60    minutes of quiet before the first failure
  --scale 1     shortens how long each failure lasts, for a rehearsal (0.2 = a fifth)
  --only a,b    inject only these failures
  --app NAME    the application whose restart gives the worker a job to be killed in

It needs an installed Apelora on the VM apelora-incus and applications that publish HTTP services.
On that VM, SOAK_TOKEN_FILE (default /root/module-uses/token) holds an API token that may deploy.
Every member asks every service every two seconds. A request counts as answered when one member
got an answer: a published address leads to the member that holds the network's gateway, and which
member that is changes. Results go to ~/.cache/apelora/soak/<start>.

A lab of other disposable machines, reached over SSH, is described in a file named by SOAK_LAB:

  {"disposable": true, "plane": "hv-plane", "members": ["hv-m1", "hv-m2", "hv-m3", "hv-m4"],
   "power": "/path/to/power.sh"}

The names are SSH aliases whose user may run sudo without a password. `plane` runs Apelora and
PostgreSQL. The first member answers the questions about the cluster and is never switched off;
when Apelora runs on a member, that one comes first. `power.sh off NAME` cuts a machine's power
without warning, `power.sh on NAME` starts it; both exit 0 once that is done.
"""

import argparse
import datetime
import json
import os
import pathlib
import shlex
import signal
import subprocess
import sys
import threading
import time

# The lab of Lima virtual machines on this computer.
LIMA = {"plane": "apelora-incus", "members": ["apelora-incus", "apelora-incus-3", "apelora-incus-4", "apelora-incus-2"]}
TOKEN_FILE = os.environ.get("SOAK_TOKEN_FILE", "/root/module-uses/token")
API = os.environ.get("SOAK_API", "https://console.example.internal/api/v1")
ROOT = pathlib.Path.home() / ".cache/apelora/soak"
SLOT = 2  # seconds between two requests to the same service
KINDS = ["member-off", "worker-killed", "database-restarted", "slow-network", "storage-cut"]
MINUTES = {"member-off": 10, "slow-network": 30, "storage-cut": 5}
# The alert that has to be raised; the other failures end before any rule's wait is over.
ALERTS = {"member-off": "member-offline"}
# Counts what the supervisor did in the last hour, so it stays open for about an hour after a
# recovery that went well. It has to be closed by the next failure, and at the end.
LAST_HOUR = {"supervisor-actions"}
LIMIT_FAILED = 0.001
LIMIT_JOB_MINUTES = 15


def use(lab):
    """Which machines the test uses. The first member is never switched off."""
    global LAB, PLANE, MEMBERS, FIRST, OTHERS, HOSTS
    LAB, PLANE, MEMBERS = lab, lab["plane"], lab["members"]
    FIRST, OTHERS = MEMBERS[0], MEMBERS[1:]
    HOSTS = MEMBERS if PLANE in MEMBERS else [PLANE, *MEMBERS]


def described():
    """The lab that SOAK_LAB describes, or the Lima one."""
    path = os.environ.get("SOAK_LAB")
    if not path:
        return LIMA
    lab = json.loads(pathlib.Path(path).read_text())
    if lab.get("disposable") is not True:
        sys.exit(f"{path} does not say that this lab is disposable; the test switches its servers off")
    if len(lab.get("members") or []) < 3 or not lab.get("plane") or not lab.get("power"):
        sys.exit(f"{path} needs plane, power and at least three members")
    if lab["plane"] in lab["members"][1:]:
        sys.exit(f"{path}: Apelora runs on {lab['plane']}, so it has to be the first member")
    return lab


use(LIMA)

PROBE = r'''
import http.client, json, os, subprocess, sys, threading, time
targets = json.load(open("/usr/local/lib/apelora-soak/targets.json"))
SLOT = %d
out = open("/var/lib/apelora-soak/requests.log", "a", buffering=1)
lock = threading.Lock()

def routes():
    while True:
        for t in targets:
            if t["router"]:
                subprocess.run(["ip", "route", "replace", t["address"] + "/32", "via", t["router"],
                                "dev", "incusbr0", "proto", "199"], stderr=subprocess.DEVNULL)
        time.sleep(30)

def ask(n, t):
    while True:
        slot = int(time.time() // SLOT) + 1
        time.sleep(max(0, slot * SLOT - time.time()))
        began = time.time()
        try:
            c = http.client.HTTPConnection(t["address"], t["port"], timeout=SLOT * 0.95)
            c.request("GET", "/")
            r = c.getresponse()
            r.read()
            code = r.status
            c.close()
        except Exception as e:
            code = type(e).__name__
        with lock:
            out.write(f"{slot} {n} {code} {int((time.time() - began) * 1000)}\n")

threading.Thread(target=routes, daemon=True).start()
time.sleep(1)
for n, t in enumerate(targets):
    threading.Thread(target=ask, args=(n, t), daemon=True).start()
threading.Event().wait()
''' % SLOT

UNIT = """[Unit]
Description=Traffic of the Apelora soak test
After=network-online.target
[Service]
ExecStart=/usr/bin/python3 /usr/local/lib/apelora-soak/probe.py
Restart=always
RestartSec=2
[Install]
WantedBy=multi-user.target
"""

CLUSTER = r"""
members=$(timeout 20 incus cluster list -f json </dev/null 2>/dev/null | jq -c '[.[] | {(.server_name): .status}] | add')
instances=$(timeout 20 incus list --all-projects -f json </dev/null 2>/dev/null |
  jq -c '[.[] | select(.config["user.apelora.managed"] == "true") | {(.project + "/" + .name): .status}] | add')
jq -nc --argjson members "${members:-null}" --argjson instances "${instances:-null}" '{members: $members, instances: $instances}'
"""

SERVICES = r"""
sql() { runuser -u postgres -- psql -d apelora -XAtc "$1" 2>/dev/null; }
rss() { awk '/^VmRSS/ {print $2}' "/proc/$(systemctl show -p MainPID --value "$1")/status" 2>/dev/null; }
jq -nc --arg control "$(rss apelora-control-plane)" --arg worker "$(rss apelora-deployment-worker)" \
  --arg db "$(sql "select pg_database_size('apelora')")" \
  --arg jobs "$(sql "select count(*) from jobs where status in ('pending','running')")" \
  --arg stuck "$(sql "select count(*) from jobs where status='running' and updated_at - created_at > interval '__MIN__ min' and now() - created_at > interval '__MIN__ min'")" \
  --arg failed "$(sql "select count(*) from jobs where status='failed'")" \
  --argjson alerts "$(sql "select coalesce(json_agg(json_build_object('rule',rule,'subject',subject,'fired',extract(epoch from fired_at))),'[]') from alerts where resolved_at is null and fired_at is not null" || echo null)" \
  --arg disk "$(df --output=pcent / | tail -1 | tr -dc 0-9)" \
  '{control: ($control | tonumber? // null),
    worker: ($worker | tonumber? // null), db: ($db | tonumber? // null), jobs: ($jobs | tonumber? // null),
    stuck: ($stuck | tonumber? // null), failed: ($failed | tonumber? // null), alerts: $alerts,
    disk: ($disk | tonumber? // null)}'
""".replace("__MIN__", str(LIMIT_JOB_MINUTES))


def as_root(vm, *command):
    if "power" in LAB:
        # The far side's shell reads one line, so each word is quoted for it.
        return ["ssh", "-o", "BatchMode=yes", "-o", "ConnectTimeout=10", vm, shlex.join(["sudo", "-n", *command])]
    return ["limactl", "shell", "--workdir", "/", vm, "sudo", *command]


def power(vm, state):
    if "power" in LAB:
        subprocess.run([LAB["power"], state, vm], check=True, capture_output=True, timeout=600)
        late = time.time() + 600
        while state == "on" and not up(vm):
            if time.time() > late:
                raise RuntimeError(f"{vm} does not answer 10 minutes after it was switched on")
            time.sleep(5)
    elif state == "off":
        subprocess.run(["limactl", "stop", "-f", vm], check=True, capture_output=True, timeout=120)
    else:
        subprocess.run(["limactl", "start", "--tty=false", vm], check=True, capture_output=True, timeout=600)


def up(vm):
    if "power" in LAB:
        try:
            return subprocess.run(as_root(vm, "true"), capture_output=True, timeout=30).returncode == 0
        except subprocess.TimeoutExpired:
            return False
    return subprocess.run(["limactl", "list", "--format", "{{.Status}}", vm], capture_output=True, text=True).stdout.strip() == "Running"


def on(vm, script, *args, timeout=60, check=True, stdin=None):
    """A script on a VM as root. Its text goes in through standard input unless `stdin` is given."""
    cmd = as_root(vm, "bash", "-s", "--", *args) if stdin is None else as_root(vm, "bash", "-c", script, "on", *args)
    done = subprocess.run(cmd, input=script if stdin is None else stdin, text=True,
                          capture_output=True, timeout=timeout)
    if check and done.returncode:
        raise RuntimeError(f"{vm}: {(done.stderr.strip() or done.stdout.strip())[-400:] or done.returncode}")
    return done.stdout


def api(method, path, body=None):
    script = ('curl -sk --fail-with-body -m 20 -X "$1" -H @<(printf "Authorization: Bearer %s\\n" "$(cat "$2")") '
              '-H "Content-Type: application/json" ${4:+--data-binary "$4"} "$3"')
    out = on(PLANE, script, method, TOKEN_FILE, API + path, json.dumps(body) if body else "")
    return json.loads(out) if out.strip() else None


def sample():
    return {**json.loads(on(FIRST, CLUSTER, timeout=90)), **json.loads(on(PLANE, SERVICES, timeout=90))}


def targets():
    """Every published HTTP service, with the router that leads to it (none in the shared network)."""
    networks = on(FIRST, r'''for p in $(incus project list -f json </dev/null | jq -r '.[].name'); do
      incus network list --project "$p" -f json </dev/null | jq -r --arg p "$p" '.[] | select(.type == "ovn" and .config["volatile.network.ipv4.address"]) | [$p + "/" + .name, .config["volatile.network.ipv4.address"], .config.network] | @tsv'
    done | sort -u''')
    router = {n: (address, uplink) for n, address, uplink in (line.split("\t") for line in networks.splitlines())}
    found = []
    for a in api("GET", "/applications")["items"]:
        for s in api("GET", f"/applications/{a['name']}/status").get("services") or []:
            address, uplink = router.get(f"{s['project']}/{a['name']}", (None, None))
            for p in s.get("publishedPorts") or []:
                if p["transport"] == "tcp" and address:
                    found.append({"name": f"{a['name']}/{s['module']}:{p['port']}", "address": s["address"],
                                  "port": p["port"], "router": address if uplink == "incusbr0" else None})
    return found


def answers(target):
    script = ('[ -z "$3" ] || ip route replace "$1/32" via "$3" dev incusbr0 proto 199; '
              'curl -s -o /dev/null -m 3 -w "%{http_code}" "http://$1:$2/" || true')
    codes = []
    for vm in MEMBERS:
        codes.append(on(vm, script, target["address"], str(target["port"]), target["router"] or ""))
        if codes[-1][:1] in "23" and codes[-1] != "":
            return codes[-1]
    return None


def storage_users():
    """The running instances with something on the storage that the servers share, by server name."""
    found = on(FIRST, r"""pools=$(incus storage list -f json </dev/null | jq -c '[.[] | select(.driver == "lvmcluster") | .name]')
      incus list --all-projects -f json </dev/null | jq -r --argjson pools "$pools" '.[] | select(.status == "Running")
        | select(any(.expanded_devices[]?; .pool as $p | $pools | index([$p]))) | [.location, .name] | @tsv'""")
    users = {}
    for line in found.splitlines():
        server, name = line.split("\t")
        users.setdefault(server, []).append(name)
    return users


def server_name(vm):
    """The name in the cluster. Only the first member and Apelora's machine are sure to have jq."""
    return on(vm, "incus info </dev/null | sed -n 's/^ *server_name: *//p'").strip()


def san_address():
    return on(FIRST, "iscsiadm -m session | sed -n 's/.*] \\([0-9.]*\\):3260.*/\\1/p' | head -1").strip()


class Run:
    def __init__(self, folder):
        self.dir = pathlib.Path(folder)
        self.options = json.loads((self.dir / "options.json").read_text())
        use(self.options.get("lab", LIMA))
        self.stopping = threading.Event()
        self.lock = threading.Lock()
        self.last = None

    def log(self, event, **more):
        line = {"at": round(time.time(), 1), "event": event, **more}
        with self.lock, open(self.dir / "events.jsonl", "a") as f:
            f.write(json.dumps(line) + "\n")

    def watch(self):
        """One sample a minute. A hole in them means this computer slept: the run is void."""
        before = None
        while not self.stopping.is_set():
            began = time.time()
            if before and began - before > 240:
                self.log("gap", seconds=round(began - before))
            before = began
            try:
                self.last = {"at": round(began, 1), **sample()}
            except Exception as e:  # noqa: BLE001 - a sample that fails is a result too
                self.last = {"at": round(began, 1), "error": str(e)[:300]}
            with open(self.dir / "samples.jsonl", "a") as f:
                f.write(json.dumps(self.last) + "\n")
            self.stopping.wait(max(1, 60 - (time.time() - began)))

    def whole(self, s=None, settled=True):
        """What is not as it was at the start, or nothing. Not `settled`: right after a failure."""
        try:
            s = s or sample()
        except Exception as e:  # noqa: BLE001
            return f"no sample: {str(e)[:200]}"
        away = [m for m, v in (s["members"] or {"no answer": ""}).items() if v != "Online"]
        # A replacement has a name of its own, so what counts is that everything there runs, and
        # that there is as much of it as at the start.
        there = s["instances"] or {}
        down = [i for i, v in there.items() if v != "Running"]
        if away or down:
            return ", ".join(["not online: " + m for m in away] + ["not running: " + i for i in down[:5]])
        if len(there) < self.options["instances"]:
            return f"{len(there)} of {self.options['instances']} instances"
        if s["jobs"]:
            return f"{s['jobs']} jobs left"
        alerts = [a for a in s["alerts"] or [] if settled or a["rule"] not in LAST_HOUR]
        if alerts:
            return "open alerts: " + ", ".join(a["rule"] + " " + a["subject"] for a in alerts)
        return ""

    def hold(self, kind):
        self.stopping.wait(MINUTES[kind] * 60 * self.options["scale"])

    def member_off(self, vm):
        power(vm, "off")
        self.hold("member-off")
        power(vm, "on")

    def operate(self, action):
        path = f"/applications/{self.options['app']}/operations"
        return f"{path}/{api('POST', path, {'action': action, 'confirmDisruption': True})['operation']['id']}"

    def worker_killed(self, _vm):
        # Apelora does not restart what runs normally, so the application is shut down first.
        path = self.operate("shutdown")
        for _ in range(60):
            state = api("GET", path)["state"]
            if state not in ("pending", "running"):
                break
            time.sleep(5)
        if state != "succeeded":
            raise RuntimeError(f"the shutdown of {self.options['app']}: {state}")
        self.operate("start")
        out = on(PLANE, r"""for _ in $(seq 300); do
          kind=$(runuser -u postgres -- psql -d apelora -XAtc "select kind from jobs where status = 'running' and kind <> 'application.operation' limit 1")
          [ -z "$kind" ] || { kill -9 "$(systemctl show -p MainPID --value apelora-deployment-worker)"; echo "$kind"; exit 0; }
          sleep 0.1
        done; exit 1""", timeout=120)
        self.log("killed-during", job=out.strip())

    def database_restarted(self, _vm):
        # A pattern without .service matches nothing, and systemctl calls that a success.
        on(PLANE, r"""started() { runuser -u postgres -- psql -XAtc "select pg_postmaster_start_time()" 2>/dev/null; }
          before=$(started)
          systemctl restart 'postgresql@*-main.service'
          for _ in $(seq 60); do now=$(started) && [ -n "$now" ] && break; sleep 1; done
          [ -n "$before" ] && [ -n "$now" ] && [ "$now" != "$before" ] || { echo "PostgreSQL did not restart" >&2; exit 1; }""", timeout=120)

    def slow_network(self, _vm):
        # Only what goes to the other members, so the shared storage keeps its pace. The timer
        # undoes it when this script does not.
        minutes = MINUTES["slow-network"] * self.options["scale"]
        members = on(FIRST, "incus cluster list -f json </dev/null | jq -r '.[].url' | sed 's,https://,,; s,:[0-9]*$,,'").split()
        on(PLANE, r"""set -e
          after=$1; shift
          card=$(for ip in "$@"; do ip -o route get "$ip"; done | awk '$1 != "local" {for (i = 1; i < NF; i++) if ($i == "dev") print $(i + 1)}' | sort -u)
          [ "$(wc -w <<<"$card")" = 1 ] || { echo "the members are not all behind one card: $card" >&2; exit 1; }
          systemd-run --quiet --unit apelora-soak-undo --on-active="$after" tc qdisc del dev "$card" root
          tc qdisc add dev "$card" root handle 1: prio bands 4 priomap 1 2 2 2 1 2 0 0 1 1 1 1 1 1 1 1
          tc qdisc add dev "$card" parent 1:4 handle 40: netem delay 200ms limit 100000
          for ip in "$@"; do
            tc filter add dev "$card" parent 1: protocol ip u32 match ip dst "$ip/32" flowid 1:4
          done""", str(int(minutes * 60 + 300)), *members)
        self.hold("slow-network")
        self.undo()

    def storage_cut(self, vm):
        minutes = MINUTES["storage-cut"] * self.options["scale"]
        on(vm, r"""set -e
          systemd-run --quiet --unit apelora-soak-undo --on-active="$2" nft delete table inet apelora_soak
          nft "add table inet apelora_soak; add chain inet apelora_soak out { type filter hook output priority 0; }; add rule inet apelora_soak out ip daddr $1 drop"
          """, self.options["san"], str(int(minutes * 60 + 120)))
        self.hold("storage-cut")
        self.undo()

    def undo(self):
        """Takes back every injection. Safe when there is none, and when a member restarted itself."""
        for vm in HOSTS:
            try:
                if not up(vm):
                    power(vm, "on")
                    continue
                on(vm, r"""systemctl stop apelora-soak-undo.timer 2>/dev/null
                  nft delete table inet apelora_soak 2>/dev/null
                  for card in $(tc qdisc show | awk '/netem/ {print $5}' | sort -u); do tc qdisc del dev "$card" root; done
                  true""", timeout=60)
            except Exception as e:  # noqa: BLE001
                self.log("undo-failed", vm=vm, error=str(e)[:300])

    def server_for(self, kind, number):
        """The machine to inject on, and for a storage cut what runs there on the shared storage."""
        if kind not in ("member-off", "storage-cut"):
            return PLANE, None
        turn = (number // len(self.options["kinds"])) % len(OTHERS)
        if kind == "member-off":
            return OTHERS[turn], None
        # The server whose turn it is was switched off earlier, and its applications moved away then.
        # A cut that no application notices proves little, so it goes where one uses the storage.
        users = storage_users()
        for vm in OTHERS[turn:] + OTHERS[:turn]:
            uses = users.get(server_name(vm)) if users else None
            if uses:
                return vm, uses
        return OTHERS[turn], []

    def inject(self, number):
        kind = self.options["kinds"][number % len(self.options["kinds"])]
        # A rehearsal's failures follow each other in less than the hour such an alert needs.
        wrong = self.whole(settled=self.options["scale"] >= 1)
        if wrong:
            # Another failure on top would prove nothing about either.
            self.log("skipped", kind=kind, why=wrong)
            return
        try:
            vm, uses = self.server_for(kind, number)
        except Exception as e:  # noqa: BLE001 - the test goes on for days without this one
            self.log("skipped", kind=kind, why=f"no server to inject on: {str(e)[:300]}")
            return
        self.log("inject", kind=kind, vm=vm, number=number, **({} if uses is None else {"uses": uses}))
        error = None
        try:
            getattr(self, kind.replace("-", "_"))(vm)
        except Exception as e:  # noqa: BLE001
            error = str(e)[:300]
            self.undo()
        ended = time.time()
        self.log("ended", kind=kind, vm=vm, number=number, error=error)
        wrong = "stopped"
        while not self.stopping.is_set() and time.time() - ended < 2700:
            wrong = self.whole(settled=False)
            if not wrong:
                break
            self.stopping.wait(10)
        self.log("recovered" if not wrong else "not-recovered", kind=kind, vm=vm, number=number,
                 seconds=round(time.time() - ended), why=wrong or None)

    def go(self):
        signal.signal(signal.SIGTERM, lambda *_: self.stopping.set())
        self.log("start", **self.options)
        watcher = threading.Thread(target=self.watch)
        watcher.start()
        began, number = time.time(), 0
        end = began + self.options["hours"] * 3600
        due = began + self.options["first"] * 60
        while not self.stopping.is_set() and time.time() < end:
            if time.time() >= due:
                # The last failure still has to end and be recovered from before the end.
                if end - time.time() > 3600 * self.options["scale"]:
                    self.inject(number)
                number += 1
                due += self.options["every"] * 60
            self.stopping.wait(5)
        early = self.stopping.is_set()
        left = self.whole(settled=self.options["scale"] >= 1) if not early else ""
        self.undo()
        self.stopping.set()
        watcher.join()
        collect(self.dir)
        probes_off()
        self.log("end", early=early, why=left or None)


def probes_on(found):
    for vm in MEMBERS:
        on(vm, r"""set -e
          mkdir -p /usr/local/lib/apelora-soak /var/lib/apelora-soak
          rm -f /var/lib/apelora-soak/requests.log
          printf %s "$1" > /usr/local/lib/apelora-soak/targets.json
          printf %s "$2" > /usr/local/lib/apelora-soak/probe.py
          printf %s "$3" > /etc/systemd/system/apelora-soak-probe.service
          systemctl daemon-reload; systemctl enable --now apelora-soak-probe >/dev/null 2>&1""",
           json.dumps(found), PROBE, UNIT)


def unanswered(found, seconds=20):
    """The services whose requests, as the test itself sends them, get no answer from any member."""
    time.sleep(seconds)
    good = set()
    for vm in MEMBERS:
        for line in on(vm, "cat /var/lib/apelora-soak/requests.log").splitlines():
            part = line.split()
            if len(part) == 4 and part[2].isdigit() and 200 <= int(part[2]) < 400:
                good.add(int(part[1]))
    return [t["name"] for n, t in enumerate(found) if n not in good]


def probes_off():
    for vm in MEMBERS:
        try:
            on(vm, r"""systemctl disable --now apelora-soak-probe >/dev/null 2>&1
              rm -rf /etc/systemd/system/apelora-soak-probe.service /usr/local/lib/apelora-soak /var/lib/apelora-soak
              systemctl daemon-reload; ip route flush proto 199; true""")
        except Exception as e:  # noqa: BLE001
            print(f"could not remove the traffic from {vm}: {e}", file=sys.stderr)


def collect(folder):
    for vm in MEMBERS:
        try:
            text = on(vm, "cat /var/lib/apelora-soak/requests.log", timeout=300)
        except Exception as e:  # noqa: BLE001 - a member that is off keeps its part until it is back
            print(f"no requests from {vm}: {str(e)[:120]}", file=sys.stderr)
            continue
        # Lines cut off by a crash are left out.
        (pathlib.Path(folder) / f"requests-{vm}.log").write_text(text)


def lines(path):
    if not path.exists():
        return []
    return [json.loads(x) for x in path.read_text().splitlines() if x.strip()]


def slope(points):
    """Growth per day of (seconds, value), by least squares."""
    n = len(points)
    if n < 10:
        return None
    mx, my = sum(p[0] for p in points) / n, sum(p[1] for p in points) / n
    below = sum((x - mx) ** 2 for x, _ in points)
    return 86400 * sum((x - mx) * (y - my) for x, y in points) / below if below else None


def when(t):
    return datetime.datetime.fromtimestamp(t).strftime("%d %b %H:%M:%S")


def report(folder):
    folder = pathlib.Path(folder)
    options = json.loads((folder / "options.json").read_text())
    use(options.get("lab", LIMA))
    events, samples = lines(folder / "events.jsonl"), lines(folder / "samples.jsonl")
    if not any(e["event"] == "end" for e in events):
        collect(folder)
    windows, failures = [], []
    for e in events:
        if e["event"] == "inject":
            windows.append({**e, "end": None, "over": None, "result": "running"})
        elif e["event"] in ("ended", "recovered", "not-recovered") and windows:
            # What went wrong with the injection stays, whatever came after it.
            windows[-1].update({"over": e["at"], "result": e["event"], "why": windows[-1].get("why") or e.get("error") or e.get("why")})
            windows[-1]["took"] = e.get("seconds")
            if e["event"] == "ended":
                windows[-1]["end"] = e["at"]
        elif e["event"] == "skipped":
            failures.append(f"{when(e['at'])}: {e['kind']} was not injected: {e['why']}")
        elif e["event"] == "gap":
            failures.append(f"{when(e['at'])}: no sample for {e['seconds']} s; the run is void")
        elif e["event"] == "end" and e.get("why"):
            failures.append(f"{when(e['at'])}: at the end: {e['why']}")
        elif e["event"] == "undo-failed":
            failures.append(f"{when(e['at'])}: could not undo on {e['vm']}: {e['error']}")
    # A server that loses its power loses the last seconds of its own log with it. A round just
    # before that, which this server did not log and no other answered, says nothing.
    cut = [(w["vm"], int((w["at"] - 40) // SLOT), int(w["at"] // SLOT), set()) for w in windows if w["kind"] in ("member-off", "storage-cut")]
    names = [t["name"] for t in options["targets"]]
    good, asked = [set() for _ in names], [set() for _ in names]
    slow = [[] for _ in names]
    for vm in MEMBERS:
        path = folder / f"requests-{vm}.log"
        for line in path.open(errors="replace") if path.exists() else []:
            part = line.split()
            if len(part) != 4 or not (part[0].isdigit() and part[1].isdigit() and part[3].isdigit()):
                continue
            slot, n = int(part[0]), int(part[1])
            asked[n].add(slot)
            for who, a, b, kept in cut:
                if who == vm and a <= slot <= b:
                    kept.add((slot, n))
            if part[2].isdigit() and 200 <= int(part[2]) < 400:
                good[n].add(slot)
                slow[n].append(int(part[3]))
    began = events[0]["at"]
    until = events[-1]["at"] if events[-1]["event"] == "end" else time.time()
    print(f"soak from {when(began)} to {when(until)}: {(until - began) / 3600:.1f} of {options['hours']:g} hours\n")

    def injected(slot):
        return any(w["at"] <= slot * SLOT + SLOT and slot * SLOT <= (w["over"] or time.time()) + 30 for w in windows)

    def unknown(slot, n):
        return slot not in good[n] and any(a <= slot <= b and (slot, n) not in kept for _, a, b, kept in cut)

    print(f"{'service':44}{'rounds':>9}{'failed':>8}{'outside a failure':>19}{'p50 ms':>8}{'p99 ms':>8}")
    for n, name in enumerate(names):
        bad = asked[n] - good[n]
        calm = [s for s in asked[n] if not injected(s) and not unknown(s, n)]
        bad_calm = [s for s in calm if s not in good[n]]
        times = sorted(slow[n]) or [0]
        share = len(bad_calm) / len(calm) if calm else 0
        print(f"{name:44}{len(asked[n]):>9}{len(bad):>8}{len(bad_calm):>10} {share:>7.3%}{times[len(times) // 2]:>8}{times[int(len(times) * 0.99)]:>8}")
        if share > LIMIT_FAILED:
            failures.append(f"{name}: {share:.2%} of the requests outside a failure had no answer")
        if not asked[n]:
            failures.append(f"{name} was never asked")

    print("\nfailures injected:")
    seen = {}  # alerts by rule and the moment they fired, with the last sample that had them
    for s in samples:
        for a in s.get("alerts") or []:
            seen.setdefault((a["rule"], a["subject"], a["fired"]), [s["at"], s["at"]])[1] = s["at"]
    for w in windows:
        close = w["over"] or time.time()
        away = []
        for n, name in enumerate(names):
            bad = [s for s in asked[n] - good[n] if w["at"] - SLOT <= s * SLOT <= close + 30]
            if bad:
                away.append(f"{name} {len(bad) * SLOT} s")
        raised = sorted({f"{r} {sub}" for (r, sub, fired) in seen if w["at"] - 5 <= fired <= close})
        print(f"  {when(w['at'])}  {w['kind']} on {w['vm']}: {w['result']}" + (f", {w['took']} s after it ended" if w.get("took") is not None else ""))
        print(f"      without an answer: {', '.join(away) or 'nothing'}")
        print(f"      alerts: {', '.join(raised) or 'none'}")
        if w.get("uses") is not None:
            print(f"      on the shared storage: {', '.join(w['uses'])}" if w["uses"]
                  else "      no application there used the shared storage, so this shows only the alert and the recovery")
        if w["result"] == "not-recovered" or w.get("why"):
            failures.append(f"{when(w['at'])}: {w['kind']} on {w['vm']}: {w['result']}: {w.get('why')}")
        rule = ALERTS.get(w["kind"])
        if rule and options["scale"] >= 1 and w["result"] == "recovered" and not any(x.startswith(rule) for x in raised):
            failures.append(f"{when(w['at'])}: {w['kind']} raised no alert {rule}")
    outside = sorted({f"{r} {sub} at {when(f)}" for (r, sub, f) in seen
                      if not any(w["at"] - 5 <= f <= (w["over"] or time.time()) + 60 for w in windows)})
    failures += [f"alert outside a failure: {x}" for x in outside]

    print("\nApelora itself:")
    ok = [s for s in samples if "error" not in s]
    print(f"  samples {len(samples)}, without an answer {len(samples) - len(ok)}")
    # What a program takes while it starts is not growth: only the time after the first hour counts.
    for key, name in (("control", "control plane"), ("worker", "deployment worker")):
        points = [(s["at"], s[key] / 1024) for s in ok if s.get(key) and s["at"] > began + 3600]
        if points:
            grown = slope(points)
            print(f"  {name}: {points[0][1]:.0f} MiB after an hour, {points[-1][1]:.0f} MiB at the end, highest {max(p[1] for p in points):.0f}"
                  + (f", {grown:+.1f} MiB a day" if grown is not None else ""))
    size = [(s["at"], s["db"] / 1048576) for s in ok if s.get("db")]
    if size:
        grown = slope(size)
        print(f"  database: {size[0][1]:.1f} MiB to {size[-1][1]:.1f} MiB" + (f", {grown:+.1f} MiB a day" if grown is not None else ""))
    stuck = [s for s in ok if s.get("stuck")]
    if stuck:
        failures.append(f"a job ran for more than {LIMIT_JOB_MINUTES} minutes, first seen {when(stuck[0]['at'])}")
    counts = [s["failed"] for s in ok if s.get("failed") is not None]
    if counts:
        print(f"  jobs that failed for good: {counts[-1] - counts[0]}")
    print("\n" + ("PASS so far" if not any(e["event"] == "end" for e in events) else "PASS") if not failures
          else "\nFAIL\n  " + "\n  ".join(failures))
    return not failures


def newest():
    runs = sorted(p for p in ROOT.glob("*") if (p / "options.json").exists())
    if not runs:
        sys.exit("no run yet")
    return runs[-1]


def running(folder):
    try:
        pid = int((folder / "pid").read_text())
        os.kill(pid, 0)
        return pid
    except (OSError, ValueError):
        return None


def main():
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    p.add_argument("command", nargs="?", default="plan", choices=["plan", "start", "status", "stop", "report", "_run"])
    p.add_argument("folder", nargs="?")
    p.add_argument("--hours", type=float, default=72)
    p.add_argument("--every", type=float, default=360)
    p.add_argument("--first", type=float, default=60)
    p.add_argument("--scale", type=float, default=1)
    p.add_argument("--only")
    p.add_argument("--app")
    p.add_argument("--apply", action="store_true")
    o = p.parse_args()
    if o.command == "_run":
        # Its own id: caffeinate has a process beside it, and `stop` has to reach this one.
        (pathlib.Path(o.folder) / "pid").write_text(str(os.getpid()))
        return Run(o.folder).go()
    if o.command == "report":
        sys.exit(0 if report(o.folder or newest()) else 1)
    if o.command == "status":
        folder = newest()
        print(folder, "running" if running(folder) else "not running")
        for e in lines(folder / "events.jsonl")[-6:]:
            print(" ", when(e["at"]), e["event"], e.get("kind", ""), e.get("vm", ""), e.get("why") or "")
        last = (lines(folder / "samples.jsonl") or [{}])[-1]
        print("  last sample", {k: v for k, v in last.items() if k not in ("instances", "at")})
        return
    if o.command == "stop":
        folder = newest()
        pid = running(folder) or sys.exit("no run is going")
        os.kill(pid, signal.SIGTERM)
        print("stopping: it takes back what is injected and collects the requests first")
        return

    kinds = o.only.split(",") if o.only else KINDS
    if set(kinds) - set(KINDS):
        sys.exit(f"--only takes {', '.join(KINDS)}")
    use(described())
    found = targets()
    app = o.app or (found[0]["name"].split("/")[0] if found else None)
    count = int(max(0, (o.hours * 60 - o.first - 60 * o.scale) // o.every + 1))
    print(f"{o.hours:g} hours of traffic, a request to each service every {SLOT} s from {len(MEMBERS)} members:")
    for t in found:
        print(f"  {t['name']} at http://{t['address']}:{t['port']}" + (f" through {t['router']}" if t["router"] else ""))
    print(f"{count} failures, the first after {o.first:g} minutes, then every {o.every:g}:")
    for k in kinds:
        print(f"  {k}" + (f" for {MINUTES[k] * o.scale:g} minutes" if k in MINUTES else "")
              + (f", while {app} starts again" if k == "worker-killed" else ""))
    if o.command == "plan" or not o.apply:
        print("nothing was changed; `start --apply` starts it")
        return
    if ROOT.exists() and any(ROOT.glob("*/options.json")) and running(newest()):
        sys.exit("a run is going already")
    silent = [t["name"] for t in found if not answers(t)]
    if not found or silent:
        sys.exit("these do not answer now, so the run would measure nothing: " + ", ".join(silent or ["no service at all"]))
    first = sample()
    folder = ROOT / datetime.datetime.now().strftime("%Y%m%d-%H%M%S")
    folder.mkdir(parents=True)
    options = {"lab": LAB, "hours": o.hours, "every": o.every, "first": o.first, "scale": o.scale, "kinds": kinds, "app": app,
               "targets": found, "instances": len(first["instances"] or {}), "san": san_address()}
    (folder / "options.json").write_text(json.dumps(options))
    wrong = Run(folder).whole(first, settled=o.scale >= 1)
    if wrong or ("storage-cut" in kinds and not options["san"]):
        (folder / "options.json").unlink()
        folder.rmdir()
        sys.exit(f"the cluster is not whole: {wrong or 'no shared storage'}")
    probes_on(found)
    silent = unanswered(found)
    if silent:
        probes_off()
        (folder / "options.json").unlink()
        folder.rmdir()
        sys.exit("the test's own requests get no answer from: " + ", ".join(silent))
    keep = ["caffeinate", "-ims"] if sys.platform == "darwin" else []
    with open(folder / "controller.log", "w") as log:
        subprocess.Popen([*keep, sys.executable, os.path.abspath(__file__), "_run", str(folder)],
                         stdin=subprocess.DEVNULL, stdout=log, stderr=log, start_new_session=True)
    for _ in range(100):
        if running(folder):
            break
        time.sleep(0.1)
    else:
        sys.exit(f"it did not start; see {folder / 'controller.log'}")
    print(f"started; results in {folder}")


if __name__ == "__main__":
    main()
