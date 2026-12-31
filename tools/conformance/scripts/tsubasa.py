"""Linux VM only. Run under sudo unshare -n with paths to rivulet and tsubasa-tun.

Uses an unmodified v2 server (tested with 314.03), without a gateway or any
external network. A direct connection to the echo service would have the
wrong source. No upstream binary is downloaded or distributed here.
"""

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
def process(args, env):
    with subprocess.Popen(args, env=env) as proc:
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


def tcp():
    with socket.socket() as listener, socket.create_connection(PROXY) as client:
        listener.bind((SERVER, 0))
        listener.listen()
        target = socket.inet_aton(SERVER) + struct.pack("!H", listener.getsockname()[1])
        command(client, b"\x05\x01\x00\x01" + target)
        peer, addr = listener.accept()
        with peer:
            assert addr[0] == CLIENT, addr
            data = os.urandom(32768)
            client.sendall(data)
            assert receive(peer, len(data)) == data
            peer.sendall(data)
            assert receive(client, len(data)) == data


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
    with socket.socket(type=socket.SOCK_DGRAM) as relay:
        relay.bind((LOCAL, 15301))
        relay.settimeout(0.1)

        def forward():
            client = None
            while not done.is_set():
                try:
                    data, addr = relay.recvfrom(65536)
                except TimeoutError:
                    continue
                inbound = addr == upstream
                if not inbound:
                    client = addr
                if len(data) > 900 and inbound not in dropped:
                    dropped.add(inbound)
                    continue
                relay.sendto(data, client if inbound else upstream)

        thread = threading.Thread(target=forward)
        thread.start()
        try:
            yield
            assert dropped == {True, False}
        finally:
            done.set()
            thread.join()


def check(binary, upstream, fec, obfs, paths, loss=False, wrong_key=False):
    password = secrets.token_hex(24)
    args = [upstream, "-mode", "server", "-listen", "127.0.0.1:15300",
            "-tun-addr", SERVER + "/24", "-multi", "-streams", "-firewall=false"]
    if fec:
        args.append("-fec")
    with tempfile.TemporaryDirectory() as root, process(args, dict(os.environ, TSUBASA_PASSWORD=password)) as server:
        wait_for(server, lambda: any(name == "tsub0" for _, name in socket.if_nameindex()))
        env = os.environ.copy()
        for directory in ("config", "state", "cache", "runtime"):
            path = Path(root, directory)
            path.mkdir(mode=0o700)
            env[f"RIVULET_{directory.upper()}_DIR"] = str(path)
        node = dict(name="tunnel", type="tsubasa", server=f"{LOCAL}:{15301 if loss else 15300}",
                    password=password, address=CLIENT + "/24", paths=paths, obfs=obfs, fec=fec)
        if wrong_key:
            node["password"] += "-wrong"
        # A private address would otherwise use the default local bypass.
        config = {"nodes": [node], "rules": [{"ip_cidr": SERVER + "/32", "to": "tunnel"}],
                  "final": "block"}
        Path(root, "config/config.jsonc").write_text(json.dumps(config))
        Path(root, "state/device.jsonc").write_text(json.dumps({"proxy": {"name": "mixed", "port": PROXY[1]}}))
        with process([binary, "run", "--log-level", "debug"], env) as app:
            wait_for(app, lambda: Path(root, "runtime/control.sock").exists())
            if wrong_key:
                udp(wrong_key=True)
                assert app.poll() is None and server.poll() is None
                print("Wrong key delivered no UDP traffic", flush=True)
            elif loss:
                with lossy_relay():
                    udp()
                print("UDP recovered a lost packet each way", flush=True)
            else:
                tcp()
                udp()
                print(f"TCP and UDP passed: {fec=} {obfs=} {paths=}", flush=True)


if __name__ == "__main__":
    if (not __debug__ or os.path.samefile("/proc/self/ns/net", "/proc/1/ns/net")
            or {name for _, name in socket.if_nameindex()} - {"lo", "gre0", "gretap0", "erspan0"}):
        sys.exit("Run without -O in an empty Linux network namespace")
    subprocess.run(["ip", "link", "set", "lo", "up"], check=True)
    socket.setdefaulttimeout(12)
    check(*sys.argv[1:], fec=False, obfs=False, paths=1)
    check(*sys.argv[1:], fec=True, obfs=True, paths=3)
    check(*sys.argv[1:], fec=True, obfs=False, paths=1, loss=True)
    check(*sys.argv[1:], fec=False, obfs=False, paths=1, wrong_key=True)
