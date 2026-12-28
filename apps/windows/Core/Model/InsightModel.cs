using Rivulet.Control;

namespace Rivulet;

/// <summary>连接 is about who, 发现 about when.</summary>
public enum InsightView { Connections, Discoveries }

/// <summary>The insight's two pages, what each has chosen, and the ways between them.</summary>
public sealed class InsightModel
{
    /// <summary>The page's target for the running connections, what the home page counts.</summary>
    public const string ActiveTarget = "active";
    private const int EveryMs = 5000;

    private readonly KernelStore _store;
    private int _run;
    private bool _open;

    public ConnectionsModel Connections { get; }
    public DiscoveryModel Discovery { get; }
    public SubjectModel Subject { get; }
    public InsightView View { get; private set; }
    /// <summary>连接 was reached from 发现, which is a step back.</summary>
    public bool FromDiscovery { get; private set; }

    /// <summary>Another page shows, or this one came from elsewhere.</summary>
    public event Action? Turned;

    public InsightModel(KernelStore store)
    {
        (_store, Connections, Discovery, Subject) = (store, new(store), new(store), new(store));
        Connections.Changed += Follow;
        Discovery.Changed += () => Connections.Troubles = Discovery.Troubles;
    }

    public void Open()
    {
        _open = true;
        _store.Changed += Follow;
        Connections.Open();
        Discovery.Open();
        Turn(View);
        _ = Refresh(++_run);
    }

    public void Close()
    {
        _open = false;
        _store.Changed -= Follow;
        _run++;
        Connections.Close();
        Discovery.Close();
        Subject.Close();
    }

    private async Task Refresh(int run)
    {
        while (true)
        {
            await Task.Delay(EveryMs);
            if (run != _run) return;
            _ = Discovery.Refresh();
            Follow();
        }
    }

    private void Follow() => Subject.Show(_open && View == InsightView.Connections ? Connections.Subject?.Key : null, Connections.Network);

    private void Turn(InsightView view)
    {
        View = view;
        Discovery.Showing = _open && view == InsightView.Discoveries;
        Follow();
        Turned?.Invoke();
    }

    /// <summary>Shows a page, or all of it when it shows already.</summary>
    public void Visit(InsightView view)
    {
        bool again = view == View;
        FromDiscovery = false;
        Connections.Evidence = null;
        if (again && view == InsightView.Connections) Connections.Follow([]);
        else if (again)
        {
            Discovery.Select(null);
            Discovery.Search = "";
        }
        Turn(view);
    }

    /// <summary>Shows a page to one who comes from another page of the window: not with what was looked for last.</summary>
    public void Enter(InsightView view)
    {
        if (view == InsightView.Discoveries) View = view;
        Visit(view);
    }

    /// <summary>The connections of what a name stands for.</summary>
    public void Choose(IReadOnlyList<LinkPoint> points, bool failed = false)
    {
        // What was seen there can be of another network than this one.
        if (View == InsightView.Discoveries && Discovery.Network != _store.Info?.Network?.Id) Connections.Everywhere = true;
        FromDiscovery |= View == InsightView.Discoveries;
        Connections.Paused = false;
        Connections.Follow(points, failed ? FlowScopeView.Failed : FlowScopeView.All);
        Turn(InsightView.Connections);
    }

    /// <summary>Every running connection, whatever network it began on: what the home page counts.</summary>
    public void ShowActive()
    {
        FromDiscovery = false;
        Connections.Everywhere = true;
        Connections.Follow([], FlowScopeView.Active);
        Turn(InsightView.Connections);
    }

    /// <summary>What happened on one network, from the top.</summary>
    public void ShowNetwork(string id)
    {
        Enter(InsightView.Discoveries);
        Discovery.Network = id;
    }

    public void Return()
    {
        FromDiscovery = false;
        Connections.Evidence = null;
        Turn(InsightView.Discoveries);
    }

    public void ShowProblem(ulong id)
    {
        FromDiscovery = false;
        Connections.Evidence = null;
        Discovery.Select(id);
        Turn(InsightView.Discoveries);
    }

    /// <summary>The connections of the chosen problem, one by one, as far as they are kept.</summary>
    public async Task ShowConnections(InsightProblem problem)
    {
        if (await Discovery.Connections(problem) is not { } evidence || View != InsightView.Discoveries || Discovery.Selection != problem.Id) return;
        Connections.Evidence = evidence;
        FromDiscovery = true;
        Turn(InsightView.Connections);
    }
}
