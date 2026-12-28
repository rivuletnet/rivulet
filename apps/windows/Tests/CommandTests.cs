namespace Rivulet.Tests;

/// <summary>The command `rivulet` in the user's search path.</summary>
public sealed class CommandTests
{
    private const string Folder = @"C:\Program Files\Rivulet";

    private sealed class Host : ICommandHost
    {
        public readonly HashSet<string> Programs = [CommandTests.Folder];
        public bool Refuses;
        private string? _path;

        public string Folder => CommandTests.Folder;
        public string? Shared { get; set; } = @"C:\Windows";
        public string? Path
        {
            get => _path;
            set => _path = Refuses ? throw new UnauthorizedAccessException("denied") : value;
        }
        public string Expand(string folder) => folder.Replace("%ProgramFiles%", @"C:\Program Files", StringComparison.OrdinalIgnoreCase);
        public string? Program(string folder) => Programs.Contains(folder) ? folder + @"\rivulet.exe" : null;
    }

    private static (CommandModel Command, Host Host, ServiceModel Service) Installed(string? path = null)
    {
        var kernel = new SampleKernel(live: false);
        var service = new ServiceModel(new(kernel), new SampleService(kernel, installed: true, leftover: false));
        var host = new Host { Path = path };
        return (new(service, host), host, service);
    }

    [Theory]
    [InlineData(null, Folder)]
    [InlineData("", Folder + ";")]
    [InlineData(@"C:\a", @"C:\a;" + Folder)]
    [InlineData(@"%USERPROFILE%\bin;C:\a;", @"%USERPROFILE%\bin;C:\a;" + Folder + ";")]
    [InlineData(@"C:\a;;", @"C:\a;;" + Folder + ";")]
    public void TurningItOffLeavesThePathAsItWas(string? path, string on)
    {
        var (command, host, _) = Installed(path);
        Assert.Equal((false, true), (command.On, command.CanSet));
        command.Set(true);
        Assert.True(command.On);
        Assert.Equal(on, host.Path);
        command.Set(true);
        Assert.Equal(on, host.Path);
        command.Set(false);
        Assert.False(command.On);
        Assert.Equal(path, host.Path);
    }

    [Fact]
    public void WhatOthersAddedSinceStays()
    {
        var (command, host, _) = Installed(@"C:\a");
        command.Set(true);
        host.Path += @";C:\later";
        command.Set(false);
        Assert.Equal(@"C:\a;C:\later", host.Path);
    }

    [Theory]
    [InlineData(@"%ProgramFiles%\Rivulet\")]
    [InlineData("\"c:\\program files\\rivulet\"")]
    public void KnowsTheFolderHoweverItIsWritten(string folder)
    {
        var (command, host, _) = Installed(@"C:\a;" + folder);
        Assert.True(command.On);
        Assert.Null(command.Other);
        command.Set(false);
        Assert.Equal(@"C:\a", host.Path);
    }

    [Fact]
    public async Task ItLeavesThePathWithTheService()
    {
        var (command, host, service) = Installed(@"C:\a");
        command.Set(true);
        await service.Stop();
        Assert.True(command.On);
        host.Programs.Clear();
        await service.Uninstall();
        Assert.Equal((false, false), (command.On, command.CanSet));
        Assert.Equal(@"C:\a", host.Path);
    }

    [Fact]
    public void ShowsAnotherOneAndLeavesItAlone()
    {
        var (command, host, _) = Installed(@"C:\tools");
        host.Programs.Add(@"C:\tools");
        command.Refresh();
        Assert.Equal(@"C:\tools\rivulet.exe", command.Other);
        command.Set(true);
        command.Set(false);
        Assert.Equal(@"C:\tools", host.Path);
        host.Refuses = true;
        command.Set(true);
        Assert.Equal((false, "denied"), (command.On, command.Error));
    }
}
