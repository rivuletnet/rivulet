"""What the kernel said of each known fault, against what was wrong.

A statement counts as right when it blames the segment (and the site or node)
the fault was put in. The kernel does not tell "the site" from "between the
node and the site", so blaming the site is right for both; blaming the node is
right when everything beyond the node is slow. "The node or the local network",
said when nothing else was in use to tell them apart, is a range: neither right
nor wrong when it holds the true one. Two readings: what reaches the user
(`shown`), and everything kept, `record_only` conclusions included.
"""
import collections, json, statistics, sys
from pathlib import Path

ACCEPT = {
    "none": set(), "local": {"local"}, "node": {"node"}, "dns": {"dns"}, "family": {"family"}, "quic": {"quic"}, "mtu": {"mtu"},
    "node_site": {"site:alpha"}, "site": {"site:alpha", "site:done"}, "udp_node": {"node:n2"},
}
# True as well, and not what the run is about.
BESIDE = {"node_delay_dsite_before": {"site:done"}, "node_delay_dsite_too": {"site:done"}}


def victim(fault):
    """The one site a fault is about, if it is about one."""
    if fault in ("dsite_delay", "dsite_silent"): return "dthree"
    if fault.startswith("dsite"): return "done"
    return "alpha" if fault.startswith(("site", "exit_site")) else None


def lines(p):
    return [json.loads(l) for l in open(p)] if p.exists() else []


def segment(kind, obj, unsure):
    """The part of the way a conclusion blames."""
    if "ipv6" in kind: return "family"
    if "quic" in kind: return "quic"
    if "mtu" in kind: return "mtu"
    if "dns" in kind: return "dns"
    if "portal" in kind: return "portal"
    if obj["kind"] == "network": return "local"
    if obj["kind"] in ("node", "group"):
        return ("node" if obj["name"] in ("n1", "main") else "node:" + obj["name"]) + (" or local" if unsure else "")
    if obj["kind"] == "site": return "site:" + obj["name"].removesuffix("-lab.com")
    return obj["kind"]


def statements(run):
    """Every conclusion with when it came and went."""
    open_, out = {}, []
    for l in lines(run / "said.jsonl"):
        if l["from"] != "conclusions.list":
            continue
        if l.get("gone"):
            if (s := open_.pop((l["key"], l["level"]), None)):
                s["end"] = l["t"]
            continue
        i = l["item"]
        s = open_[l["key"], i["level"]] = {"kind": i["kind"], "seg": segment(i["kind"], i["object"], "/unsure" in i["text"]), "shown": i["level"] != "record_only",
                               "level": i["level"], "stage": i.get("args", {}).get("stage"), "text": i["text"], "t": l["t"], "end": None}
        out.append(s)
    return out


def load(out):
    runs = []
    for d in sorted(out.iterdir()):
        if not (d / "marks.json").exists():
            continue
        fault, proto, n = d.name.rsplit(".", 2)
        m = json.loads((d / "marks.json").read_text())
        if fault == "learn":
            continue
        runs.append({"fault": fault, "proto": proto, "round": n, "dir": d, "marks": m, "said": statements(d)})
    return runs


def accept(fault, truth):
    ok = set(ACCEPT[truth])
    if fault == "exit_delay": ok = {"node"}
    elif victim(fault): ok = {"site:" + victim(fault)}
    return ok


def judge(run, truth, shown):
    """right / right+wrong / range / wrong / silent, with the times of the first right one."""
    m, ok = run["marks"], accept(run["fault"], truth)
    of = [s for s in run["said"] if (s["shown"] or not shown) and (s["end"] is None or s["end"] > m["fault"]) and s["t"] > m["fault"] - 0.5]
    right = [s for s in of if s["seg"] in ok]
    range_ = {f"{x} or local" for x in ("node", "node:n2") if x in ok or truth == "local"}
    wrong = [s for s in of if s["seg"] not in ok | range_ | BESIDE.get(run["fault"], set())]
    verdict = ("right+wrong" if wrong else "right") if right else "wrong" if wrong else "range" if any(s["seg"] in range_ for s in of) else "silent"
    said = min((s["t"] - m["fault"] for s in right), default=None)
    gone = [(s["end"] - m["cleared"]) if s["end"] else None for s in right]
    gone = None if not gone or None in gone else max(gone)
    return verdict, said, gone, collections.Counter(s["seg"] for s in of), of


def med(v):
    v = [x for x in v if x is not None]
    return statistics.median(v) if v else None


def f(x, w=6):
    return f"{'-' if x is None else format(x, '.0f'):>{w}}"


def site(op):
    return op["domain"].split(".")[-2].split("-")[0]


def felt(run):
    """What the applications met before and during: the median time and the share that failed."""
    m, r, one = run["marks"], {}, victim(run["fault"])
    for part, a, b in (("before", m["began"] + 5, m["fault"]), ("during", m["fault"] + 1, m["cleared"])):
        ops = [o for o in lines(run["dir"] / "ops.jsonl") if a <= o["at_ms"] / 1000 < b and o["kind"] in ("short", "keepalive", "stream", "fresh")]
        for side in ("node", "direct"):
            mine = [o for o in ops if (site(o) in ("done", "dtwo", "dthree")) == (side == "direct")]
            if one and (one != "alpha") == (side == "direct"):
                mine = [o for o in mine if site(o) == one]
            r[part, side] = (med(o.get("total_ms") for o in mine if not o.get("err")), 100 * sum(bool(o.get("err")) for o in mine) / max(1, len(mine)))
    return r


def table(runs, faults, shown):
    print(f"\n== {'what the user is told' if shown else 'everything concluded, records included'}")
    print(f"{'fault':18}{'truth':11}{'proto':12} n  right r+w range wrong silent | said after s (median)  gone after s | blamed")
    total = collections.Counter()
    for (fault, proto), rs in group(runs).items():
        truth = faults[fault]
        js = [judge(r, truth, shown) for r in rs]
        c = collections.Counter(j[0] for j in js)
        for j in js:
            total[(truth == "none", j[0])] += 1
        blamed = sum((j[3] for j in js), collections.Counter())
        gone = [j[2] for j in js if j[0].startswith("right")]
        print(f"{fault:18}{truth:11}{proto:12}{len(rs):2} {c['right']:5}{c['right+wrong']:5}{c['range']:6}{c['wrong']:6}{c['silent']:6}  |"
              f"{f(med(j[1] for j in js), 10)}{'  never' if gone and None in gone else f(med(gone), 13)} | "
              + ", ".join(f"{k}×{v}" for k, v in blamed.most_common(6)))
    faulty = {k[1]: v for k, v in total.items() if not k[0]}
    fine = {k[1]: v for k, v in total.items() if k[0]}
    n = sum(faulty.values()) or 1
    print("with a fault:", {k: f"{v} ({100 * v / n:.0f}%)" for k, v in faulty.items()}, "| nothing wrong:", {("false alarm" if k == "wrong" else k): v for k, v in fine.items()})


def matrix(runs, faults, shown):
    """True cause × blamed segment, in runs."""
    print(f"\n== true cause × blamed ({'shown' if shown else 'all'}), runs")
    cols = ["local", "node", "site", "dns", "family", "quic", "mtu", "other", "nothing"]
    print(f"{'':12}{'runs':>5}" + "".join(f"{c:>8}" for c in cols))
    rows = collections.defaultdict(collections.Counter)
    for r in runs:
        t = faults[r["fault"]]
        segs = {s["seg"].split(" or ")[0].split(":")[0] for s in judge(r, t, shown)[4]} or {"nothing"}
        rows[t]["runs"] += 1
        for s in segs:
            rows[t][s if s in cols else "other"] += 1
    for t, c in rows.items():
        print(f"{t:12}{c['runs']:5}" + "".join(f"{c[x] or '.':>8}" for x in cols))


def group(runs):
    g = collections.defaultdict(list)
    for r in runs:
        g[r["fault"], r["proto"]].append(r)
    return g


def stages(runs, faults):
    """The kernel's own figures per flow, before and during: do they move where the fault is?"""
    print("\n== the kernel's medians per connection, before → during (ms), and what the applications met")
    print(f"{'fault':18}{'proto':12}{'side':7}{'node_rtt':>14}{'site':>14}{'connect':>14}{'first_down':>14} | {'app total':>14}{'app fail %':>12}  flows failed/all")
    for (fault, proto), rs in group(runs).items():
        met = [felt(r) for r in rs]
        for side in ("node", "direct"):
            v = collections.defaultdict(list)
            counts = [0, 0]
            for r in rs:
                m = r["marks"]
                for x in lines(r["dir"] / "flows.jsonl"):
                    if (x["route"]["outbound"] == "direct") != (side == "direct") or x["network"] != "tcp" or "domain" not in x:
                        continue
                    one = victim(fault)
                    if one and (one != "alpha") == (side == "direct") and one not in x["domain"]:
                        continue
                    t = x["started_ms"] / 1000
                    part = "a" if m["began"] + 5 < t < m["fault"] - 1 else "b" if m["fault"] < t < m["cleared"] else None
                    if part:
                        for k in ("node_rtt_ms", "site_ms", "connect_ms", "first_download_ms"):
                            v[part, k].append(x.get("timing", {}).get(k))
                        if part == "b":
                            counts[1] += 1
                            counts[0] += "failed_stage" in x.get("timing", {})
            if not counts[1] and not any(v.values()):
                continue
            row = "".join(f"{f(med(v['a', k]), 6)} →{f(med(v['b', k]), 6)}" for k in ("node_rtt_ms", "site_ms", "connect_ms", "first_download_ms"))
            print(f"{fault:18}{proto:12}{side:7}{row} | {f(med(x['before', side][0] for x in met))} →{f(med(x['during', side][0] for x in met))}"
                  f"{f(med(x['during', side][1] for x in met), 10)}%  {counts[0]}/{counts[1]}")


def dns(runs):
    """What the kernel counted of its DNS servers, before and during."""
    print("\n== the DNS servers, before → during: questions, unanswered %")
    for (fault, proto), rs in group(runs).items():
        n = collections.Counter()
        for r in rs:
            if not (r["dir"] / "lookups.json").exists():
                continue
            m = r["marks"]
            for start, servers in json.loads((r["dir"] / "lookups.json").read_text()).items():
                t = int(start) / 1000
                part = "a" if t + 10 < m["fault"] else "b" if m["fault"] < t and t + 10 < m["cleared"] else None
                for x in servers if part else []:
                    n[x["server"], x.get("outbound", "-"), part, "asked"] += x["asked"]
                    n[x["server"], x.get("outbound", "-"), part, "failed"] += x["failed"]
        for server, outbound in sorted({k[:2] for k in n}):
            row = " → ".join(f"{n[server, outbound, p, 'asked']:5}{100 * n[server, outbound, p, 'failed'] / max(1, n[server, outbound, p, 'asked']):5.0f}%" for p in "ab")
            print(f"{fault:18}{proto:12}{server:12}{outbound:10}{row}")


def main(out):
    from lab import FAULTS
    runs = load(Path(out))
    order = list(FAULTS)
    runs.sort(key=lambda r: (order.index(r["fault"]), r["proto"], r["round"]))
    print(len(runs), "runs; load at the end: median", f(med(r["marks"]["load"][0] for r in runs), 1))
    early = [r for r in runs if any(s["t"] < r["marks"]["fault"] - 0.5 for s in r["said"])]
    print("runs with a conclusion before any fault:", len(early), collections.Counter((s["kind"], s["seg"], s["level"]) for r in early for s in r["said"] if s["t"] < r["marks"]["fault"] - 0.5).most_common(8))
    for shown in (True, False):
        table(runs, FAULTS, shown)
        matrix(runs, FAULTS, shown)
    stages(runs, FAULTS)
    dns(runs)
    if "-v" in sys.argv:
        for r in runs:
            print(f"\n{r['fault']}.{r['proto']}.{r['round']}")
            for s in r["said"]:
                m = r["marks"]
                print(f"   {s['t'] - m['fault']:7.1f} s", f"gone {s['end'] - m['cleared']:+.1f} s after" if s["end"] else "still there", s["level"], s["kind"], s["seg"], s["stage"] or "", s["text"])
