#!/usr/bin/env python3
"""Naive H2 flow-control experiment. Run in a disposable Linux VM as root.

python3 tools/ruler/scripts/flow_control.py --case 180,100,0,1,down,ios ./base ./candidate
Use trusted release binaries. Requires util-linux, iproute2, ethtool and
OpenSSL. --matrix runs 960 cases per binary per round, so use --case to
check selected paths first. The order of binaries alternates between rounds.
Each row is JSON, including failed runs. Loss and rate apply per direction.

This isolates the H2 link from upstream I/O. Download timing starts at the
request and ends at the last verified byte. Upload ends at the peer's reply.
credit_ns counts intervals where no incomplete download can send due to
H2 flow control. drain_ns measures time in the peer's transport drain calls.
These intervals may overlap work inside TCP. Uploads test the reverse path
as a control, with no server-side credit stalls measured.

CPU time and optional wakeups cover the client during the transfer. peak_kib
is the process high-water RSS since launch. ios selects client budgets only,
without emulating the OS memory killer. Run on an idle guest; retain failures
and compare several paired rounds before drawing conclusions.
"""

import argparse
import asyncio
from contextlib import ExitStack, contextmanager
import itertools
import json
import os
from pathlib import Path
import signal
import ssl
import struct
import subprocess
import sys
import tempfile
import time

MIB = 1 << 20
BLOCK = b"x" * (16 << 10)
HOST = "192.0.2.2"
PORT = 18443
PROXY = 18080
CLOCK = time.monotonic_ns


def require(ok, message):
    if not ok:
        raise RuntimeError(message)


def frame(kind, flags, stream, body):
    return len(body).to_bytes(3) + struct.pack("!BBI", kind, flags, stream) + body


def update(stream, amount):
    return frame(8, 0, stream, struct.pack("!I", amount))


async def serve(root, flows, direction, size):
    # A single, controlled peer. Preamble GETs carry END_STREAM. CONNECTs
    # must share this session. HPACK static index 8 is :status 200; no padding.
    tls = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
    tls.load_cert_chain(root / "cert.pem", root / "key.pem")
    tls.set_alpn_protocols(["h2"])
    done = asyncio.get_running_loop().create_future()
    active = False

    async def handle(reader, writer):
        nonlocal active
        if active:
            writer.close()
            return
        active = True
        tx = {0: 65535}
        remaining = {}
        writable = asyncio.Event()
        started = asyncio.Event()
        requests = set()
        stats = dict(updates=0, credit_ns=0, stream_ns=0, connection_ns=0,
                     drain_ns=0, stalls=0, first_zero_ns=None)

        async def receive():
            require(await reader.readexactly(24) == b"PRI * HTTP/2.0\r\n\r\nSM\r\n\r\n", "preface")
            writer.write(frame(4, 0, 0, struct.pack("!HI", 4, 64*MIB)) + update(0, 128*MIB-65535))
            initial = 65535
            while True:
                h = await reader.readexactly(9)
                kind, flags, sid = struct.unpack("!BBI", h[3:])
                data = await reader.readexactly(int.from_bytes(h[:3]))
                if kind == 4 and not flags & 1:
                    for key, value in struct.iter_unpack("!HI", data):
                        if key == 4:
                            initial = value
                    writer.write(frame(4, 1, 0, b""))
                elif kind == 1:
                    if not flags & 1:
                        require(len(remaining) < flows, "unexpected extra tunnel")
                        tx[sid] = initial
                        remaining[sid] = size
                        stats["stream_window"] = initial
                        if len(remaining) == flows:
                            stats["connection_window"] = tx[0]
                            if direction == "up":
                                started.set()
                    writer.write(frame(1, 5 if flags & 1 else 4, sid, b"\x88"))
                elif kind == 8:
                    tx[sid] += int.from_bytes(data)
                    if started.is_set():
                        stats["updates"] += 1
                    writable.set()
                elif kind == 6 and not flags & 1:
                    writer.write(frame(6, 1, 0, data))
                elif kind == 0 and data:
                    if direction == "down":
                        require(data == b"!" and sid not in requests, "download request")
                        requests.add(sid)
                        if len(requests) == flows:
                            started.set()
                        continue
                    require(data == BLOCK[:len(data)], "upload payload")
                    remaining[sid] -= len(data)
                    require(remaining[sid] >= 0, "extra upload")
                    writer.write(update(0, len(data)) + update(sid, len(data)))
                    if not remaining[sid]:
                        writer.write(frame(0, 0, sid, b"!"))
                    if len(remaining) == flows and not any(remaining.values()):
                        await writer.drain()
                        return
                elif kind == 7 or (kind == 3 and remaining.get(sid)):
                    raise RuntimeError(f"premature close {kind}/{sid}")
                await writer.drain()

        async def send():
            await started.wait()
            begin = CLOCK()
            while any(remaining.values()):
                writable.clear()
                sent = 0
                for sid, left in remaining.items():
                    n = min(left, len(BLOCK), tx[sid], tx[0])
                    if n > 0:
                        writer.write(frame(0, 0, sid, BLOCK[:n]))
                        tx[sid] -= n
                        tx[0] -= n
                        remaining[sid] -= n
                        sent += n
                if not sent:
                    # Only count intervals in which NO unfinished stream can
                    # progress. Connection and stream stalls don't overlap.
                    key = "stream_ns" if tx[0] else "connection_ns"
                    start = CLOCK()
                    if stats["first_zero_ns"] is None:
                        stats["first_zero_ns"] = start - begin
                    await writable.wait()
                    elapsed = CLOCK() - start
                    stats[key] += elapsed
                    stats["credit_ns"] += elapsed
                    stats["stalls"] += 1
                else:
                    start = CLOCK()
                    await writer.drain()
                    stats["drain_ns"] += CLOCK() - start
                    await asyncio.sleep(0)

        rx = asyncio.create_task(receive())
        try:
            if direction == "down":
                tx_task = asyncio.create_task(send())
                finished, _ = await asyncio.wait([rx, tx_task], return_when=asyncio.FIRST_COMPLETED)
                for task in finished:
                    task.result()
                require(tx_task.done(), "incomplete download")
            else:
                await rx
                # Upload flow control belongs to the client, not this peer.
                for key in ("stalls", "credit_ns", "stream_ns", "connection_ns", "drain_ns"):
                    stats[key] = None
            done.set_result(stats)
            # Keep the TLS session open until the driver verifies delivery.
            await asyncio.Event().wait()
        except Exception as exc:
            if not done.done():
                done.set_exception(exc)

    async with await asyncio.start_server(handle, HOST, PORT, ssl=tls):
        print("ready", flush=True)
        print(json.dumps(await done), flush=True)
        await asyncio.Event().wait()


def run(*args):
    subprocess.run(args, check=True, stdout=subprocess.DEVNULL)


@contextmanager
def child(*args, **opts):
    with subprocess.Popen(args, **opts) as p:
        try:
            yield p
        finally:
            p.terminate()
            try:
                p.wait(timeout=3)
            except subprocess.TimeoutExpired:
                p.kill()


def sample(pid):
    base = Path(f"/proc/{pid}")
    cpu, sleeps, wakes = 0, 0, []
    for t in (base / "task").iterdir():
        try:
            cpu += int((t / "schedstat").read_text().split()[0])
            for row in (t / "sched").read_text().splitlines():
                if row.startswith("nr_voluntary_switches "):
                    sleeps += int(row.split()[-1])
                if row.split(":")[0].strip().endswith(".nr_wakeups"):
                    wakes.append(int(row.split()[-1]))
        except (FileNotFoundError, ProcessLookupError):
            continue
    peak = int((base / "status").read_text().split("VmHWM:")[1].split()[0])
    return cpu, sleeps, sum(wakes) if wakes else None, peak


@contextmanager
def wake_counter(pid, proc_fd):
    # sched_wakeup uses host thread IDs. Resolve just this client's threads
    # through the caller's /proc. Never change system-wide schedstats.
    if proc_fd < 0:
        yield None
        return
    host = Path(f"/proc/self/fd/{proc_fd}")
    children = (host / "thread-self/children").read_text().split()

    def local_id(t):
        info = (host / t / "status").read_text()
        return int(info.split("NSpid:")[1].splitlines()[0].split()[-1])

    client = next(t for t in children if local_id(t) == pid)
    threads = host / client / "task"
    tids = {t.name for t in threads.iterdir()}
    match = " || ".join(f"pid == {t}" for t in sorted(tids))
    result = {}
    with ExitStack() as stack:
        r, w = os.pipe()
        a, b = os.pipe()
        for fd in (w, a):
            stack.callback(os.close, fd)
        with child("perf", "stat", "-x,", "-a", "-e", "sched:sched_wakeup",
                   "--filter", match, "--delay=-1", "--control", f"fd:{r},{b}",
                   pass_fds=(r, b), stderr=subprocess.PIPE, text=True) as counter:
            # Close our duplicates so a failed perf startup gives EOF.
            os.close(r)
            os.close(b)

            def toggle(action):
                os.write(w, action)
                require(os.read(a, 32).rstrip(b"\x00\n") == b"ack", "perf counter")
            toggle(b"enable\n")
            yield result
            toggle(b"disable\n")
            counter.send_signal(signal.SIGINT)
            _, report = counter.communicate(timeout=5)
            if tids == {t.name for t in threads.iterdir()}:
                result["wakeups"] = int(next(line.split(",")[0] for line in report.splitlines()
                                             if "sched:sched_wakeup" in line))
            else:
                result["wakeups"] = None


async def transfer(pid, flows, direction, size, proc_fd):
    streams = []
    for _ in range(flows):
        r, w = await asyncio.open_connection("127.0.0.1", PROXY)
        w.write(b"\x05\x01\x00")
        require(await r.readexactly(2) == b"\x05\x00", "SOCKS negotiation")
        w.write(b"\x05\x01\x00\x01\xcb\x00\x71\x01\x00\x50")
        reply = await r.readexactly(4)
        require(reply[:2] == b"\x05\x00", f"SOCKS {reply!r}")
        await r.readexactly({1: 6, 4: 18}[reply[3]])
        streams.append((r, w))

    async def one(r, w):
        if direction == "up":
            for _ in range(size // len(BLOCK)):
                w.write(BLOCK)
                await w.drain()
            require(await r.readexactly(1) == b"!", "upload acknowledgement")
        else:
            # Don't let peer data arrive while the counter is starting.
            w.write(b"!")
            await w.drain()
            for _ in range(size // len(BLOCK)):
                require(await r.readexactly(len(BLOCK)) == BLOCK, "download payload")
        return CLOCK()

    with wake_counter(pid, proc_fd) as counter:
        cpu, sleeps, wakes, _ = sample(pid)
        start = CLOCK()
        ends = await asyncio.gather(*(one(*pair) for pair in streams))
        elapsed = max(ends) - start
        after, stopped, awake, peak = sample(pid)
    wakeups = None if None in (wakes, awake) else awake-wakes
    if counter is not None:
        wakeups = counter["wakeups"]
    require(after >= cpu and stopped >= sleeps, "client worker exited")
    return dict(mbps=round(8000 * size * flows / elapsed, 3), transfer_ns=elapsed,
                cpu_ns=after-cpu, peak_kib=peak, voluntary_switches=stopped-sleeps,
                wakeups=wakeups)


def measure(binary, fields, size, root, proc_fd):
    rtt, rate, loss, flows, direction, shape = fields
    flows = int(flows)
    require(shape in ("ios", "normal") and direction in ("down", "up"), "invalid case")
    require(flows in (1, 4, 8) and 0 <= float(loss) <= 100, "invalid flows or loss")
    run("ip", "link", "set", "lo", "up")
    run("ip", "link", "add", "client", "type", "veth", "peer", "name", "peer")
    # Both namespaces disappear with their last process, including on failure.
    with child("unshare", "-n", sys.executable, __file__, "peer", str(root), str(flows),
               direction, str(size), stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True) as peer:
        require(peer.stdout.readline().strip() == "isolated", "peer namespace")
        run("ip", "link", "set", "peer", "netns", str(peer.pid))
        for dev, addr, prefix in (("client", "192.0.2.1", []),
                                  ("peer", HOST, ["nsenter", "-t", str(peer.pid), "-n"])):
            run(*prefix, "ip", "addr", "add", addr + "/30", "dev", dev)
            run(*prefix, "ip", "link", "set", dev, "up")
            run(*prefix, "ethtool", "-K", dev, "tso", "off", "gso", "off", "gro", "off")
            run(*prefix, "tc", "qdisc", "add", "dev", dev, "root", "netem",
                "limit", "40000", "delay", f"{int(rtt)*500}us", "loss", loss + "%",
                "rate", str(int(rate)) + "mbit")
        peer.stdin.write("start\n")
        peer.stdin.flush()
        require(peer.stdout.readline().strip() == "ready", "server startup")
        env = dict(os.environ)
        for d in ("config", "state", "runtime", "cache"):
            (root / d).mkdir(mode=0o700)
            env["RIVULET_" + d.upper() + "_DIR"] = str(root / d)
        node = dict(name="peer", type="naive", server=f"{HOST}:{PORT}",
                    username="test", password="test",
                    tls=dict(server_name="peer.test", certificate_path=str(root / "cert.pem")))
        config = dict(nodes=[node], rules=[dict(ip_cidr="203.0.113.1/32", to="peer")], final="direct")
        (root / "config/config.jsonc").write_text(json.dumps(config))
        (root / "state/device.jsonc").write_text(json.dumps(dict(proxy=dict(name="mixed", port=PROXY))))
        args = ["--shape", "ios"] if shape == "ios" else []
        with child(binary, "run", "--log-level", "warn", *args, env=env, stdout=sys.stderr) as proc:
            for _ in range(500):
                require(proc.poll() is None, "client exited")
                if (root / "runtime/control.sock").exists():
                    break
                time.sleep(0.01)
            stats = asyncio.run(transfer(proc.pid, flows, direction, size, proc_fd))
            report = peer.stdout.readline()
            require(report, "peer terminated without reporting delivery")
            stats.update(json.loads(report))
            window = (2 if shape == "ios" else 64) * MIB
            require(stats["stream_window"] == window and stats["connection_window"] == 2*window,
                    f"unexpected windows: {stats}")
            return stats


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    group = parser.add_mutually_exclusive_group(required=True)
    group.add_argument("--case", action="append", help="RTT_ms,Mbps,loss_percent,flows,down|up,ios|normal")
    group.add_argument("--matrix", action="store_true")
    parser.add_argument("--wakeups", action="store_true", help="use perf sched:sched_wakeup for client threads")
    parser.add_argument("--rounds", type=int, default=1)
    parser.add_argument("--mib", type=int, default=12, help="per stream")
    parser.add_argument("--timeout", type=int, default=180, help="seconds per run")
    parser.add_argument("binaries", nargs="+", type=Path)
    args = parser.parse_args()
    require(args.rounds > 0 and args.mib > 0, "positive rounds and size required")
    cases = args.case or [",".join(map(str, case)) for case in itertools.product(
        [10, 50, 100, 180, 250, 350], [50, 100, 200, 500, 1000], [0, 0.1, 1, 3],
        [1, 4], ["down", "up"], ["normal", "ios"])]
    proc_fd = os.open("/proc", os.O_DIRECTORY) if args.wakeups else -1
    failed = False
    for case in cases:
        for index in range(args.rounds):
            for binary in args.binaries[::1 if index % 2 == 0 else -1]:
                row = dict(case=case, binary=str(binary), round=index, mib_per_flow=args.mib)
                with tempfile.TemporaryDirectory() as work:
                    try:
                        run("openssl", "req", "-x509", "-newkey", "ec", "-pkeyopt", "ec_paramgen_curve:P-256",
                            "-nodes", "-subj", "/CN=peer.test", "-addext", "subjectAltName=DNS:peer.test",
                            "-keyout", work + "/key.pem", "-out", work + "/cert.pem")
                        cmd = ["unshare", "--net", "--pid", "--fork", "--mount-proc", "--kill-child",
                               sys.executable, __file__, "measure", str(binary.resolve()), case,
                               str(args.mib * MIB), work, str(proc_fd)]
                        output = subprocess.check_output(cmd, timeout=args.timeout, pass_fds=(proc_fd,) if args.wakeups else ())
                        row.update(json.loads(output))
                    except (subprocess.SubprocessError, ValueError) as exc:
                        row["error"] = str(exc)
                        failed = True
                print(json.dumps(row), flush=True)
    sys.exit(int(failed))


if __name__ == "__main__":
    if sys.argv[1:2] == ["peer"]:
        print("isolated", flush=True)
        require(input() == "start", "peer start")
        asyncio.run(serve(Path(sys.argv[2]), int(sys.argv[3]), sys.argv[4], int(sys.argv[5])))
    elif sys.argv[1:2] == ["measure"]:
        require(os.getpid() == 1, "use the isolated runner")
        _, _, binary, case, size, directory, proc_fd = sys.argv
        print(json.dumps(measure(binary, case.split(","), int(size), Path(directory), int(proc_fd))))
    else:
        main()
