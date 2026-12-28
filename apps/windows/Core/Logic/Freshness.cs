using Rivulet.Control;

namespace Rivulet;

/// <summary>
/// When something was last as its provider has it, the one time every page says. A check that brought
/// nothing new counts: whoever asked for it sees that it was done.
/// </summary>
public static class Freshness
{
    public static bool UsingCache(ReasonCode? code, ulong? updated) =>
        updated is not null && code is ReasonCode.DownloadRefused or ReasonCode.DownloadNotFound;

    public static string? CachedDownload(ReasonCode? code, ulong? updated, ulong now) =>
        UsingCache(code, updated) && updated is { } ms
            ? Words.Text(TextTable.Message, "download.cached", new Dictionary<string, string> { ["time"] = Format.Ago(ms, now) })
            : null;

    extension(SubscriptionStatus s)
    {
        public bool UsingCachedContent => UsingCache(s.Code, s.UpdatedMs);
        public bool Failed => !s.UsingCachedContent && (s.Category is not null || s.Code is not null || !string.IsNullOrEmpty(s.Error));
        public ulong? CurrentMs => s.Failed || s.UsingCachedContent ? s.UpdatedMs : s.CheckedMs ?? s.UpdatedMs;
    }

    extension(ManagedStatus m)
    {
        public ulong? CurrentMs => m.Failure is null ? m.CheckedAtMs ?? m.UpdatedAtMs : m.UpdatedAtMs;
    }

    extension(ProfileInfo p)
    {
        /// <summary>For one of the user's own, when its file was changed.</summary>
        public ulong? CurrentMs => (p.Source is null ? null : p.CheckedAtMs ?? p.UpdatedAtMs) ?? p.ModifiedAtMs;
    }
}
