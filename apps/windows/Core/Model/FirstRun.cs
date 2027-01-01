using System.Text;
using System.Text.Json;
using Rivulet.Control;

namespace Rivulet;

/// <summary>What the first configuration is made of.</summary>
public abstract record FirstSource
{
    /// <summary>An address, node links or a configuration's text, as typed.</summary>
    public sealed record Typed(string Value) : FirstSource;
    public sealed record Picked(string Path) : FirstSource;
    /// <summary>The configuration of the user's own kernel.</summary>
    public sealed record Existing(string Path) : FirstSource;
    /// <summary>Everything directly.</summary>
    public sealed record Example : FirstSource;
    /// <summary>One that somebody shared.</summary>
    /// <param name="Name">What it is called there; can be empty.</param>
    public sealed record Given(string Name, string Text) : FirstSource;
    /// <summary>Another computer's, once this one's kernel runs and can be paired: until then everything goes directly.</summary>
    public sealed record Follow : FirstSource;

    /// <summary>The address it is downloaded from.</summary>
    public string? Address => this is Typed { Value: var text } ? WebAddress.Complete(text) : null;
    /// <summary>What the kernel's blank configuration already is.</summary>
    public bool IsBlank => this is Example or Follow;
}

/// <summary>What was read of it, and the configuration it becomes.</summary>
public sealed record FirstProfile
{
    /// <summary>Complete, with the address when it follows one.</summary>
    [System.Text.Json.Serialization.JsonPropertyName("config_text")] public required string Text { get; init; }
    [System.Text.Json.Serialization.JsonPropertyName("preview")] public required ConfigImportPreview Preview { get; init; }
    [System.Text.Json.Serialization.JsonPropertyName("nodes_only")] public bool NodesOnly { get; init; }
    /// <summary>What the provider calls it, or its host; only for one from an address.</summary>
    [System.Text.Json.Serialization.JsonPropertyName("name")] public string? Name { get; init; }

    /// <summary>What `rivulet config import --first-profile --json -` printed.</summary>
    /// <exception cref="FirstFailure">It was refused.</exception>
    public static FirstProfile Of(string output, int exit)
    {
        try
        {
            if (exit == 0 && JsonSerializer.Deserialize<FirstProfile>(output, Wire.Options) is { } made) return made;
        }
        catch (JsonException)
        {
            // Not what this version says.
        }
        throw FirstFailure.Of(output);
    }
}

public enum FirstTrouble { Program, File, Content }

/// <summary>Why nothing can be made of it. What the kernel printed may hold an address or a password, so only the words for its reason go on.</summary>
/// <param name="said">Those words, of a trouble with the content.</param>
public sealed class FirstFailure(FirstTrouble what, string? why = null, string? said = null) : Exception($"{what}")
{
    public FirstTrouble What => what;
    public string? Why => why;

    private sealed record Refusal([property: System.Text.Json.Serialization.JsonPropertyName("error")] RpcError? Error);

    /// <summary>What `rivulet config import --json` printed when it refused.</summary>
    public static FirstFailure Of(string printed)
    {
        try
        {
            if (printed.IndexOf('{') is >= 0 and var at && JsonSerializer.Deserialize<Refusal>(printed.AsSpan(at), Wire.Options) is { Error: { ReasonCode: not null } error })
                return Of(new RpcException(error.Code, "", error.ReasonCode, error.Params, error.Data));
        }
        catch (JsonException)
        {
            // Not what this version says.
        }
        return new(FirstTrouble.Content);
    }

    private static FirstFailure Of(RpcException e) => new(FirstTrouble.Content, null, ConfigIssue.Of(e) is { Count: > 0 } issues ? issues[0].Located : ReasonText.Of(e.Reason, e.Params, ""));

    public string Words => What switch
    {
        FirstTrouble.Program => L.Get("SomeRivuletFilesAreMissingReinstallRivulet"),
        FirstTrouble.File => L.Get("CannotReadTheFileChooseAUTF"),
        _ => string.IsNullOrEmpty(said) ? ReasonText.Phrase("import.invalid_content", null)! : said,
    };
}

/// <summary>Reads a first configuration before there is a kernel to ask: the app's own program, or the sample.</summary>
public interface IFirstReader
{
    /// <exception cref="FirstFailure">Nothing can be made of it.</exception>
    Task<FirstProfile> Read(ConfigImportInput input);
}

public enum FirstStep { Import, Connect, Use }

/// <summary>
/// First use, over the whole window until the kernel carries the user's configuration or the
/// user leaves: something is read, the service is installed or started when it does not run,
/// the configuration goes into it, and what was chosen is captured. Each part is done only
/// when it is not done yet, so trying again goes on where it stopped.
/// </summary>
public sealed class FirstRun
{
    private const int MaxBytes = 32 << 20;
    private static readonly TimeSpan Patience = TimeSpan.FromSeconds(60);
    /// <summary>How long a service that was started may take until its kernel answers.</summary>
    public static readonly TimeSpan Wake = TimeSpan.FromSeconds(20);

    private readonly KernelStore _store;
    private readonly ServiceModel _service;
    private readonly IFirstReader _reader;
    private readonly IShare? _share;
    private readonly Action _over;
    private bool _done, _began, _placed, _tested, _asked;
    private int _look, _read;
    private readonly KernelWait _wait = new();

    /// <param name="done">Whether the user has left it, or never needed it.</param>
    /// <param name="over">Remembers that from now on.</param>
    /// <param name="share">Opens what somebody shared.</param>
    public FirstRun(KernelStore store, ServiceModel service, IFirstReader reader, bool done, Action over, IShare? share = null)
    {
        (_store, _service, _reader, _done, _over, _share) = (store, service, reader, done, over, share);
        Awaited = !done;
        store.Changed += Look;
        store.LatencyChanged += Tell;
        service.Changed += Look;
    }

    public event Action? Changed;
    /// <summary>A kernel that the user asked for here runs.</summary>
    public event Action? Running;

    /// <summary>Whether it has the window.</summary>
    public bool Shown { get; private set; }
    /// <summary>Whether it is needed is not known yet, and is about to be. Nobody has left it, so the window waits for it rather than show something else first.</summary>
    public bool Awaited { get; private set; }
    /// <summary>Everything else waits behind it.</summary>
    public bool Covers => Shown || Awaited;
    /// <summary>Whether it is known if there was anything set up.</summary>
    public bool Known { get; private set; }
    /// <summary>Nothing was set up yet, so it can be gone on with.</summary>
    public bool Fresh { get; private set; }
    public FirstStep Step { get; private set; }
    /// <summary>What was typed, kept whatever becomes of it.</summary>
    public string Text { get; set; } = "";
    /// <summary>What is captured at first: either, both, or nothing.</summary>
    public (bool SystemProxy, bool Tun) Ways { get; private set; } = (true, false);
    public FirstSource? Source { get; private set; }
    /// <summary>What was read; null for a source that is only what the kernel has anyway.</summary>
    public FirstProfile? Found { get; private set; }
    /// <summary>Something is being read, or done to the service and its configuration.</summary>
    public bool Busy { get; private set; }
    public string? Error { get; private set; }
    /// <summary>What was behind it, for whoever asks.</summary>
    public string? Why { get; private set; }

    public string? OwnConfig => _service.OwnConfig;

    private void Tell() => Changed?.Invoke();

    // When it shows

    /// <summary>A configuration as the kernel starts with when it was given none.</summary>
    public static bool IsUntouched(ConfigView view) => view.Overlays.Count == 0 && view.File.Config is { ValueKind: JsonValueKind.Object } file
        && file.EnumerateObject().All(p => p.Name == "$schema" || p.Name == "final" && p.Value.ValueKind == JsonValueKind.String && p.Value.GetString() == "direct");

    /// <summary>Whether anything was set up; null while that cannot be told.</summary>
    private async Task<bool?> Ask()
    {
        if (!_store.Status.IsOpen) return _service is { Phase: ServicePhase.Missing, CanInstall: true, HasLeftover: false } ? true : null;
        if (_store.Config is not { } view) return null;
        if (!IsUntouched(view) || _store.Followed || DeviceShape.Get(_store.Device?.Settings, "endpoints") is { ValueKind: JsonValueKind.Object } own && own.EnumerateObject().Any()) return false;
        return await _store.Try(Methods.ProfileList) is { } list ? list.Count <= 1 : null;
    }

    /// <summary>Looks again whether it is needed.</summary>
    public async void Look()
    {
        int look = ++_look;
        // What it did itself is no news.
        if (Busy || Shown && _began)
        {
            Settle();
            Tell();
            return;
        }
        var fresh = await Ask();
        if (look != _look || Busy || Shown && _began) return;
        if (fresh is not { } now)
        {
            bool comes = _store.Status.IsOpen ? !_store.Loaded : _wait.Look(DateTime.UtcNow, _store.Status, _service.Phase, _service.Busy is not null, _service.IsMeantToRest);
            bool awaited = comes && !Known && !_done;
            if (awaited == Awaited) return;
            Awaited = awaited;
            Tell();
            return;
        }
        bool shown = now && (Shown || !_done);
        if (!now) Done();
        if ((shown, now, true, false) == (Shown, Fresh, Known, Awaited)) return;
        (Shown, Fresh, Known, Awaited) = (shown, now, true, false);
        Tell();
    }

    private void Done()
    {
        if (_done) return;
        _done = true;
        _over();
    }

    /// <summary>稍后再说: what was typed and read stays, and the home page has the way back.</summary>
    public void Later()
    {
        _read++;
        Done();
        (Shown, Busy, Error, Why, Sealed) = (false, false, null, null, null);
        Tell();
        Look();
    }

    /// <summary>Back where <see cref="Later"/> left it.</summary>
    public void Resume()
    {
        (Shown, Awaited) = (true, false);
        Tell();
    }

    public void Finish()
    {
        Done();
        (Shown, Fresh, Step, Source, Found, Error, Why, Text, Sealed) = (false, false, FirstStep.Import, null, null, null, null, "", null);
        _began = _placed = _tested = _asked = false;
        Tell();
        Look();
    }

    /// <summary>One step back, with everything as it was.</summary>
    public void Back()
    {
        if (Busy) return;
        Step = Step == FirstStep.Use ? FirstStep.Connect : FirstStep.Import;
        // Something else can be read; what is already in the kernel stays there.
        (Error, Why) = (null, null);
        Tell();
    }

    // Reading

    /// <summary>What somebody shared, waiting for its passphrase.</summary>
    public string? Sealed { get; private set; }

    /// <summary>Opens what somebody shared and reads it.</summary>
    public async Task Unseal(string passphrase)
    {
        if (Busy || Sealed is not { } closed || _share is not { } share) return;
        int read = ++_read;
        (Busy, Error, Why) = (true, null, null);
        Tell();
        OpenedShare? opened = null;
        string? error = null;
        try
        {
            opened = await share.Open(closed, passphrase);
        }
        catch (ShareFailure e)
        {
            error = e.Message;
        }
        if (read != _read) return;
        (Busy, Error) = (false, error);
        if (opened is not null) await Read(new FirstSource.Given(opened.Name, opened.Text));
        else Tell();
    }

    /// <summary>Something else than what somebody shared.</summary>
    public void Unasked()
    {
        if (Busy) return;
        (Sealed, Error, Why) = (null, null, null);
        Tell();
    }

    public async Task Read(FirstSource source)
    {
        if (Busy) return;
        if (source is FirstSource.Typed { Value: var typed } && WebAddress.Broken(typed) is { } broken)
        {
            (Error, Why) = (broken, null);
            Tell();
            return;
        }
        int read = ++_read;
        (Busy, Error, Why) = (true, null, null);
        Tell();
        FirstProfile? found = null;
        FirstFailure? failure = null;
        string? closed = null;
        try
        {
            var input = source.IsBlank ? null : await Input(source);
            if (source is not FirstSource.Given && input?.Text is { } text && ShareText.Is(text)) closed = text;
            else if (input is not null) found = await _reader.Read(input);
        }
        catch (FirstFailure e)
        {
            failure = e;
        }
        catch (Exception e) when (e is IOException or UnauthorizedAccessException or DecoderFallbackException or System.ComponentModel.Win32Exception)
        {
            failure = new(FirstTrouble.File, e is DecoderFallbackException ? null : e.Message);
        }
        if (read != _read) return;
        (Busy, Sealed) = (false, closed);
        if (closed is not null)
        {
            Tell();
            return;
        }
        if (failure is null) (Source, Found, Step, _placed, _asked) = (source, found, FirstStep.Connect, false, false);
        else (Error, Why) = (failure.Words, failure.Why);
        Tell();
        Look();
    }

    private static async Task<ConfigImportInput> Input(FirstSource source)
    {
        if (source is FirstSource.Given given) return new() { Text = given.Text };
        if (source is FirstSource.Typed typed) return typed.Address is { } url ? new() { Url = url } : new() { Text = typed.Value.ReplaceLineEndings("\n") };
        string path = source is FirstSource.Picked picked ? picked.Path : ((FirstSource.Existing)source).Path;
        if (new FileInfo(path).Length > MaxBytes) throw new FirstFailure(FirstTrouble.File);
        return new() { Text = new UTF8Encoding(false, true).GetString(await File.ReadAllBytesAsync(path)).TrimStart('\uFEFF') };
    }

    /// <summary>What it is called: never the address, which may hold a key.</summary>
    public string Name => Source switch
    {
        FirstSource.Follow => Words.Text(TextTable.Message, "guide_follow"),
        FirstSource.Example => L.Get("UseSample"),
        FirstSource.Picked p => Path.GetFileName(p.Path),
        FirstSource.Existing => L.Get("ExistingConfiguration"),
        FirstSource.Given { Name: { Length: > 0 } name } => name,
        { Address: { } url } => Found?.Name ?? ImportPlan.Host(url),
        _ => Found?.NodesOnly == true ? Words.Node : L.Get("Configuration"),
    };

    /// <summary>What it holds: `Clash · 7 个节点 · 48 条规则`.</summary>
    public string Holds => Found is not { Preview: { Fragment: var f } preview } ? Source is FirstSource.Example ? L.Get("DirectOnly") : ""
        : Words.Join(Found.NodesOnly ? null : ConfigText.Format(preview.Format), f.Nodes.Count > 0 ? L.Count("Node", f.Nodes.Count) : null, f.Rules.Count > 0 ? L.Count("Rule", f.Rules.Count) : null, ProviderPlan.Expired(preview.Userinfo, Clock.Now));

    public IReadOnlyList<(string What, string Why)> Left => Found is { } found ? ImportPlan.Left(found.Preview.Report) : [];

    // Connecting

    public void Choose(bool systemProxy, bool tun)
    {
        Ways = (systemProxy, tun);
        Tell();
    }

    /// <summary>Whether an administrator is asked, and what for.</summary>
    public ServiceVerb? Asks => _store.Status.IsOpen ? null : _service.Phase switch { ServicePhase.Missing => ServiceVerb.Install, ServicePhase.Stopped => ServiceVerb.Start, _ => null };

    /// <summary>Runs the kernel, gives it the configuration and captures what was chosen, each when it is not done yet.</summary>
    public async Task Connect()
    {
        if (Busy || Source is not { } source) return;
        (Busy, Error, Why) = (true, null, null);
        Tell();
        if (await Run())
        {
            Running?.Invoke();
            try
            {
                if (!_placed) await Place(source);
                _began = _placed = true;
                Step = FirstStep.Use;
                Tell();
                await _store.LoadConfig();
                await _store.LoadState();
                _tested = false;
                await _store.SetCapture(Ways.SystemProxy, Ways.Tun);
            }
            catch (Exception e) when (e is RpcException or JsonException or IOException)
            {
                (Error, Why) = (L.Get("ThisConfigurationCannotBeUsedTryAgain"), ReasonText.Of(e));
            }
        }
        Busy = false;
        Settle();
        Tell();
    }

    /// <summary>Gets a kernel to answer. Whatever stands in the way, the step stays as it is and can be tried again.</summary>
    private async Task<bool> Run()
    {
        var asks = Asks;
        if (asks == ServiceVerb.Install) await _service.Install(ServiceStart.Empty);
        else if (asks == ServiceVerb.Start) await _service.Start();
        if (asks is not null && (_service.Refused || _service.Error is not null))
        {
            (Error, Why) = (asks == ServiceVerb.Install ? L.Get("NotInstalledYetTryAgain") : L.Get("NotStartedYetTryAgain"), _service.Refused ? L.Get("AdministratorApprovalWasNotGranted") : _service.Error);
            return false;
        }
        for (var until = DateTime.UtcNow + Wake; !_store.Status.IsOpen || _store.Config is null; await Task.Delay(100))
        {
            if (DateTime.UtcNow < until) continue;
            (Error, Why) = (L.Get("TheServiceDidNotRespondTryAgain"), (_store.Status as ConnectionStatus.Retrying)?.Reason);
            return false;
        }
        if (!_store.Standby || await _store.SetRunning(true)) return true;
        (Error, Why) = (L.Get("NotStartedYetTryAgain"), _store.ActionError);
        _store.SetError(null);
        return false;
    }

    /// <summary>What was read becomes a configuration of its own, in the place of one that an earlier choice here made. The kernel's own stays blank, and out of the list.</summary>
    private async Task Place(FirstSource source)
    {
        if (source.IsBlank && IsUntouched(await _store.Connection.Call(Methods.ConfigGet))) return;
        string? called = source.Address is not null ? Found?.Name : source switch { FirstSource.Picked p => Path.GetFileNameWithoutExtension(p.Path), FirstSource.Given g => g.Name, _ => null };
        await _store.Connection.Call(Methods.ProfileCreate, new NewProfile
        {
            Actor = KernelStore.Actor, Select = true, FirstUse = true, Name = ImportPlan.Name(called ?? "", new HashSet<string>()), Config = Found?.Text ?? ServiceModel.EmptyConfig,
        }, Patience);
    }

    // In use

    private bool Matches => _store.Capture is { Standby: false, PlatformControlled: false } c && c.Actual.SystemProxy == Ways.SystemProxy && c.Actual.Tun == Ways.Tun && _store.CaptureLook is { Matches: true };

    /// <summary>The kernel runs with the configuration and captures what was chosen.</summary>
    public bool Confirmed => Step == FirstStep.Use && !Busy && !_store.CaptureBusy && _store.State == RunState.Running && _store.Config is not null && Matches;

    /// <summary>The first groups with the node each uses now, as far as one is used at all.</summary>
    public IReadOnlyList<(string Group, string Node)> InUse => [.. _store.Groups.Take(3).Select(g => (g, _store.Selected(g))).Where(p => p.Item2 is not null).Select(p => (p.g, p.Item2!))];

    private IReadOnlyList<string> Tried => [.. InUse.Select(p => p.Node).Where(n => _store.Summary.Find(n)?.Role is not (Role.Block or Role.Direct)).Distinct()];
    public bool Testing => Tried.Any(_store.IsTesting);
    /// <summary>It is connected, and none of the nodes answers.</summary>
    public bool IsDead => Confirmed && !Testing && Tried is { Count: > 0 } tried && tried.All(n => _store.Latency(n) is { Error: not null });

    /// <summary>Asks for the other computer's code, once.</summary>
    public bool TakeFollowing()
    {
        if (!Confirmed || Source is not FirstSource.Follow || _asked) return false;
        return _asked = true;
    }

    public Task Test() => _store.Test([.. Tried]);

    private void Settle()
    {
        if (!Confirmed || _tested || Tried.Count == 0) return;
        _tested = true;
        _ = Test();
    }
}
