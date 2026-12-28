using System.Text.Json;
using System.Text.Json.Serialization.Metadata;
using Rivulet.Control;

namespace Rivulet.Tests;

public class WireTests
{
    [Fact]
    public void EnumsReadAndWriteTheKernelsWords()
    {
        Assert.Equal("quarter_hour", TrafficResolution.QuarterHour.Name());
        Assert.Equal(TrafficResolution.QuarterHour, JsonSerializer.Deserialize<TrafficResolution>("\"quarter_hour\"", Wire.Options));
        Assert.Equal(TrafficResolution.Unknown, JsonSerializer.Deserialize<TrafficResolution>("\"century\"", Wire.Options));
    }

    [Fact]
    public void UnionsPickTheirCase()
    {
        var notice = JsonSerializer.Deserialize<Notice>("""{"generation": 3, "kind": "selector_changed", "data": {"group": "proxy", "member": "a"}}""", Wire.Options);
        var changed = Assert.IsType<Notice.SelectorChanged>(notice);
        Assert.Equal(("proxy", "a", 3UL), (changed.Data.Group, changed.Data.Member, changed.Generation));
        // Written again it is the same message.
        Assert.Equal(changed.Data, Assert.IsType<Notice.SelectorChanged>(JsonSerializer.Deserialize<Notice>(JsonSerializer.Serialize<Notice>(changed, Wire.Options), Wire.Options)).Data);
    }

    [Fact]
    public void AUnionsOwnTagTellsItsCaseWhereverItStands()
    {
        var notice = JsonSerializer.Deserialize<Notice>("""{"data": {"kind": "log", "group": "proxy", "member": "a"}, "generation": 3, "kind": "selector_changed"}""", Wire.Options);
        Assert.Equal("a", Assert.IsType<Notice.SelectorChanged>(notice).Data.Member);
        Assert.Throws<JsonException>(() => JsonSerializer.Deserialize<Notice>("""{"generation": 3, "data": {"kind": "log"}}""", Wire.Options));
        Assert.Throws<JsonException>(() => JsonSerializer.Deserialize<Notice>("[]", Wire.Options));
    }

    [Fact]
    public void ACaseFromANewerKernelIsKept()
    {
        var notice = JsonSerializer.Deserialize<Notice>("""{"generation": 3, "kind": "from_the_future", "data": 1}""", Wire.Options);
        Assert.Equal("from_the_future", Assert.IsType<Notice.Unknown>(notice).Json.GetProperty("kind").GetString());
    }

    [Fact]
    public void OptionalFieldsAreLeftOutAndNewOnesIgnored()
    {
        Assert.Equal("""{"tun":true}""", JsonSerializer.Serialize(new CaptureUpdate { Tun = true }, Wire.Options));
        Assert.True(JsonSerializer.Deserialize<CaptureUpdate>("""{"tun": true, "new_field": 1}""", Wire.Options)!.Tun);
    }

    [Fact]
    public void AMissingRequiredFieldFails() =>
        Assert.Throws<JsonException>(() => JsonSerializer.Deserialize<Selection>("""{"group": "proxy"}""", Wire.Options));

    /// <summary>Of one that is not on the lists the app finds out while it runs, and keeps several megabytes for it.</summary>
    [Fact]
    public void WhatGoesOverTheWireIsListed()
    {
        var lists = JsonTypeInfoResolver.Combine(WireContext.Default, LocalContext.Default);
        var types = typeof(Methods).GetFields().SelectMany(f => f.FieldType.GetGenericArguments())
            .Concat(typeof(Notice).GetNestedTypes()).Append(typeof(Update)).Append(typeof(ReasonCode?)).Distinct();
        Assert.DoesNotContain(types, t => lists.GetTypeInfo(t, Wire.Options) is null);
    }
}
