using System.Text.Json;
using System.Text.Json.Nodes;

namespace Rivulet.Tests;

/// <summary>The app's own settings file, also as another version or an accident left it.</summary>
public sealed class PreferencesTests : IDisposable
{
    private readonly string _folder = Directory.CreateTempSubdirectory("rivulet-preferences").FullName;

    private string Path => System.IO.Path.Combine(_folder, "app.json");

    public void Dispose() => Directory.Delete(_folder, recursive: true);

    private Preferences Load(string? text = null)
    {
        if (text is not null) File.WriteAllText(Path, text);
        return Preferences.Load(Path, 0x007aff);
    }

    /// <summary>The files that could not be read, the oldest first.</summary>
    private IEnumerable<string> Aside => Directory.GetFiles(_folder, "app.json.unreadable-*").Where(f => char.IsDigit(f[^1])).Order(StringComparer.Ordinal).Select(File.ReadAllText);

    private JsonObject Saved(Preferences preferences)
    {
        preferences.Save();
        return JsonNode.Parse(File.ReadAllText(Path))!.AsObject();
    }

    /// <summary>A setting left out of the list that reads and writes them would be forgotten with every start.</summary>
    [Fact]
    public void EverySettingIsKept()
    {
        var preferences = Load();
        var settings = typeof(Preferences).GetProperties().Where(p => p.CanWrite && p.Name != nameof(Preferences.Wash)).ToList();
        foreach (var p in settings)
            p.SetValue(preferences, p.GetValue(preferences) switch
            {
                "system" when p.Name == nameof(Preferences.Language) => "ru",
                bool on => !on, double n => n / 2, Preferences.Looks => Preferences.Looks.Dark, TrafficRange => TrafficRange.Day, PageKind => PageKind.Logs,
                Dictionary<NoticeTopic, bool> => new Dictionary<NoticeTopic, bool> { [NoticeTopic.Network] = false },
                Dictionary<string, ReminderTime> => new Dictionary<string, ReminderTime> { ["subscription_expiring:机场A"] = new(1, ulong.MaxValue) },
                null when p.PropertyType == typeof(int[]) => new[] { -8, 20, 1100, 720 }, null => p.Name + " 机场", var other => throw new NotSupportedException(other.GetType().Name),
            });
        preferences.Save();
        var again = Load();
        foreach (var p in settings) Assert.Equal(JsonSerializer.Serialize(p.GetValue(preferences)), JsonSerializer.Serialize(p.GetValue(again)));
        Assert.Equal(new WashChoice(0x007aff, 0.25), Load("""{"WashStrength": 0.25}""").Wash);
    }

    [Fact]
    public void AValueOfANewerVersionCountsAsNotSetAndStays()
    {
        const string text = """{"Language": "fr", "Look": "Sepia", "Page": "Map", "Range": 1, "Notices": {"Weather": false, "Update": false, "Network": "quiet"}, "SidebarWidth": 250, "ToldUpdate": "0.9.0"}""";
        var preferences = Load(text);
        Assert.Equal((Preferences.Looks.System, PageKind.Home, TrafficRange.Minute), (preferences.Look, preferences.Page, preferences.Range));
        Assert.Equal([KeyValuePair.Create(NoticeTopic.Update, false)], preferences.Notices);
        Assert.Equal((250, "0.9.0"), (preferences.SidebarWidth, preferences.ToldUpdate));

        var (was, now) = (JsonNode.Parse(text)!.AsObject(), Saved(preferences));
        foreach (var (name, value) in was) Assert.True(JsonNode.DeepEquals(value, now[name]), name);

        // What the user sets takes its place, and nothing else's.
        preferences.Look = Preferences.Looks.Dark;
        preferences.Allow(NoticeTopic.Network, true);
        now = Saved(preferences);
        Assert.Equal(("Dark", "Map"), ((string?)now["Look"], (string?)now["Page"]));
        Assert.True(JsonNode.DeepEquals(JsonNode.Parse("""{"Weather": false, "Update": false, "Network": true}"""), now["Notices"]));
        // Also when that is what it had counted as.
        preferences.Look = Preferences.Looks.System;
        Assert.Equal("System", (string?)Saved(preferences)["Look"]);
    }

    [Fact]
    public void AFieldOfAnotherTypeTakesNoOtherWithIt()
    {
        var preferences = Load("""
            {"Look": null, "WashColor": 7, "WashStrength": "strong", "KeepInTray": "yes", "Notices": [1], "Reminders": {"a": 5, "b": {"AtMs": 1}, "c": {"AtMs": 1, "ExpireMs": 2}},
             "JoiningTailscale": {}, "SidebarWidth": 1e999, "SidebarHidden": 1, "Window": [1, 2.5, 3, 4], "InsightWindow": "wide", "Page": "Logs", "Begun": true}
            """);
        Assert.Equal((Preferences.Looks.System, null, WashChoice.Usual, true, null, 204, false), (preferences.Look, preferences.WashColor, preferences.WashStrength, preferences.KeepInTray, preferences.JoiningTailscale, preferences.SidebarWidth, preferences.SidebarHidden));
        Assert.Empty(preferences.Notices);
        Assert.Equal(["c"], preferences.Reminders.Keys);
        Assert.Null(preferences.Window);
        Assert.Null(preferences.InsightWindow);
        Assert.Equal((PageKind.Logs, true), (preferences.Page, preferences.Begun));
        Assert.True(JsonNode.DeepEquals(JsonNode.Parse("[1]"), Saved(preferences)["Notices"]));
        preferences.Allow(NoticeTopic.Nodes, false);
        Assert.True(JsonNode.DeepEquals(JsonNode.Parse("""{"Nodes": false}"""), Saved(preferences)["Notices"]));
        Assert.Equal([Path], Directory.GetFiles(_folder));
    }

    [Fact]
    public void WhatThisVersionDoesNotHaveGoesBackAsItWas()
    {
        var preferences = Load("""{"Density": {"rows": [1, null, "密"]}, "Page": "Nodes", "Big": 123456789012345678901234567890, "Reminders": {"a": {"AtMs": 1, "ExpireMs": 2, "Sound": "bell"}, "b": {"AtMs": 3, "ExpireMs": 4}}}""");
        preferences.Page = PageKind.Rules;
        preferences.Reminders.Remove("b");
        var now = Saved(preferences);
        Assert.Equal("""{"rows":[1,null,"密"]}""", now["Density"]!.ToJsonString(new() { Encoder = System.Text.Encodings.Web.JavaScriptEncoder.UnsafeRelaxedJsonEscaping }));
        Assert.Equal("123456789012345678901234567890", now["Big"]!.ToJsonString());
        Assert.Equal("Rules", (string?)now["Page"]);
        Assert.True(JsonNode.DeepEquals(JsonNode.Parse("""{"a": {"AtMs": 1, "ExpireMs": 2, "Sound": "bell"}}"""), now["Reminders"]));
        // Read again by this version it is the same.
        Assert.True(JsonNode.DeepEquals(now, Saved(Load())));
    }

    [Theory]
    [InlineData("{\"Page\": \"Logs\", \"Win")]
    [InlineData("")]
    [InlineData("[]")]
    [InlineData("null")]
    public void ADamagedFileIsPutAside(string text)
    {
        var preferences = Load(text);
        Assert.Equal((PageKind.Home, true, true), (preferences.Page, preferences.KeepInTray, preferences.Kept));
        Assert.Equal([text], Aside);
        preferences.Page = PageKind.Rules;
        Assert.Equal("Rules", (string?)Saved(preferences)["Page"]);
        Assert.Equal(PageKind.Rules, Load().Page);
        // The two newest stay, and what only has such a name.
        string own = Path + ".unreadable-mine";
        File.WriteAllText(own, "own");
        Load("{");
        Assert.Equal([text, "{"], Aside);
        Load("{{");
        Assert.Equal(["{", "{{"], Aside);
        Assert.True(File.Exists(own));
    }

    /// <summary>Only Windows keeps a file from being moved while another program has it open.</summary>
    [Fact]
    public void ADamagedFileThatCannotBeMovedIsNotWrittenOver()
    {
        if (!OperatingSystem.IsWindows()) return;
        File.WriteAllText(Path, "{");
        Preferences preferences;
        using (File.Open(Path, FileMode.Open, FileAccess.Read, FileShare.Read))
        {
            preferences = Load();
            preferences.Save();
        }
        Assert.Equal("{", File.ReadAllText(Path));
        preferences.Save();
        Assert.Equal(["{"], Aside);
        Assert.Equal("Home", (string?)JsonNode.Parse(File.ReadAllText(Path))!["Page"]);
    }
}
