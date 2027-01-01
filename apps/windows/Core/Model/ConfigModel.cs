using System.Text.Json;
using Rivulet.Control;

namespace Rivulet;

/// <summary>The configurations of this device, the one in use, its history, and one looked at without using it.</summary>
public sealed class ConfigModel(KernelStore store)
{
    private int _read, _look;
    /// <summary>Another one comes into use from here: what the events tell of it is read when it is.</summary>
    private bool _using;
    private string? _disk;

    public event Action? Changed;

    public KernelStore Store => store;
    /// <summary>The text shown, as it is being edited.</summary>
    public ConfigDraft Draft { get; } = new(store);
    public bool Busy { get; private set; }
    public IReadOnlyList<ProfileInfo> Profiles { get; private set; } = [];
    public ConfigView? View { get; private set; }
    private IReadOnlyList<HistoryEntry> _history = [], _versions = [];
    /// <summary>
    /// What the one shown was before, newest first: the versions of its own file, the same whether
    /// it is in use or not. What runs counts on by itself with every switch and temporary change.
    /// </summary>
    public IReadOnlyList<HistoryEntry> History => InUse ? _history : _versions;
    /// <summary>The one to look at, of the configuration it belongs to, and what it was sought by.</summary>
    private (VersionAim Aim, string? Profile, HistoryEntry? Entry)? _sought;
    /// <summary>Counts what was sought, so that each is gone to once.</summary>
    public int Seeks { get; private set; }
    /// <summary>Whether one is looked at, found or not.</summary>
    public bool Seeking => _sought is { } s && s.Profile == Shown;
    /// <summary>The version looked at: one of the file's own, or a change that never was in the file.</summary>
    public HistoryEntry? Sought => !Seeking || _sought is not { Entry: { } entry, Aim: var aim } ? null
        : History.FirstOrDefault(v => aim.Overlay is null && v.Generation == aim.Generation || (v.Generation, v.Source) == (entry.Generation, entry.Source)) ?? entry;
    /// <summary>The versions to list, newest first: those of the file, and the one looked at where it is none of them.</summary>
    public IReadOnlyList<HistoryEntry> Versions => Sought is { } sought && !History.Contains(sought)
        ? [.. History.TakeWhile(e => e.AppliedAtMs > sought.AppliedAtMs), sought, .. History.SkipWhile(e => e.AppliedAtMs > sought.AppliedAtMs)] : History;

    /// <summary>Whether a version is what the one shown is now. A file written by something else since is none of them, until it is applied.</summary>
    public bool IsNow(HistoryEntry e) => History is [var newest, ..] && e == newest && (InUse || !(Profiles.FirstOrDefault(p => p.Name == Looking)?.ModifiedAtMs > e.AppliedAtMs + WrittenMs));
    /// <summary>A version is recorded a moment after its file is written.</summary>
    private const ulong WrittenMs = 2000;
    /// <summary>Whether the one shown can go back to an earlier version: what follows another device is changed there.</summary>
    public bool CanReturn => Profiles.FirstOrDefault(p => p.Name == Shown)?.Follows is null;
    private ManagedStatus? _managed;
    /// <summary>How the provider of the one shown supplies it.</summary>
    public ManagedStatus? Managed => InUse ? _managed : Other?.Provider;
    /// <summary>The subscriptions the nodes of the one shown come from, as far as they are downloaded.</summary>
    public IReadOnlyList<SourceOverview> Sources { get; private set; } = [];
    /// <summary>Those of the one in use, which show again when another was looked at.</summary>
    private IReadOnlyList<SourceOverview> _own = [];
    /// <summary>Those being updated from here, until what came of it is read.</summary>
    private HashSet<string> _updating = [];
    /// <summary>Why the kernel could not be asked for one, by its name.</summary>
    private Dictionary<string, string> _unasked = [];
    public bool IsUpdating(string source) => _updating.Contains(source) || Subject.IsUpdating(source);
    /// <summary>Whether the provider of the one shown is being asked now.</summary>
    public bool Checking { get; private set; }
    /// <summary>
    /// What its card says of each: the provider all of it follows, or those its nodes come from.
    /// One that follows another device's says nothing of them, as that device looks after them.
    /// </summary>
    public IReadOnlyList<SourceLine> Lines(ulong now) =>
        Managed is { } m ? [SourceLine.Of(m, now) is var asked && Checking ? asked with { Failure = null } : asked] : InUse && store.Follow is not null ? []
        : [.. Sources.Select(s => SourceLine.Of(s, now, _unasked.GetValueOrDefault(s.Name)) is var line && IsUpdating(s.Name) ? line with { Failure = null } : line)];
    /// <summary>How many nodes one of its subscriptions brought.</summary>
    public int Brought(string source) => Members(source).Count;
    public IReadOnlyList<string> Members(string source) => (InUse ? store : Other)?.Members(source) ?? [];
    /// <summary>The one looked at, read and changed by its name; null while it is read or when it could not be.</summary>
    public KernelStore? Other { get; private set; }
    /// <summary>The one shown.</summary>
    public KernelStore Subject => Other ?? store;
    /// <summary>The configuration looked at when it is not the one in use.</summary>
    public string? Looking { get; private set; }
    /// <summary>The text of the one looked at; null while it is read or when it could not be.</summary>
    public string? LookedText { get; private set; }
    /// <summary>Why the one shown, or what it holds, could not be read.</summary>
    public string? Unread { get; private set; }

    /// <summary>The name in use; null for a kernel that runs a file it was given.</summary>
    public string? Current => Profiles.FirstOrDefault(p => p.Current)?.Name ?? View?.File.Profile;
    public string? Shown => Looking ?? Current;
    public bool InUse => Looking is null;

    /// <summary>The whole of the one shown when it follows another device: its file says only which device and what was added here.</summary>
    private string? FollowedText => Profiles.FirstOrDefault(p => p.Name == Shown)?.Follows is not null && Config is { } whole ? ImportPlan.Standalone(whole) : null;

    /// <summary>What shows as text: the file as the kernel read it, or the one looked at; the whole of one that follows another device.</summary>
    public string? Text => FollowedText is { } whole ? whole : InUse ? View is { } v ? v.File.Text ?? JsonSerializer.Serialize(v.File.Config, new JsonSerializerOptions { WriteIndented = true, Encoder = System.Text.Encodings.Web.JavaScriptEncoder.UnsafeRelaxedJsonEscaping }) : null : LookedText;
    /// <summary>What shows as contents: what is in effect, or the file looked at.</summary>
    public JsonElement? Config => InUse ? View?.Config : Other?.Config?.Config ?? (LookedText is { } text ? ConfigText.Parse(text) : null);
    /// <summary>What another one is compared with: the file in use, or what somebody else supplies in its place.</summary>
    public JsonElement? Beside => View is not { } v ? null : _managed is not null || store.Followed ? v.Config : v.File.Config;
    public string? Path => View?.File.Path;

    /// <summary>Whether the text shown is somebody else's: a provider's, another device's, or not from a file.</summary>
    private bool ReadOnly => Profiles.FirstOrDefault(p => p.Name == Shown) is { Source: not null } or { Follows: not null } || InUse && (_managed is not null || View is not { File: { FromFile: true, Text: not null, Path: not null } });

    private void Tell()
    {
        if (Text is { } text) Draft.Follow(Looking, InUse ? Path : null, text, ReadOnly);
        Changed?.Invoke();
    }

    /// <summary>The file no longer says what runs: it was edited, or an earlier version was brought back.</summary>
    public string? FileNotice => View is not { File: { } file } || _disk is null ? null
        : !file.FromFile ? L.Get("RunningVersionDiffersFromTheFile") : file.Text is { } loaded && ConfigText.Differs(loaded, _disk) ? L.Get("FileChangesNotYetApplied") : null;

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
        _read++;
        _sought = null;
    }

    /// <summary>Shows the configuration a change was made to, and the change among its versions.</summary>
    public async void Seek(VersionAim aim)
    {
        int look = ++_look;
        var history = store.Try(Methods.ConfigHistory);
        var profiles = store.Try(Methods.ProfileList);
        await Task.WhenAll(history, profiles);
        if (look != _look) return;
        Profiles = await profiles ?? Profiles;
        var entry = aim.In(await history ?? []);
        string? profile = (aim.Switched ?? entry?.Profile) is { } name && Profiles.Any(p => p.Name == name) ? name : Current;
        if (profile is not null && profile != Shown) Look(profile);
        (_sought, Seeks) = ((aim, profile, entry), Seeks + 1);
        Tell();
    }

    private void Hear(Notice notice)
    {
        if (notice is Notice.SubscriptionUpdated or Notice.SubscriptionFailed) LoadSources();
        if (!_using && notice is (Notice.ConfigApplied or Notice.ProfileChanged or Notice.ProfileListChanged or Notice.OverlayAdded or Notice.OverlayRemoved or Notice.OverlayExpired
            or Notice.OverlayInvalidated or Notice.ManagedFailed or Notice.ManagedPending)) Load();
    }

    public async void Load() => await Refresh();

    private async Task Refresh()
    {
        int read = ++_read;
        var view = Read(() => store.Connection.Call(Methods.ConfigGet));
        var history = Own();
        async Task<IReadOnlyList<HistoryEntry>> Own() => (await view).Answer is { } now ? await Recorded(store, now.File.Profile) : [];
        var profiles = store.Try(Methods.ProfileList);
        var managed = store.Try(Methods.ManagedStatus);
        // The one looked at may have been written too, here or elsewhere.
        string? looking = Looking;
        var looked = looking is null ? Task.FromResult<string?>(null) : store.Try(Methods.ProfileRead, new ProfileName { Name = looking });
        var other = Other;
        var versions = other is null ? Task.FromResult<IReadOnlyList<HistoryEntry>>([]) : Recorded(other, other.Profile);
        var subject = Subject;
        var sources = InUse || other is not null ? subject.Try(Methods.SubscriptionList) : null;
        await Task.WhenAll(view, history, profiles, managed, looked, versions, other?.LoadConfig() ?? Task.CompletedTask, sources ?? Task.CompletedTask);
        if (read != _read) return;
        if (await view is not ({ } now, _))
        {
            if (View is null) Unread = (await view).Wrong;
            Tell();
            return;
        }
        if (View is null) Unread = null;
        if (now.File.Path != Path) _disk = null;
        View = now;
        _history = await history;
        if (other is not null && other == Other) _versions = await versions;
        Profiles = await profiles ?? [];
        _managed = await managed;
        if (Looking is { } was && was == looking && await looked is { } text)
        {
            // Not there a moment ago, it is read whole now.
            if (Other is null && Unread is not null) Look(was); else LookedText = text;
            if (Other?.Config is not null) Unread = null;
        }
        if (Looking is { } name && Profiles.FirstOrDefault(p => p.Name == name) is not { Current: false } and var there)
        {
            // In use now it has the subscriptions it had.
            var had = Sources;
            Leave();
            if (there is not null) Sources = _own = had;
        }
        // What it holds comes with it, not a moment later.
        if (subject != Subject) LoadSources();
        else if (sources is not null && await sources is { } list) Take(subject, list);
        CheckFile();
    }

    /// <summary>The versions of a configuration by its name. A kernel that keeps none answers with what ran, if at all; one that runs a file it was given has no names and only that.</summary>
    private static async Task<IReadOnlyList<HistoryEntry>> Recorded(KernelStore subject, string? name) =>
        await subject.Try(Methods.ConfigHistory, new ProfileQuery { Profile = name }) is { } list && (name is null || list.All(e => e.Profile == name)) ? [.. list.Reverse()] : [];

    private async void LoadSources() => await ReadSources();

    private async Task ReadSources()
    {
        var subject = Subject;
        if (!InUse && Other is null || await subject.Try(Methods.SubscriptionList) is not { } list || subject != Subject) return;
        Take(subject, list);
        Tell();
    }

    private void Take(KernelStore subject, IReadOnlyList<SubscriptionStatus> list)
    {
        Sources = [.. list.Select(s => new SourceOverview(s)).Where(s => !s.IsLocal)];
        if (subject == store) _own = Sources;
    }

    /// <summary>Downloads a subscription of the one shown now.</summary>
    public async Task UpdateSource(string name)
    {
        var (subject, updating, unasked) = (Subject, _updating, _unasked);
        if (IsUpdating(name)) return;
        updating.Add(name);
        unasked.Remove(name);
        Tell();
        if (await subject.UpdateSource(name) is { } wrong) unasked[name] = wrong;
        if (subject == Subject) await ReadSources();
        updating.Remove(name);
        Tell();
    }

    /// <summary>Compares the file on disk with what the kernel read. The kernel's own file may not be this user's to read.</summary>
    public async void CheckFile()
    {
        string? path = Path, text = null;
        try
        {
            if (path is not null) text = await Task.Run(() => File.Exists(path) ? File.ReadAllText(path) : null);
        }
        catch (Exception e) when (e is IOException or UnauthorizedAccessException)
        {
        }
        if (path == Path) _disk = text;
        Tell();
    }

    /// <summary>Shows a configuration without using it.</summary>
    public async void Look(string name)
    {
        int look = ++_look;
        _sought = null;
        Leave();
        if (name != Current) (Looking, Sources) = (name, []);
        Tell();
        if (Looking is null)
        {
            LoadSources();
            return;
        }
        var (text, wrong) = await Read(() => store.Connection.Call(Methods.ProfileRead, new ProfileName { Name = name }));
        KernelStore? other = null;
        IReadOnlyList<HistoryEntry> versions = [];
        IReadOnlyList<SubscriptionStatus>? sources = null;
        if (text is not null)
        {
            other = new(name, store);
            var (read, listed) = (Recorded(other, name), other.Try(Methods.SubscriptionList));
            await other.LoadConfig();
            (versions, sources) = (await read, await listed);
            // Its text is there all the same.
            if (other.Config is null) wrong = (await Read(() => other.Connection.Call(Methods.ConfigGet))).Wrong;
        }
        if (look != _look) return;
        (LookedText, Other, Unread, _versions) = (text, other, wrong, versions);
        if (sources is not null) Take(Subject, sources);
        Tell();
    }

    /// <summary>An answer, or in words why there is none.</summary>
    private static async Task<(T? Answer, string? Wrong)> Read<T>(Func<Task<T>> call) where T : class
    {
        try
        {
            return (await call(), null);
        }
        catch (Exception e) when (EditDesk.Expected(e))
        {
            return (null, ReasonText.Of(e));
        }
    }

    /// <summary>Reads the one shown again after it could not be.</summary>
    public void Again()
    {
        if (Looking is { } name) Look(name); else Load();
    }

    private void Leave() => (Looking, LookedText, Other, Sources, Unread, _updating, _unasked, _versions) = (null, null, null, _own, null, [], [], []);

    /// <summary>Goes back to the one in use.</summary>
    public void ShowCurrent()
    {
        _look++;
        Leave();
        Load();
    }

    private async Task<bool> Run(string failure, Func<Task> body)
    {
        if (Busy) return false;
        Busy = true;
        Tell();
        bool done = await store.Perform(failure, body);
        Busy = false;
        Load();
        return done;
    }

    /// <summary>What shows stays until all of it can turn at once.</summary>
    public async Task<bool> Use(string name)
    {
        if (Busy) return false;
        Busy = _using = true;
        Tell();
        bool done = await store.Use(name);
        if (done) await Refresh();
        Busy = _using = false;
        if (done) Tell(); else Load();
        return done;
    }

    public IReadOnlySet<string> Names => Profiles.Select(p => p.Name).ToHashSet();

    /// <summary>Why a name cannot be a new configuration's; null when it can.</summary>
    public string? Problem(string name) => !ImportPlan.Allowed(name) ? L.Get("ThisNameIsNotAllowed") : Names.Contains(name.Trim()) ? L.Get("ConfigurationNameAlreadyInUse") : null;

    /// <summary>A configuration with this device's own settings that sends everything direct.</summary>
    public Task Blank(string name) => Create(name, null, ImportPlan.Blank(View?.File.Config ?? default));
    public Task Copy(string from, string name) => Create(name, from, null);

    private async Task Create(string name, string? from, string? text)
    {
        name = name.Trim();
        if (await Run(L.Get("CreationFailed"), () => store.Connection.Call(Methods.ProfileCreate, new NewProfile { Name = name, From = from, Config = text }))) Look(name);
    }

    public Task Rename(string name, string to) => Run(L.Get("RenameFailed"), async () =>
    {
        await store.Connection.Call(Methods.ProfileRename, new RenameProfile { Name = name, NewName = to.Trim() });
        if (Looking == name) Look(to.Trim());
    });

    public Task Delete(string name) => Run(L.Get("DeleteFailed"), async () =>
    {
        await store.Connection.Call(Methods.ProfileDelete, new ProfileName { Name = name });
        if (Looking == name) Leave();
    });

    /// <summary>Brings an earlier version of the one shown back, and of no other: of one not in use only the file changes.</summary>
    public Task Rollback(ulong generation)
    {
        var (subject, name) = (Subject, Named);
        return Run(L.Get("RestoreFailed"), () => subject.Connection.Call(Methods.ConfigRollback, new Rollback { Actor = KernelStore.Actor, Generation = generation, Profile = name }));
    }

    /// <summary>What a version of the one shown held.</summary>
    public Task<ConfigView?> Version(ulong generation) => Subject.Try(Methods.ConfigGet, generation, Named);

    /// <summary>What the kernel calls the one shown; null when it runs a file it was given.</summary>
    private string? Named => InUse ? View?.File.Profile : Looking;

    /// <summary>Whether this app's last change to the file can be taken back whole.</summary>
    public bool CanTakeBack => EditDesk.CanTakeBack(Subject, InUse ? View : Other?.Config);
    public Task TakeBack() => Run(L.Get("UndoFailed"), () => new EditDesk(Subject).TakeBack());

    /// <summary>Runs what the file says now.</summary>
    public Task ApplyFile() => Run(L.Get("CouldNotApply"), async () =>
    {
        if (View is not { } view || Path is not { } path) return;
        string text = await Task.Run(() => File.ReadAllText(path));
        // A configuration in the profiles folder reads its rule sets from the kernel's folder, not from its own.
        string? folder = store.Info?.Profile is { } p && p.Path == path ? p.BaseDir : null;
        await store.Connection.Call(Methods.ConfigApply, new Apply { Actor = KernelStore.Actor, BaseGeneration = view.Generation, BaseDir = folder, Input = new ConfigInput.Config { ConfigValue = text } });
    });

    public Task Undo(ulong overlay) => Run(L.Get("UndoFailed"), () => store.Connection.Call(Methods.OverlayRemove, new RemoveOverlay { Id = overlay }));

    /// <summary>What becomes of the one shown once it is the user's own; null when that could not be told, which the window says.</summary>
    public async Task<string?> Consequence()
    {
        string? said = null;
        await store.Perform(L.Get("EditFailed"), async () => said = await new EditDesk(Subject).Consequence());
        return said;
    }

    /// <summary>Makes the provider's configuration that is shown the user's own.</summary>
    public async Task Customize()
    {
        if (Busy) return;
        Busy = true;
        store.SetError(null);
        Tell();
        if (await new EditDesk(Subject).Customize() is { } wrong) store.SetError(L.F("EditFailure", wrong));
        Busy = false;
        Load();
    }

    /// <summary>Whether the one shown was a provider's until the user changed it, and can be again.</summary>
    public bool CanFollowAgain => Managed is null && Profiles.FirstOrDefault(p => p.Name == Shown)?.Provider is not null;

    /// <summary>Has the one shown follow its provider again, without what the user changed in it.</summary>
    public Task FollowAgain() => Run(L.Get("EditFailed"), async () =>
    {
        var subject = Subject;
        var view = await subject.Connection.Call(Methods.ConfigGet);
        await subject.Connection.Call(Methods.ConfigHandBack, new HandBack { Actor = KernelStore.Actor, BaseGeneration = view.Generation });
    });

    public async Task UpdateManaged()
    {
        if (Busy) return;
        Checking = true;
        await Run(L.Get("UpdateFailure"), async () =>
        {
            await Task.WhenAll(Subject.Connection.Call(Methods.ManagedUpdate, new ProfileQuery(), TimeSpan.FromSeconds(60)), Task.Delay(KernelStore.Seen));
            // What came of it is there once it is over.
            if (InUse) _managed = await store.Try(Methods.ManagedStatus);
            else if (Other is { } other) await other.LoadConfig();
        });
        Checking = false;
        Tell();
    }
}

/// <summary>
/// Takes a configuration of any client, or a list of nodes, from text, a file or an address. A
/// whole configuration becomes one of its own and is used from then on, and from an address it
/// goes on following its provider; bare nodes go into a group of the configuration in use.
/// </summary>
/// <param name="into">The configuration of `store`, by its name, that takes the nodes and nothing else of what comes; null for the import that makes one.</param>
/// <param name="share">Opens what somebody shared.</param>
public sealed class ImportModel(KernelStore store, string? into = null, IShare? share = null)
{
    /// <summary>What was read and waits for a word: a configuration a part of which could not be taken or whose subscription ran out, or only nodes, which with an address go on being downloaded.</summary>
    public sealed record Found
    {
        public ConfigImportPreview? Preview { get; init; }
        public IReadOnlyList<JsonElement> Nodes { get; init; } = [];
        public IReadOnlyList<(string What, string Why)> Left { get; init; } = [];
        public string? Url { get; init; }
        public string? Text { get; init; }
        public required string Name { get; init; }
        /// <summary>What the provider calls it.</summary>
        public string? Called { get; init; }
        /// <summary>Says so when the subscription it is from ran out.</summary>
        public string? Expired { get; init; }
        /// <summary>It goes into a group of the configuration in use rather than becoming one of its own.</summary>
        public bool Joins => Preview is null;
    }

    private static readonly TimeSpan Patience = TimeSpan.FromSeconds(60);
    private int _read;

    public bool Busy { get; private set; }
    public string? Error { get; private set; }
    public Found? Result { get; private set; }
    /// <summary>What somebody shared, waiting for its passphrase.</summary>
    public string? Sealed { get; private set; }
    /// <summary>It is in the configurations now.</summary>
    public bool Kept { get; private set; }
    /// <summary>How it went, once it is kept.</summary>
    public string? Said { get; private set; }
    /// <summary>The configuration made, or there already from the same address, which is the one in use now.</summary>
    public string? Created { get; private set; }
    /// <summary>The configuration that was in use before, when another was: the one made is used at once.</summary>
    public string? Replaced { get; private set; }
    /// <summary>The subscription the nodes come from, there now.</summary>
    public string? Source { get; private set; }
    /// <summary>They come from the provider the configuration follows as a whole.</summary>
    public bool Provided { get; private set; }
    public string? Into => into;
    /// <summary>The nodes to add come from an address that is there already: it is only updated, and what has them keeps them.</summary>
    public bool There => Result is { Joins: true, Url: { } url } && store.Config is { } its
        && (ImportPlan.Follows(its.File.Config, url) || (ImportPlan.Source(EditDesk.Base(its).File.Config, url) ?? ImportPlan.Source(its.Config, url)) is not null);
    /// <summary>What will come of it: a new configuration, or nodes in the one it names.</summary>
    public string Heading => (into ?? (Result is { Joins: true } ? store.Config?.File.Profile ?? ImportPlan.First : null)) is { } name
        ? Words.Text(TextTable.Message, "add_nodes_to", new Dictionary<string, string> { ["name"] = name })
        : Words.Text(TextTable.Message, "import_new");
    /// <summary>What adding nodes means for a provider's configuration, waiting for the user's word.</summary>
    public string? Question { get; private set; }
    public event Action? Changed;

    /// <summary>Groups of the configuration in use that nodes can go into, a new one first.</summary>
    public IReadOnlyList<string> Groups
    {
        get
        {
            // To what follows another device's configuration only that one's groups can be added to; a source has its own besides.
            if (store.Config is not { } view || Result is not { } found) return [];
            var file = EditDesk.Base(view).File.Config;
            var there = store.Followed ? store.Groups.Except(store.Summary.Subscriptions) : DeviceShape.List(file, "groups").Select(g => DeviceShape.Text(g, "name")).OfType<string>();
            var taken = Taking(view);
            string? own = found.Url is { } url ? ImportPlan.SourceName(taken, url, found.Called)
                : store.Followed ? null : ImportPlan.GroupName(ImportPlan.NewGroup, found.Nodes, taken);
            return own is null ? [.. there] : [own, .. there];
        }
    }

    /// <summary>The one of <see cref="Groups"/> that is offered. Added to a configuration there is, nodes go where its user picks them: the last group with a choice on the way everything goes that no rule sends elsewhere.</summary>
    public string? Offered
    {
        get
        {
            var groups = Groups;
            if (into is null) return groups.FirstOrDefault();
            string? found = null, next = DeviceShape.Text(store.Summary.Config, "final");
            for (int i = 0; i < 8 && next is not null && store.Choices.Contains(next); i++) (found, next) = (next, store.Selected(next));
            return found is not null && groups.Contains(found) ? found : store.Choices.FirstOrDefault(groups.Contains) ?? groups.FirstOrDefault();
        }
    }

    /// <summary>What the subscription the configuration follows as a whole is called.</summary>
    private string? _provider;

    /// <summary>The names nothing new can have in a file, the one its provider's nodes get among them once the configuration is the user's own.</summary>
    private HashSet<string> Taking(ConfigView view) => [.. ComponentChange.Names(view.File.Config), .. ComponentChange.Names(view.Config), .. _provider is null ? Array.Empty<string>() : [_provider]];

    public void Clear()
    {
        _read++;
        (Busy, Error, Result, Question, Sealed) = (false, null, null, null, null);
        Changed?.Invoke();
    }

    /// <summary>What to read could not be had.</summary>
    public void Fail(string error)
    {
        _read++;
        (Busy, Error, Result, Question) = (false, error, null, null);
        Changed?.Invoke();
    }

    /// <summary>Reads what was typed or a file's text, and keeps it when that takes no decision.</summary>
    public Task Read(string text, string? file = null)
    {
        if (share is null || !ShareText.Is(text)) return Take(text, file);
        Clear();
        Sealed = text;
        Changed?.Invoke();
        return Task.CompletedTask;
    }

    /// <summary>Opens what somebody shared, which goes on as a file by its name does.</summary>
    public async Task Unseal(string passphrase)
    {
        if (Busy || Sealed is not { } closed) return;
        int read = ++_read;
        (Busy, Error) = (true, null);
        Changed?.Invoke();
        OpenedShare? opened = null;
        string? error = null;
        try
        {
            opened = await share!.Open(closed, passphrase);
        }
        catch (ShareFailure e)
        {
            error = e.Message;
        }
        if (read != _read) return;
        if (opened is not null)
        {
            Sealed = null;
            await Take(opened.Text, opened.Name);
            return;
        }
        (Busy, Error) = (false, error);
        Changed?.Invoke();
    }

    private async Task Take(string text, string? file)
    {
        if (file is null && WebAddress.Broken(text) is { } broken)
        {
            Fail(broken);
            return;
        }
        int read = ++_read;
        (Busy, Error, Result, Question) = (true, null, null, null);
        Changed?.Invoke();
        // A text box ends lines with a bare `\r`, which ends no comment in JSONC.
        if (file is null) text = text.ReplaceLineEndings("\n");
        string? url = file is null ? WebAddress.Complete(text) : null;
        Found? found = null;
        string? error = null;
        try
        {
            _provider = new EditDesk(store).IsManaged ? (await store.Try(Methods.ManagedStatus))?.Called : null;
            HashSet<string> taken = into is null ? [.. (await store.Connection.Call(Methods.ProfileList, new Empty())).Select(p => p.Name)] : [];
            string Named(string? from) => ImportPlan.Name(file ?? from ?? "", taken);
            try
            {
                var preview = await store.Connection.Call(Methods.ConfigImport, url is null ? new ConfigImportInput { Text = text } : new ConfigImportInput { Url = url }, url is null ? null : Patience);
                var f = preview.Fragment;
                // The kernel reads a node list as Rivulet's own, with nothing to go through; a text in that format is a configuration.
                bool bare = (url is not null || preview.Format != ConfigImportFormat.Rivulet || f.Final == "block" && f.Nodes.Count > 0) && f.Rules.Count == 0 && f.Groups.Count == 0 && f.Subscriptions.Count == 0;
                // A configuration there is takes the nodes of whatever comes.
                IReadOnlyList<JsonElement> nodes = into is null ? f.Nodes : [.. f.Nodes.Where(n => store.Catalog.RoleOf(DeviceShape.Text(n, "type") ?? "") == Role.Node)];
                bare |= into is not null;
                if (bare && nodes.Count == 0) error = ReasonText.Phrase("import.no_nodes", null);
                else found = new()
                {
                    Preview = bare ? null : preview, Nodes = bare ? nodes : [], Left = ImportPlan.Left(preview.Report, into is not null), Url = url, Text = text, Called = preview.Name, Expired = ProviderPlan.Expired(preview.Userinfo, Clock.Now), Name = Named(bare ? null : ConfigText.Format(preview.Format)),
                };
            }
            catch (RpcException first) when (url is null)
            {
                // Share links and bare lists are not a configuration; the node parser reads them.
                SubscriptionImport? list = null;
                try
                {
                    list = await store.Connection.Call(Methods.SubscriptionParse, new SubscriptionParse { Text = text });
                }
                catch (RpcException)
                {
                    // Neither: what is wrong with it as a configuration says more.
                }
                if (list is not { Nodes.Count: > 0 }) error = ConfigIssue.Of(first) is { Count: > 0 } issues ? string.Join("\n", issues.Take(3).Select(i => i.Located)) : ReasonText.Of(first);
                else found = new() { Nodes = list.Nodes, Left = [.. list.Skipped.Select(s => (s.Name ?? $"#{s.Index} {s.Example}", ReasonText.Of(s.Code, s.Params, Words.Skipped(s.Reason))))], Name = Named(null) };
            }
        }
        catch (Exception e) when (e is RpcException or JsonException or IOException)
        {
            error = ReasonText.Of(e);
        }
        if (read != _read) return;
        if (found is { Joins: false, Expired: null } whole && (url is not null || whole.Left.Count == 0))
        {
            await Keep(view => Create(whole, view));
            return;
        }
        (Busy, Error, Result) = (false, error, found);
        Changed?.Invoke();
    }

    private async Task Keep(Func<ConfigView, Task> body)
    {
        (Busy, Error, Question) = (true, null, null);
        Changed?.Invoke();
        try
        {
            await body(await store.Connection.Call(Methods.ConfigGet));
            Kept = true;
        }
        catch (Exception e) when (e is RpcException or JsonException or IOException)
        {
            Error = ReasonText.Of(e);
        }
        Busy = false;
        Changed?.Invoke();
    }

    /// <summary>A configuration of its own, in use from now on. One from an address is called what its provider calls it and goes on following it.</summary>
    private async Task Create(Found found, ConfigView view)
    {
        string? before = (await store.Connection.Call(Methods.ProfileList, new Empty())).FirstOrDefault(p => p.Current)?.Name;
        void Made(string name)
        {
            Created = name;
            if (before is not null && before != name) Replaced = before;
            Said ??= Words.Text(TextTable.Message, "imported_using", new Dictionary<string, string> { ["name"] = name });
        }
        if (found.Url is { } url)
        {
            var made = await store.Connection.Call(Methods.ProfileCreate, new NewProfile { Actor = KernelStore.Actor, Select = true, Url = url }, Patience);
            if (made.Existing == true) Updated(made.Name, "profile_exists");
            Made(made.Name);
            return;
        }
        string text = found is { Preview.Format: ConfigImportFormat.Rivulet, Text: { } own } ? own : ImportPlan.Once(view.File.Config, found.Preview!.Fragment);
        await store.Connection.Call(Methods.ProfileCreate, new NewProfile { Actor = KernelStore.Actor, Select = true, Name = found.Name, Config = text });
        Made(found.Name);
    }

    private void Updated(string name, string how) => Said = Words.Text(TextTable.Message, how, new Dictionary<string, string> { ["name"] = name });

    /// <summary>Keeps the configuration without what could not be taken.</summary>
    public Task KeepProfile() => Result is { Joins: false } found ? Keep(view => Create(found, view)) : Task.CompletedTask;

    /// <summary>Puts bare nodes into a group of the configuration in use. A provider's is only changed once the user agreed (<see cref="Question"/>).</summary>
    public async Task KeepNodes(string group, bool agreed = false)
    {
        if (Result is not { Joins: true } found) return;
        if (found.Url is { } followed && store.Config is { } its && ImportPlan.Follows(its.File.Config, followed))
        {
            await Keep(async _ =>
            {
                await store.Connection.Call(Methods.ManagedUpdate, new ProfileQuery(), Patience);
                Updated(_provider ?? ImportPlan.Host(followed), "source_exists");
                Provided = true;
            });
            return;
        }
        if (found.Url is { } url && store.Config is { } now && (ImportPlan.Source(EditDesk.Base(now).File.Config, url) ?? ImportPlan.Source(now.Config, url)) is { } same)
        {
            await Keep(async _ =>
            {
                await store.Connection.Call(Methods.SubscriptionUpdate, new SubscriptionUpdate { Name = same }, Patience);
                Updated(same, "source_exists");
                Source = same;
            });
            return;
        }
        var desk = new EditDesk(store);
        if (desk.IsManaged && !agreed)
        {
            (Busy, Error) = (true, null);
            Changed?.Invoke();
            try
            {
                Question = await desk.Consequence(Adding(found, group, store.Config!));
            }
            catch (Exception e) when (e is RpcException or JsonException or IOException)
            {
                Error = ReasonText.Of(e);
            }
            Busy = false;
            Changed?.Invoke();
            return;
        }
        await Keep(async view =>
        {
            string patch = Adding(found, group, view);
            await EditDesk.Put(store, view, patch);
            // It can be taken back like any other change here.
            desk.Wrote(view, await store.Connection.Call(Methods.ConfigGet), null);
            await store.LoadConfig();
            await store.LoadState();
            if (found.Url is not null) Source = ImportPlan.Source(store.Config!.File.Config, found.Url);
            Said = Words.Text(TextTable.Message, "nodes_added", new Dictionary<string, string> { ["count"] = $"{found.Nodes.Count}", ["name"] = into ?? view.File.Profile ?? ImportPlan.First });
        });
    }

    private string Adding(Found found, string group, ConfigView view)
    {
        var file = EditDesk.Base(view).File.Config;
        return found.Url is { } url ? ImportPlan.AddSource(file, url, group, Taking(view), found.Called, into is not null) : ImportPlan.AddNodes(file, found.Nodes, group, Taking(view), into is null);
    }

    /// <summary>The provider's configuration stays as it is.</summary>
    public void Decline()
    {
        Question = null;
        Changed?.Invoke();
    }
}
