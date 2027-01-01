using System.Net;
using System.Text.Json;
using Rivulet.Control;

namespace Rivulet;

/// <summary>
/// Sends a site another way for an hour, by a rule of its own in front of the one it goes by.
/// The configuration's file stays as it is until the user makes the rule one of its own.
/// </summary>
public sealed class Rerouting(KernelStore store)
{
    /// <summary>What such a rule is called by, before the site; the Mac calls it the same.</summary>
    public const string Prefix = "临时：";

    /// <summary>The rule that stands for a site now.</summary>
    public RuleOrigin? Standing(string site) =>
        store.Config is { Overlays.Count: > 0 } view ? RuleOrigin.List(view).LastOrDefault(r => r.Overlay is not null && RuleText.Name(r.Rule) == Prefix + site) : null;

    /// <summary>Where a connection goes before any group chooses.</summary>
    public static string? Way(FlowRow row) => row.Flow.Route.Selectors.FirstOrDefault()?.Group ?? (row.Flow.Route.Outbound.Length > 0 ? row.Flow.Route.Outbound : null);

    private static JsonElement? Rule(string site, IEnumerable<string> hosts, string outbound)
    {
        var rule = new Dictionary<string, object> { ["name"] = Prefix + site, ["to"] = outbound };
        var all = hosts.Distinct(StringComparer.OrdinalIgnoreCase).ToList();
        var domains = all.Where(Words.IsDomain).ToList();
        // One that ends in another is matched by it.
        domains.RemoveAll(d => domains.Exists(o => o != d && d.EndsWith("." + o, StringComparison.OrdinalIgnoreCase)));
        if (domains.Count > 0) rule["domain_suffix"] = domains;
        else if (all.Select(h => IPAddress.TryParse(h, out var ip) ? ip : null).OfType<IPAddress>().ToList() is { Count: > 0 } addresses)
            rule["ip_cidr"] = addresses.Select(ip => $"{ip}/{ip.GetAddressBytes().Length * 8}").ToList();
        else return null;
        return Wire.Write(rule);
    }

    /// <summary>Sends the whole site to an outbound for an hour, in place of where this sent it before.</summary>
    /// <param name="hosts">What is known to belong to it, besides what the kernel saw.</param>
    /// <returns>The change that does it; null when it was not made, which is shown as any failed action.</returns>
    public async Task<Overlay?> Send(string site, IReadOnlyList<string> hosts, string outbound)
    {
        var seen = await store.Try(Methods.InsightSite, new InsightSiteQuery { Site = site });
        if (Rule(site, [site, .. seen?.Domains ?? [], .. hosts], outbound) is not { } rule)
        {
            store.SetError(L.Get("NoRerouteTarget"));
            return null;
        }
        var before = Standing(site)?.Overlay;
        // In front of the rule that decides now, so that the ones before it still come first.
        string asked = hosts.Count > 0 ? hosts[0] : DeviceShape.List(rule, "domain_suffix").Select(RuleText.Plain).FirstOrDefault() ?? site;
        int at = before is null ? await Decider(asked) : 0;
        bool done = await new EditDesk(store).Run(new(Words.Text(TextTable.Message, "history_rule_to", new Dictionary<string, string> { ["what"] = site, ["outbound"] = store.Summary.Label(outbound) }), view =>
        {
            var rules = RuleOrigin.List(view);
            if (before is null) return RuleChange.Insert(rules, Math.Min(at, rules.Count), rule);
            // The patch applies after the old insertion has gone. Keep its
            // place even at the end, and never take other changes with it.
            int index = rules.FindIndex(r => r.Overlay?.Id == before.Id);
            if (index < 0 || before.Ops.GetArrayLength() != 1 || DeviceShape.Text(before.Ops[0], "op") != "insert_rule") return null;
            rules.RemoveAt(index);
            return RuleChange.Insert(rules, index, rule);
        }) { OverlayNote = $"{site} → {outbound}" }, Life.Hour, replaces: before);
        return done ? Standing(site)?.Overlay : null;
    }

    /// <summary>What was done, in words.</summary>
    public string Said(string site, string outbound, Life life) => Words.Text(TextTable.Message, life.Ms() is null ? "rerouted_always" : "rerouted",
        new Dictionary<string, string> { ["target"] = site, ["outbound"] = store.Summary.Label(outbound), ["duration"] = life.Label() });

    /// <summary>The same once a site's temporary rule is the file's; null for one that is not from here.</summary>
    public string? Kept(Overlay overlay, string? title) =>
        store.Config is { } view && RuleOrigin.List(view).FirstOrDefault(r => r.Overlay?.Id == overlay.Id)?.Rule is { } rule
            && RuleText.Name(rule) is { } name && name.StartsWith(Prefix, StringComparison.Ordinal) && DeviceShape.Text(rule, "to") is { } to
            ? Said(title ?? name[Prefix.Length..], to, Life.Always) : null;

    /// <summary>The place of the rule that decides where a host goes; past the last for the default, the first when it is not known.</summary>
    private async Task<int> Decider(string host)
    {
        if (RuleText.Destination(host) is not { } destination) return 0;
        try
        {
            var answer = RouteAnswer.Of(await store.Connection.Call(Methods.RouteExplain, new Explain.Destination { DestinationValue = destination, Network = Network.Tcp, Resolve = true }));
            return answer.Decided ? answer.Rule ?? int.MaxValue : 0;
        }
        catch (Exception e) when (EditDesk.Expected(e))
        {
            return 0;
        }
    }

    public Task<bool> Undo(Overlay overlay) =>
        store.Perform(L.Get("UndoFailed"), async () =>
        {
            await store.Connection.Call(Methods.OverlayRemove, new RemoveOverlay { Id = overlay.Id, Actor = KernelStore.Actor });
            await store.LoadConfig();
        });

    /// <summary>The change that writes a temporary rule into the file; null for a temporary change of another kind, or where the file is not the user's to change.</summary>
    /// <param name="value">What it is to be there, when that was changed.</param>
    public Edit? Keeping(Overlay overlay, JsonElement? value = null)
    {
        if (store.Followed || !store.Runs || store.Config is not { } view || !new EditDesk(store).CanKeep("rules", null)) return null;
        var rules = RuleOrigin.List(view);
        if (rules.Where(r => r.Overlay?.Id == overlay.Id).ToList() is not [var rule] || overlay.Ops.ValueKind != JsonValueKind.Array || overlay.Ops.GetArrayLength() != 1) return null;
        var kept = new RuleDraft(value ?? rule.Rule);
        if (kept.Name.StartsWith(Prefix, StringComparison.Ordinal)) kept.Name = ImportPlan.Unique(kept.Name[Prefix.Length..], rules.Select(r => RuleText.Name(r.Rule)).OfType<string>().ToHashSet());
        int at = rules.FindIndex(rule.Index, r => r.Overlay is null);
        if (DeviceShape.Text(overlay.Ops[0], "op") != "replace_rule") return RulesModel.Insert(rules, at < 0 ? rules.Count : at, kept.Rule);
        // It stands in for the one rule of the file that is missing between its neighbours.
        int above = rules.Take(rule.Index).LastOrDefault(r => r.FileIndex is not null)?.FileIndex ?? -1, below = rules.Skip(rule.Index).FirstOrDefault(r => r.FileIndex is not null)?.FileIndex ?? DeviceShape.List(view.File.Config, "rules").Count();
        if (below - above != 2) return null;
        var was = DeviceShape.List(view.File.Config, "rules").ElementAt(above + 1);
        var changed = kept.Rule;
        return new(L.F("EditRule", RuleText.Title(changed)), now => DeviceShape.List(now.File.Config, "rules").ElementAtOrDefault(above + 1) is { ValueKind: JsonValueKind.Object } there && JsonElement.DeepEquals(there, was)
            ? RuleChange.Replace(new(rule.Index, was, above + 1, null), changed) : null);
    }

    /// <summary>Makes a temporary rule one of the file's, in one change.</summary>
    public Task<bool> Keep(Overlay overlay, Edit edit) => new EditDesk(store).Run(edit, replaces: overlay);
}
