using System.Text.Json;
using System.Text.Json.Nodes;
using Rivulet.Control;

namespace Rivulet;

/// <summary>A configuration as a text that means nothing without its passphrase.</summary>
public sealed record SealedShare
{
    [System.Text.Json.Serialization.JsonPropertyName("passphrase")] public required string Passphrase { get; init; }
    [System.Text.Json.Serialization.JsonPropertyName("text")] public required string Text { get; init; }
}

public sealed record OpenedShare
{
    /// <summary>What it is called where it comes from; can be empty.</summary>
    [System.Text.Json.Serialization.JsonPropertyName("name")] public string Name { get; init; } = "";
    [System.Text.Json.Serialization.JsonPropertyName("text")] public required string Text { get; init; }
}

/// <summary>What is said of a shared configuration, or a program, that does not do what it should.</summary>
public sealed class ShareFailure(string words) : Exception(words)
{
    private static readonly string Program = L.Get("SomeRivuletFilesAreMissingReinstallRivulet");

    /// <summary>The program that does it is not there or does not run.</summary>
    public static ShareFailure NoProgram => new(Program);

    /// <summary>What `rivulet share open --json` printed when it failed.</summary>
    public static ShareFailure Unopened(string printed)
    {
        try
        {
            using var said = JsonDocument.Parse(printed);
            if (said.RootElement.TryGetProperty("error", out var error) &&
                error.TryGetProperty("data", out var data) && data.TryGetProperty("unopened", out var why)) return new(why.GetString() switch
            {
                "passphrase" => L.Get("IncorrectPassphrase"),
                "newer" => L.Get("UpdateRivuletToOpenThis"),
                _ => L.Get("IncompleteContentAskTheSenderToResend"),
            });
        }
        catch (JsonException)
        {
            // Not what this version says.
        }
        return NoProgram;
    }
}

/// <summary>How a sealed configuration travels in other apps.</summary>
public static class ShareText
{
    /// <summary>What it begins with, wherever in a message it is.</summary>
    public const string Mark = "rivulet-share:";
    public const string Extension = ".rivulet";
    /// <summary>The longest message; more goes as a file.</summary>
    private const int Longest = 3000;

    public static bool Is(string text) => text.Contains(Mark, StringComparison.Ordinal);

    /// <summary>The message for another app; null when it is too long for one.</summary>
    public static string? Message(string sealedText)
    {
        string message = L.F("OpenWithRivuletCopyTheEntireText", sealedText);
        return message.Length <= Longest ? message : null;
    }
}

public sealed record NearbyDevice(string Id, string Name, LinkPlatform Platform);

/// <summary>Why no device is found, or none finds this one.</summary>
public enum NearbyTrouble { Denied, Failed }

/// <summary>What `rivulet share nearby` says, a line of JSON each.</summary>
public abstract record NearbyEvent
{
    /// <summary>All that are there now.</summary>
    public sealed record Devices(IReadOnlyList<NearbyDevice> All) : NearbyEvent;
    /// <summary>Null when it works again.</summary>
    public sealed record Trouble(NearbyTrouble? What) : NearbyEvent;
    /// <summary>The other device asks its user, and shows the same digits.</summary>
    public sealed record Waiting(string Digits) : NearbyEvent;
    public sealed record Declined : NearbyEvent;
    public sealed record Sent : NearbyEvent;
    public sealed record Failed(string Why) : NearbyEvent;
    /// <summary>Another device wants to give a configuration.</summary>
    public sealed record Offered(string Offer, string Device, LinkPlatform Platform, string Name, string Digits) : NearbyEvent;
    /// <summary>It took that back, or it was accepted and did not arrive.</summary>
    public sealed record Withdrawn(string Offer) : NearbyEvent;
    public sealed record Received(string Offer, string Name, string Text) : NearbyEvent;
    /// <summary>The program is gone, and nobody asked it to go.</summary>
    public sealed record Ended : NearbyEvent;

    /// <returns>Null for what this version does not know.</returns>
    public static NearbyEvent? Of(string line)
    {
        try
        {
            using var said = JsonDocument.Parse(line);
            var e = said.RootElement;
            string Text(string key) => DeviceShape.Text(e, key) ?? "";
            return Text("event") switch
            {
                "devices" => new Devices([.. DeviceShape.List(e, "devices").Select(d => new NearbyDevice(DeviceShape.Text(d, "id") ?? "", DeviceShape.Text(d, "name") ?? "", Runs(d)))]),
                "trouble" => new Trouble(Text("trouble") switch { "" => null, "denied" => NearbyTrouble.Denied, _ => NearbyTrouble.Failed }),
                "waiting" => new Waiting(Text("digits")),
                "declined" => new Declined(),
                "sent" => new Sent(),
                "failed" => new Failed(Text("why") switch { "unreachable" => Words.Reason("latency.connect"), "busy" => L.Get("RecipientIsViewingAnotherShare"), "version" => L.Get("VersionsDifferUpdateAndTryAgain"), _ => Lost }),
                "offered" => new Offered(Text("offer"), Text("device"), Runs(e), Text("name"), Text("digits")),
                "withdrawn" => new Withdrawn(Text("offer")),
                "received" => new Received(Text("offer"), Text("name"), Text("text")),
                _ => null,
            };
        }
        catch (JsonException)
        {
            return null;
        }
    }

    public static readonly string Lost = L.Get("Disconnected");

    private static LinkPlatform Runs(JsonElement of) => WireEnum<LinkPlatform>.Parse(DeviceShape.Text(of, "platform") ?? "");
}

/// <summary>What `rivulet share nearby` can be told, a line of JSON each.</summary>
public static class NearbyCommand
{
    private static string Do(string what, params (string Key, JsonNode Value)[] with)
    {
        var o = new JsonObject { ["do"] = what };
        foreach (var (key, value) in with) o[key] = value;
        return o.ToJsonString();
    }

    public static string Show(bool on) => Do(on ? "show" : "hide");
    public static string Look(bool on) => Do(on ? "look" : "rest");
    public static string Send(string to, string name, string text) => Do("send", ("to", to), ("name", name), ("text", text));
    public static string Cancel => Do("cancel");
    public static string Answer(string offer, bool accept) => Do("answer", ("offer", offer), ("accept", accept));
}

/// <summary>Giving configurations to somebody and taking theirs, by the app's own program or the sample.</summary>
public interface IShare
{
    /// <summary>Encrypts a configuration under a passphrase made for it.</summary>
    /// <exception cref="ShareFailure"/>
    Task<SealedShare> Seal(string name, string text);
    /// <param name="text">The sealed configuration, with whatever message is around it.</param>
    /// <exception cref="ShareFailure"/>
    Task<OpenedShare> Open(string text, string passphrase);
    /// <summary>Joins the devices nearby, until the result is disposed.</summary>
    /// <param name="hear">Called where this was, until then.</param>
    /// <exception cref="ShareFailure"/>
    INearby Join(Action<NearbyEvent> hear);
}

public interface INearby : IDisposable
{
    void Say(string command);
}
