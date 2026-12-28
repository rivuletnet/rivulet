using Rivulet.Control;

namespace Rivulet.Tests;

[Collection("clock")]
public class NodesTests
{
    /// <summary>What the menu of the icon offers to switch: not the groups that choose by themselves.</summary>
    [Fact]
    public async Task ListsTheGroupsAUserChoosesIn()
    {
        var sample = await Sample.Open();
        var store = sample.Store;
        Assert.NotEmpty(store.Choices);
        Assert.All(store.Choices, g => Assert.True(store.IsManual(g)));
        Assert.True(store.Choices.Count < store.Groups.Count);
        string group = store.Choices[0], other = store.Members(group).First(m => m != store.Selected(group));
        await store.Select(group, other);
        Assert.Equal(other, store.Selected(group));
    }

    [Fact]
    public async Task ScopesSearchAndSwitch()
    {
        var sample = await Sample.Open();
        var model = new NodesModel(sample.Store);
        await Sample.Next(a => model.Changed += a, model.Open);
        string group = model.Groups.First(sample.Store.IsManual);
        model.Scope = new NodeScope.Group(group);
        Assert.Equal(sample.Store.Members(group), model.Shown);
        string other = model.Members.First(m => m != sample.Store.Selected(group));
        await sample.Store.Select(group, other);
        Assert.Equal(other, sample.Store.Selected(group));
        model.Search = other;
        Assert.Contains(other, model.Shown);
        model.Scope = new NodeScope.All();
        Assert.Equal("", model.Search);
        Assert.Equal(model.All.Count, model.Shown.Count);
        // Nodes only, and a press on one chooses it here as well: in the group most traffic goes to.
        Assert.DoesNotContain(model.All, t => sample.Store.Summary.Find(t)?.Role is Role.Direct or Role.Block);
        string main = DeviceShape.Text(sample.Store.Summary.Config, "final")!;
        Assert.Equal(main, model.ChoiceOf(model.All.First(sample.Store.Members(main).Contains)));
        Assert.Null(model.ChoiceOf("nowhere"));
        Assert.Equal("没有分组用它", model.Unchosen("nowhere"));
        string auto = model.Groups.First(g => !sample.Store.IsManual(g));
        model.Scope = new NodeScope.Group(auto);
        Assert.Equal((null, $"「{Nodes.GroupLabel(auto)}」自动用最快的节点"), (model.ChoiceOf(model.Members[0]), model.Unchosen(model.Members[0])));
        model.Scope = new NodeScope.All();
        // By latency, the ones that never answered last.
        model.Order = NodeOrder.Latency;
        var measured = model.Shown.Select(t => sample.Store.Latency(t)).TakeWhile(r => r is { Error: null }).Select(r => r!.UnifiedMs ?? 0).ToList();
        Assert.Equal(measured.Order(), measured);
        // Those pointed at, or scrolled to, stay in place whatever is measured now.
        var before = model.Shown;
        model.Held = true;
        await sample.Store.Test(before[0]);
        await sample.Store.Test(before[^1]);
        Assert.Equal(before, model.Shown);
        model.Held = false;
        measured = [.. model.Shown.Select(t => sample.Store.Latency(t)).TakeWhile(r => r is { Error: null }).Select(r => r!.UnifiedMs ?? 0)];
        Assert.Equal(measured.Order(), measured);
    }

    /// <summary>A node is chosen by a press while stopped as well, and it goes on with that one.</summary>
    [Fact]
    public async Task ANodeChosenWhileStoppedIsUsedFromTheStart()
    {
        var sample = await Sample.Open();
        var store = sample.Store;
        var model = new NodesModel(store);
        Assert.True(await store.SetRunning(false));
        Assert.Equal(RunState.Stopped, store.State);
        model.Scope = new NodeScope.All();
        string main = DeviceShape.Text(store.Summary.Config, "final")!, before = store.Selected(main)!;
        string tag = model.Shown.First(t => t != before && model.ChoiceOf(t) == main);
        await store.Select(model.ChoiceOf(tag)!, tag);
        Assert.Equal((tag, null), (store.Selected(main), store.ActionError));
        Assert.True(await store.SetRunning(true));
        await store.LoadState();
        Assert.Equal((RunState.Running, tag), (store.State, store.Selected(main)));
    }

    /// <summary>The provider followed as a whole is a source, with the nodes the configuration lists.</summary>
    [Fact]
    public async Task ListsTheProviderOfAFollowedConfiguration()
    {
        var sample = await Sample.Open(SampleKernel.Managed);
        var model = new NodesModel(sample.Store);
        await Sample.Next(a => model.Changed += a, model.Open);
        var scope = new NodeScope.Provider();
        model.Scope = scope;
        Assert.Equal(scope, model.Scope);
        var provider = model.SourceIn(scope)!;
        Assert.Equal(((ulong)model.Members.Count, false), (provider.Status.Nodes, provider.IsLocal));
        Assert.NotEmpty(model.Shown);
        var plain = ConfigContents.Of(sample.Store.Config!.Config, sample.Store.Catalog)[0];
        var counted = ConfigContents.Of(sample.Store.Config!.Config, sample.Store.Catalog, null, provider.Name)[0];
        Assert.Equal(plain.Count + 1, counted.Count);
        Assert.StartsWith(provider.Name, counted.Names);
        var update = model.Update(scope);
        Assert.True(model.IsUpdating(scope));
        await update;
        Assert.False(model.IsUpdating(scope));
        // One of the user's own has none.
        var own = new NodesModel((await Sample.Open()).Store);
        await Sample.Next(a => own.Changed += a, own.Open);
        own.Scope = scope;
        Assert.Null(own.Provider);
        Assert.NotEqual(scope, own.Scope);
    }

    /// <summary>What a subscription brought is in the groups that take of it.</summary>
    [Fact]
    public async Task ReadsTheMembersAgainWhenASubscriptionWasUpdated()
    {
        var sample = await Sample.Open();
        sample.Asked.Clear();
        sample.Tell(new Notice.SubscriptionUpdated { Generation = 0, Data = new() { Name = sample.Store.Summary.Subscriptions[0], Added = 1, Removed = 0, Renamed = 0 } });
        await Sample.Until(() => sample.Asked.Contains(Methods.StateGet.Name));
    }

    /// <summary>A provider that had nothing new was asked all the same.</summary>
    [Fact]
    public async Task ShowsAnUpdateThatBroughtNothingNew()
    {
        var sample = await Sample.Open();
        var model = new NodesModel(sample.Store);
        await Sample.Next(a => model.Changed += a, model.Open);
        string source = model.Sources[0];
        Assert.Equal("3 小时前更新", model.Source(source)!.Updated(Clock.Now));
        var update = model.Update(new NodeScope.Source(source));
        await Sample.Until(() => sample.Asked.OfType<SubscriptionUpdate>().Any());
        // The answer is there at once, and still it can be seen that something was done.
        await Task.Delay(100);
        Assert.True(model.IsUpdating(new NodeScope.Source(source)));
        await update;
        Assert.False(model.IsUpdating(new NodeScope.Source(source)));
        await Sample.Until(() => model.Source(source)!.Updated(Clock.Now) == "刚刚更新");
    }
}
