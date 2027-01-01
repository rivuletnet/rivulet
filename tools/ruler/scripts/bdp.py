"""Single isolated sample for rivulet-ruler bdp. Invoked by the ruler with -I."""

from concurrent.futures import ThreadPoolExecutor
from contextlib import ExitStack, contextmanager
import json
import os
from pathlib import Path
import socket
import struct
import subprocess as sp
import sys
import threading
import time

CLIENT = "10.94.0.1"
PEER = "10.94.0.2"
TARGET = 19117
PROXY = 17488
PORT = 18443


def check(ok, message):
    if not ok:
        raise RuntimeError(message)


def run(*args, data=None):
    return sp.check_output(args, input=data, text=True).strip()


@contextmanager
def process(args, env=None):
    with sp.Popen(args, stdout=sys.stderr, env=env) as child:
        try:
            yield child
        finally:
            child.terminate()
            try:
                child.wait(timeout=2)
            except sp.TimeoutExpired:
                child.kill()


def network(stack, opts):
    # Both namespaces are anonymous. Only change settings after checking
    # that the worker, the peer and the VM's init live in different nets.
    check(hasattr(os, "setns"), "bdp requires Python 3.12 or newer")
    local = Path("/proc/self/ns/net")
    check(not local.samefile("/proc/1/ns/net"), "missing network isolation")
    child = stack.enter_context(process(["unshare", "--net", "sleep", "120"]))
    peer_net = Path(f"/proc/{child.pid}/ns/net")
    for _ in range(200):
        if not peer_net.samefile(local):
            break
        time.sleep(.01)
    else:
        raise RuntimeError("peer namespace not ready")
    ns = ["nsenter", "-n", "-t", str(child.pid), "--no-fork", "--"]
    run("ip", "link", "add", "cl0", "type", "veth", "peer", "name", "sv0")
    run("ip", "link", "set", "sv0", "netns", str(child.pid))
    for prefix, dev, addr in [([], "cl0", CLIENT), (ns, "sv0", PEER)]:
        run(*prefix, "ip", "link", "set", "lo", "up")
        run(*prefix, "ip", "addr", "add", addr + "/24", "dev", dev)
        run(*prefix, "ip", "link", "set", dev, "up")
        run(*prefix, "ethtool", "-K", dev, "gro", "off", "gso", "off", "tso", "off")
        if opts["wide"]:
            run(*prefix, "sysctl", "-qw", "net.ipv4.tcp_rmem=4096 131072 33554432",
                "net.ipv4.tcp_wmem=4096 16384 33554432")
        # Allow at least a full BDP of queued 1000-byte packets.
        limit = max(8000, opts["rtt_ms"] * opts["rate_mbps"] // 8)
        run(*prefix, "tc", "qdisc", "replace", "dev", dev, "root", "netem",
            "limit", str(limit), "delay", f"{opts['rtt_ms'] / 2}ms",
            "rate", f"{opts['rate_mbps']}mbit")
    with local.open("rb") as home, peer_net.open("rb") as remote:
        os.setns(remote.fileno())
        try:
            target = stack.enter_context(socket.create_server(("0.0.0.0", TARGET), backlog=128))
            target.settimeout(15)
        finally:
            os.setns(home.fileno())
    return ns, target


def certificate():
    run("openssl", "req", "-x509", "-newkey", "ec", "-pkeyopt", "ec_paramgen_curve:P-256",
        "-nodes", "-subj", "/CN=peer.test", "-addext", "subjectAltName=DNS:peer.test",
        "-addext", "basicConstraints=critical,CA:FALSE", "-keyout", "key.pem", "-out", "cert.pem")


def wireguard(ns):
    # The userspace WireGuard client discovers its uplink by default route.
    # The only gateway is the other end of this isolated veth pair.
    run("ip", "route", "add", "default", "via", PEER, "dev", "cl0")
    server_key, client_key = run("wg", "genkey"), run("wg", "genkey")
    run(*ns, "ip", "link", "add", "wg0", "type", "wireguard")
    run(*ns, "wg", "set", "wg0", "private-key", "/dev/stdin", "listen-port", str(PORT),
        "peer", run("wg", "pubkey", data=client_key + "\n"), "allowed-ips", "10.9.0.2/32",
        data=server_key + "\n")
    run(*ns, "ip", "addr", "add", "10.9.0.1/24", "dev", "wg0")
    run(*ns, "ip", "link", "set", "wg0", "mtu", "1420", "up")
    peer = dict(address=PEER, port=PORT, public_key=run("wg", "pubkey", data=server_key + "\n"),
                allowed_ips=["10.9.0.0/24"])
    return (dict(name="lab", type="wireguard", peers=[peer]),
            dict(private_key=client_key, address=["10.9.0.2/32"]))


def tunnel(kind, version, username, password):
    if kind == "masque":
        cert = dict(certificateFile=str(Path("cert.pem").resolve()), keyFile=str(Path("key.pem").resolve()))
        tls = dict(alpn=[version], certificates=[cert])
        settings = dict(users=[{"email": username, "pass": password}],
                        address=["10.60.0.1/24", "fd60::1/64"], mtu=1280)
        inbound = dict(listen=PEER, port=PORT, protocol=kind, settings=settings,
                       streamSettings=dict(network=kind, security="tls", tlsSettings=tls))
        out = dict(protocol="freedom", settings=dict(redirect="127.0.0.1:0",
                   finalRules=[dict(action="allow", ip=["127.0.0.1/32"])]))
        Path("server.json").write_text(json.dumps(dict(inbounds=[inbound], outbounds=[out])))
        return ["run", "-c", "server.json"]
    transport = "http2" if version == "h2" else "quic"
    Path("vpn.toml").write_text(f'''listen_address = "{PEER}:{PORT}"
ipv6_available = true
allow_private_network_connections = true
credentials_file = "credentials.toml"
[listen_protocols.{transport}]
''')
    Path("hosts.toml").write_text('''[[main_hosts]]
hostname = "peer.test"
cert_chain_path = "cert.pem"
private_key_path = "key.pem"
''')
    Path("credentials.toml").write_text(f'[[client]]\nusername = "{username}"\npassword = "{password}"\n')
    return ["vpn.toml", "hosts.toml", "--jobs", "2"]


def sing_box_config(kind, node, profile, device):
    config = dict(log=dict(level="warn"),
                  inbounds=[dict(type="socks", listen="127.0.0.1", listen_port=PROXY)],
                  route=dict(final="lab"))
    if kind == "wireguard":
        endpoint = dict(profile["endpoints"][0], **device["endpoints"]["lab"])
        endpoint["tag"] = endpoint.pop("name")
        # In sing-box 1.15 the sole peer is the default for this endpoint.
        del endpoint["peers"][0]["allowed_ips"]
        endpoint["mtu"] = 1420
        config["endpoints"] = [endpoint]
    else:
        outbound = dict(node)
        outbound["tag"] = outbound.pop("name")
        if kind == "direct":
            del outbound["server"]
        else:
            outbound.update(server=PEER, server_port=PORT)
        if kind == "tuic":
            outbound["tls"]["alpn"] = ["h3"]
            outbound["congestion_control"] = "cubic"
        if kind == "socks":
            outbound["version"] = "5"
        if kind == "naive":
            # Only compare H2. Cronet uses TCP unless QUIC is requested.
            del outbound["http_version"]
        if kind == "snell6":
            outbound.update(type="snell", version=6, mode="default")
        config["outbounds"] = [outbound]
    Path("sing-box.json").write_text(json.dumps(config))


def configure(opts, ns):
    protocol = opts["case"]["protocol"]
    kind, _, version = protocol.partition("-")
    dest = PEER
    expected = PEER
    password = "labTest001234"
    user = "tunnel@rivulet.test"
    uuid = "00000000-0000-4000-8000-000000000001"
    node = dict(name="lab", type=kind, server=f"{PEER}:{PORT}")
    device = dict(proxy=dict(name="mixed", port=PROXY))
    profile = dict(final="block")
    peer_env = os.environ.copy()
    args = []
    if kind in ("vless", "vmess", "trojan", "anytls", "tuic", "naive",
                "hysteria2", "masque", "trusttunnel"):
        certificate()
        node["tls"] = dict(server_name="peer.test", certificate_path=str(Path("cert.pem").resolve()))
    if kind in ("raw", "direct"):
        expected = CLIENT
    elif kind == "wireguard":
        dest, expected = "10.9.0.1", "10.9.0.2"
        endpoint, identity = wireguard(ns)
        profile["endpoints"] = [endpoint]
        device["endpoints"] = dict(lab=identity)
    elif kind == "tsubasa":
        dest = "10.9.0.1"
        expected = dest if version == "streams" else "10.9.0.2"
        node.update(address="10.9.0.2/24", password=password, streams=version == "streams")
        peer_env["TSUBASA_PASSWORD"] = password
        args = ["-mode", "server", "-listen", node["server"], "-tun-addr", dest + "/24",
                "-multi", "-streams", "-fec", "-firewall=false"]
    elif kind in ("snell5", "snell6"):
        node.update(type="snell", version=int(kind[-1]), psk=password)
        mode = "ipv6 = false" if kind == "snell5" else "mode = default"
        Path("snell.conf").write_text(f"[snell-server]\nlisten = {PEER}:{PORT}\npsk = {password}\n{mode}\n")
        args = ["-c", "snell.conf", "-l", "error"]
    elif kind in ("masque", "trusttunnel"):
        if kind == "masque":
            dest, expected = "192.0.2.1", "127.0.0.1"
        node.update(username=user, password=password, http_version=version)
        args = tunnel(kind, version, user, password)
    else:
        inbound = dict(type=kind, listen=PEER, listen_port=PORT)
        if "tls" in node:
            tls = dict(enabled=True, server_name="peer.test", certificate_path="cert.pem",
                       key_path="key.pem")
            if kind == "tuic":
                tls["alpn"] = ["h3"]
            inbound["tls"] = tls
            credentials = {}
            if kind in ("vless", "vmess", "tuic"):
                credentials["uuid"] = uuid
            if kind not in ("vless", "vmess"):
                credentials["password"] = password
            node["tls"]["enabled"] = True
            if kind == "naive":
                credentials["username"] = "user"
                node["http_version"] = version
            node.update(credentials)
            inbound["users"] = [credentials if kind == "naive" else dict(name="lab", **credentials)]
        elif kind in ("ss", "ss2022"):
            ss = dict(type="shadowsocks", method="aes-128-gcm", password=password)
            if kind == "ss2022":
                ss.update(method="2022-blake3-aes-128-gcm", password="AAECAwQFBgcICQoLDA0ODw==")
            node.update(ss)
            inbound.update(ss)
        Path("server.json").write_text(json.dumps(dict(log=dict(level="error"), inbounds=[inbound])))
        args = ["run", "-c", "server.json"]
    if kind == "vmess":
        node["security"] = "aes-128-gcm"
    if opts["server"]:
        profile["nodes"] = [node]
    profile["rules"] = [dict(ip_cidr=dest + "/32", to="direct" if expected == CLIENT else "lab")]
    client_env = os.environ.copy()
    if opts["case"]["client"] == "sing-box":
        sing_box_config(kind, node, profile, device)
        return dest, expected, args, peer_env, client_env
    for part in ("state", "runtime", "config", "cache"):
        Path(part).mkdir(mode=0o700)
        client_env[f"RIVULET_{part.upper()}_DIR"] = str(Path(part).resolve())
    Path("state/device.jsonc").write_text(json.dumps(device))
    Path("config/config.jsonc").write_text(json.dumps(profile))
    return dest, expected, args, peer_env, client_env


def connect(dest, ident, raw):
    addr = (dest, TARGET) if raw else ("127.0.0.1", PROXY)
    sock = socket.create_connection(addr, timeout=15)
    if not raw:
        sock.sendall(b"\x05\x01\x00")
        check(sock.recv(2, socket.MSG_WAITALL) == b"\x05\x00", "SOCKS greeting")
        sock.sendall(b"\x05\x01\x00\x01" + socket.inet_aton(dest) + struct.pack("!H", TARGET))
        header = sock.recv(4, socket.MSG_WAITALL)
        check(len(header) == 4 and header[:2] == b"\x05\x00", f"SOCKS connect {header!r}")
        length = {1: 6, 4: 18}[header[3]]
        check(len(sock.recv(length, socket.MSG_WAITALL)) == length, "short SOCKS reply")
    sock.sendall(bytes([ident]))
    return sock


def sockets(stack, target, dest, expected, count, raw):
    # Accept order and connect completion order can both change. Match the
    # two ends by an in-band marker before starting any payload.
    with ThreadPoolExecutor(max_workers=count) as pool:
        opened = [pool.submit(connect, dest, i, raw) for i in range(count)]
        clients = [stack.enter_context(task.result()) for task in opened]
    peers = [None] * count
    for _ in clients:
        sock, (addr, _) = target.accept()
        stack.enter_context(sock)
        sock.settimeout(15)
        check(addr == expected, f"unexpected target peer {addr}, expected {expected}")
        ident, = sock.recv(1, socket.MSG_WAITALL)
        check(ident < count and peers[ident] is None, "invalid stream marker")
        peers[ident] = sock
    return clients, peers


def usage(child):
    if child is None:
        return 0, 0
    check(child.poll() is None, f"process exited with status {child.returncode}")
    path = Path(f"/proc/{child.pid}")
    fields = (path / "stat").read_text().rsplit(")", 1)[1].split()
    cpu = (int(fields[11]) + int(fields[12])) / os.sysconf("SC_CLK_TCK")
    peak = (path / "status").read_text().split("VmHWM:")[1].split()[0]
    return cpu, int(peak)


def counters(prefix, dev):
    # The qdisc and the receiver are polled separately. Use the midpoint
    # of each tc invocation to estimate its own measurement interval.
    before = time.monotonic()
    tc = json.loads(run(*prefix, "tc", "-s", "-j", "qdisc", "show", "dev", dev))[0]
    stamp = (before + time.monotonic()) / 2
    rows = run(*prefix, "cat", "/proc/net/snmp").splitlines()

    def stat(protocol, field):
        keys, values = [line.split() for line in rows if line.startswith(protocol + ":")]
        return int(values[keys.index(field)])

    return dict(stamp=stamp, wire=tc["bytes"], drops=tc["drops"], tcp_retrans=stat("Tcp", "RetransSegs"),
                udp_recv_errors=stat("Udp", "RcvbufErrors"), udp_send_errors=stat("Udp", "SndbufErrors"))


def budget(stack, opts, client):
    # iOS prepares keys in the main app. Linux derives them in the same
    # process, so apply the transfer budget after the handshake in this case.
    group = Path(f"/proc/{client.pid}/cgroup").read_text().strip().split("::")[-1]
    path = Path("/sys/fs/cgroup") / group.lstrip("/")
    check(path.name.startswith("run-") and path.suffix == ".scope", "missing client scope")
    if opts["case"]["protocol"].startswith("tsubasa"):
        check((path / "memory.max").read_text().strip() == "167772160", "unexpected startup budget")
        (path / "memory.high").write_text(str(opts["memory_high"]))
        (path / "memory.max").write_text(str(opts["memory_max"]))
    check(int((path / "memory.max").read_text()) == opts["memory_max"], "missing transfer budget")
    peak = stack.enter_context((path / "memory.peak").open("r+"))
    peak.write("0")
    peak.flush()
    peak.seek(0)
    return peak


def transfer(stack, opts, tx, rx, client, peer, ns):
    start = threading.Event()
    stop = threading.Event()
    errors = []
    totals = [0] * len(rx)

    def pump(sock, i, send):
        marker = bytes([i + 1])
        chunk = marker * 65536
        start.wait()
        try:
            while not stop.is_set():
                if send:
                    sock.sendall(chunk)
                else:
                    data = sock.recv(len(chunk))
                    check(data and data.count(marker) == len(data), f"short or corrupt stream {i}")
                    totals[i] += len(data)
        except Exception as exc:
            if not stop.is_set():
                errors.append(exc)

    def snapshot():
        return [counters([], "cl0"), counters(ns, "sv0")]

    stack.callback(stop.set)
    for send, group in [(True, tx), (False, rx)]:
        for i, sock in enumerate(group):
            sock.settimeout(60)
            threading.Thread(target=pump, args=(sock, i, send), daemon=True).start()
    start.set()
    time.sleep(opts["warmup_seconds"])
    network_start = snapshot()
    cpu, _ = usage(client)
    server_cpu, _ = usage(peer)
    begin = time.monotonic()
    prev = totals.copy()
    slices = []
    stamps = []
    for second in range(1, opts["seconds"] + 1):
        time.sleep(max(0, begin + second - time.monotonic()))
        elapsed = time.monotonic() - begin
        now = totals.copy()
        if errors:
            raise errors[0]
        check(abs(elapsed - second) < .1, "sampling clock slipped")
        stamps.append(elapsed)
        slices.append([a - b for a, b in zip(now, prev)])
        prev = now
        if second == opts["seconds"] // 2:
            tcp = [run(*prefix, "ss", "-tinm") for prefix in ([], ns)]
    end = snapshot()
    stop.set()
    if errors:
        raise errors[0]
    cpu_end, rss = usage(client)
    server_end, _ = usage(peer)
    diff = [{key: b[key] - a[key] for key in a} for a, b in zip(network_start, end)]
    # cl0 transmits uploads and sv0 transmits downloads. The other
    # direction carries ACKs and has an independent shaper.
    intervals = [side.pop("stamp") for side in diff]
    sender = int(opts["case"]["direction"] == "down")
    wire_elapsed = intervals[sender]
    check(abs(wire_elapsed - elapsed) < .1, "wire sampling clock slipped")
    wire = diff[sender]["wire"] * 8e-6 / wire_elapsed
    return dict(elapsed=elapsed, sample_times=stamps, bytes_per_second=slices,
                client_cpu_pct=100 * (cpu_end - cpu) / elapsed, client_peak_kib=rss,
                peer_cpu_pct=100 * (server_end - server_cpu) / elapsed,
                wire_elapsed=wire_elapsed, wire_mbps=wire, drops=sum(x["drops"] for x in diff), counters=diff, tcp=tcp)


def main(opts):
    case = opts["case"]
    run("taskset", "-pc", opts["driver_cpus"], str(os.getpid()))
    raw = case["protocol"] == "raw"
    with ExitStack() as stack:
        ns, target = network(stack, opts)
        dest, expected, args, peer_env, client_env = configure(opts, ns)
        peer = client = None
        if opts["server"]:
            peer = stack.enter_context(process(ns + [opts["server"]] + args, peer_env))
        if not raw:
            args = ["taskset", "-c", opts["client_cpus"], opts["binary"], "run"]
            if case["client"] == "sing-box":
                args += ["-c", "sing-box.json", "--disable-color"]
            else:
                args += ["--log-level", "warn"]
            if opts["shape"]:
                # No privileged service is installed. The scope lives only as long as the client.
                derive = case["protocol"].startswith("tsubasa")
                limit = 160 << 20 if derive else opts["memory_max"]
                args = ["systemd-run", "--scope", "--quiet", "-p", f"MemoryMax={limit}",
                        "-p", f"MemoryHigh={limit if derive else opts['memory_high']}", "--"] + args + ["--shape", "ios"]
            client = stack.enter_context(process(args, client_env))
            for _ in range(500):
                check(client.poll() is None, "client failed to start")
                # A separate SOCKS request would affect the first-tunnel measurement.
                if f":{PROXY:04X} " in Path("/proc/net/tcp").read_text():
                    break
                time.sleep(.01)
            else:
                raise RuntimeError("SOCKS listener not ready")
        if peer:
            time.sleep(.2)
            check(peer.poll() is None, "peer failed to start")
        begin = time.monotonic()
        tx, rx = sockets(stack, target, dest, expected, case["flows"], raw)
        setup = time.monotonic() - begin
        if case["direction"] == "down":
            tx, rx = rx, tx
        peak = budget(stack, opts, client) if opts["shape"] and client else None
        result = transfer(stack, opts, tx, rx, client, peer, ns)
        result["connect_seconds"] = setup
        if peak:
            result["transfer_peak_bytes"] = int(peak.read())
        return result


if __name__ == "__main__":
    print(json.dumps(main(json.loads(sys.argv[1]))))
