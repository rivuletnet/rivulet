#!/usr/bin/env python3
"""Injects known faults between an application, the local network, a node and
websites, and records what the kernel says of them.

  lab.py learn <setup>                learn the usual figures (once per setup)
  lab.py run <fault> <setup> <round>  one run, in namespaces of its own
  lab.py all [-j N] [-r ROUNDS] [fault...]   every fault, several at once
  lab.py report                       the confusion matrix of the results

Everything lives in an unprivileged user, network, mount and PID namespace, so
nothing of the machine is touched and runs do not see each other:

  app + kernel ─ router ─ internet ─ node ─ exchange ─ websites
     (c)          (r)        (i)      (n)      (x)        (s)
                               └───────────────┘ direct traffic

What it needs, beside this file, on a Linux machine:

  cargo build -p rivulet-cli   as rivulet
  go build -o labtool .        from main.go
  sing-box                     the nodes

The setups are the protocols of the one node everything but the direct sites
goes through, and `split`: datagrams go through a node of their own, which is
how many people have it.

Learning takes 3 minutes and a run 2 min 20 s. A run is about as good as the
machine is idle: when it is short of CPU, every way in it gets slower.

  LAB_PHASES=before,during,after   seconds
  LAB_SPARSE=n                     n times rarer operations
  LAB_NODE_ONLY=1                  no direct traffic
  LAB_KERNEL, LAB_OUT              another kernel, another results directory

`real/` reads statistics from the kernel in use, without names and without
keeping anything.
"""
import json, os, random, shutil, socket, subprocess, sys, threading, time
from pathlib import Path

HERE = Path(__file__).resolve().parent
OUT = Path(os.environ.get("LAB_OUT", HERE / "out"))
KERNEL = os.environ.get("LAB_KERNEL", str(HERE / "rivulet"))
# Seconds before the fault, with it, and after it.
PHASES = [float(x) for x in os.environ.get("LAB_PHASES", "20,60,50").split(",")]
# How much rarer the applications' operations are.
SPARSE = float(os.environ.get("LAB_SPARSE", "1"))
# Leave out the direct sites: everything goes through the node.
NODE_ONLY = "LAB_NODE_ONLY" in os.environ

SITES = {"alpha": 1, "beta": 2, "gamma": 3, "delta": 4, "done": 11, "dtwo": 12, "dthree": 13}
NODE_SITES = ["alpha", "beta", "gamma", "delta"]
DIRECT_SITES = ["done", "dtwo", "dthree"]
V4 = {f"{n}-lab.com": f"45.20.0.{i}" for n, i in SITES.items()} | {"n1.node-lab.com": "45.10.1.1", "n2.node-lab.com": "45.10.1.2"}
V6 = {f"{n}-lab.com": f"2400:20::{i:x}" for n, i in SITES.items() if n in ("done", "dtwo")}

# Every fault: who is to blame (what the kernel should say), and what is done.
# `where`: local, node, udp_node, node_site (between the node and websites),
# site, dns, family (IPv6), quic, mtu, none (nothing is wrong).
FAULTS = {
    "ok": "none", "app_slow": "none", "switch": "none",
    "local_loss": "local", "local_delay": "local", "local_bloat": "local", "local_jitter": "local",
    "local_outage": "local", "wan_silent": "local",
    "node_delay": "node", "node_loss": "node", "node_refused": "node", "node_silent": "node",
    "exit_delay": "node_site", "exit_site_delay": "node_site", "exit_site_silent": "node_site",
    "site_slow": "site", "site_refused": "site", "site_reset": "site", "site_silent": "site",
    "dsite_delay": "site", "dsite_slow": "site", "dsite_refused": "site", "dsite_reset": "site",
    "dsite_silent": "site",
    "dns_slow": "dns", "dns_servfail": "dns", "dns_silent": "dns", "dns_poison": "dns",
    "ipv6_silent": "family", "quic_silent": "quic", "mtu_hole": "mtu",
    # A direct site is down as well: since before the node is slow, or as long.
    "node_delay_dsite_before": "node", "node_delay_dsite_too": "node",
    "udp_node_delay": "udp_node", "udp_node_silent": "udp_node",
}
# Those that do not involve the node run with one protocol only.
LOCAL_ONLY = {"dsite_delay", "dsite_slow", "dsite_refused", "dsite_reset", "dsite_silent", "dns_slow",
              "dns_servfail", "dns_silent", "dns_poison", "ipv6_silent", "quic_silent", "switch"}
PROTOS = ["naive", "shadowsocks", "hysteria2", "split"]


def setups(fault):
    if fault.startswith("udp_node"): return ["split"]
    return ["shadowsocks"] if fault in LOCAL_ONLY else PROTOS


def sh(cmd, **kw):
    return subprocess.run(cmd, shell=True, check=True, capture_output=True, text=True, **kw).stdout


def ns(name, cmd):
    return sh(f"ip netns exec {name} {cmd}")


# ---- inside the namespaces ----

class Link:
    """A veth pair whose two directions have a delay and faults of their own.

    Band 1 of the qdisc carries everything; bands 2 and 3 what a filter picks."""

    def __init__(self, a, ai, b, bi, delay_ms):
        self.ends = {a: ai, b: bi}
        sh(f"ip link add {ai} netns {a} type veth peer name {bi} netns {b}")
        for n, i in self.ends.items():
            ns(n, f"ip link set {i} up gso_max_segs 1 txqueuelen 1000")
            ns(n, f"tc qdisc add dev {i} root handle 1: prio bands 3 priomap {'0 ' * 16}")
            for band in (1, 2, 3):
                ns(n, f"tc qdisc add dev {i} parent 1:{band} handle {band}0: netem delay {delay_ms / 2}ms limit 2000")
        self.delay = delay_ms / 2

    def netem(self, end, band=1, extra="", delay=0, limit=2000):
        """What the end sends in `band`: the base delay plus `delay`, and `extra`."""
        i = self.ends[end]
        ns(end, f"tc qdisc change dev {i} parent 1:{band} handle {band}0: netem delay {self.delay + delay}ms {extra} limit {limit}")

    def both(self, extra="", delay=0, limit=2000):
        for end in self.ends:
            self.netem(end, 1, extra, delay / 2, limit)

    def pick(self, end, band, match, proto="ip", prio=1):
        i = self.ends[end]
        ns(end, f"tc filter add dev {i} parent 1: protocol {proto} prio {prio} u32 match {match} flowid 1:{band}")

    def unpick(self, end):
        ns(end, f"tc filter del dev {self.ends[end]} parent 1:")


class Net:
    def __init__(self):
        for n in "crinxs":
            sh(f"ip netns add {n}")
            ns(n, "ip link set lo up")
            for k in ("ipv4.ip_forward=1", "ipv6.conf.all.forwarding=1", "ipv4.conf.all.rp_filter=0",
                      "ipv4.conf.default.rp_filter=0", "ipv6.conf.all.accept_dad=0", "ipv6.conf.default.accept_dad=0"):
                if n != "c" or "forward" not in k:
                    ns(n, f"sysctl -qw net.{k}")
        self.lan = Link("c", "eth0", "r", "lan", 2)
        self.lan2 = Link("c", "wlan0", "r", "lan2", 30)
        self.wan = Link("r", "wan", "i", "cust", 8)
        self.front = Link("i", "tonode", "n", "front", 40)
        self.back = Link("n", "back", "x", "fromnode", 20)
        self.peer = Link("i", "tox", "x", "toi", 10)
        self.web = Link("x", "tos", "s", "eth0", 4)
        # The hardware address of the gateway makes the network's identity.
        ns("r", "ip link set lan address 02:00:00:00:77:01")
        ns("r", "ip link set lan2 address 02:00:00:00:88:01")
        for n, i, a4, a6 in [("c", "eth0", "192.168.77.2/24", "2400:77::2/64"), ("r", "lan", "192.168.77.1/24", "2400:77::1/64"),
                             ("r", "lan2", "192.168.88.1/24", "2400:88::1/64"),
                             ("r", "wan", "45.1.0.1/30", "2400:1::1/64"), ("i", "cust", "45.1.0.2/30", "2400:1::2/64"),
                             ("i", "tonode", "45.1.1.1/30", "2400:2::1/64"), ("n", "front", "45.1.1.2/30", "2400:2::2/64"),
                             ("n", "back", "45.1.2.1/30", "2400:3::1/64"), ("x", "fromnode", "45.1.2.2/30", "2400:3::2/64"),
                             ("i", "tox", "45.1.3.1/30", "2400:4::1/64"), ("x", "toi", "45.1.3.2/30", "2400:4::2/64"),
                             ("x", "tos", "45.1.4.1/30", "2400:5::1/64"), ("s", "eth0", "45.1.4.2/30", "2400:5::2/64")]:
            ns(n, f"ip addr add {a4} dev {i}")
            ns(n, f"ip -6 addr add {a6} dev {i} nodad")
        ns("n", "ip addr add 45.10.1.1/32 dev lo")
        # The node for datagrams stands elsewhere.
        ns("x", "ip addr add 45.10.1.2/32 dev lo")
        for a in V4.values():
            if a.startswith("45.20"):
                ns("s", f"ip addr add {a}/32 dev lo")
        ns("s", "ip addr add 45.20.0.99/32 dev lo")
        for a in V6.values():
            ns("s", f"ip -6 addr add {a}/128 dev lo nodad")
        for n, routes in {
            "c": ["default via 192.168.77.1"], "r": ["default via 45.1.0.2"], "s": ["default via 45.1.4.1"],
            "i": ["192.168.0.0/16 via 45.1.0.1", "45.10.1.1 via 45.1.1.2", "45.10.1.2 via 45.1.3.2", "45.20.0.0/24 via 45.1.3.2"],
            "n": ["default via 45.1.2.2", "192.168.0.0/16 via 45.1.1.1"],
            "x": ["45.20.0.0/24 via 45.1.4.2", "192.168.0.0/16 via 45.1.3.1", "45.10.1.1 via 45.1.2.1"],
        }.items():
            for r in routes:
                ns(n, f"ip route add {r}")
        for n, routes in {
            "c": ["default via 2400:77::1"], "r": ["default via 2400:1::2"], "s": ["default via 2400:5::1"],
            "i": ["2400:77::/64 via 2400:1::1", "2400:88::/64 via 2400:1::1", "2400:20::/64 via 2400:4::2"],
            "x": ["2400:20::/64 via 2400:5::2", "2400:77::/64 via 2400:4::1", "2400:88::/64 via 2400:4::1"],
        }.items():
            for r in routes:
                ns(n, f"ip -6 route add {r}")


def rows(r):
    """The list in a reply, which some methods wrap in an object."""
    return r if isinstance(r, list) else next((v for v in r.values() if isinstance(v, list)), [])


class Control:
    """The kernel's control socket: calls, and a stream of events."""

    def __init__(self, path):
        self.sock = socket.socket(socket.AF_UNIX)
        self.sock.connect(str(path))
        self.file = self.sock.makefile("rw")
        self.id = 0

    def call(self, method, params=None):
        self.id += 1
        self.file.write(json.dumps({"jsonrpc": "2.0", "id": self.id, "method": method, "params": params or {}}) + "\n")
        self.file.flush()
        while True:
            line = self.file.readline()
            if not line:
                raise EOFError
            m = json.loads(line)
            if m.get("id") == self.id:
                return m.get("result", {"error": m.get("error")})


def endpoint(work, tag, proto):
    """A node as the kernel has it and as sing-box serves it."""
    node = {"name": tag, "type": proto, "server": f"{tag}.node-lab.com:%d", "password": "password"}
    server = {"type": proto}
    if proto == "shadowsocks":
        port, node["method"] = 8388, "aes-128-gcm"
        server |= {"method": "aes-128-gcm", "password": "password"}
    else:
        port = 8443 if proto == "naive" else 8444
        user = {"username": "u"} if proto == "naive" else {}
        node |= user | {"tls": {"certificate_path": str(work / "ca.pem")}}
        server |= {"users": [user | {"password": "password"}],
                   "tls": {"enabled": True, "certificate_path": str(work / "leaf.pem"), "key_path": str(work / "leaf.key")}}
        if proto == "naive":
            server["network"] = "tcp"
        else:
            node["tls"]["enabled"] = True
            server["tls"]["alpn"] = ["h3"]
            server["ignore_client_bandwidth"] = True
    node["server"] %= port
    server |= {"tag": "in", "listen": V4[f"{tag}.node-lab.com"], "listen_port": port}
    hosts = {n: [a] for n, a in V4.items()}
    (work / f"{tag}.json").write_text(json.dumps({
        "log": {"level": "error"},
        "dns": {"servers": [{"type": "hosts", "tag": "h", "predefined": hosts}], "final": "h"},
        "inbounds": [server], "outbounds": [{"type": "direct", "tag": "out"}],
        "route": {"default_domain_resolver": "h"},
    }))
    return node


def kernel_config(work, setup):
    split = setup == "split"
    nodes = [endpoint(work, "n1", "naive" if split else setup)]
    groups = [{"name": "main", "members": ["n1", "direct"]}]
    rules = [{"name": "direct sites", "domain_suffix": [f"{s}-lab.com" for s in DIRECT_SITES], "to": "direct"}]
    if split:
        nodes.append(endpoint(work, "n2", "shadowsocks"))
        groups.append({"name": "datagrams", "members": ["n2", "direct"]})
        rules.insert(0, {"name": "datagrams", "network": "udp", "to": "datagrams"})
    (work / "config.jsonc").write_text(json.dumps({"nodes": nodes, "groups": groups, "rules": rules, "final": "main"}))
    (work / "state/device.jsonc").write_text(json.dumps({"capture": {"tun": True}, "tun": {"name": "tun-in", "auto_route": True}}))


def actors(fault):
    """What the applications do; `app_slow` ones take their time by themselves."""
    acts = []
    for s in NODE_SITES + DIRECT_SITES:
        acts.append({"kind": "short", "domain": f"{s}-lab.com", "every": 1.0 * SPARSE, "bytes": 20000})
    for s in ("alpha", "beta", "done", "dtwo"):
        acts.append({"kind": "quic", "domain": f"{s}-lab.com", "every": 5.0 * SPARSE, "bytes": 20000})
    for s in ("done", "dthree"):
        acts.append({"kind": "fresh", "domain": f"{s}-lab.com", "every": 2.0 * SPARSE, "bytes": 20000})
    for s in ("beta", "dtwo"):
        acts.append({"kind": "stream", "domain": f"{s}-lab.com", "every": 2.0 * SPARSE, "bytes": 200000})
        acts.append({"kind": "keepalive", "domain": f"{s}-lab.com", "every": 7.0 * SPARSE, "bytes": 1000})
    return [a for a in acts if not (NODE_ONLY and a["domain"].removesuffix("-lab.com") in DIRECT_SITES)]


def inject(net, fault, work, node, control):
    """Starts `fault`; returns what ends it."""
    def sites(**kw):
        control(sites={f"{k}-lab.com": v for k, v in kw.items()})
        return lambda: control()
    def dns(**kw):
        control(dns=kw)
        return lambda: control()
    def silent(link, end, match, proto="ip"):
        link.netem(end, 3, "loss 100%")
        link.pick(end, 3, match, proto)
        return lambda: link.unpick(end)
    alpha = V4["alpha-lab.com"]
    match fault:
        case "ok" | "app_slow":
            return lambda: None
        case "local_loss":
            net.lan.both("loss 6%")
            return net.lan.both
        case "local_delay":
            net.lan.both(delay=200)
            return net.lan.both
        case "local_jitter" | "local_outage":
            # Three bad seconds in ten; or none at all for eight.
            stop = threading.Event()
            def beat():
                while not stop.is_set():
                    net.lan.both("loss 30%", delay=300) if fault == "local_jitter" else net.lan.both("loss 100%")
                    stop.wait(3 if fault == "local_jitter" else 8)
                    net.lan.both()
                    stop.wait(7 if fault == "local_jitter" else 1000)
            t = threading.Thread(target=beat, daemon=True)
            t.start()
            return lambda: (stop.set(), t.join())
        case "wan_silent":
            # The router answers, names included, but nothing passes beyond it.
            net.wan.both("loss 100%")
            return net.wan.both
        case "local_bloat":
            # 8 Mbit/s with a second of queue, and somebody else's download.
            net.lan.netem("r", 1, "rate 8mbit", limit=700)
            sender = subprocess.Popen(["ip", "netns", "exec", "s", sys.executable, "-c", BULK_SERVER], stdout=subprocess.DEVNULL)
            time.sleep(0.3)
            bulk = subprocess.Popen(["ip", "netns", "exec", "r", sys.executable, "-c", "import time; time.sleep(999)"])
            other = subprocess.Popen(["ip", "netns", "exec", "c", sys.executable, "-c", BULK_CLIENT], stdout=subprocess.DEVNULL)
            return lambda: (other.kill(), sender.kill(), bulk.kill(), net.lan.both())
        case "node_delay":
            net.front.both(delay=250)
            return net.front.both
        case "node_delay_dsite_before" | "node_delay_dsite_too":
            control(sites={"done-lab.com": {"mode": "refuse"}})
            net.front.both(delay=250)
            return lambda: (net.front.both(), control())
        case "udp_node_delay" | "udp_node_silent":
            for end, match in (("i", "ip dst 45.10.1.2/32"), ("x", "ip src 45.10.1.2/32")):
                if fault == "udp_node_delay":
                    net.peer.netem(end, 3, delay=200)
                else:
                    net.peer.netem(end, 3, "loss 100%")
                net.peer.pick(end, 3, match)
            return lambda: [net.peer.unpick(end) for end in "ix"]
        case "node_loss":
            net.front.both("loss 8%")
            return net.front.both
        case "node_silent":
            net.front.both("loss 100%")
            return net.front.both
        case "node_refused":
            node.stop()
            return node.start
        case "exit_delay":
            net.back.both(delay=300)
            return net.back.both
        case "exit_site_delay":
            net.back.netem("n", 3, delay=400)
            net.back.pick("n", 3, f"ip dst {alpha}/32")
            return lambda: net.back.unpick("n")
        case "exit_site_silent":
            return silent(net.back, "n", f"ip dst {alpha}/32")
        case "site_slow":
            return sites(alpha={"think_ms": 2500})
        case "site_refused":
            return sites(alpha={"mode": "refuse"})
        case "site_reset":
            return sites(alpha={"mode": "reset"})
        case "site_silent":
            return sites(alpha={"mode": "hang"})
        case "dsite_slow":
            return sites(done={"think_ms": 2500})
        case "dsite_refused":
            return sites(done={"mode": "refuse"})
        case "dsite_reset":
            return sites(done={"mode": "reset"})
        case "dsite_silent":
            # dthree has no IPv6 to fall back on.
            return silent(net.web, "x", "ip dst %s/32" % V4["dthree-lab.com"])
        case "dsite_delay":
            net.web.netem("x", 3, delay=400)
            net.web.pick("x", 3, "ip dst %s/32" % V4["dthree-lab.com"])
            return lambda: net.web.unpick("x")
        case "dns_slow":
            return dns(delay_ms=1500)
        case "dns_servfail":
            return dns(mode="servfail")
        case "dns_silent":
            return dns(mode="drop")
        case "dns_poison":
            # An address nothing answers at.
            ns("i", "ip route add blackhole 45.66.0.0/24")
            return dns(poison={"done-lab.com": "45.66.0.1"})
        case "ipv6_silent":
            ns("r", "ip -6 route replace blackhole 2400:20::/64")
            return lambda: ns("r", "ip -6 route del blackhole 2400:20::/64")
        case "quic_silent":
            net.wan.netem("r", 3, "loss 100%")
            net.wan.pick("r", 3, "ip protocol 17 0xff match ip dport 443 0xffff")
            return lambda: net.wan.unpick("r")
        case "mtu_hole":
            # Longer than 1280 bytes vanishes, both ways, without a word.
            for link, end in ((net.wan, "r"), (net.wan, "i")):
                link.netem(end, 3, "loss 100%")
                link.pick(end, 1, "u16 0x0500 0xffff at 2", prio=1)
                link.pick(end, 3, "u16 0x0500 0xff00 at 2", prio=2)
            return lambda: (net.wan.unpick("r"), net.wan.unpick("i"))
        case "switch":
            for c in ("ip addr flush dev eth0", "ip link set eth0 down", "ip addr add 192.168.88.2/24 dev wlan0",
                      "ip -6 addr add 2400:88::2/64 dev wlan0 nodad", "ip route add default via 192.168.88.1",
                      "ip -6 route add default via 2400:88::1"):
                ns("c", c)
            (work / "etc/resolv.conf").write_text("nameserver 192.168.88.1\n")
            return lambda: None
    raise SystemExit(f"unknown fault {fault}")


# Traffic of another device: it does not pass the kernel, only its link.
BULK_SERVER = """
import socket, threading
l = socket.create_server(('45.20.0.99', 9000))
while True:
    c, _ = l.accept()
    def send(c=c):
        try:
            while True: c.sendall(b'x' * 65536)
        except OSError: pass
    threading.Thread(target=send, daemon=True).start()
"""
BULK_CLIENT = """
import socket, time
while True:
    try:
        s = socket.socket(); s.setsockopt(socket.SOL_SOCKET, 25, b'eth0'); s.connect(('45.20.0.99', 9000))
        while s.recv(65536): pass
    except OSError: time.sleep(0.5)
"""


class Node:
    def __init__(self, work, tag, where):
        self.work, self.tag, self.where = work, tag, where
        self.start()

    def start(self):
        self.p = subprocess.Popen(["ip", "netns", "exec", self.where, str(HERE / "sing-box"), "run", "-c", str(self.work / f"{self.tag}.json")],
                                  stdout=open(self.work / f"{self.tag}.log", "a"), stderr=subprocess.STDOUT)

    def stop(self):
        self.p.kill()
        self.p.wait()


def inside(fault, proto, work, learned):
    """One run; everything it starts ends with its PID namespace."""
    os.environ["PATH"] += ":/sbin:/usr/sbin"
    for d in ("etc", "state", "cache"):
        (work / d).mkdir()
    for f in ("passwd", "group", "nsswitch.conf", "protocols", "services"):
        shutil.copy(f"/etc/{f}", work / "etc")
    (work / "etc/hosts").write_text("127.0.0.1 localhost\n")
    (work / "etc/resolv.conf").write_text("nameserver 192.168.77.1\n")
    sh(f"mount --bind {work}/etc /etc; mount -t tmpfs none /run; mount -t proc proc /proc")
    (work / "hosts.json").write_text(json.dumps({"v4": V4, "v6": V6}))
    if learned.exists() and fault != "learn":
        shutil.copytree(learned, work / "state", dirs_exist_ok=True)
    tool = str(HERE / "labtool")

    def control(sites=None, dns=None):
        tmp = work / "control.tmp"
        tmp.write_text(json.dumps({"sites": sites or {}, "dns": dns or {}}))
        tmp.rename(work / "control.json")
    control()
    sh(f"{tool} pki {work}")
    net = Net()
    kernel_config(work, proto)
    (work / "actors.json").write_text(json.dumps(actors(fault)))
    if fault == "app_slow":
        extra = []
        for s in ("alpha", "gamma", "done", "dthree"):
            extra += [{"kind": "lazy", "domain": f"{s}-lab.com", "every": 1.0, "bytes": 2000, "idle_ms": 3000},
                      {"kind": "poll", "domain": f"{s}-lab.com", "every": 1.5, "bytes": 2000, "hold_ms": 6000}]
        (work / "slow.json").write_text(json.dumps(extra))
    def spawn(name, log, *cmd):
        return subprocess.Popen(["ip", "netns", "exec", name, *cmd], stdout=open(work / f"{log}.log", "w"), stderr=subprocess.STDOUT)
    spawn("s", "site", tool, "site", str(work))
    spawn("r", "dns", tool, "dns", str(work))
    node = Node(work, "n1", "n")
    if proto == "split":
        Node(work, "n2", "x")
    # A socket's path has to be short, and a run's directory need not be.
    control_socket = Path("/run/rivulet/control.sock")
    env = ["--config-dir", str(work), "--state-dir", str(work / "state"), "--cache-dir", str(work / "cache"), "--runtime-dir", "/run/rivulet"]
    kernel = spawn("c", "kernel", KERNEL, *env, "run")
    for _ in range(300):
        time.sleep(0.1)
        if control_socket.exists():
            break
        if kernel.poll() is not None:
            raise SystemExit("the kernel did not start: " + (work / "kernel.log").read_text()[-2000:])
    ctl = Control(control_socket)
    time.sleep(1.5)
    spawn("c", "client", tool, "client", str(work))
    said = open(work / "said.jsonl", "w")
    began = time.time()
    marks = {"began": began}
    seen, flows = {}, {}

    def closed():
        """The kernel keeps only the latest closed connections: take the new ones."""
        for offset in range(0, 1000, 100):
            page = rows(ctl.call("flows.list", {"scope": "closed", "limit": 100, "offset": offset}))
            new = [x for x in page if x["id"] not in flows]
            flows.update((x["id"], x) for x in new)
            if len(new) < 100:
                break

    def poll():
        """What it says now; a line whenever that changes."""
        now = time.time()
        for method, params in (("conclusions.list", {"all": True}), ("insight.findings", {}), ("attention.list", {})):
            r = ctl.call(method, params)
            for item in rows(r):
                key = item.get("key") or json.dumps([item.get("cause"), item.get("states"), [e["key"] for e in item.get("evidence", [])]], sort_keys=True)
                # One that is recorded first and told later is two statements.
                k = (method, key, item.get("level"))
                if k not in seen:
                    said.write(json.dumps({"t": now, "from": method, "key": key, "item": item}) + "\n")
                seen[k] = now
        for k, last in list(seen.items()):
            if last < now:
                said.write(json.dumps({"t": now, "from": k[0], "key": k[1], "level": k[2], "gone": True}) + "\n")
                del seen[k]
        said.flush()

    def until(at):
        while time.time() < at:
            poll()
            closed()
            time.sleep(min(1.0, max(0, at - time.time())))

    # The applications' traffic must pass the kernel, or nothing here means anything.
    until(began + 6 * max(1, SPARSE / 2))
    if len(rows(ctl.call("flows.list", {"scope": "closed", "limit": 50}))) < 5 / SPARSE:
        raise SystemExit("the applications' traffic does not pass the kernel: " + json.dumps(ctl.call("capture.get")) + json.dumps(ctl.call("flows.list", {"scope": "closed", "limit": 5})))
    if fault == "learn":
        until(began + float(os.environ.get("LAB_LEARN", "170")))
        kernel.terminate()
        kernel.wait(20)
        shutil.rmtree(learned, ignore_errors=True)
        learned.mkdir(parents=True)
        shutil.copytree(work / "state/insight", learned / "insight")
        for f in ("network-salt",):
            shutil.copy(work / "state" / f, learned)
        if not (learned / "insight/current.bin").exists():
            raise SystemExit("nothing was learned")
        return
    before, during, after = PHASES
    if fault == "node_delay_dsite_before":
        # Down for long enough that the user was told of it.
        control(sites={"done-lab.com": {"mode": "refuse"}})
        before += 40
    until(began + before)
    marks["fault"] = time.time()
    if fault == "app_slow":
        slow = work / "slow"
        slow.mkdir()
        shutil.copy(work / "ca.pem", slow)
        shutil.copy(work / "slow.json", slow / "actors.json")
        # A program of its own: the kernel tells them apart by that.
        os.link(tool, slow / "slowapp")
        sp = subprocess.Popen(["ip", "netns", "exec", "c", str(slow / "slowapp"), "client", str(slow)])
        end = sp.kill
    else:
        end = inject(net, fault, work, node, control)
    until(marks["fault"] + during)
    marks["snapshot"] = ctl.call("insight.services")
    end()
    marks["cleared"] = time.time()
    until(marks["cleared"] + after)
    marks["ended"] = time.time()
    with open(work / "flows.jsonl", "w") as f:
        for x in flows.values():
            f.write(json.dumps(x) + "\n")
    slots, after = {}, None
    while True:
        page = ctl.call("insight.export", {"after": after} if after else {})
        for x in page.get("slots", []) + page.get("current", {}).get("slots", []):
            slots[x["start_ms"]] = x.get("lookups", [])
        if not (after := page.get("next")):
            break
    (work / "lookups.json").write_text(json.dumps(slots))
    (work / "marks.json").write_text(json.dumps(marks | {"load": os.getloadavg()}))


# ---- outside ----

def start(fault, proto, round_):
    work = OUT / f"{fault}.{proto}.{round_}"
    shutil.rmtree(work, ignore_errors=True)
    work.mkdir(parents=True)
    log = open(work / "lab.log", "w")
    return subprocess.Popen(["nice", "-n", "10", "unshare", "-Urnmpf", "--kill-child", sys.executable, __file__, "inside", fault, proto, str(work)],
                            stdout=log, stderr=subprocess.STDOUT)


def main():
    match sys.argv[1:]:
        case ["inside", fault, proto, work]:
            inside(fault, proto, Path(work), OUT / f"learned.{proto}")
        case ["learn", *protos]:
            ps = [start("learn", p, 0) for p in protos or PROTOS]
            sys.exit(max(p.wait() for p in ps))
        case ["run", fault, proto, round_]:
            sys.exit(start(fault, proto, round_).wait())
        case ["all", *rest]:
            jobs, rounds, names = 8, 1, []
            while rest:
                a = rest.pop(0)
                if a == "-j":
                    jobs = int(rest.pop(0))
                elif a == "-r":
                    rounds = int(rest.pop(0))
                else:
                    names.append(a)
            todo = [(f, p, r) for r in range(rounds) for f in names or FAULTS for p in setups(f)]
            random.shuffle(todo)
            running = {}
            while todo or running:
                while todo and len(running) < jobs:
                    job = todo.pop()
                    running[start(*job)] = job
                    time.sleep(0.7)
                for p in [p for p in running if p.poll() is not None]:
                    job = running.pop(p)
                    print(time.strftime("%H:%M:%S"), *job, "failed" if p.returncode else "done", flush=True)
                time.sleep(0.3)
        case ["report", *_]:
            import report
            report.main(OUT)
        case _:
            raise SystemExit(__doc__)


if __name__ == "__main__":
    main()
