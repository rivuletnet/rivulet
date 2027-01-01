using System.Text.Json;
using System.Text.Json.Nodes;
using Rivulet.Control;

namespace Rivulet;

/// <summary>How long a change to the configuration holds.</summary>
public enum Life { Always, HalfHour, Hour, Day }

public static class Lives
{
    /// <summary>How long one holds, in milliseconds; null for one that goes into the file.</summary>
    public static ulong? Ms(this Life life) => life switch { Life.HalfHour => 30 * Traffic.MinuteMs, Life.Hour => 60 * Traffic.MinuteMs, Life.Day => 24 * 60 * Traffic.MinuteMs, _ => null };

    public static string Label(this Life life) => life.Ms() is { } ms ? Format.Interval(ms) : Words.Text(TextTable.Message, "reroute_always");
}

/// <summary>A change as patch operations: against what is in effect, and against the file.</summary>
/// <param name="File">Null when the file does not have what is changed.</param>
public sealed record ConfigPatch(JsonArray Effective, JsonArray? File)
{
    /// <summary>A change of the rules cuts the connections it sends another way: a browser would keep using them.</summary>
    public ConnectionPolicy? Policy => Effective.Any(op => (string?)op?["section"] == "rules") ? ConnectionPolicy.Disconnect : null;
}

/// <param name="Note">Localized description for prompts and errors.</param>
/// <param name="Make">The change to the configuration as it is then; null when what it changes is no longer as it was.</param>
public sealed record Edit(string Note, Func<ConfigView, ConfigPatch?> Make)
{
    /// <summary>Only names, positions and routing values travel with a temporary change.</summary>
    public string? OverlayNote { get; init; }

    /// <summary>The name something had and the one it gets.</summary>
    public (string Section, string From, string To)? Renamed { get; init; }
}

/// <summary>The last text this app wrote into the configuration in use, and the one it stands in for: a provider's too, when the change made it the user's own.</summary>
/// <param name="Generation">The configuration it became.</param>
/// <param name="Policy">What became of the connections it changed the way of, and becomes of them when it is taken back.</param>
public sealed record WrittenText(string Path, string Before, string After, (string Section, string From, string To)? Renamed, ulong Generation, ConnectionPolicy? Policy = null)
{
    /// <summary>The version before, where the change left nothing of the user's own in the rules: the kernel made the file follow its provider again.</summary>
    public ulong? Own { get; init; }

    /// <summary>What was done, and what became of the configuration with it.</summary>
    public string Tell(string done) => Own is null ? done : Words.Join(done, Words.Text(TextTable.Message, "followed_again"));
}

/// <summary>Puts changes into the configuration's file, or on top of it for a while.</summary>
public sealed class EditDesk(KernelStore store)
{
    private sealed class Refusal(string message) : Exception(message);

    public KernelStore Store => store;

    /// <summary>A provider supplies the configuration; writing to it means taking it over.</summary>
    public bool IsManaged => IsSupplied(store.Config);
    internal static bool IsSupplied(ConfigView? view) => DeviceShape.Get(view?.File.Config, "managed") is not null;

    /// <summary>What a change is made to. A provider's configuration becomes the user's own with it, so its file is what the provider gave.</summary>
    internal static ConfigView Base(ConfigView view) => IsSupplied(view) ? Provided.In(view) : view;

    /// <summary>Whether the file has a component, or can take a new one: only then can a change to it stay.</summary>
    public bool CanKeep(string section, string? name) =>
        store.Config is { File: { FromFile: true, Path: not null } } view && (name is null || ComponentChange.Find(Base(view).File.Config, section, name) is not null);

    /// <summary>Whether a change can go into the file.</summary>
    public bool CanKeep(Edit edit) => store.Config is { File: { FromFile: true, Path: not null } } view && edit.Make(Base(view))?.File is not null;

    private static ConfigPatch Made(Edit edit, ConfigView view) => edit.Make(Base(view)) ?? throw new Refusal(L.Get("ConfigurationChangedReopenBeforeEditing"));

    /// <summary>The question to the kernel what a change would do.</summary>
    private (PlanRequest.Patch Request, ulong Generation) Question(Edit edit, Life life)
    {
        var view = store.Config ?? throw new Refusal(L.Get("CoreIsNotRunning"));
        var patch = Made(edit, view);
        var file = life == Life.Always ? patch.File : null;
        return (new PlanRequest.Patch { PatchValue = (file ?? patch.Effective).ToJsonString(), Target = file is null ? PlanTarget.Overlay : IsManaged ? PlanTarget.Takeover : PlanTarget.Write }, view.Generation);
    }

    /// <summary>What becomes of the provider's rules and nodes once the configuration is the user's own, with the change in it.</summary>
    public Task<string> Consequence(Edit edit) => Consequence(Question(edit, Life.Always).Request.PatchValue);

    /// <param name="patch">Changes made with it.</param>
    public async Task<string> Consequence(string patch = "[]")
    {
        var plan = await store.Connection.Call(Methods.ConfigPlan, new PlanRequest.Patch { PatchValue = patch, Target = PlanTarget.Takeover });
        return plan.Takeover is { FixedNodes: > 0 and var nodes }
            ? Words.Text(TextTable.Message, "customize_nodes_fixed", new Dictionary<string, string> { ["count"] = $"{nodes}" }) : Words.Text(TextTable.Message, "customize_nodes_update");
    }

    /// <summary>Makes a provider's configuration the user's own, with nothing else changed. What stood in the way in words, or null when it is done.</summary>
    public async Task<string?> Customize()
    {
        try
        {
            var view = await store.Connection.Call(Methods.ConfigGet);
            if (!IsSupplied(view)) return null;
            await store.Connection.Call(Methods.ConfigTakeover, new Takeover { Actor = KernelStore.Actor, BaseGeneration = view.Generation });
            Wrote(view, await store.Connection.Call(Methods.ConfigGet), null);
            return null;
        }
        catch (Exception e) when (Expected(e))
        {
            return ReasonText.Of(e);
        }
        finally
        {
            await store.LoadConfig();
        }
    }

    public Task<Preview> Plan(Edit edit, Life life) => store.Connection.Call(Methods.ConfigPlan, Question(edit, life).Request);
    /// <summary>Which of the connections there were would go another way.</summary>
    public Task<RoutePreview> Route(Edit edit, Life life) => store.Connection.Call(Methods.RoutePreview, Question(edit, life).Request);

    /// <summary>Makes the change; what stood in the way in words, or null when it is done.</summary>
    /// <param name="path">The file it was meant for.</param>
    /// <param name="replaces">The temporary change to end in the same generation.</param>
    public async Task<string?> Apply(Edit edit, Life life, string? path, Overlay? replaces = null)
    {
        try
        {
            var view = await store.Connection.Call(Methods.ConfigGet);
            if (view.File.Path != path) throw new Refusal(L.Get("ConfigurationSwitchedReopenBeforeEditing"));
            if (life.Ms() is { } lasts)
            {
                var change = Made(edit, view);
                await store.Connection.Call(Methods.OverlayAdd, new NewOverlay { Actor = KernelStore.Actor, BaseGeneration = view.Generation, ReplacesOverlays = replaces is null ? null : [replaces.Id], ConnectionPolicy = change.Policy, ExpiresInMs = lasts, Note = edit.OverlayNote, Patch = change.Effective.ToJsonString() });
                return null;
            }
            var made = Made(edit, view);
            await Put(store, view, (made.File ?? throw new Refusal(L.Get("NotInTheConfigurationFile"))).ToJsonString(), made.Policy, replaces);
            // Asked for here: the store reads it too, at the kernel's word, and may not have it yet.
            Wrote(view, await store.Connection.Call(Methods.ConfigGet), edit.Renamed, made.Policy);
            return null;
        }
        catch (Exception e) when (e is RpcException or JsonException or IOException or Refusal)
        {
            return ReasonText.Of(e);
        }
        finally
        {
            await store.LoadConfig();
            await store.LoadState();
        }
    }

    /// <summary>Changes the file. A provider's configuration becomes the user's own in the same step: refused, it stays the provider's.</summary>
    /// <param name="patch">Made to <see cref="Base"/>.</param>
    internal static async Task Put(KernelStore store, ConfigView view, string patch, ConnectionPolicy? policy = null, Overlay? replaces = null)
    {
        ulong[]? ended = replaces is null ? null : [replaces.Id];
        if (IsSupplied(view)) await store.Connection.Call(Methods.ConfigTakeover, new Takeover { Actor = KernelStore.Actor, BaseGeneration = view.Generation, ConnectionPolicy = policy, Patch = patch, ReplacesOverlays = ended });
        else await store.Connection.Call(Methods.ConfigWrite, new WritePatch { Actor = KernelStore.Actor, BaseGeneration = view.Generation, BasePath = view.File.Path, ConnectionPolicy = policy, Patch = patch, ReplacesOverlays = ended });
    }

    /// <summary>Keeps what the file held, for <see cref="TakeBack"/>.</summary>
    internal void Wrote(ConfigView was, ConfigView now, (string, string, string)? renamed, ConnectionPolicy? policy = null) =>
        store.Written = was.File.Text is { } before && now.File is { Text: { } after, Path: { } file } && file == was.File.Path
            ? new(file, before, after, renamed, now.Generation, policy) { Own = !IsSupplied(was) && IsSupplied(now) ? was.Generation : null } : null;

    /// <summary>Whether the file is still as this app's last change left it, so that the change can be taken back whole.</summary>
    public static bool CanTakeBack(KernelStore store, ConfigView? view) => store.Written is { } w && view is { File: { FromFile: true } file } && file.Path == w.Path && file.Text == w.After;

    /// <summary>Takes one change in particular back; what stood in the way in words, or null when it is done.</summary>
    internal async Task<string?> TakeBack(WrittenText of)
    {
        if (!ReferenceEquals(store.Written, of)) return L.Get("ThereWereSubsequentChanges");
        try
        {
            await TakeBack();
            return null;
        }
        catch (Refusal)
        {
            return L.Get("ThereWereSubsequentChanges");
        }
        catch (Exception e) when (Expected(e))
        {
            return ReasonText.Of(e);
        }
    }

    /// <summary>
    /// Puts the file back to the text it had before this app's last change. A new name is taken
    /// back as one, so that what the kernel keeps by name returns with it.
    /// </summary>
    public async Task TakeBack()
    {
        var view = await store.Connection.Call(Methods.ConfigGet);
        if (store.Written is not { } w || !CanTakeBack(store, view)) throw new Refusal(L.Get("CannotUndoAfterAConfigurationUpdate"));
        // The kernel writes no text of the user's own over a provider's configuration, but goes back to the version.
        if (w.Own is { } own) await store.Connection.Call(Methods.ConfigRollback, new Rollback { Actor = KernelStore.Actor, BaseGeneration = view.Generation, ConnectionPolicy = w.Policy, Generation = own });
        else if (w.Renamed is var (section, from, to))
        {
            await store.Connection.Call(Methods.ConfigWrite, new WritePatch { Actor = KernelStore.Actor, BaseGeneration = view.Generation, BasePath = w.Path, Patch = new JsonArray(ComponentChange.Rename(section, to, from)).ToJsonString() });
            view = await store.Connection.Call(Methods.ConfigGet);
            // The rest can still be taken back if that fails.
            store.Written = w = w with { After = view.File.Text ?? "", Renamed = null };
        }
        if (w.Own is null && w.After != w.Before)
            await store.Connection.Call(Methods.ConfigWrite, new WritePatch { Actor = KernelStore.Actor, BaseGeneration = view.Generation, BasePath = w.Path, BaseSha256 = ConfigText.Digest(w.After), Config = w.Before, ConnectionPolicy = w.Policy });
        store.Written = null;
        await store.LoadConfig();
        await store.LoadState();
    }

    /// <summary>Makes a change that needs no form; what goes wrong is shown as any failed action.</summary>
    public async Task<bool> Run(Edit edit, Life life = Life.Always, Overlay? replaces = null)
    {
        store.SetError(null);
        if (await Apply(edit, life, store.Config?.File.Path, replaces) is not { } wrong) return true;
        store.SetError(L.F("ActionFailure", edit.Note, wrong));
        return false;
    }

    /// <summary>The words for a preview that failed; null when it only was too large to send, which the change itself is not.</summary>
    internal static string? Failure(Exception e) => e is RpcException { Code: ErrorCode.MessageTooLarge } ? null : ReasonText.Of(e);
    internal static bool Expected(Exception e) => e is RpcException or JsonException or IOException or Refusal;
}

/// <summary>A change being made in a form: what stands in its way, what it would do, and saving it.</summary>
/// <param name="edit">The change as the form stands; null when nothing is changed.</param>
/// <param name="problem">What the form still lacks.</param>
/// <param name="routes">Asks how connections would be routed, instead of what would be rebuilt.</param>
public sealed class EditSession(EditDesk desk, Func<Edit?> edit, Func<string?> problem, bool routes = false, TimeSpan? pause = null)
{
    private readonly string? _path = desk.Store.Config?.File.Path;
    private int _asked;
    private Life _life;

    public event Action? Changed;

    public EditDesk Desk => desk;
    public bool Busy { get; private set; }
    /// <summary>What the kernel, or saving, said against it.</summary>
    public string? Error { get; private set; }
    public Preview? Plan { get; private set; }
    public RoutePreview? Route { get; private set; }
    /// <summary>What saving means for a provider's configuration, waiting for the user's word.</summary>
    public string? Question { get; private set; }

    public bool Touched => edit() is not null;
    public string? Problem => problem();
    public bool Ready => !Busy && Problem is null && Touched;

    public Life Life
    {
        get => _life;
        set
        {
            _life = value;
            Touch();
        }
    }

    /// <summary>What it would do, in words.</summary>
    public string? Effect => Plan is not { } p ? null : Words.Join(
        p.AffectedFlows > 0 ? L.F("AffectedConnections", p.AffectedFlows) : null, p.Invalidated.Count > 0 ? L.F("ChangesThatWillExpire", p.Invalidated.Count, Words.Word("state_store.overlays")) : null) is { Length: > 0 } text ? text : null;

    /// <summary>The form changed: asks the kernel about it once typing pauses.</summary>
    public async void Touch() => await Ask();

    public async Task Ask()
    {
        int asked = ++_asked;
        (Error, Plan, Route, Question) = (null, null, null, null);
        Changed?.Invoke();
        if (!Ready) return;
        await Task.Delay(pause ?? TimeSpan.FromMilliseconds(350));
        if (asked != _asked || edit() is not { } change) return;
        try
        {
            if (routes && desk.Store.Runs)
            {
                var route = await desk.Route(change, Life);
                if (asked == _asked) Route = route;
            }
            else
            {
                var plan = await desk.Plan(change, Life);
                if (asked == _asked) Plan = plan;
            }
        }
        catch (Exception e) when (EditDesk.Expected(e))
        {
            if (asked == _asked) Error = EditDesk.Failure(e);
        }
        if (asked == _asked) Changed?.Invoke();
    }

    /// <summary>Saves. On a provider's configuration it asks first (<see cref="Question"/>), and <see cref="Agree"/> goes on.</summary>
    public async Task<bool> Save()
    {
        if (!Ready || edit() is not { } change) return false;
        if (Life != Life.Always || !desk.IsManaged) return await Write();
        _asked++;
        (Busy, Error) = (true, null);
        Changed?.Invoke();
        try
        {
            Question = await desk.Consequence(change);
        }
        catch (Exception e) when (EditDesk.Expected(e))
        {
            Error = ReasonText.Of(e);
        }
        Busy = false;
        Changed?.Invoke();
        return false;
    }

    /// <summary>The configuration becomes the user's own, with the change in it.</summary>
    public Task<bool> Agree()
    {
        if (Question is null) return Task.FromResult(false);
        Question = null;
        return Write();
    }

    /// <summary>Everything stays as it is; the form keeps what was typed.</summary>
    public void Decline()
    {
        Question = null;
        Changed?.Invoke();
    }

    private async Task<bool> Write()
    {
        if (edit() is not { } change) return false;
        _asked++;
        (Busy, Error) = (true, null);
        Changed?.Invoke();
        Error = await desk.Apply(change, Life, _path);
        Busy = false;
        Changed?.Invoke();
        return Error is null;
    }
}
