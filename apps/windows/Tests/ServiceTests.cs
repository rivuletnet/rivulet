using Rivulet.Control;

namespace Rivulet.Tests;

public sealed class ServiceTests
{
    private sealed class Host : IServiceHost
    {
        public ServicePhase Phase { get; set; }
        public bool Serves { get; set; } = true;
        public bool HasLeftover { get; set; }
        public string? OwnConfig { get; set; }
        public string? Build = "0.0.0+aaaa";
        public Func<ServiceTask, ServiceResult?> Answer = _ => ServiceResult.Done;
        public List<ServiceTask> Asked { get; } = [];

        public Task<string?> Bundled() => Task.FromResult(Build);
        public Task<ServiceResult?> Do(ServiceTask task)
        {
            Asked.Add(task);
            return Task.FromResult(Answer(task));
        }
    }

    private static KernelStore Running(string build)
    {
        var store = new KernelStore(new SampleKernel(live: false));
        store.Handle(new KernelSignal.Status(new ConnectionStatus.Open()));
        store.Info = new() { Build = build, Version = "0.0.0", Features = [], Listeners = [], Generation = 1, Pid = 1 };
        return store;
    }

    [Fact]
    public async Task AFirstInstallationBringsAConfiguration()
    {
        string own = Path.GetTempFileName();
        await File.WriteAllTextAsync(own, "{\"mine\":1}");
        var host = new Host { OwnConfig = own };
        var model = new ServiceModel(new(new SampleKernel(SampleKernel.Absent, live: false)), host);
        Assert.Equal([ServiceStart.Own, ServiceStart.Empty], model.Starts);
        await model.Install(ServiceStart.Own);
        await model.Install(ServiceStart.Empty);
        host.HasLeftover = true;
        Assert.Equal(ServiceStart.Leftover, model.Starts[0]);
        await model.Install(ServiceStart.Leftover);
        Assert.Equal([new(ServiceVerb.Install, "{\"mine\":1}"), new(ServiceVerb.Install, ServiceModel.EmptyConfig), new(ServiceVerb.Install)], host.Asked);
        File.Delete(own);
    }

    [Fact]
    public async Task RefusingTheAdministratorIsNoFailure()
    {
        var host = new Host { Answer = _ => null };
        var model = new ServiceModel(new(new SampleKernel(SampleKernel.Absent, live: false)), host);
        await model.Install(ServiceStart.Empty);
        Assert.Null(model.Error);
        Assert.Null(model.Busy);
        host.Answer = _ => new("坏了");
        await model.Start();
        Assert.Equal("坏了", model.Error);
        // What to do about it comes first; what the system said is for whoever asks.
        Assert.Equal(new ServiceTrouble("没有启动，请重试。多次失败时请重新安装。", "坏了"), model.Failed);
        host.Answer = _ => ServiceResult.Done;
        // It falls silent before the task is done.
        host.Answer = _ =>
        {
            Assert.True(model.IsMeantToRest);
            return ServiceResult.Done;
        };
        await model.Stop();
        Assert.Null(model.Error);
        Assert.True(model.IsMeantToRest);
        await model.Start();
        Assert.False(model.IsMeantToRest);
    }

    [Fact]
    public void AServiceThatDoesNotAnswerSaysWhatToDo()
    {
        var host = new Host { Phase = ServicePhase.Running };
        var store = new KernelStore(new SampleKernel(live: false));
        var model = new ServiceModel(store, host);
        store.Handle(new KernelSignal.Status(new ConnectionStatus.Retrying("Access to the path is denied.")));
        Assert.Equal("Access to the path is denied.", model.Silent?.Why);
        Assert.DoesNotContain("denied", model.Silent!.Text);
        store.Handle(new KernelSignal.Status(new ConnectionStatus.Retrying(ConnectionStatus.Absent)));
        Assert.Null(model.Silent!.Why);
        store.Handle(new KernelSignal.Status(new ConnectionStatus.Open()));
        Assert.Null(model.Silent);
    }

    [Fact]
    public void AnUpdateIsOfferedForTheServicesOwnKernelOnly()
    {
        var host = new Host { Phase = ServicePhase.Running };
        Assert.Equal("0.0.0+aaaa", new ServiceModel(Running("0.0.0+bbbb"), host).Update);
        Assert.Null(new ServiceModel(Running("0.0.0+aaaa"), host).Update);
        host.Serves = false;
        Assert.Null(new ServiceModel(Running("0.0.0+bbbb"), host).Update);
        host.Serves = true;
        host.Build = null;
        Assert.Null(new ServiceModel(Running("0.0.0+bbbb"), host).Update);
    }

    [Theory]
    [InlineData("{\"installed\":\"rivulet\",\"executable\":\"x\",\"config\":\"y\",\"warnings\":[]}\r\n", 0, null)]
    [InlineData("{\"error\":{\"code\":-32603,\"message\":\"cannot copy x: denied\",\"reason_code\":\"service.install_failed\",\"params\":{}}}", 1, "cannot copy x: denied")]
    [InlineData("{\"error\":{\"code\":-32007,\"message\":\"needs an administrator\",\"reason_code\":\"service.permission_denied\",\"params\":{}}}", 1, "没有系统服务权限")]
    [InlineData("error: unexpected argument\n", 2, "error: unexpected argument")]
    [InlineData("", 3, "内核退出 3")]
    [InlineData("", 0, null)]
    public void TheCommandsAnswerSaysWhatFailed(string output, int exit, string? error) => Assert.Equal(error, ServiceResult.Of(output, exit).Error);

    [Fact]
    public void AFailedInstallationLeavesTheOldConfiguration()
    {
        string folder = Directory.CreateTempSubdirectory().FullName, file = Path.Combine(folder, ServiceFiles.Name);
        Action undo = ServiceFiles.Place(folder, "one", DateTime.UnixEpoch);
        Assert.Equal("one", File.ReadAllText(file));
        undo();
        Assert.Empty(Directory.GetFiles(folder));

        File.WriteAllText(file, "old");
        undo = ServiceFiles.Place(folder, "two", DateTime.UnixEpoch);
        Assert.Equal("two", File.ReadAllText(file));
        Assert.Equal("old", File.ReadAllText(file + ".19700101-000000.bak"));
        undo();
        Assert.Equal("old", File.ReadAllText(file));
        Assert.Single(Directory.GetFiles(folder));
        Directory.Delete(folder, true);
    }

    [Fact]
    public void ALostKernelIsWaitedForBeforeAnythingIsOffered()
    {
        var (wait, now) = (new KernelWait(), new DateTime(2026, 1, 1));
        ConnectionStatus open = new ConnectionStatus.Open(), away = new ConnectionStatus.Retrying("");
        bool Look(double seconds, ConnectionStatus status, ServicePhase phase, bool rests = false) => wait.Look(now = now.AddSeconds(seconds), status, phase, false, rests);
        Assert.False(Look(0, open, ServicePhase.Running));
        // It ran for an hour: the wait counts from the loss.
        Assert.True(Look(3600, away, ServicePhase.Running));
        Assert.True(Look(11, away, ServicePhase.Running));
        Assert.False(Look(2, away, ServicePhase.Running));
        // The whole service died, and Windows starts it again.
        Assert.False(Look(1, open, ServicePhase.Running));
        Assert.True(Look(3600, away, ServicePhase.Stopped));
        Assert.True(Look(11, away, ServicePhase.Running));
        Assert.True(Look(11, away, ServicePhase.Running));
        Assert.False(Look(2, away, ServicePhase.Running));
        // Nothing starts one that Windows gave up on, or that the user stopped.
        Assert.False(Look(1, open, ServicePhase.Running));
        Assert.True(Look(1, away, ServicePhase.Stopped));
        Assert.False(Look(13, away, ServicePhase.Stopped));
        Assert.False(Look(1, open, ServicePhase.Running));
        Assert.False(Look(1, away, ServicePhase.Stopped, rests: true));
        // Stopped from the start, there is nothing to wait for.
        wait = new();
        Assert.True(Look(1, new ConnectionStatus.Connecting(), ServicePhase.Stopped));
        Assert.False(Look(1, away, ServicePhase.Stopped));
    }

    [Fact]
    public void TasksAndResultsSurviveTheWire()
    {
        var task = new ServiceTask(ServiceVerb.Install, "{\n  \"name\": \"家\" // 注释\n}");
        string line = ServiceWire.Write(task);
        Assert.DoesNotContain('\n', line);
        Assert.Equal(task, ServiceWire.Task(line));
        Assert.Equal(new(ServiceVerb.Stop), ServiceWire.Task(ServiceWire.Write(new ServiceTask(ServiceVerb.Stop))));
        Assert.Equal(new("错\n了"), ServiceWire.Result(ServiceWire.Write(new ServiceResult("错\n了"))));
        Assert.Equal(ServiceResult.Done, ServiceWire.Result(ServiceWire.Write(ServiceResult.Done)));
        Assert.Null(ServiceWire.Task("{\"verb\":\"Format\"}"));
        Assert.Null(ServiceWire.Result(null));
    }
}
