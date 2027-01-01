using System.Text.Json;
using Rivulet.Control;

namespace Rivulet;

/// <summary>Something wrong with a configuration.</summary>
/// <param name="Line">Where in the text, from one; null when the kernel does not say.</param>
/// <param name="Path">What it is about: `nodes 3 · server`.</param>
public sealed record ConfigIssue(int? Line, int? Column, string Path, string Message)
{
    /// <summary>For places that show no text beside it.</summary>
    public string Text => Path.Length > 0 ? L.F("WithDetail", Path, Message) : Message;

    /// <summary>For a text the user brought: `第 4 行 · nodes 1 · server：…`.</summary>
    public string Located => Line is > 0 ? $"{Words.Line(Line.Value)}{(Path.Length > 0 ? " · " : L.Get("Colon"))}{Text}" : Text;

    /// <summary>What a failed call says is wrong with the configuration it was given.</summary>
    public static IReadOnlyList<ConfigIssue> Of(RpcException error) =>
        error is not { Code: ErrorCode.InvalidConfig, Details: { ValueKind: JsonValueKind.Object } data } ? []
            : [.. DeviceShape.List(data, "diagnostics").Select(d => d.Deserialize<ConfigDiagnostic>(Wire.Options)!).Select(d => new ConfigIssue((int)d.Line, (int)d.Column, Place(d.Path), Said(d)))];

    /// <summary>Why a comment was refused: the phrase says all there is. Null for anything else.</summary>
    public static string? AboutComment(Exception error) => error is not RpcException { Details: { ValueKind: JsonValueKind.Object } data } ? null
        : DeviceShape.List(data, "diagnostics").Select(d => d.Deserialize<ConfigDiagnostic>(Wire.Options)!)
            .FirstOrDefault(d => d.Code is ReasonCode.RulesCommentedOut or ReasonCode.RulesCommentBetween or ReasonCode.RulesCommentShared or ReasonCode.FollowReadOnly or ReasonCode.OverlayRuleComment) is { } about ? Said(about) : null;

    /// <summary>The words for it without the line and the place, which stand beside them.</summary>
    private static string Said(ConfigDiagnostic d) => ReasonText.Of(d.Code, d.Params?.Where(p => p.Key is not ("line" or "column" or "path")).ToDictionary(p => p.Key, p => p.Value), d.Message);

    /// <summary>`/nodes/2/server` as `nodes 3 · server`: people count from one.</summary>
    private static string Place(string pointer) => string.Join(" · ", pointer.Split('/', StringSplitOptions.RemoveEmptyEntries).Aggregate(new List<string>(), (parts, part) =>
    {
        part = part.Replace("~1", "/").Replace("~0", "~");
        if (parts.Count > 0 && int.TryParse(part, out int i)) parts[^1] += $" {i + 1}"; else parts.Add(part);
        return parts;
    }));
}
