#!/usr/bin/env python3
"""Export a snapshot of a running kernel's insight data as UI test fixtures.

Reads the control socket read-only and writes one JSON file per method into
the output directory. Addresses, network identifiers and network names are
replaced by stable placeholders of the same kind (private stays private,
Tailscale stays in 100.64.0.0/10, FakeIP stays in 198.18.0.0/15) and home
directories become /Users/user or /home/user; domains, apps, processes and
outbound names are kept.

    scripts/insight-sample.py target/insight-sample
    scripts/insight-sample.py --socket /var/run/rivulet/control.sock <dir>
"""
import argparse
import ipaddress
import json
import pathlib
import re
import socket

CALLS = [
    ("daemon.info", {}),
    ("state.get", {}),
    ("network.list", {}),
    ("flows.list.active", ("flows.list", {"limit": 1000})),
    ("flows.list.closed", ("flows.list", {"limit": 1000, "scope": "closed"})),
    ("flows.list.rejected", ("flows.list", {"limit": 1000, "scope": "rejected"})),
    ("flows.groups.origin", ("flows.groups", {"by": "origin"})),
    ("flows.groups.target", ("flows.groups", {"by": "target"})),
    ("insight.services", {}),
    ("insight.outbounds", {}),
    ("insight.findings", {}),
    ("insight.timeline", {}),
    ("insight.networks", {}),
    ("insight.nodes", {}),
    ("insight.apps", {}),
    ("insight.origins", {"limit": 500}),
    ("insight.targets", {"limit": 10}),
    ("traffic.history.minute", ("traffic.history", {"resolution": "minute"})),
    ("traffic.history.quarter_hour", ("traffic.history", {"resolution": "quarter_hour"})),
    ("traffic.history.hour", ("traffic.history", {"resolution": "hour"})),
]

# Per-object reads, one file each keyed by the object: every listed target's outbounds,
# every node's round trip by hour.
DETAILS = [
    ("insight.targets.outbounds", "insight.targets", "targets", "key", lambda k: {"target": k}),
    ("insight.node.hours", "insight.node", "nodes", "outbound", lambda k: {"outbound": k}),
]
SOURCES = {"targets": "insight.targets", "nodes": "insight.nodes"}


def call(path, method, params):
    with socket.socket(socket.AF_UNIX) as s:
        s.settimeout(30)
        s.connect(path)
        s.sendall((json.dumps({"jsonrpc": "2.0", "id": 1, "method": method, "params": params}) + "\n").encode())
        buf = b""
        while b"\n" not in buf:
            chunk = s.recv(1 << 20)
            if not chunk:
                break
            buf += chunk
    reply = json.loads(buf.split(b"\n")[0])
    if "error" in reply:
        raise RuntimeError(f"{method}: {reply['error'].get('message')}")
    return reply["result"]


class Scrubber:
    """Stable placeholders that keep each value's kind."""

    def __init__(self):
        self.ips, self.nets, self.names = {}, {}, {}

    def ip(self, text):
        try:
            addr = ipaddress.ip_address(text)
        except ValueError:
            return text
        if text in self.ips:
            return self.ips[text]
        n = len(self.ips) + 1
        if addr.version == 4:
            if addr in ipaddress.ip_network("198.18.0.0/15") or addr.is_loopback or addr.is_unspecified:
                out = text
            elif addr in ipaddress.ip_network("100.64.0.0/10"):
                out = f"100.64.{n // 250}.{n % 250 + 1}"
            elif addr.is_private or addr.is_link_local:
                out = f"192.168.{n // 250}.{n % 250 + 1}"
            elif addr.is_multicast:
                out = text
            else:
                out = f"203.0.{113 + n // 250}.{n % 250 + 1}"
        else:
            if addr.is_loopback or addr.is_unspecified or addr.is_multicast:
                out = text
            elif addr in ipaddress.ip_network("fd7a:115c:a1e0::/48"):
                out = f"fd7a:115c:a1e0::{n:x}"
            elif addr.is_private or addr.is_link_local:
                out = f"fd00::{n:x}"
            else:
                out = f"2001:db8::{n:x}"
        self.ips[text] = out
        return out

    def net(self, text):
        return self.nets.setdefault(text, f"{len(self.nets) + 1:016x}")

    def name(self, text):
        return self.names.setdefault(text, f"网络 {len(self.names) + 1}")


IPV4 = r"(?:\d{1,3}\.){3}\d{1,3}"
IPV6 = r"\[[0-9a-fA-F:]+\]|(?<![\w:])[0-9a-fA-F]{0,4}(?::[0-9a-fA-F]{0,4}){2,7}(?![\w:])"
ADDR = re.compile(rf"{IPV4}|{IPV6}")
HOME = re.compile(r"(/Users|/home)/(?!(?:user|Shared)(?:/|$))[^/\s\"]+")
NETWORK_KEYS = {"network", "network_id", "id"}
NAME_KEYS = {"name", "wifi_name", "ssid"}


def scrub(value, s, key=None, parent=None):
    if isinstance(value, dict):
        is_network = parent == "networks" or "wifi_name" in value
        return {k: scrub(v, s, k, "network" if is_network else k) for k, v in value.items()}
    if isinstance(value, list):
        return [scrub(v, s, key, key) for v in value]
    if not isinstance(value, str):
        return value
    if key in NETWORK_KEYS and re.fullmatch(r"[0-9a-f]{16}", value):
        return s.net(value)
    if parent == "network" and key in NAME_KEYS:
        return s.name(value)

    def repl(m):
        token = m.group(0)
        if token.startswith("["):
            return "[" + s.ip(token[1:-1]) + "]"
        return s.ip(token)

    return HOME.sub(r"\1/user", ADDR.sub(repl, value))


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("out")
    ap.add_argument("--socket", default="/var/run/rivulet/control.sock")
    args = ap.parse_args()
    out = pathlib.Path(args.out)
    out.mkdir(parents=True, exist_ok=True)
    s = Scrubber()
    for name, spec in CALLS:
        method, params = spec if isinstance(spec, tuple) else (name, spec)
        try:
            result = call(args.socket, method, params)
        except RuntimeError as e:
            print(f"skip {e}")
            continue
        (out / f"{name}.json").write_text(json.dumps(scrub(result, s), ensure_ascii=False, indent=1) + "\n")
        print(f"wrote {name}.json")
    for name, method, field, key, params in DETAILS:
        try:
            listed = call(args.socket, SOURCES[field], {"limit": 10} if field == "targets" else {})
            found = {scrub(row[key], s): call(args.socket, method, params(row[key])) for row in listed[field]}
        except RuntimeError as e:
            print(f"skip {e}")
            continue
        (out / f"{name}.json").write_text(json.dumps(scrub(found, s), ensure_ascii=False, indent=1) + "\n")
        print(f"wrote {name}.json")


if __name__ == "__main__":
    main()
