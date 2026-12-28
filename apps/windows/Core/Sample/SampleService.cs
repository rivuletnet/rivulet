using System.Text.Json;
using Rivulet.Control;

namespace Rivulet;

/// <summary>A service that is only made up: it changes state as asked, a moment later.</summary>
public sealed class SampleService(SampleKernel kernel, bool installed, bool leftover) : IServiceHost
{
    public ServicePhase Phase { get; private set; } = installed ? ServicePhase.Running : ServicePhase.Missing;
    public bool Serves => true;
    public bool HasLeftover => leftover;
    public string? OwnConfig => null;

    public Task<string?> Bundled() => Task.FromResult<string?>("0.2.0");

    public async Task<ServiceResult?> Do(ServiceTask task)
    {
        await Task.Delay(1500);
        Phase = task.Verb switch { ServiceVerb.Stop => ServicePhase.Stopped, ServiceVerb.Uninstall => ServicePhase.Missing, _ => ServicePhase.Running };
        kernel.IsThere = Phase == ServicePhase.Running;
        return ServiceResult.Done;
    }
}

/// <summary>A search path that is only made up.</summary>
public sealed class SampleCommand(IServiceHost service) : ICommandHost
{
    public string Folder => @"C:\Program Files\Rivulet";
    public string? Path { get; set; }
    public string? Shared => null;
    public string Expand(string folder) => folder;
    public string? Program(string folder) => folder == Folder && service.Phase != ServicePhase.Missing ? Folder + @"\rivulet.exe" : null;
}

/// <summary>Reads a first configuration without a program: any address is the sample's provider, and one with `gone` in it is not there.</summary>
public sealed class SampleFirstReader : IFirstReader
{
    public async Task<FirstProfile> Read(ConfigImportInput input)
    {
        await Task.Delay(600);
        if (input.Url?.Contains("gone", StringComparison.Ordinal) == true) throw FirstFailure.Of("""{"error":{"code":-32602,"message":"","reason_code":"import.download"}}""");
        if (input is { Url: null, Text: var text } && text?.Contains("://", StringComparison.Ordinal) != true && ConfigText.Parse(text ?? "") is null) throw FirstFailure.Of("");
        var made = JsonSerializer.SerializeToElement(SampleConfig.Airport());
        IReadOnlyList<JsonElement> List(string key) => [.. DeviceShape.List(made, key)];
        return new()
        {
            Text = input.Url is { } url ? SampleConfig.Address(url) : made.GetRawText(), Name = input.Url is null ? null : "示例机场",
            Preview = new()
            {
                Format = ConfigImportFormat.Clash, Fragment = new() { Final = Words.PickGroup, Nodes = List("nodes"), Groups = List("groups"), Rules = List("rules"), RuleSets = [], Subscriptions = [] },
                Report = new() { GeoRules = [], Items = [new() { Code = ReasonCode.SubscriptionUnsupportedType, Kind = "node", Location = "/proxies/7", Name = "香港 09", Reason = "unsupported protocol ssr", Status = ConfigImportStatus.Skipped, Params = new Dictionary<string, JsonElement> { ["protocol"] = JsonSerializer.SerializeToElement("ssr") } }] },
            },
        };
    }
}
