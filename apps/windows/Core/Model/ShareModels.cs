using System.Text.Json.Nodes;
using Rivulet.Control;

namespace Rivulet;

/// <summary>
/// This computer among the devices nearby. Others see it only while the user is where a
/// configuration is added, and what they give becomes a configuration of its own.
/// </summary>
public sealed class NearbyModel
{
    private readonly KernelStore _store;
    private readonly FirstRun _first;
    private readonly IShare _share;
    private INearby? _line;
    private bool _open, _sight, _adding, _looks, _showing, _looking, _broken, _ended;

    public NearbyModel(KernelStore store, FirstRun first, IShare share)
    {
        (_store, _first, _share) = (store, first, share);
        store.Changed += Arrange;
        first.Changed += Arrange;
    }

    public event Action? Changed;
    /// <summary>What it says of a configuration sent from here.</summary>
    public event Action<NearbyEvent>? Heard;
    /// <summary>How taking one went; with the configuration that can be used now.</summary>
    public event Action<string, string?>? Told;
    /// <summary>What was accepted is here.</summary>
    public event Action? Came;

    public IReadOnlyList<NearbyDevice> Devices { get; private set; } = [];
    public NearbyTrouble? Trouble { get; private set; }
    /// <summary>What another device wants to give, until that is answered.</summary>
    public NearbyEvent.Offered? Offer { get; private set; }
    /// <summary>The one that was accepted and is on its way.</summary>
    private string? _coming;

    /// <summary>One that was accepted did not come whole, and can be sent again.</summary>
    public bool Lost { get; private set; }

    /// <summary>What to say where a configuration is added: that somebody can give one, or what is in the way of it.</summary>
    public string? Note => Lost ? Again : Trouble == NearbyTrouble.Denied && _showing ? NoNetwork : _showing && Trouble is null && Receives ? L.Get("NearbyDevicesCanShareWithThisDevice") : null;

    private static readonly string Again = L.Get("TransferIncompleteAskTheSenderToTry");
    internal static readonly string NoNetwork = L.Get("CannotAccessTheLocalNetwork");

    /// <summary>The user is where a configuration is added, sees it, and what comes could be kept.</summary>
    private bool Receives => _sight && (_adding || _first is { Shown: true, Step: FirstStep.Import }) && (_first.Shown || _store.Status.IsOpen);

    /// <param name="open">Whether there is a window at all; one in the task bar is.</param>
    /// <param name="sight">Whether it can be seen.</param>
    public void Place(bool open, bool sight)
    {
        if ((open, sight) == (_open, _sight)) return;
        (_open, _sight) = (open, sight);
        Arrange();
    }

    /// <summary>The form that adds a configuration is open, or no longer. The guide's own is known.</summary>
    public void Add(bool on)
    {
        _adding = on;
        Arrange();
    }

    /// <summary>Looks for devices, or no longer.</summary>
    public void Look(bool on)
    {
        _looks = on;
        if (!on) Devices = [];
        Arrange();
    }

    /// <summary>The app ends, whatever is on its way.</summary>
    public void End()
    {
        _ended = true;
        Leave();
    }

    /// <summary>Has the program do what is wanted now. It runs only for that.</summary>
    private void Arrange()
    {
        if (_ended) return;
        // What was accepted still comes when the user has gone on.
        bool show = Receives || _coming is not null, look = _looks && _open;
        if (!Receives) Lost = false;
        if (!show && !look)
        {
            _broken = false;
            Leave();
            return;
        }
        if (_line is null)
        {
            if (_broken) return;
            try
            {
                _line = _share.Join(Hear);
                Trouble = null;
            }
            catch (ShareFailure)
            {
                Break();
                return;
            }
        }
        bool seen = show != _showing;
        if (seen) _line.Say(NearbyCommand.Show(_showing = show));
        if (look != _looking) _line.Say(NearbyCommand.Look(_looking = look));
        if (seen) Changed?.Invoke();
    }

    public void Say(string command) => _line?.Say(command);

    private void Leave()
    {
        var line = _line;
        (_line, _showing, _looking, _coming) = (null, false, false, null);
        line?.Dispose();
        if (Devices.Count == 0 && Trouble is null && Offer is null) return;
        (Devices, Trouble, Offer) = ([], null, null);
        Changed?.Invoke();
    }

    /// <summary>It is not started again by itself: whatever ended it would do so every time.</summary>
    private void Break()
    {
        _broken = true;
        if (Offer is not null || _coming is not null) Withdraw();
        Leave();
        Trouble = NearbyTrouble.Failed;
        Changed?.Invoke();
    }

    private void Withdraw()
    {
        bool coming = _coming is not null;
        (Offer, _coming) = (null, null);
        if (!coming) return;
        Lost = Receives;
        if (!Lost) Told?.Invoke(Again, null);
        Arrange();
    }

    private void Hear(NearbyEvent e)
    {
        switch (e)
        {
            case NearbyEvent.Devices { All: var all }: Devices = all; break;
            case NearbyEvent.Trouble { What: var trouble }: Trouble = trouble; break;
            case NearbyEvent.Offered offer: (Offer, _coming, Lost) = (offer, null, false); break;
            case NearbyEvent.Withdrawn { Offer: var gone } when gone == (Offer?.Offer ?? _coming): Withdraw(); break;
            case NearbyEvent.Received { Offer: var offer, Name: var name, Text: var text } when offer == _coming:
                _coming = null;
                Came?.Invoke();
                _ = Keep(name, text);
                Arrange();
                break;
            case NearbyEvent.Ended: Break(); break;
        }
        Heard?.Invoke(e);
        Changed?.Invoke();
    }

    public void Answer(bool accept)
    {
        if (Offer is not { Offer: var offer }) return;
        (Offer, _coming) = (null, accept ? offer : null);
        Say(NearbyCommand.Answer(offer, accept));
        Changed?.Invoke();
    }

    /// <summary>A configuration beside the others; the first one there is goes through the guide, which uses it.</summary>
    private async Task Keep(string name, string text)
    {
        // Something is being set up: what came waits for that.
        while (_first.Busy) await Task.Delay(100);
        if (_first.Shown ? _first.Step != FirstStep.Use : _first.Fresh)
        {
            if (!_first.Shown) _first.Resume();
            await _first.Read(new FirstSource.Given(name, text));
            return;
        }
        string made = "";
        if (await _store.Perform(L.Get("CreationFailed"), async () =>
        {
            made = ImportPlan.Name(name, (await _store.Connection.Call(Methods.ProfileList, new Empty())).Select(p => p.Name).ToHashSet());
            await _store.Connection.Call(Methods.ProfileCreate, new NewProfile { Actor = KernelStore.Actor, Name = made, Config = text });
        })) Told?.Invoke(L.F("SavedAs", made), made);
    }
}

/// <summary>Giving one configuration to somebody: to a device nearby, or sealed through another app.</summary>
public sealed class ShareModel(KernelStore store, NearbyModel nearby, IShare share, string name)
{
    private readonly Dictionary<string, (string Said, bool? Done)> _results = [];
    private NearbyDevice? _target;
    private string? _text;
    private bool _open;

    public event Action? Changed;

    public string Name => name;
    public string Title => L.F("ShareNamed", name);
    /// <summary>The devices there are, and the one it was offered to even when that is not seen any more.</summary>
    public IReadOnlyList<NearbyDevice> Devices => _target is { } to && nearby.Devices.All(d => d.Id != to.Id) ? [.. nearby.Devices, to] : nearby.Devices;
    public string? Trouble => nearby.Trouble switch { NearbyTrouble.Denied => NearbyModel.NoNetwork, NearbyTrouble.Failed => L.Get("CannotFindNearbyDevices"), _ => null };
    /// <summary>The device whose user is asked.</summary>
    public string? Asked { get; private set; }
    /// <summary>What that one shows too, once it does.</summary>
    public string? Digits { get; private set; }
    /// <summary>How it went with a device the last time, and whether that worked; null when its user did not want it.</summary>
    public (string Said, bool? Done)? Result(string device) => _results.TryGetValue(device, out var result) ? result : null;
    /// <summary>What was sealed when this was opened: a new passphrase each time.</summary>
    public SealedShare? Sealed { get; private set; }
    /// <summary>What another app gets; null when it has to be a file.</summary>
    public string? Message => Sealed is { } made ? ShareText.Message(made.Text) : null;
    public string FileName => name + ShareText.Extension;
    public string? Error { get; private set; }
    /// <summary>The configuration was read, so it can be given away.</summary>
    public bool Ready => _text is not null;

    public async Task Open()
    {
        _open = true;
        nearby.Changed += Tell;
        nearby.Heard += Hear;
        nearby.Look(true);
        try
        {
            string text = await Whole();
            _text = text;
            Tell();
            Sealed = await share.Seal(name, text);
        }
        catch (Exception e) when (e is ShareFailure || EditDesk.Expected(e))
        {
            Error = e is ShareFailure ? e.Message : ReasonText.Of(e);
        }
        Tell();
    }

    public void Close()
    {
        if (!_open) return;
        _open = false;
        nearby.Changed -= Tell;
        nearby.Heard -= Hear;
        if (Asked is not null) nearby.Say(NearbyCommand.Cancel);
        nearby.Look(false);
    }

    private void Tell()
    {
        if (_open) Changed?.Invoke();
    }

    /// <summary>All of the configuration, also when it follows another device.</summary>
    private async Task<string> Whole()
    {
        bool current = (await store.Connection.Call(Methods.ProfileList, new Empty())).FirstOrDefault(p => p.Name == name)?.Current != false;
        var view = await (current ? store.Connection : new ProfileConnection(store.Connection, name)).Call(Methods.ConfigGet);
        if (FollowedFile.Follows(view.File.Config)) return ImportPlan.Standalone(view.Config);
        return (current ? view.File.Text : await store.Connection.Call(Methods.ProfileRead, new ProfileName { Name = name }))
            ?? ConfigText.Pretty(JsonNode.Parse(view.File.Config.GetRawText())!);
    }

    /// <summary>Offers it to a device, or takes that back.</summary>
    public void Press(NearbyDevice device)
    {
        if (_text is not { } text) return;
        bool back = Asked == device.Id;
        (Asked, Digits, _target) = (back ? null : device.Id, null, back ? null : device);
        _results.Remove(device.Id);
        // One at a time: the one before is taken back by itself.
        nearby.Say(back ? NearbyCommand.Cancel : NearbyCommand.Send(device.Id, name, text));
        Tell();
    }

    private void Hear(NearbyEvent e)
    {
        if (Asked is not { } asked) return;
        if (e is NearbyEvent.Waiting { Digits: var digits })
        {
            Digits = digits;
            return;
        }
        (string, bool?)? result = e switch
        {
            NearbyEvent.Sent => (L.Get("Sent"), true),
            NearbyEvent.Declined => (L.Get("RecipientDidNotAccept"), null),
            NearbyEvent.Failed { Why: var why } => (why, false),
            NearbyEvent.Ended => (NearbyEvent.Lost, false),
            _ => null,
        };
        if (result is not { } said) return;
        _results[asked] = said;
        (Asked, Digits) = (null, null);
    }
}
