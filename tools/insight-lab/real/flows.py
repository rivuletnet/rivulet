"""Statistics of the last hour's flows of the running kernel. Reads only, keeps
nothing and prints no names."""
import json, subprocess, collections
rows = []
while True:
    out = subprocess.run(["rivulet", "--json", "flows", "closed", "--since", "1h", "--limit", "200", "--offset", str(len(rows))], capture_output=True, text=True, check=True).stdout
    r = json.loads(out)["result"]
    rows += r["flows"]
    if not r["flows"] or len(rows) >= r["total"]: break
q = lambda v, p: sorted(v)[min(len(v) - 1, int(p * len(v)))] if v else None
app = [f for f in rows if not (f.get("route") or {}).get("kernel")]
print("flows", len(rows), "applications'", len(app))
keys = collections.Counter(k for f in app for k in f)
print("fields", dict(keys))
print("timing", dict(collections.Counter(k for f in app for k in (f.get("timing") or {}))))
def out(f):
    c = (f.get("route") or {}).get("chain") or []
    return "direct" if "direct" in str(c[-1:] or (f.get("route") or {}).get("outbound")) else "node"
for net in ("tcp", "udp"):
    for o in ("direct", "node"):
        g = [f for f in app if f.get("network") == net and out(f) == o]
        if not g: continue
        life = [(f["ended_ms"] - f["started_ms"]) / 1000 for f in g if f.get("ended_ms")]
        failed = [f for f in g if (f.get("timing") or {}).get("failed_stage")]
        silent = [f for f in g if not f.get("downloaded_bytes") and not (f.get("timing") or {}).get("failed_stage")]
        print(f"\n{net} {o}: {len(g)} flows; life s p50/p90/p99 {q(life,.5)}/{q(life,.9)}/{q(life,.99)};"
              f" over 5 min {sum(l>300 for l in life)}, over 15 min {sum(l>900 for l in life)}")
        print("  failed", len(failed), dict(collections.Counter(f["timing"]["failed_stage"] for f in failed)))
        print("  no byte received, not counted as failed:", len(silent),
              "; of them sent something and lasted 3 s:", sum(bool(f.get("uploaded_bytes")) and f["ended_ms"] - f["started_ms"] >= 3000 for f in silent),
              "; closed by", dict(collections.Counter((f.get("detail") or {}).get("closed_by") for f in silent)))
        for s in ("connect_ms", "tls_ms", "node_rtt_ms", "site_ms", "handoff_ms", "first_download_ms"):
            v = [f["timing"][s] for f in g if (f.get("timing") or {}).get(s) is not None]
            if v: print(f"  {s:18} n {len(v):4} p10/50/90/99 {q(v,.1):.0f}/{q(v,.5):.0f}/{q(v,.9):.0f}/{q(v,.99):.0f}")
        est = [f["timing"].get("site_estimated") for f in g if (f.get("timing") or {}).get("site_ms") is not None]
        print("  site_ms estimated", sum(map(bool, est)), "of", len(est), "; reused", sum(bool((f.get("timing") or {}).get("reused")) for f in g))
        idle = [f for f in g if (f.get("timing") or {}).get("first_download_ms", 0) > 1000]
        print("  first byte over 1 s:", len(idle))
        tr = [f for f in g if (f.get("transfer") or {}).get("path")]
        print("  with path counts", len(tr), "with a rate", sum(any((f["transfer"].get(d) or {}).get("rate_bps") for d in ("up", "down")) for f in g if f.get("transfer")),
              "with stalls", sum(any((f["transfer"].get(d) or {}).get("stalls") for d in ("up", "down")) for f in g if f.get("transfer")),
              "queue read", sum((f["transfer"]["path"].get("queue_ms") is not None) for f in tr))
        ooo = [(f["transfer"]["path"].get("in_out_of_order") or 0) / f["transfer"]["path"]["in_segments"] for f in tr if (f["transfer"]["path"].get("in_segments") or 0) >= 100]
        if ooo: print(f"  out of order share, flows of 100+ segments: n {len(ooo)} p50/p90/max {q(ooo,.5):.3f}/{q(ooo,.9):.3f}/{max(ooo):.3f}")
