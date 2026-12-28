using Rivulet.Control;

namespace Rivulet.Tests;

/// <summary>Pages say nothing of what is still being read, show what they showed last meanwhile, and what is read then comes at once.</summary>
[Collection("clock")]
public sealed class ReadingTests
{
    /// <summary>What a model shows with each change it tells of.</summary>
    private static List<T> Seen<T>(Action<Action> subscribe, Func<T> look)
    {
        var seen = new List<T>();
        subscribe(() => { lock (seen) seen.Add(look()); });
        return seen;
    }

    [Fact]
    public async Task HomeShowsWhatItShowedUntilItIsReadAgain()
    {
        var sample = await Sample.Open();
        var home = new HomeModel(sample.Store);
        home.Open();
        await Sample.Until(() => home is { Ready: true, Reading: false });
        home.Dispose();
        sample.Late = "traffic.history";
        home.Open();
        // The seconds went with the page: what is drawn stands, and is not drawn anew without them.
        Assert.Equal((true, 0), (home.Reading, home.Rates(TrafficRange.Minute).Count));
        var seen = Seen(told => home.Changed += told, () => home.Reading || home.Rates(TrafficRange.Minute).Count > 0);
        await Sample.Until(() => !home.Reading);
        Assert.DoesNotContain(false, seen);
        home.Dispose();
    }

    [Fact]
    public async Task HomeDoesNotWaitForAKernelThatIsGone()
    {
        var sample = await Sample.Open();
        sample.Store.Handle(new KernelSignal.Status(new ConnectionStatus.Retrying(ConnectionStatus.Absent)));
        var home = new HomeModel(sample.Store);
        home.Open();
        Assert.False(home.Reading);
        home.Dispose();
    }

    [Theory]
    [InlineData("route.hits")]
    [InlineData("rule_set.list")]
    public async Task RulesComeWithTheirCountsAndSets(string late)
    {
        var sample = await Sample.Open();
        sample.Late = late;
        var rules = new RulesModel(sample.Store);
        var seen = Seen(told => rules.Changed += told, () => !rules.Ready || rules.HitsKnown && rules.SetsKnown);
        rules.Open();
        Assert.False(rules.Ready);
        await Sample.Until(() => rules.Ready);
        Assert.DoesNotContain(false, seen);
        rules.Close();
    }

    [Fact]
    public async Task NodesComeWithWhatTheirSubscriptionsSay()
    {
        var sample = await Sample.Open();
        sample.Late = "subscription.list";
        var nodes = new NodesModel(sample.Store);
        nodes.Open();
        Assert.False(nodes.Ready);
        await Sample.Until(() => nodes.Ready);
        Assert.NotNull(nodes.Source(nodes.Sources[0]));
        nodes.Close();
    }

    /// <summary>The subscriptions of a configuration have a card above the rest of it, which would push that down.</summary>
    [Fact]
    public async Task AConfigurationComesWithItsSubscriptions()
    {
        var sample = await Sample.Open();
        sample.Late = "subscription.list";
        var config = new ConfigModel(sample.Store);
        var seen = Seen(told => config.Changed += told, () => config.View is null || config.Sources.Count > 0);
        config.Open();
        await Sample.Until(() => config.View is not null);
        Assert.DoesNotContain(false, seen);
        config.Close();
    }

    [Fact]
    public async Task AProblemShowsOnceAllOfItIsRead()
    {
        var sample = await Sample.Open();
        var found = new DiscoveryModel(sample.Store) { Showing = true };
        found.Open();
        await Sample.Until(() => found.Loaded);
        sample.Late = "flows.list";
        found.Select(1);
        Assert.Equal((1UL, null), (found.Selection, found.Selected));
        var seen = Seen(told => found.Changed += told, () => found.Selected is null || found is { Detail: not null, Kept: > 0 });
        await Sample.Until(() => found.Selected is not null);
        Assert.DoesNotContain(false, seen);
        // The one before stays until the next is there.
        found.Select(2);
        Assert.Equal((2UL, 1UL), (found.Selection, found.Selected?.Id));
        await Sample.Until(() => found.Selected?.Id == 2);
        found.Select(null);
        Assert.Null(found.Selected);
        found.Close();
    }
}
