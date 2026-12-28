"""The last hour's flows by outbound, names replaced by letters."""
import json, subprocess, collections
rows = []
while True:
    out = subprocess.run(["rivulet", "--json", "flows", "closed", "--since", "1h", "--limit", "200", "--offset", str(len(rows))], capture_output=True, text=True, check=True).stdout
    r = json.loads(out)["result"]
    rows += r["flows"]
    if not r["flows"] or len(rows) >= r["total"]: break
q = lambda v, p: round(sorted(v)[min(len(v) - 1, int(p * len(v)))]) if v else None
app = [f for f in rows if not (f.get("route") or {}).get("kernel")]
print("route fields", dict(collections.Counter(k for f in app for k in f["route"])))
def leaf(f):
    c = f["route"].get("chain") or []
    return (c[-1] if c else f["route"].get("outbound"))
names, by = {}, collections.defaultdict(list)
for f in app:
    o = leaf(f)
    by[(names.setdefault(str(o), "direct" if o == "direct" else chr(65 + len(names))), f["network"])].append(f)
T = lambda f, k: (f.get("timing") or {}).get(k)
for (o, net), g in sorted(by.items(), key=lambda x: -len(x[1])):
    life = [(f["ended_ms"] - f["started_ms"]) / 1000 for f in g]
    print(f"\n{o} {net}: {len(g)} flows, {len({f.get('registrable_domain') for f in g})} sites; origin {dict(collections.Counter(f['origin']['kind'] for f in g))}; life p50/p90/max {q(life,.5)}/{q(life,.9)}/{q(life,1)} s")
    for s in ("connect_ms", "tls_ms", "node_rtt_ms", "site_ms", "handoff_ms", "first_download_ms"):
        v = [T(f, s) for f in g if T(f, s) is not None]
        if v: print(f"  {s:18} n {len(v):4} p10/50/90/99 {q(v,.1)}/{q(v,.5)}/{q(v,.9)}/{q(v,.99)}")
    z = [T(f, "site_ms") for f in g if T(f, "site_ms") is not None]
    if z: print(f"  site_ms: under 1 ms {sum(x < 1 for x in z)} of {len(z)}; over 200 ms {sum(x > 200 for x in z)}")
    paths = [f["transfer"]["path"] for f in g if (f.get("transfer") or {}).get("path")]
    if paths:
        print("  path source", dict(collections.Counter(p["source"] for p in paths)), "; path rtt p50", q([p["rtt_ms"] for p in paths if p.get("rtt_ms")], .5), "base p50", q([p["base_rtt_ms"] for p in paths if p.get("base_rtt_ms")], .5))
    print("  end", dict(collections.Counter((f["end"] or {}).get("reason") if isinstance(f["end"], dict) else f["end"] for f in g)),
          "failed", dict(collections.Counter(T(f, "failed_stage") for f in g if T(f, "failed_stage"))),
          "empty", sum(not f["downloaded_bytes"] for f in g))
    # Errors that were not counted as failures, by what the kernel wrote.
    errs = collections.Counter()
    for f in g:
        e = f["end"] if isinstance(f["end"], dict) else {}
        if e.get("error") and not T(f, "failed_stage"): errs[e["error"]] += 1
    if errs: print("  errors not counted:", dict(errs))
