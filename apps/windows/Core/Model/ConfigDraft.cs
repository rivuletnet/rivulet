using System.Text.Json;
using Rivulet.Control;

namespace Rivulet;

/// <summary>A configuration's text being edited: what is wrong with it, what it would change, and saving it over the text it began from, comments and all.</summary>
public sealed class ConfigDraft(KernelStore store, TimeSpan? pause = null)
{
    /// <param name="Profile">Null for the configuration in use.</param>
    private sealed record Origin(string? Profile, string? Path, string Text);

    private Origin? _from;
    private int _asked;
    private string _start = "";

    public event Action? Changed;

    /// <summary>The text as it stands, its lines ended by `\n` whatever the file uses.</summary>
    public string Text { get; private set; } = "";
    /// <summary>Changes when the text is another one, not typed.</summary>
    public int Version { get; private set; }
    public bool Dirty => Text != _start;
    public bool Checking { get; private set; }
    public bool Saving { get; private set; }
    public IReadOnlyList<ConfigIssue> Issues { get; private set; } = [];
    public Preview? Plan { get; private set; }
    public string? Error { get; private set; }
    /// <summary>The configuration became another one under the changes.</summary>
    public bool Overtaken { get; private set; }
    public bool ReadOnly { get; private set; } = true;
    public bool Ready => Dirty && !ReadOnly && !Checking && !Saving && !Overtaken && Issues.Count == 0;

    /// <summary>The name of the configuration it belongs to, when that is not the one in use.</summary>
    public string? Profile => _from?.Profile;

    private static string Lines(string text) => text.ReplaceLineEndings("\n");

    /// <summary>Shows a configuration's text as it is now. Changes not saved yet stay, whatever became of the configuration.</summary>
    public void Follow(string? profile, string? path, string? text, bool readOnly)
    {
        if (Saving) return;
        var next = text is null ? null : new Origin(profile, path, text);
        if (next == _from && readOnly == ReadOnly)
        {
            if (!Overtaken) return;
            Overtaken = false;
            Changed?.Invoke();
            return;
        }
        if (Dirty)
        {
            Overtaken = next != _from || readOnly;
            Changed?.Invoke();
            return;
        }
        Load(next, readOnly);
    }

    private void Load(Origin? from, bool readOnly)
    {
        _asked++;
        bool same = from is not null && Lines(from.Text) == Text;
        (_from, ReadOnly, Overtaken, Checking, Issues, Plan, Error) = (from, readOnly || from is null, false, false, [], null, null);
        Text = _start = Lines(from?.Text ?? "");
        if (!same) Version++;
        Changed?.Invoke();
    }

    /// <summary>Gives the changes up.</summary>
    public void Discard()
    {
        Text = _start;
        Version++;
        Load(_from, ReadOnly);
    }

    public void Edit(string text)
    {
        if (text == Text) return;
        Text = text;
        _ = Check();
    }

    /// <summary>Asks the kernel, once typing pauses, whether the text is a configuration and what it would change.</summary>
    public async Task Check()
    {
        int asked = ++_asked;
        (Error, Checking) = (null, Dirty);
        if (!Dirty) (Issues, Plan) = ([], null);
        Changed?.Invoke();
        if (!Dirty) return;
        await Task.Delay(pause ?? TimeSpan.FromMilliseconds(500));
        if (asked != _asked) return;
        Preview? plan = null;
        IReadOnlyList<ConfigIssue> issues = [];
        string? error = null;
        try
        {
            plan = await store.Connection.Call(Methods.ConfigPlan, Profile is null ? new PlanRequest.Config { ConfigValue = Text, Target = PlanTarget.Write } : new PlanRequest.Config { ConfigValue = Text, BaseDir = Folder });
        }
        catch (RpcException e) when (e.Code == ErrorCode.InvalidConfig)
        {
            issues = ConfigIssue.Of(e) is { Count: > 0 } found ? found : [new(null, null, "", e.Message)];
        }
        catch (Exception e) when (EditDesk.Expected(e))
        {
            error = EditDesk.Failure(e);
        }
        if (asked != _asked) return;
        // What another configuration would change now says nothing: it is not in use.
        (Plan, Issues, Error, Checking) = (Profile is null ? plan : null, issues, error, false);
        Changed?.Invoke();
    }

    /// <summary>Another configuration of the folder would read its rule sets where the one in use does. Writing the one in use keeps that by itself.</summary>
    private string? Folder => store.Info?.Profile?.BaseDir;

    /// <summary>Saves over the very text the changes began from; the kernel refuses when the file is another by now.</summary>
    public async Task<bool> Save()
    {
        if (!Ready || _from is not { } origin) return false;
        string text = origin.Text.Contains("\r\n") ? Text.Replace("\n", "\r\n") : Text;
        (Saving, Error) = (true, null);
        Changed?.Invoke();
        try
        {
            string digest = ConfigText.Digest(origin.Text);
            if (origin.Profile is { } name) await store.Connection.Call(Methods.ProfileWrite, new WriteProfile { Name = name, Config = text, BaseSha256 = digest });
            else
            {
                var view = await store.Connection.Call(Methods.ConfigGet);
                var applied = await store.Connection.Call(Methods.ConfigWrite, new WritePatch { Actor = KernelStore.Actor, BaseGeneration = view.Generation, BasePath = origin.Path, BaseSha256 = digest, Config = text });
                store.Written = origin.Path is { } path ? new(path, origin.Text, text, null, applied.Generation) : null;
            }
            Saving = false;
            Load(origin with { Text = text }, false);
            return true;
        }
        catch (Exception e) when (EditDesk.Expected(e))
        {
            Saving = false;
            if (e is RpcException rpc && ConfigIssue.Of(rpc) is { Count: > 0 } found) Issues = found; else Error = ReasonText.Of(e);
            Overtaken = e is RpcException { Code: ErrorCode.FileChanged };
            Changed?.Invoke();
            return false;
        }
    }
}
