using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Rivulet.Control;

namespace Rivulet.App;

/// <summary>What can be done about a site or a node: test it, and go another way. What was changed here can be taken back here.</summary>
public sealed partial class NodeActions(AppContext app, InsightModel model) : Grid
{
    private readonly record struct Way(string Group, string From, string To, bool Back);
    private readonly record struct Offer(bool Testing, bool Testable, string? Tested, string? How, string Ways, string? Site, bool Known);

    private KernelStore Store => app.Store;
    private readonly Part _shown = new();
    private readonly ulong _opened = Clock.Now;

    /// <summary>For a node, along with those that could stand in for it when it is in trouble.</summary>
    public void Show(string outbound)
    {
        IReadOnlyList<string> tested = model.Subject.IsDirect(outbound) ? [] : model.Discovery.Trouble(outbound) is null ? [outbound] : model.Subject.Candidates(outbound);
        string? result = tested.Count > 0 && Store.Measured(outbound) is { } r && r.TestedAtMs >= _opened ? r.Error is null ? Format.Ms(r.UnifiedMs ?? r.ColdMs ?? 0) : L.Get("Failed") : null;
        Lay(tested.Any(Store.IsTesting), result, null, result == L.Get("Failed"), tested.Count > 0 ? () => _ = Store.Test([.. tested]) : null, string.Join('\n', tested), Away(outbound), null);
    }

    /// <summary>For a site: only it goes another way, or all that goes the way it does.</summary>
    public void Show(InsightSiteDetail site, SubjectLive live)
    {
        string? current = site.Outbounds.FirstOrDefault(o => o.Current == true)?.Outbound;
        List<Way> ways = [];
        Reroute? only = null;
        if (model.Subject.Standing.FirstOrDefault(c => c.Group == site.Group) is { } change) ways.Add(new(change.Group, change.To, change.From, true));
        else if (model.Subject.Better(site, live.UsesUdp) is { } better)
        {
            if (site.Group is { } group && current is not null && Store.IsManual(group) && Store.Selected(group) == current) ways.Add(new(group, current, better.Outbound, false));
            // A rule of its own cannot be added to a followed configuration.
            if (!Store.Followed) only = new(site, better.Outbound, live.Latest);
        }
        else if (current is not null) ways = Away(current);
        string key = site.Usage.Site.Key;
        var tested = model.Subject.Test.Of(key);
        Lay(model.Subject.Test.Testing == key, tested?.Said, tested is null ? null : How(Store, tested), tested is { Opens: false }, () => _ = model.Subject.Try(site), site.TestTarget, ways, only);
    }

    /// <summary>The host that was tested, the way out it took and the time of each part.</summary>
    private static string How(KernelStore store, SiteTest test) => Words.Join([
        test.Host, test.Way is { } way ? store.Summary.Label(way.Outbound) : null,
        .. (test.Way?.Segments ?? []).Select(p => $"{ProblemWords.Leg(p.Leg)} {Format.Ms(p.NowMs ?? 0)}"),
    ]);

    private sealed record Reroute(InsightSiteDetail Site, string To, FlowRow? Latest);

    private List<Way> Away(string from)
    {
        var (subject, discovery) = (model.Subject, model.Discovery);
        List<Way> ways = [.. subject.Standing.Where(c => c.From == from || c.To == from).Select(c => new Way(c.Group, c.To, c.From, true))];
        if (discovery.Trouble(from) is not { } trouble) return ways;
        var measured = discovery.Measured(from);
        foreach (string group in subject.Groups(from).Take(2))
            if (subject.Better(from, group, discovery.Conditions, measured, trouble.StartedMs) is { } to) ways.Add(new(group, from, to, false));
        return ways;
    }

    /// <param name="how">What stands below the result, quieter.</param>
    /// <param name="test">Null when there is nothing to test.</param>
    /// <param name="target">What it tests.</param>
    private void Lay(bool testing, string? result, string? how, bool bad, Action? test, string target, List<Way> ways, Reroute? only)
    {
        if (Children.Count == 0) Children.Add(_shown);
        if (testing) result = how = null;
        var offer = new Offer(testing, test is not null, result, how, string.Join('\n', ways), only is null ? null : $"{only.Site.Usage.Site.Key}\t{only.To}", only?.Latest is not null);
        _shown.Show((offer, target), () =>
        {
            var row = new Wrap();
            if (test is not null)
            {
                var button = Button(testing ? Build.Spinner(14) : Build.Text(L.Get("TestAction")), test);
                button.MinWidth = 72;
                button.IsEnabled = !testing;
                row.Children.Add(button.Named(L.Get("TestAction")));
                if (result is not null) row.Children.Add(Build.Text(result, 13, bad ? Theme.Danger : Theme.T1, Build.Medium));
            }
            Wrap? tested = null;
            // What stands below the result stays next to it, ahead of the other ways.
            if (how is not null) (tested, row) = (row, new Wrap());
            string? said = null;
            void To(string to)
            {
                if (said == to) return;
                said = to;
                row.Children.Add(Build.Text(L.Get("SwitchTo") + Store.Summary.Label(to), 13, Theme.Caption).Margin(4, 0, 0, 0));
            }
            if (only is not null)
            {
                To(only.To);
                string name = only.Site.Usage.Site.Name ?? only.Site.Usage.Site.Key;
                var one = Button(Build.Text(L.F("SwitchOnly", name), 13, Theme.OnAccent), () => _ = Write(only));
                one.Style = Build.Style("AccentButtonStyle");
                one.IsEnabled = only.Latest is not null;
                row.Children.Add(one.Named(L.F("SwitchOnlySite", name)));
            }
            foreach (var way in ways)
            {
                string group = Nodes.GroupLabel(way.Group), to = Store.Summary.Label(way.To);
                if (!way.Back) To(way.To);
                string text = way.Back ? L.F("SwitchBackTo", group, to) : char.IsAscii(group[0]) ? L.F("SwitchAllOf", group) : L.F("SwitchWholeGroup", group);
                row.Children.Add(Button(Build.Text(text), () => _ = model.Subject.Switch(way.Group, way.From, way.To)).Named(way.Back ? text : L.F("SwitchGroupTo", group, to)));
            }
            if (tested is not null)
            {
                var all = Build.Column(6, tested, Parts(how!));
                if (row.Children.Count > 0) all.Children.Add(row);
                return all;
            }
            return row.Children.Count > 0 ? row : null;
        });
    }

    /// <summary>What a test found, and how it went below.</summary>
    public static StackPanel Result(KernelStore store, SiteTest test, HorizontalAlignment at = HorizontalAlignment.Left) =>
        Build.Column(4, Build.Text(test.Said, 13, test.Opens ? Theme.T1 : Theme.Danger, Build.Medium).Align(at), Parts(How(store, test)).Align(at));

    /// <summary>The parts of a line that is broken only between them.</summary>
    private static Wrap Parts(string line)
    {
        var o = new Wrap { Gap = (4, 2) };
        string[] parts = line.Split(" · ");
        for (int i = 0; i < parts.Length; i++) o.Children.Add(Build.Text(i + 1 < parts.Length ? parts[i] + " ·" : parts[i], 12, Theme.Caption));
        return o;
    }

    private static Button Button(UIElement content, Action click)
    {
        var button = new Button { Content = content, Height = 32, Padding = new(12, 0, 12, 0) };
        button.Click += (_, _) => click();
        return button;
    }

    /// <summary>A new rule for the site, in front of the one it goes by now. The form shows it before anything changes.</summary>
    private async Task Write(Reroute way)
    {
        var draft = new RuleDraft { Outbound = way.To };
        draft.Rows[0].Text = string.Join(", ", way.Site.Domains.DefaultIfEmpty(way.Site.Usage.Site.Key).Where(Words.IsDomain));
        var rules = new RulesModel(Store);
        rules.Open();
        int at = way.Latest is { } row ? Flows.RuleIndex(row.Flow.Route.Reason) ?? (row.Flow.Route.Reason.StartsWith("final", StringComparison.Ordinal) ? rules.Rules.Count : 0) : 0;
        await new RuleDialog(rules, Store, at, draft).Open(this);
        rules.Close();
    }
}
