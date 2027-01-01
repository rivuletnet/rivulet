using System.Buffers;
using System.Text.Json;

namespace Rivulet;

/// <summary>
/// The fields of a settings file, read one by one. What this version makes nothing of (a value a
/// newer one added, a field with another type, a field it does not have) counts as not set and
/// goes back into the file as it was, until the user sets something else in its place.
/// </summary>
public sealed class KeptFields
{
    private readonly OrderedDictionary<string, JsonElement> _whole = [];
    /// <summary>What each field was taken for, as this version writes it.</summary>
    private readonly Dictionary<string, string> _taken = [];
    /// <summary>The fields that are objects of their own.</summary>
    private readonly Dictionary<string, KeptFields> _inner = [];

    /// <summary>From now on what is passed is put into the fields; before, it is what a field is taken for that says nothing.</summary>
    public bool Writes { private get; set; }

    /// <exception cref="JsonException">It is no JSON object.</exception>
    public void Read(ReadOnlyMemory<byte> file)
    {
        using var document = JsonDocument.Parse(file);
        if (document.RootElement.ValueKind != JsonValueKind.Object) throw new JsonException("the settings are no object");
        Read(document.RootElement.Clone());
    }

    private void Read(JsonElement whole)
    {
        foreach (var field in whole.EnumerateObject()) _whole[field.Name] = field.Value;
    }

    public byte[] Write() => Written(Write, indented: true);

    private void Write(Utf8JsonWriter json)
    {
        json.WriteStartObject();
        foreach (var (name, value) in _whole)
        {
            json.WritePropertyName(name);
            value.WriteTo(json);
        }
        json.WriteEndObject();
    }

    private static byte[] Written(Action<Utf8JsonWriter> write, bool indented = false)
    {
        var bytes = new ArrayBufferWriter<byte>();
        using (var json = new Utf8JsonWriter(bytes, new() { Indented = indented })) write(json);
        return bytes.WrittenSpan.ToArray();
    }

    private static JsonElement Element(Action<Utf8JsonWriter> write) => JsonDocument.Parse(Written(write)).RootElement;

    // One field

    public bool Switch(string name, bool value) => Pass(name, value, AsSwitch, (json, v) => json.WriteBooleanValue(v));

    public double Number(string name, double value) =>
        Pass(name, value, (JsonElement e, out double v) => (v = 0) == 0 && e.ValueKind == JsonValueKind.Number && e.TryGetDouble(out v) && double.IsFinite(v), (json, v) => json.WriteNumberValue(v));

    public string? Text(string name, string? value) => Pass(name, value, (JsonElement e, out string? v) =>
    {
        v = e.ValueKind == JsonValueKind.String ? e.GetString() : null;
        return e.ValueKind is JsonValueKind.String or JsonValueKind.Null;
    }, (json, v) => json.WriteStringValue(v));

    /// <summary>A few whole numbers.</summary>
    public int[]? Whole(string name, int[]? value) => Pass(name, value, (JsonElement e, out int[]? v) =>
    {
        v = null;
        if (e.ValueKind != JsonValueKind.Array) return e.ValueKind == JsonValueKind.Null;
        var all = e.EnumerateArray().Select(n => n.ValueKind == JsonValueKind.Number && n.TryGetInt32(out int i) ? i : (int?)null).ToList();
        if (all.Contains(null)) return false;
        v = [.. all.Select(n => n!.Value)];
        return true;
    }, (json, v) =>
    {
        if (v is null)
        {
            json.WriteNullValue();
            return;
        }
        json.WriteStartArray();
        foreach (int n in v) json.WriteNumberValue(n);
        json.WriteEndArray();
    });

    public string Language(string name, string value) => Pass(name, value, (JsonElement e, out string v) =>
    {
        v = e.ValueKind == JsonValueKind.String ? e.GetString()! : "";
        return v is "system" or "zh" or "en" or "ru";
    }, (json, v) => json.WriteStringValue(v));

    public T Choice<T>(string name, T value) where T : struct, Enum =>
        Pass(name, value, (JsonElement e, out T v) => Named(e.ValueKind == JsonValueKind.String ? e.GetString() : null, out v), (json, v) => json.WriteStringValue(v.ToString()));

    // Several under one name

    public void Switches<T>(string name, Dictionary<T, bool> all) where T : struct, Enum =>
        Each(name, all, Named, AsSwitch, (json, v) => json.WriteBooleanValue(v));

    public void Times(string name, Dictionary<string, ReminderTime> all) => Each(name, all, (string key, out string k) => (k = key) == key, (JsonElement e, out ReminderTime v) =>
    {
        v = null!;
        if (e.ValueKind != JsonValueKind.Object || !Moment(e, nameof(v.AtMs), out ulong at) || !Moment(e, nameof(v.ExpireMs), out ulong expire)) return false;
        v = new(at, expire);
        return true;
    }, (json, v) =>
    {
        json.WriteStartObject();
        json.WriteNumber(nameof(v.AtMs), v.AtMs);
        json.WriteNumber(nameof(v.ExpireMs), v.ExpireMs);
        json.WriteEndObject();
    });

    // How

    private delegate bool Reading<in F, T>(F from, out T value);

    private static bool AsSwitch(JsonElement e, out bool value) => (value = e.ValueKind == JsonValueKind.True) || e.ValueKind == JsonValueKind.False;

    private static bool Moment(JsonElement e, string name, out ulong ms)
    {
        ms = 0;
        return e.TryGetProperty(name, out var at) && at.ValueKind == JsonValueKind.Number && at.TryGetUInt64(out ms);
    }

    /// <summary>A value by its name alone: numbers are not names, though .NET takes them.</summary>
    private static bool Named<T>(string? name, out T value) where T : struct, Enum => Enum.TryParse(name, out value) && value.ToString() == name && Enum.IsDefined(value);

    private T Pass<T>(string name, T value, Reading<JsonElement, T> read, Action<Utf8JsonWriter, T> write)
    {
        if (!Writes)
        {
            if (_whole.TryGetValue(name, out var said) && read(said, out var found)) value = found;
            _taken[name] = Element(json => write(json, value)).GetRawText();
            return value;
        }
        var now = Element(json => write(json, value));
        if (_whole.ContainsKey(name) && _taken.GetValueOrDefault(name) == now.GetRawText()) return value;
        _whole[name] = now;
        _taken[name] = now.GetRawText();
        return value;
    }

    private void Each<K, T>(string name, Dictionary<K, T> all, Reading<string, K> key, Reading<JsonElement, T> read, Action<Utf8JsonWriter, T> write) where K : notnull
    {
        if (!_inner.TryGetValue(name, out var inner)) _inner[name] = inner = new();
        if (!Writes)
        {
            if (!_whole.TryGetValue(name, out var said) || said.ValueKind != JsonValueKind.Object) return;
            inner.Read(said);
            foreach (var (called, value) in inner._whole)
                if (key(called, out var k) && read(value, out var found)) all[k] = inner.Pass(called, found, read, write);
            return;
        }
        inner.Writes = true;
        foreach (string gone in inner._taken.Keys.Except(all.Keys.Select(k => k.ToString()!)).ToList())
        {
            inner._whole.Remove(gone);
            inner._taken.Remove(gone);
        }
        foreach (var (k, value) in all) inner.Pass(k.ToString()!, value, read, write);
        // What stands there in place of several stays as long as there are none.
        if (all.Count > 0 || !_whole.TryGetValue(name, out var stands) || stands.ValueKind == JsonValueKind.Object) _whole[name] = Element(inner.Write);
    }
}
