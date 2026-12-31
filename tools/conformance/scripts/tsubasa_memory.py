"""Linux test VM: sudo unshare -n -- python3 tsubasa_memory.py RIVULET TSUBASA_TUN.

Use a fresh client for each comparison. Snapshot only that client, including
its first handshake, pure Streams, mixed UDP, and the idle session timeout.
The process high water mark includes initialization. The sampled data peak
uses smaps_rollup during the transfer and can miss very short allocations.
"""
import argparse
import concurrent.futures
import contextlib
import json
import os
from pathlib import Path
import socket
import struct
import threading
import time

import tsubasa as ts


def memory(pid):
    fields = ("Rss", "Pss", "Private_Dirty", "Anonymous")
    with open(f"/proc/{pid}/smaps_rollup") as fp:
        values = {key: int(value.split()[0]) for key, value in
                  (line.split(":", 1) for line in fp if ":" in line) if key in fields}
    assert len(values) == len(fields)
    return values


def snapshot(pid, stage, **extra):
    proc = Path("/proc", str(pid))
    hwm = next(int(line.split()[1]) for line in (proc / "status").read_text().splitlines()
               if line.startswith("VmHWM:"))
    # /proc/PID/net is namespace-wide. Filter by socket inodes owned by this
    # process so the reference server cannot inflate the client's counters.
    sockets = set()
    for fd in (proc / "fd").iterdir():
        try:
            sockets.add(os.readlink(fd))
        except FileNotFoundError:
            pass
    queues = []
    for name in ("udp", "udp6"):
        path = proc / "net" / name
        if path.exists():
            for line in path.read_text().splitlines()[1:]:
                row = line.split()
                if f"socket:[{row[9]}]" in sockets and int(row[2].split(":")[1], 16) == 15300:
                    queues.append(dict(rx_bytes=int(row[4].split(":")[1], 16), drops=int(row[-1])))
    print(json.dumps(dict(stage=stage, kib=memory(pid), process_hwm_kib=hwm,
                          tunnel_sockets=queues, **extra)), flush=True)


@contextlib.contextmanager
def connected():
    with socket.socket() as listener, socket.create_connection(ts.PROXY) as client:
        listener.bind((ts.SERVER, 0))
        listener.listen()
        target = socket.inet_aton(ts.SERVER) + struct.pack("!H", listener.getsockname()[1])
        ts.command(client, b"\x05\x01\x00\x01" + target)
        peer, addr = listener.accept()
        with peer:
            assert addr[0] == ts.SERVER
            yield client, peer


def exchange(pair, data):
    client, peer = pair
    client.sendall(data)
    assert ts.receive(peer, len(data)) == data
    peer.sendall(data)
    assert ts.receive(client, len(data)) == data


def burst(pid, pairs):
    # Keep traffic generation out of the measured client. No per-packet logs.
    payloads = [os.urandom(1536 * 1024) for _ in pairs]
    start = threading.Barrier(len(pairs) + 1, timeout=15)

    def run(pair, data):
        start.wait()
        exchange(pair, data)

    with concurrent.futures.ThreadPoolExecutor(max_workers=len(pairs)) as pool:
        futures = [pool.submit(run, pair, data) for pair, data in zip(pairs, payloads)]
        start.wait()
        samples = [memory(pid)]
        while concurrent.futures.wait(futures, timeout=0.02).not_done:
            samples.append(memory(pid))
        for future in futures:
            future.result()
    snapshot(pid, "burst", samples=len(samples),
             sampled_peak_kib={k: max(s[k] for s in samples) for k in samples[0]})


def exercise(pid):
    snapshot(pid, "ready")
    with contextlib.ExitStack() as stack:
        pairs = []
        for count in (1, 8, 50):
            while len(pairs) < count:
                pair = stack.enter_context(connected())
                exchange(pair, os.urandom(64))
                pairs.append(pair)
            time.sleep(0.3)
            snapshot(pid, f"held-{count}")
            if count == 8:
                burst(pid, pairs)
        ts.udp()
        exchange(pairs[0], os.urandom(1024))
        snapshot(pid, "mixed")
    closed = time.monotonic()
    for delay in (0, 15, 65, 120):
        time.sleep(max(0, closed + delay - time.monotonic()))
        snapshot(pid, f"closed-{delay}s", age_s=round(time.monotonic() - closed, 3))


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary")
    parser.add_argument("upstream")
    args = parser.parse_args()
    ts.prepare_namespace()
    ts.check(args.binary, args.upstream, fec=True, obfs=False, paths=1, streams=True, exercise=exercise)
