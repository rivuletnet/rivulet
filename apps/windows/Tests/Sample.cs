using System.Collections.Concurrent;
using Rivulet.Control;

namespace Rivulet.Tests;

/// <summary>A store over the sample kernel that answers at once and pushes no traffic by itself.</summary>
internal sealed class Sample
{
    public SampleKernel Kernel { get; }
    public KernelStore Store { get; }

    /// <summary>What it was called with, or the name of a call without parameters.</summary>
    public ConcurrentQueue<object> Asked { get; } = [];

    /// <summary>Members of the JSON the kernel would say of a configuration beyond what the sample knows, each with a comma after it.</summary>
    public string Beyond { get; set; } = "";
    /// <summary>Why the kernel does not do what it is asked with these parameters; null when it does.</summary>
    public Func<object?, string?> Refuses { get; set; } = _ => null;

    /// <summary>A call whose answer is a moment behind the others', by name.</summary>
    public string? Late { get; set; }

    public Action? AfterFile { get; set; }

    private Sample(string? scene)
    {
        // The test's own context tells of changes on several threads at once, where the app has one.
        var context = SynchronizationContext.Current;
        SynchronizationContext.SetSynchronizationContext(null);
        Store = new(new Watched(Kernel = new(scene, live: false), Asked, () => Beyond, p => Refuses(p), () => Late, () => AfterFile?.Invoke()));
        SynchronizationContext.SetSynchronizationContext(context);
    }

    private sealed class Watched(SampleKernel kernel, ConcurrentQueue<object> asked, Func<string> beyond, Func<object?, string?> refuses, Func<string?> late, Action afterFile) : IKernelConnection
    {
        public IAsyncEnumerable<KernelSignal> Signals => kernel.Signals;
        public void Start() => kernel.Start();
        public void Stop() => kernel.Stop();
        public void Subscribe(IReadOnlySet<EventKind> kinds) => kernel.Subscribe(kinds);
        public async Task<R> CallFile<P, R>(RpcMethod<P, R> method, P parameters, FileStream file)
        {
            asked.Enqueue(parameters!);
            if (refuses(parameters) is { } why) throw new RpcException(ErrorCode.Forbidden, why);
            var result = await kernel.CallFile(method, parameters, file);
            afterFile();
            return result;
        }

        public async Task<R> Call<P, R>(RpcMethod<P, R> method, P parameters, TimeSpan? timeout = null, CancellationToken cancel = default)
        {
            asked.Enqueue(parameters is null or Empty ? method.Name : parameters);
            if (refuses(parameters) is { } why) throw new RpcException(ErrorCode.Unsupported, why);
            if (method.Name == late()) await Task.Delay(60, cancel);
            var said = await kernel.Call(method, parameters, timeout, cancel);
            return said is ConfigPage page && parameters is ConfigQuery { Offset: 0 } ? (R)(object)(page with { Text = "{" + beyond() + page.Text[1..] }) : said;
        }
    }

    public static async Task<Sample> Open(string? scene = null)
    {
        var sample = new Sample(scene);
        sample.Kernel.Start();
        sample.Store.Handle(new KernelSignal.Status(new ConnectionStatus.Open()));
        await sample.Store.Refresh();
        return sample;
    }

    /// <summary>Runs something and waits for the change it makes.</summary>
    public static async Task Next(Action<Action> subscribe, Action start)
    {
        var done = new TaskCompletionSource();
        subscribe(() => done.TrySetResult());
        start();
        await done.Task.WaitAsync(TimeSpan.FromSeconds(5));
    }

    public static async Task Until(Func<bool> condition)
    {
        for (int i = 0; i < 500; i++)
        {
            // Not looked at twice: it may be on its way to the next by then.
            if (Holds()) return;
            await Task.Delay(10);
        }
        Assert.True(condition());

        // Here a model changes on another thread than the one that reads it; in the app both are one.
        bool Holds()
        {
            try
            {
                return condition();
            }
            catch (InvalidOperationException)
            {
                return false;
            }
        }
    }

    public void Tell(Notice notice) => Store.Handle(new KernelSignal.Update(new Update.Event { EventValue = notice }));
}
