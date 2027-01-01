using Rivulet.Control;

namespace Rivulet;

/// <summary>The nodes page: what is listed, in which order, and the subscriptions' state.</summary>
public sealed class NodesModel(KernelStore store)
{
    private Dictionary<string, SourceOverview> _sources = [];
    // The figures the list was last sorted by: results that arrive during a test do not
    // move the nodes under the pointer.
    private IReadOnlyDictionary<string, LatencyResult> _sortedBy = new Dictionary<string, LatencyResult>();
    private NodeScope? _wanted;
    private ManagedStatus? _managed;
    private bool _checking, _loaded;

    public event Action? Changed;

    /// <summary>The nodes and what their subscriptions say were read, or cannot be.</summary>
    public bool Ready => _loaded && store.Config is not null;

    public string Search { get; set; } = "";
    public NodeOrder Order { get; set; }
    public bool ShowProtocol { get; set; } = true;

    public void Open()
    {
        store.Reopened += Load;
        store.Received += Hear;
        Load();
    }

    public void Close()
    {
        store.Reopened -= Load;
        store.Received -= Hear;
    }

    private void Hear(Notice notice)
    {
        if (notice is Notice.SubscriptionUpdated or Notice.SubscriptionFailed or Notice.ConfigApplied or Notice.ManagedFailed or Notice.ManagedPending) Load();
    }

    private async void Load()
    {
        var managed = store.Try(Methods.ManagedStatus);
        var list = await store.Try(Methods.SubscriptionList);
        if (list is not null)
        {
            _managed = await managed;
            _sources = list.ToDictionary(s => s.Name, s => new SourceOverview(s));
        }
        else if (_loaded) return;
        _loaded = true;
        Changed?.Invoke();
    }

    /// <summary>Goes to what an import brought. One that was there already is newer now, which no event tells when its nodes are the same.</summary>
    public void Show(ImportModel made)
    {
        if (made.Provided) Scope = new NodeScope.Provider();
        else if (made.Source is { } source) Scope = new NodeScope.Source(source);
        Load();
    }

    /// <summary>The groups the user made; a subscription's own group is the subscription's entry.</summary>
    public IReadOnlyList<string> Groups => [.. store.Groups.Except(store.Summary.Subscriptions)];
    public IReadOnlyList<string> Sources => store.Summary.Subscriptions;
    public SourceOverview? Source(string name) => _sources.GetValueOrDefault(name);
    /// <summary>The provider the configuration follows as a whole, as a subscription of the nodes it brings: those no subscription of the configuration does.</summary>
    public SourceOverview? Provider => _managed is not { } m ? null : new(new SubscriptionStatus
    {
        Name = m.Called, Type = RuleSetType.Remote, Nodes = (ulong)ProviderNodes.Count, Skipped = [], Userinfo = m.Userinfo, CheckedMs = m.CheckedAtMs, UpdatedMs = m.UpdatedAtMs,
        Category = m.Failure?.Category, Code = m.Failure?.Code, Params = m.Failure?.Params, Error = m.Failure?.Error,
    });

    /// <summary>Those the configuration lists itself.</summary>
    public IReadOnlyList<string> ProviderNodes => [.. store.Summary.Components.Where(c => c.Role == Role.Node).Select(c => c.Name)];

    /// <summary>The source a scope is about, if it is about one.</summary>
    public SourceOverview? SourceIn(NodeScope scope) => scope switch { NodeScope.Source s => Source(s.Tag), NodeScope.Provider => Provider, _ => null };

    public bool IsUpdating(NodeScope scope) => scope switch { NodeScope.Source s => store.IsUpdating(s.Tag), NodeScope.Provider => _checking, _ => false };

    public NodeScope Scope
    {
        get => NodeScope.Resolve(_wanted, Groups, Sources, _managed is not null);
        set
        {
            _wanted = value;
            Search = "";
        }
    }

    /// <summary>Every node: the configured ones and endpoints, then the subscriptions'. Going direct and being blocked are no nodes.</summary>
    public IReadOnlyList<string> All
    {
        get
        {
            var own = store.Summary.Components.Where(c => c.Role is Role.Node or Role.Endpoint).OrderBy(c => c.Role == Role.Endpoint).Select(c => c.Name);
            return [.. own.Concat(Sources.SelectMany(store.Members)).Distinct()];
        }
    }

    public string? Group => Scope switch
    {
        NodeScope.Group g => g.Tag,
        NodeScope.Source s when store.Selected(s.Tag) is not null => s.Tag,
        _ => null,
    };

    /// <summary>
    /// The group a press on a node chooses it in: the one on the page; among all nodes or a source's
    /// without a choice of its own, the one most traffic goes to, else the first that has it. Null
    /// when none leaves the choice to the user.
    /// </summary>
    public string? ChoiceOf(string tag) => Group is { } shown ? store.IsManual(shown) ? shown : null
        : store.Choices.Where(g => store.Members(g).Contains(tag)).OrderBy(g => g != DeviceShape.Text(store.Summary.Config, "final")).FirstOrDefault();

    /// <summary>Why a press on a node chooses nothing.</summary>
    public string Unchosen(string tag) => (Group ?? store.Groups.FirstOrDefault(g => store.Members(g).Contains(tag))) is not { } group ? L.Get("NotUsedByAnyGroup")
        : Words.Text(TextTable.Message, store.Group(group)?.Kind == GroupKind.Fallback ? "group_picks_fallback" : "group_picks_urltest",
            new Dictionary<string, string> { ["group"] = Nodes.GroupLabel(group) });

    public IReadOnlyList<string> Members => Scope switch
    {
        NodeScope.Group g => store.Members(g.Tag),
        NodeScope.Source s => store.Members(s.Tag),
        NodeScope.Provider => ProviderNodes,
        _ => All,
    };

    /// <summary>Someone points at the nodes or scrolled down them: a new latency gives none another place.</summary>
    public bool Held { get; set; }

    public IReadOnlyList<string> Shown
    {
        get
        {
            if (!store.IsTestingAny && !Held) _sortedBy = store.Latencies.ToDictionary();
            return Nodes.Arrange(Members, Search, Order, Label, tag => store.Latency(tag, _sortedBy));
        }
    }

    /// <summary>The subscription a node came from.</summary>
    public string? SourceOf(string tag) => store.Summary.Find(tag) is not null ? null : Sources.FirstOrDefault(s => store.Members(s).Contains(tag));

    /// <summary>What a member is called on this page: a subscription's node without the subscription before it.</summary>
    public string Label(string tag) => store.Summary.Find(tag) is null ? Nodes.Short(tag, Sources) : store.Summary.Label(tag);

    /// <summary>A node's protocol, or a group's kind with the member it uses now.</summary>
    public string Subtitle(string tag)
    {
        if (store.Group(tag) is not null || store.Summary.Find(tag) is { Role: Role.Group })
            return Words.Join(store.TypeLabel(tag) ?? Words.Kind(ConclusionObjectKind.Group), store.Selected(tag) is { } s ? Label(s) : null);
        return store.TypeLabel(tag) ?? "";
    }

    /// <summary>That a node's certificate is not checked, said by an icon: a tile has no room for the words.</summary>
    public string? Caution(string tag) => store.Insecure(tag) ? Words.Text(TextTable.Word, "insecure") : null;

    /// <summary>`3 分钟前探测 · 在用`, for a group that picks by itself.</summary>
    public string? AutoState(string group)
    {
        if (!store.Runs || store.Group(group) is not { Manual: false } g) return null;
        return Words.Join(g.Udp is { } u && u != g.Tcp ? "UDP " + Label(u) : null,
            g.LastProbeMs is { } at ? L.F("ProbedAt", Format.Ago(at, Clock.Now)) : L.Get("NotTestedYet"), g.InUse ? L.Get("InUseStatus") : L.Get("NotInUse"));
    }

    /// <summary>Tests what is listed: the group as a whole, or just the nodes a search left.</summary>
    public Task Test()
    {
        var shown = Shown;
        if (shown.Count == 0) return Task.CompletedTask;
        return store.Test(Search.Trim().Length == 0 && Group is { } g ? [g] : [.. shown]);
    }

    /// <summary>Has a source downloaded now.</summary>
    public async Task Update(NodeScope scope)
    {
        if (scope is NodeScope.Source { Tag: var source } && !store.IsUpdating(source))
        {
            store.SetError(null);
            if (await store.UpdateSource(source) is { } wrong) store.SetError(L.F("SubscriptionUpdateFailed", wrong));
            Load();
        }
        if (scope is not NodeScope.Provider || _checking) return;
        _checking = true;
        Changed?.Invoke();
        await Task.WhenAll(store.UpdateProvider(), Task.Delay(KernelStore.Seen));
        _checking = false;
        Load();
    }
}
