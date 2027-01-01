using Rivulet.Control;

namespace Rivulet.Tests;

[Collection("clock")]
public class HomeNoticeTests
{
    [Fact]
    public void OnlyANewerOccurrenceFloats()
    {
        var arrivals = new NoticeArrivals();
        string[] Take(bool showing, params ActivityItem[] items) => [.. arrivals.Take(items, 100_000, showing)];
        var live = new ActivityItem { Key = "node", Text = "a", SinceMs = 40_000 };
        var update = new ActivityItem { Key = "version", Text = "v", Topic = NoticeTopic.Update };
        Assert.Empty(Take(false, update, live with { Key = "behind" }));
        Assert.Equal(["version", "node"], Take(true, update, live, live with { Key = "behind" }, live with { Key = "old", SinceMs = 39_999 },
            live with { Key = "quiet", Quiet = true }, live with { Key = "local", SinceMs = null }));
        Assert.Empty(Take(true, update, live with { Text = "b" }, live with { Key = "quiet" }));
        Assert.Empty(Take(true));
        Assert.Empty(Take(true, live with { SinceMs = 39_999 }));
        Assert.Equal(["node"], Take(true, live with { SinceMs = 90_000 }));
    }

    [Fact]
    public async Task ForegroundCardsDoNotRepeatAsBannersButFilesStillArrive()
    {
        var sample = await Sample.Open(SampleKernel.Agent);
        bool front = true;
        List<PostedNotice> posted = [];
        _ = new Notifier(sample.Store, _ => true, posted.Add, _ => { }) { ToldInApp = () => front };
        var item = sample.Store.Attention.OfType<AttentionItem.NodeDown>().First() with { SinceMs = Clock.Now };
        var change = Assert.Single(sample.Store.AgentChanges) with { AtMs = Clock.Now };
        void Report(AttentionItem live, AgentChange edit)
        {
            sample.Tell(new Notice.AttentionRaised { Generation = 1, Data = live });
            sample.Tell(new Notice.AgentChanges { Generation = 1, Data = [edit] });
        }
        Report(item, change);
        Assert.Empty(posted);
        sample.Tell(new Notice.TaildropReceived
        {
            Generation = 1, Data = new() { Filename = "notes.txt", From = "phone", Size = 42, Name = "ts" },
        });
        Assert.NotNull(Assert.Single(posted).Aim.Taildrop);
        posted.Clear();
        front = false;
        Report(item, change);
        Assert.Empty(posted);
        Report(item with { SinceMs = item.SinceMs + 1 }, change with { AtMs = change.AtMs + 1 });
        Assert.Equal(2, posted.Count);
        Assert.All(posted, n => Assert.True(n.Banner));
    }

    [Fact]
    public async Task LiveReasonsAndReportsShareOneCard()
    {
        var sample = await Sample.Open();
        var list = await sample.Store.Try(Methods.ConclusionsList, new ConclusionsQuery());
        var reason = Assert.Single(list!);
        var service = Assert.Single(sample.Store.Attention.OfType<AttentionItem.ServiceDown>());
        var report = reason with { Kind = ConclusionKind.ServiceDown, Object = new() { Kind = ConclusionObjectKind.Site, Name = "YouTube" }, Key = "service_down:site:YouTube", Quiet = true };
        var activity = Activity.Of([reason, report, reason with { Level = ConclusionLevel.Handled, Object = reason.Object with { Name = "other" } }], [service], [], null, null, _ => null, Clock.Now);
        Assert.Equal(["node_slow:tokyo-naive", service.Key], activity.Current.Select(c => c.Key));
        Assert.True(activity.Current[1].Quiet);
    }

    [Fact]
    public async Task AgentChangesLandAfterTheLiveProblemsAndRemainUndoable()
    {
        var sample = await Sample.Open(SampleKernel.Agent);
        var model = new ActivityModel(sample.Store);
        var update = new SoftwareUpdate(sample.Store, "1.0.0", new Preferences(0), _ => { });
        var items = model.Notices(update);
        Assert.Equal(NoticeTone.Problem, items.First().Tone);
        Assert.Equal(NoticeTone.Done, items.Last().Tone);
        Assert.True(items.Last().Undoable);
        Assert.Equal(["agent:1"], model.Arrivals.Take(items, Clock.Now, true));
        Assert.Empty(model.Arrivals.Take(model.Notices(update), Clock.Now, true));
    }
}
