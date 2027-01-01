using Rivulet.Control;

namespace Rivulet;

public enum UpdateStage
{
    /// <summary>Nobody has checked yet.</summary>
    Unknown,
    Checking, Current,
    /// <summary>There is one, which is not here yet.</summary>
    Found,
    Downloading,
    /// <summary>Downloaded and verified.</summary>
    Ready,
    /// <summary>The check failed.</summary>
    Unchecked,
    /// <summary>The download failed.</summary>
    Incomplete,
    /// <summary>It was here, and did not take the place of this one.</summary>
    Failed,
}

/// <summary>What the app shows of a newer version of itself: the kernel's `update.status`, seen from the app that runs.</summary>
/// <param name="Percent">How much of it is here.</param>
/// <param name="Why">What the kernel says went wrong.</param>
/// <param name="NeedsConsent">The license is another one: the user agrees to it in the installer, and the service does not go on without that.</param>
public sealed record UpdateLook(UpdateStage Stage, AppRelease? Release = null, int Percent = 0, string? Why = null, bool NeedsConsent = false)
{
    private const string LicenseChanged = "update.license_changed";

    /// <summary>Null for a kernel or a build without a source of updates, where nothing of all this shows.</summary>
    /// <param name="app">The version that runs: right after an update the kernel may still tell of it.</param>
    public static UpdateLook? Of(AppUpdate? update, string app)
    {
        if (update is null) return null;
        var release = update.Release is { } r && IsNewer(r.Version, app) ? r : null;
        bool whole = release is not null && update.Downloaded >= release.Size;
        return update.Phase switch
        {
            UpdatePhase.NoSource or UpdatePhase.Unsupported or UpdatePhase.Unknown => null,
            UpdatePhase.Unchecked => new(UpdateStage.Unknown),
            UpdatePhase.Checking => new(UpdateStage.Checking),
            UpdatePhase.Current or UpdatePhase.Unpublished => new(UpdateStage.Current),
            UpdatePhase.Failed when release is null => new(UpdateStage.Unchecked, Why: update.Error),
            UpdatePhase.Failed => new(whole && update.Error?.Contains(UpdateReason.Spoiled, StringComparison.Ordinal) != true ? UpdateStage.Failed : UpdateStage.Incomplete, release, Why: update.Error),
            _ when release is null => new(UpdateStage.Current),
            UpdatePhase.Downloading => new(UpdateStage.Downloading, release, release.Size == 0 ? 0 : (int)(Math.Min(update.Downloaded, release.Size) * 100 / release.Size)),
            UpdatePhase.Ready => new(UpdateStage.Ready, release, NeedsConsent: update.ReasonCode == LicenseChanged),
            _ => new(UpdateStage.Found, release),
        };
    }

    private static bool IsNewer(string version, string app) => System.Version.TryParse(version, out var its) && System.Version.TryParse(app, out var own) && its > own;

    /// <summary>Nothing to say before the first check.</summary>
    public string? Text => Stage switch
    {
        UpdateStage.Unknown => null,
        UpdateStage.Checking => L.Get("Checking"),
        UpdateStage.Current => Words.Text(TextTable.Message, "update.current"),
        UpdateStage.Found => New(Release!.Version),
        UpdateStage.Downloading => Words.Text(TextTable.Message, "update.downloading", new Dictionary<string, string> { ["percent"] = $"{Percent}%" }),
        UpdateStage.Ready => Words.Text(TextTable.Message, "update.ready"),
        UpdateStage.Unchecked => L.Get("CheckFailed"),
        UpdateStage.Incomplete => Words.Text(TextTable.Message, "update.incomplete"),
        _ => L.Get("UpdateFailure"),
    };

    /// <summary>`Rivulet 0.7.0 现已可用`</summary>
    public static string New(string version) => Words.Text(TextTable.Message, "update.new", new Dictionary<string, string> { ["version"] = version });
}

/// <summary>Why a version did not take the place of this one. The kernel and the program that replaces it say so in their own words.</summary>
public static class UpdateReason
{
    /// <summary>What came is not what was signed.</summary>
    internal const string Spoiled = "SHA-256 mismatch";
    private const string Restored = "previous version restored";

    public static string Of(string? why)
    {
        bool Says(params string[] parts) => why is not null && parts.Any(p => why.Contains(p, StringComparison.OrdinalIgnoreCase));
        if (Says("rollback failed")) return L.Get("CannotRestoreThePreviousVersionRunThe");
        if (Says(Restored)) return Says("did not become ready") ? L.Get("NewVersionFailedToStartPreviousVersion") : L.Get("PreviousVersionRestored");
        if (Says("not enough space", "not enough disk space")) return L.Get("NotEnoughDiskSpace");
        if (Says("Setup failed")) return L.Get("SetupDidNotFinish");
        if (Says("mismatch", "unexpected installed kernel version", "not private", "invalid update file", "unsafe installer", "changed")) return L.Get("InstallerVerificationFailed");
        return L.Get("UpdateIncomplete");
    }
}

public enum NoteKind { Heading, Item, Text }

/// <summary>What changed in a release: its notes as plain lines. Only headings and list items are told apart; links and markup stay the text they are.</summary>
public sealed record NoteLine(NoteKind Kind, string Text)
{
    public static IReadOnlyList<NoteLine> Of(string summary) => [.. summary.Split('\n', '\r').Select(l => l.Trim()).Where(l => l.Length > 0).Select(line =>
    {
        int marks = line.TakeWhile(c => c == '#').Count();
        if (marks > 0 && After(line, marks) is { } heading) return new NoteLine(NoteKind.Heading, heading);
        return "-*•".Contains(line[0]) && After(line, 1) is { } item ? new(NoteKind.Item, item) : new NoteLine(NoteKind.Text, line);
    })];

    private static string? After(string line, int marks) => line.Length > marks && line[marks] == ' ' ? line[marks..].Trim() : null;
}
