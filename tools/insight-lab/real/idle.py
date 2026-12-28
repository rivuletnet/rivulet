"""Of the running kernel's recent connections: how much of "first byte" is the
application's own pause, how old the timings are when they are counted, and how
many got no answer without counting as failed. Prints only totals."""
import json, subprocess

flows = []
while True:
    out = subprocess.run(["rivulet", "--json", "flows", "closed", "--since", "1h", "--limit", "200", "--offset", str(len(flows))], capture_output=True, text=True, check=True).stdout
    r = json.loads(out)["result"]
    flows += r["flows"]
    if not r["flows"] or len(flows) >= r["total"]:
        break


def q(v, *ps):
    v = sorted(v)
    return [round(v[min(len(v) - 1, int(p * len(v)))], 1) for p in ps] if v else None


app = [x for x in flows if not (x.get("route") or {}).get("kernel") and x["network"] == "tcp" and "timing" in x]
print("connections", len(flows), "of applications over TCP", len(app))
est = [x["timing"] for x in app if x["timing"].get("site_estimated") and x["timing"]["site_ms"] > 0 and "first_download_ms" in x["timing"]]
idle = [t["first_download_ms"] - t.get("handoff_ms", 0) - (2 * t["site_ms"] + t["node_rtt_ms"]) for t in est]
print("via a node, first request timed:", len(est), "| pause before it (ms) p50/p90/p99", q(idle, .5, .9, .99),
      "| over 100 ms:", f"{100 * sum(i > 100 for i in idle) / max(1, len(idle)):.0f}%",
      "| over half of 'first byte':", f"{100 * sum(i > t['first_download_ms'] / 2 for i, t in zip(idle, est)) / max(1, len(est)):.0f}%")
age = [(x["ended_ms"] - x["started_ms"]) / 1000 for x in app]
print("age when counted (s) p50/p90/p99", q(age, .5, .9, .99), "| over 5 min", f"{100 * sum(a > 300 for a in age) / len(age):.0f}%", "| over 15 min", f"{100 * sum(a > 900 for a in age) / len(age):.0f}%")
mute = [x for x in app if x["uploaded_bytes"] > 0 and x["downloaded_bytes"] == 0]
print("sent something, got nothing:", len(mute), "| counted as failed:", sum("failed_stage" in x["timing"] for x in mute),
      "| lasted 3 s or more:", sum(x["ended_ms"] - x["started_ms"] >= 3000 for x in mute))
none = [x for x in app if "handoff_ms" not in x["timing"]]
print("never connected:", len(none), "| counted as failed:", sum("failed_stage" in x["timing"] for x in none))
site = [t["site_ms"] for t in (x["timing"] for x in app) if t.get("site_estimated")]
print("'site' estimated:", len(site), "| exactly 0:", f"{100 * sum(s == 0 for s in site) / max(1, len(site)):.0f}%", "| under 5 ms", f"{100 * sum(s < 5 for s in site) / max(1, len(site)):.0f}%")
