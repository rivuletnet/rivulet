// Generates Core/Control/Schema.gen.cs from the control protocol schema
// (crates/control/schema/control.json).
//
//   dotnet run --project SchemaGen            write the file
//   dotnet run --project SchemaGen -- --check fail when the file is out of date
//
// The generator understands exactly the JSON Schema constructs the daemon emits and
// stops with an error on anything else, so a schema change that needs a new mapping
// is noticed instead of silently becoming `JsonElement`.
using System.Runtime.CompilerServices;
using System.Security.Cryptography;
using System.Text;
using System.Text.Json;
using Rivulet.SchemaGen;

string windows = Path.GetFullPath(Path.Combine(SourceFolder(), ".."));
string schemaPath = Path.GetFullPath(Path.Combine(windows, "../../crates/control/schema/control.json"));
string outPath = Path.Combine(windows, "Core/Control/Schema.gen.cs");
try
{
    byte[] data = File.ReadAllBytes(schemaPath);
    using var schema = JsonDocument.Parse(data);
    // Recorded in the file so the repository's checks see a stale file without .NET.
    string hash = Convert.ToHexStringLower(SHA256.HashData(data));
    string text = new Generator(schema.RootElement).Generate(hash);
    if (!args.Contains("--check"))
    {
        File.WriteAllText(outPath, text, new UTF8Encoding(false));
        return 0;
    }
    string current = File.Exists(outPath) ? File.ReadAllText(outPath).ReplaceLineEndings("\n") : "";
    if (current == text) return 0;
    Console.Error.WriteLine("Core/Control/Schema.gen.cs is out of date; run `dotnet run --project SchemaGen`.");
    return 1;
}
catch (GeneratorException e)
{
    Console.Error.WriteLine($"SchemaGen: {e.Message}");
    return 1;
}

static string SourceFolder([CallerFilePath] string path = "") => Path.GetDirectoryName(path)!;
