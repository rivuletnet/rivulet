using System.Collections.Frozen;
using System.Reflection;
using System.Text.Json;
using System.Text.Json.Nodes;
using System.Text.Json.Serialization;
using System.Text.Json.Serialization.Metadata;

namespace Rivulet.Control;

/// <summary>JSON as the kernel reads and writes it.</summary>
public static class Wire
{
    public static readonly JsonSerializerOptions Options = new()
    {
        // The declared nullability is the schema's.
        RespectNullableAnnotations = true,
        Encoder = System.Text.Encodings.Web.JavaScriptEncoder.UnsafeRelaxedJsonEscaping,
        // What is on neither list is looked at while the app runs, which costs memory for good.
        TypeInfoResolver = JsonTypeInfoResolver.Combine(WireContext.Default, LocalContext.Default, new DefaultJsonTypeInfoResolver()),
    };

    public static T Read<T>(JsonElement json) => json.Deserialize<T>(Options)!;
    public static JsonElement Write<T>(T value) => JsonSerializer.SerializeToElement(value, Options);

    /// <summary>The kernel's word for an enum value (`node_down`), the key of the text table.</summary>
    public static string Name<T>(this T value) where T : struct, Enum => WireEnum<T>.Name(value);
}

/// <summary>What the app reads and writes beside the types of the schema.</summary>
[JsonSourceGenerationOptions(GenerationMode = JsonSourceGenerationMode.Metadata)]
[JsonSerializable(typeof(NoticeAim))]
[JsonSerializable(typeof(Dictionary<string, JsonElement>))]
[JsonSerializable(typeof(JsonNode))]
[JsonSerializable(typeof(JsonObject))]
[JsonSerializable(typeof(FirstProfile))]
internal sealed partial class LocalContext : JsonSerializerContext;

/// <summary>An enum's values as the kernel writes them.</summary>
public static class WireEnum<T> where T : struct, Enum
{
    private static readonly FrozenDictionary<string, T> Values = typeof(T).GetFields(BindingFlags.Public | BindingFlags.Static)
        .Select(f => (Name: f.GetCustomAttribute<JsonStringEnumMemberNameAttribute>()?.Name, Value: (T)f.GetValue(null)!))
        .Where(v => v.Name is not null).ToFrozenDictionary(v => v.Name!, v => v.Value);
    private static readonly FrozenDictionary<T, string> Names = Values.ToFrozenDictionary(v => v.Value, v => v.Key);

    /// <summary>The value of `name`; `Unknown` when this version does not know it.</summary>
    public static T Parse(string name) => Values.GetValueOrDefault(name);
    public static string Name(T value) => Names.GetValueOrDefault(value, "unknown");
    /// <summary>Every value this version knows.</summary>
    public static IEnumerable<T> Known => Names.Keys;
}

public sealed class WireEnumConverter<T> : JsonConverter<T> where T : struct, Enum
{
    public override T Read(ref Utf8JsonReader reader, Type type, JsonSerializerOptions options) =>
        reader.GetString() is { } name ? WireEnum<T>.Parse(name) : throw new JsonException($"{typeof(T).Name} is null");
    public override void Write(Utf8JsonWriter writer, T value, JsonSerializerOptions options) => writer.WriteStringValue(WireEnum<T>.Name(value));
}

/// <summary>How a union's cases are told apart: by the constant in `Tag`, or without one by the key a case carries.</summary>
[AttributeUsage(AttributeTargets.Class, Inherited = false)]
public sealed class WireUnionAttribute(string? tag = null) : Attribute
{
    public string? Tag => tag;
}

[AttributeUsage(AttributeTargets.Class, Inherited = false)]
public sealed class WireCaseAttribute(string name) : Attribute
{
    public string Name => name;
}

/// <summary>A union's case this version does not know, with the message it came in.</summary>
public interface IUnknownCase
{
    JsonElement Json { get; init; }
}

public sealed class WireUnionConverter<T> : JsonConverter<T> where T : class
{
    private static readonly string? Tag = typeof(T).GetCustomAttribute<WireUnionAttribute>()!.Tag;
    private static readonly FrozenDictionary<string, Type> Cases = typeof(T).GetNestedTypes()
        .Select(t => (t.GetCustomAttribute<WireCaseAttribute>()?.Name, Type: t))
        .Where(c => c.Name is not null).ToFrozenDictionary(c => c.Name!, c => c.Type);
    private static readonly FrozenDictionary<Type, string> Names = Cases.ToFrozenDictionary(c => c.Value, c => c.Key);

    public override T Read(ref Utf8JsonReader reader, Type type, JsonSerializerOptions options)
    {
        if (reader.TokenType != JsonTokenType.StartObject) throw new JsonException($"{typeof(T).Name} is not an object");
        if (Named(reader) is { } name && Cases.TryGetValue(name, out var found)) return (T)JsonSerializer.Deserialize(ref reader, found, options)!;
        var json = JsonElement.ParseValue(ref reader);
        // The shared fields still have to be there.
        var unknown = typeof(T).GetNestedType("Unknown")!;
        var value = json.Deserialize(unknown, options)!;
        unknown.GetProperty(nameof(IUnknownCase.Json))!.SetValue(value, json);
        return (T)value;
    }

    /// <summary>The case the object is of; the copy of the reader that looks for it leaves the reader where it was.</summary>
    private static string? Named(Utf8JsonReader ahead)
    {
        while (ahead.Read() && ahead.TokenType == JsonTokenType.PropertyName)
        {
            if (Tag is null)
            {
                if (ahead.GetString() is { } key && Cases.ContainsKey(key)) return key;
            }
            else if (ahead.ValueTextEquals(Tag))
            {
                ahead.Read();
                return ahead.TokenType == JsonTokenType.String ? ahead.GetString() : throw new JsonException($"{typeof(T).Name} has no {Tag}");
            }
            ahead.Read();
            ahead.Skip();
        }
        return Tag is null ? null : throw new JsonException($"{typeof(T).Name} has no {Tag}");
    }

    public override void Write(Utf8JsonWriter writer, T value, JsonSerializerOptions options)
    {
        if (value is IUnknownCase unknown)
        {
            unknown.Json.WriteTo(writer);
            return;
        }
        writer.WriteStartObject();
        if (Tag is not null) writer.WriteString(Tag, Names[value.GetType()]);
        foreach (var p in JsonSerializer.SerializeToElement(value, value.GetType(), options).EnumerateObject()) p.WriteTo(writer);
        writer.WriteEndObject();
    }
}
