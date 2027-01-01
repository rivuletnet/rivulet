"""Linux VM only. Run under sudo unshare -n with paths to rivulet and tsubasa-tun.

Uses an unmodified v2 server (314.03 or newer, --case knocks needs a server with bit 31), without a gateway or any
external network. A direct connection to the echo service would have the
wrong source. No upstream binary is downloaded or distributed here.
"""

import argparse
import concurrent.futures
import contextlib
import json
import os
import secrets
import socket
import struct
import subprocess
import sys
import tempfile
import threading
import time
from pathlib import Path

LOCAL = "127.0.0.1"
CLIENT = "10.9.0.2"
SERVER = "10.9.0.1"
PROXY = (LOCAL, 17488)


@contextlib.contextmanager
def process(args, env, **kwargs):
    with subprocess.Popen(args, env=env, **kwargs) as proc:
        try:
            yield proc
        finally:
            proc.terminate()
            try:
                proc.wait(timeout=3)
            except subprocess.TimeoutExpired:
                proc.kill()


def wait_for(proc, ready):
    until = time.monotonic() + 10
    while proc.poll() is None and time.monotonic() < until:
        if ready():
            return
        time.sleep(0.05)
    raise RuntimeError(f"{proc.args[0]} did not start")


def receive(s, n):
    data = bytearray()
    while len(data) < n:
        part = s.recv(n - len(data))
        if not part:
            raise EOFError(f"received {len(data)} of {n} bytes")
        data.extend(part)
    return bytes(data)


def command(s, request):
    s.sendall(b"\x05\x01\x00")
    assert receive(s, 2) == b"\x05\x00"
    s.sendall(request)
    reply = receive(s, 10)
    assert reply[:4] == b"\x05\x00\x00\x01", reply
    return socket.inet_ntoa(reply[4:8]), int.from_bytes(reply[8:], "big")


def tcp(size=32768, streams=False, half_close=False):
    with socket.socket() as listener, socket.create_connection(PROXY) as client:
        listener.bind((SERVER, 0))
        listener.listen()
        target = socket.inet_aton(SERVER) + struct.pack("!H", listener.getsockname()[1])
        command(client, b"\x05\x01\x00\x01" + target)
        peer, addr = listener.accept()
        with peer:
            assert addr[0] == (SERVER if streams else CLIENT), addr
            data = os.urandom(size)
            start = time.monotonic()
            client.sendall(data)
            assert receive(peer, len(data)) == data
            upload = time.monotonic() - start
            if half_close:
                client.shutdown(socket.SHUT_WR)
                assert peer.recv(1) == b""
            start = time.monotonic()
            peer.sendall(data)
            assert receive(client, len(data)) == data
            if half_close:
                peer.shutdown(socket.SHUT_WR)
                assert client.recv(1) == b""
            return upload, time.monotonic() - start


def no_fallback():
    # Without stream negotiation the TCP connect must fail before handing a
    # socket to SOCKS, even though the IP-mode server can reach the listener.
    with socket.socket() as listener, socket.create_connection(PROXY) as client:
        listener.bind((SERVER, 0))
        listener.listen()
        target = socket.inet_aton(SERVER) + struct.pack("!H", listener.getsockname()[1])
        client.sendall(b"\x05\x01\x00")
        assert receive(client, 2) == b"\x05\x00"
        client.sendall(b"\x05\x01\x00\x01" + target)
        response = receive(client, 2)
        assert response[0] == 5 and response[1] != 0, response
        listener.settimeout(0.2)
        try:
            listener.accept()
        except TimeoutError:
            return
        raise AssertionError("stream-only configuration fell back to IP")


def udp(wrong_key=False):
    with (socket.socket(type=socket.SOCK_DGRAM) as peer,
          socket.socket(type=socket.SOCK_DGRAM) as client,
          socket.create_connection(PROXY) as control):
        peer.bind((SERVER, 0))
        relay = command(control, b"\x05\x03\x00\x01" + bytes(6))
        header = bytes(3) + b"\x01" + socket.inet_aton(SERVER) + struct.pack("!H", peer.getsockname()[1])
        for size in (32, 1210, 1352):
            data = os.urandom(size)
            client.sendto(header + data, relay)
            if wrong_key:
                peer.settimeout(7)  # Longer than one complete handshake attempt.
                try:
                    peer.recvfrom(4096)
                except TimeoutError:
                    return
                raise AssertionError("UDP reached the destination with the wrong key")
            got, addr = peer.recvfrom(4096)
            assert addr[0] == CLIENT and got == data, addr
            peer.sendto(got, addr)
            assert client.recv(4096) == header + data


@contextlib.contextmanager
def lossy_relay():
    """Drop one large wire packet in each direction, after the small UDP echo.

    A single UDP call has no retransmission. Recovering it in both directions
    requires our encoder to match the server's decoder and vice versa.
    """
    upstream = (LOCAL, 15300)
    done = threading.Event()
    dropped = set()
    key_loss = [0, 0]
    with socket.socket(type=socket.SOCK_DGRAM) as relay:
        relay.bind((LOCAL, 15301))
        relay.settimeout(0.1)

        def forward():
            client = None
            saw_reply = False
            while not done.is_set():
                try:
                    data, addr = relay.recvfrom(65536)
                except TimeoutError:
                    continue
                inbound = addr == upstream
                if not inbound:
                    client = addr
                # The first server datagram is its handshake reply. With the
                # negotiated PQ bit only KEM messages may use phase zero now.
                if saw_reply and len(data) >= 128 and not data[4] & 0x80 and key_loss[inbound] < 3:
                    key_loss[inbound] += 1
                    continue
                saw_reply |= inbound
                if len(data) > 900 and inbound not in dropped:
                    dropped.add(inbound)
                    continue
                relay.sendto(data, client if inbound else upstream)

        thread = threading.Thread(target=forward)
        thread.start()
        try:
            yield
            assert dropped == {True, False}
            assert key_loss == [3, 3], key_loss
        finally:
            done.set()
            thread.join()


@contextlib.contextmanager
def impaired(loss, seed):
    """Shape only the encrypted UDP traffic. Leave SOCKS, the TUN and local echo untouched."""
    def tc(*args):
        subprocess.run(["tc", *args], check=True)

    tc("qdisc", "add", "dev", "lo", "root", "handle", "1:", "prio",
       "bands", "3", "priomap", *(["0"] * 16))
    try:
        for band, port in enumerate(("dst_port", "src_port"), start=2):
            tc("qdisc", "add", "dev", "lo", "parent", f"1:{band}", "handle", f"{band}0:",
               "netem", "delay", "25ms", "loss", "random", f"{loss}%", "seed", str(seed + band),
               "rate", "40mbit")
            tc("filter", "add", "dev", "lo", "protocol", "ip", "parent", "1:", "prio", str(band),
               "flower", "ip_proto", "udp", port, "15300", "classid", f"1:{band}")
        yield
    finally:
        tc("qdisc", "del", "dev", "lo", "root")


def measure(fec, loss, seed, concurrency=1, *, streams=False):
    size = 512 * 1024
    with impaired(loss, seed):
        start = time.monotonic()
        with concurrent.futures.ThreadPoolExecutor(max_workers=concurrency) as executor:
            results = list(executor.map(tcp, [size] * concurrency, [streams] * concurrency))
        elapsed = time.monotonic() - start
        time.sleep(0.25)
        queues = json.loads(subprocess.check_output(["tc", "-s", "-j", "qdisc", "show", "dev", "lo"]))
        links = [q for q in queues if q["kind"] == "netem"]
        assert len(links) == 2 and all(q["packets"] for q in links)
        result = dict(fec=fec, streams=streams, loss=loss, seed=seed, size=size, connections=concurrency,
                      elapsed_s=elapsed, bytes_delivered=sum(q["bytes"] for q in links),
                      dropped=sum(q["drops"] for q in links))
        if concurrency == 1:
            upload, download = results[0]
            result.update(up_mbps=size * 8 / upload / 1e6, down_mbps=size * 8 / download / 1e6)
        print(json.dumps(result), flush=True)


def check(binary, upstream, fec, obfs, paths, loss=False, wrong_key=False, *,
          scenario=None, middle=None, no_streams=False, exercise=None, knocks=False, **options):
    password = secrets.token_hex(24)
    args = [upstream, "-mode", "server", "-listen", "127.0.0.1:15300",
            "-tun-addr", SERVER + "/24", "-multi", "-streams", "-firewall=false"]
    if no_streams:
        args.remove("-streams")
    if fec:
        args.append("-fec")
    env = dict(os.environ, TSUBASA_PASSWORD=password)
    if options.get("transport") == "faketcp":
        args.extend(["-transport", "auto"])
    if options.get("look"):
        args.extend(["-look-site", "127.0.0.1:4443"])
    if middle:
        args.extend(["-carry-listen", "127.0.0.1:15302"])
        env["TSUBASA_CARRY_PASSWORD"] = secrets.token_hex(24)
    with tempfile.TemporaryDirectory() as root, contextlib.ExitStack() as stack:
        server = stack.enter_context(process(args, env))
        wait_for(server, lambda: any(name == "tsub0" for _, name in socket.if_nameindex()))
        port = 15301 if loss else 15300
        if middle:
            port = 15303
            options["relay_password"] = secrets.token_hex(24)
            hop = [middle, "-firewall=false", "-listen", f"{LOCAL}:{port}", "-next", f"{LOCAL}:15302"]
            if fec:
                hop.append("-fec")
            stack.enter_context(process(hop, dict(os.environ, TSUBASA_PASSWORD=options["relay_password"],
                                                  TSUBASA_UP_PASSWORD=env["TSUBASA_CARRY_PASSWORD"])))
        env = os.environ.copy()
        for directory in ("config", "state", "cache", "runtime"):
            path = Path(root, directory)
            path.mkdir(mode=0o700)
            env[f"RIVULET_{directory.upper()}_DIR"] = str(path)
        node = dict(name="tunnel", type="tsubasa", server=f"{LOCAL}:{port}",
                    password=password, address=CLIENT + "/24", paths=paths, obfs=obfs, fec=fec, **options)
        if wrong_key:
            node["password"] += "-wrong"
        # A private address would otherwise use the default local bypass.
        config = {"nodes": [node], "rules": [{"ip_cidr": SERVER + "/32", "to": "tunnel"}],
                  "final": "block"}
        Path(root, "config/config.jsonc").write_text(json.dumps(config))
        Path(root, "state/device.jsonc").write_text(json.dumps({"proxy": {"name": "mixed", "port": PROXY[1]}}))
        capture = {}
        if knocks:
            log = stack.enter_context(tempfile.TemporaryFile())
            capture = dict(stdout=log, stderr=subprocess.STDOUT)
        with process([binary, "run", "--log-level", "debug"], env, **capture) as app:
            wait_for(app, lambda: Path(root, "runtime/control.sock").exists())
            if knocks:
                tcp(streams=True)
                # Ordinary QUIC also forwards data. Require both the control
                # reply and an authenticated report on the extra socket.
                def confirmed():
                    text = os.pread(log.fileno(), 65536, 0)
                    return (b"Tsubasa knock confirmed" in text and
                            b"Tsubasa additional QUIC path verified" in text)
                wait_for(app, confirmed)
                tcp(512 * 1024, streams=True)
                udp()
                print("Knocks confirmed, additional QUIC path and TCP/UDP verified", flush=True)
            elif exercise:
                exercise(app.pid)
                assert app.poll() is None and server.poll() is None
            elif no_streams and options.get("streams"):
                no_fallback()
                print("Stream negotiation rejection passed", flush=True)
            elif scenario:
                # Warm the key and the session before shaping the link.
                udp()
                measure(fec, *scenario, streams=options.get("streams", False))
            elif wrong_key:
                udp(wrong_key=True)
                assert app.poll() is None and server.poll() is None
                print("Wrong key delivered no UDP traffic", flush=True)
            elif loss:
                with lossy_relay():
                    udp()
                print("Recovered three KEM packets and one UDP packet each way", flush=True)
            else:
                if options.get("streams", not no_streams):
                    tcp(streams=True, half_close=True)
                    with concurrent.futures.ThreadPoolExecutor(max_workers=4) as executor:
                        list(executor.map(tcp, [768 * 1024] * 4, [True] * 4))
                else:
                    tcp()
                udp()
                print(f"TCP and UDP passed: {fec=} {obfs=} {paths=} streams={options.get('streams')} look={options.get('look')} relay={bool(middle)}", flush=True)


def prepare_namespace():
    if (not __debug__ or os.path.samefile("/proc/self/ns/net", "/proc/1/ns/net")
            or {name for _, name in socket.if_nameindex()} - {"lo", "gre0", "gretap0", "erspan0"}):
        sys.exit("Run without -O in an empty Linux network namespace")
    subprocess.run(["ip", "link", "set", "lo", "up"], check=True)
    socket.setdefaulttimeout(12)


if __name__ == "__main__":
    prepare_namespace()
    parser = argparse.ArgumentParser()
    parser.add_argument("binary")
    parser.add_argument("upstream")
    parser.add_argument("--middle")
    parser.add_argument("--measure", action="store_true")
    parser.add_argument("--load", action="store_true")
    parser.add_argument("--streams", action="store_true", help="measure TCP streams instead of IP mode")
    parser.add_argument("--case", choices=["plain", "knocks", "pq", "loss", "wrong", "quic", "tcp", "relay", "streams", "impaired-streams", "no-streams",
                                         "auto-streams", "auto-ip", "quic-streams", "tls-streams", "multi-streams", "relay-streams"])
    args = parser.parse_args()
    endpoints = args.binary, args.upstream
    if args.load:
        socket.setdefaulttimeout(90)
        for seed in (314, 531, 777):
            check(*endpoints, fec=True, obfs=False, paths=1, scenario=(5, seed, 16), streams=args.streams)
        sys.exit(0)
    if args.measure:
        socket.setdefaulttimeout(45)
        for seed in (314, 531, 777):
            for loss in (0, 5):
                for fec in ((True, False) if seed == 531 else (False, True)):
                    check(*endpoints, fec=fec, obfs=False, paths=1, scenario=(loss, seed), streams=args.streams)
        sys.exit(0)
    cases = {
        "auto-streams": dict(paths=3),
        "auto-ip": dict(no_streams=True),
        "streams": dict(streams=True),
        "no-streams": dict(streams=True, no_streams=True),
        "quic-streams": dict(streams=True, look="quic"),
        "tls-streams": dict(streams=True, transport="faketcp", look="tls"),
        "multi-streams": dict(streams=True, paths=3, obfs=True),
        "impaired-streams": dict(streams=True, scenario=(5, 314, 2)),
        "plain": dict(streams=False, pq=False, fec=False),
        "pq": dict(streams=False, obfs=True, paths=3),
        "loss": dict(loss=True),
        "wrong": dict(wrong_key=True, fec=False),
        "quic": dict(streams=False, look="quic", sni="site.example"),
        "tcp": dict(streams=False, transport="faketcp", look="tls", sni="site.example"),
    }
    if args.case == "knocks":
        cases["knocks"] = dict(streams=True, look="quic", knocks=True)
    if args.middle:
        cases["relay"] = dict(streams=False, middle=args.middle)
        cases["relay-streams"] = dict(streams=True, middle=args.middle)
    if args.case and args.case not in cases:
        parser.error("the selected case requires --middle")
    for case in ([args.case] if args.case else cases):
        check(*endpoints, **(dict(fec=True, obfs=False, paths=1) | cases[case]))
