using System.Text.Json;
using Rivulet.Control;

namespace Rivulet;

/// <summary>One pairing, from the code on screen to the device that read it. The code holds only while this is open.</summary>
public sealed class PairingModel(KernelStore store)
{
    public abstract record Phase
    {
        public sealed record Making : Phase;
        public sealed record Waiting(LinkCode Code) : Phase;
        /// <param name="Device">The identifier of the device that read the code.</param>
        public sealed record Paired(string Device) : Phase;
        public sealed record Ended(string Text) : Phase;
        public sealed record Failed(string Error) : Phase;
    }

    private bool _seen, _closed;

    public event Action? Changed;
    public Phase Now { get; private set; } = new Phase.Making();

    /// <summary>The device that read the code, once it is in the list.</summary>
    public LinkedDevice? Device => Now is Phase.Paired { Device: var id } ? store.Links?.Devices.FirstOrDefault(d => d.Id == id) : null;
    /// <summary>Why no device can reach this computer.</summary>
    public string? Problem => store.Links?.Listener?.Problem is { } p ? DeviceLinks.Text(p) : null;

    private void Turn(Phase phase)
    {
        Now = phase;
        Changed?.Invoke();
    }

    /// <summary>Asks for a code, the first or one after another ended.</summary>
    public async Task Make()
    {
        _seen = false;
        Turn(new Phase.Making());
        try
        {
            var code = await store.Connection.Call(Methods.LinkPair, new LinkPair());
            if (_closed)
            {
                await Withdraw();
                return;
            }
            Turn(new Phase.Waiting(code));
            await store.LoadLinks();
            Read();
        }
        catch (Exception e) when (e is RpcException or JsonException or IOException)
        {
            Turn(new Phase.Failed(ReasonText.Of(e)));
        }
    }

    /// <summary>Reads how the code is doing from the kernel's status, and the clock.</summary>
    public void Read()
    {
        if (Now is not Phase.Waiting { Code: var code }) return;
        if (Clock.Now >= code.ExpiresMs) Turn(new Phase.Ended(Words.Word("link_pairing.expired")));
        else if (store.Links?.Pairing is not { } pairing || pairing.ExpiresMs != code.ExpiresMs)
        {
            // Taken back or replaced by another client, or lost with the kernel that made it.
            if (_seen) Turn(new Phase.Ended(Words.Text(TextTable.Message, "link_code_withdrawn")));
        }
        else
        {
            _seen = true;
            switch (pairing.State)
            {
                case LinkPairingState.Paired when pairing.Device is { } id: Turn(new Phase.Paired(id)); break;
                case LinkPairingState.Expired or LinkPairingState.Locked: Turn(new Phase.Ended(Words.Word("link_pairing", pairing.State.Name()))); break;
            }
        }
    }

    /// <summary>The dialog is gone: so is a code nobody read, one still being made included.</summary>
    public async Task Close()
    {
        _closed = true;
        if (Now is Phase.Waiting) await Withdraw();
    }

    private Task Withdraw() => store.Try(Methods.LinkCancelPairing);
}

/// <summary>
/// Pairing with the device that shows a code, then the configurations it has to follow; the
/// pairing alone when that is all that was asked for, and only the configurations for one that
/// was paired before.
/// </summary>
public sealed class JoinModel
{
    /// <summary>The other device may have to be dialled first.</summary>
    private static readonly TimeSpan Patience = TimeSpan.FromSeconds(40);

    private readonly KernelStore _store;

    public event Action? Changed;

    /// <summary>The device was paired before.</summary>
    public bool WasPaired { get; }
    public LinkedDevice? Device { get; private set; }
    /// <summary>Null until read.</summary>
    public IReadOnlyList<LinkProfile>? Profiles { get; private set; }
    public string Code { get; private set; } = "";
    /// <summary>What the other device calls this one.</summary>
    public string Name { get; set; }
    public bool Busy { get; private set; }
    public string? Error { get; private set; }
    /// <summary>What to do about the error, when that is known.</summary>
    public string? Next { get; private set; }
    /// <summary>The configuration being fetched to follow.</summary>
    public string? Fetching { get; private set; }
    /// <summary>The configuration followed, by its name here.</summary>
    public string? Followed { get; private set; }

    private readonly bool _follow;

    /// <param name="follow">It is paired with to follow one of its configurations.</param>
    public JoinModel(KernelStore store, string name, bool follow) => (_store, Name, _follow) = (store, name, follow);
    public JoinModel(KernelStore store, LinkedDevice device) => (_store, Name, Device, WasPaired) = (store, "", device, true);

    /// <summary>Paired, and nothing more was asked for.</summary>
    public bool Done => Device is not null && !WasPaired && !_follow;

    public string? ValidCode => DeviceLinks.Code(Code);
    public bool Ready => !Busy && Device is null && ValidCode is not null && Name.Trim().Length > 0;

    public void Edit(string text)
    {
        if (Busy || text == Code) return;
        Code = text;
        (Error, Next) = (ValidCode is not null || DeviceLinks.BeginsCode(text) ? null : Words.Reason("link.code_invalid"), null);
        Changed?.Invoke();
    }

    public Task Pair() => !Ready ? Task.CompletedTask : Run(async () =>
    {
        var joined = await _store.Connection.Call(Methods.LinkJoin, new LinkJoin { Code = ValidCode!, Name = Name.Trim(), Follow = _follow }, Patience);
        (Device, Profiles) = (joined.Device, joined.Profiles);
        await _store.LoadLinks();
    });

    /// <summary>Asks the device what it has.</summary>
    public Task List() => Device is not { } device || Busy ? Task.CompletedTask : Run(async () => Profiles = await _store.Connection.Call(Methods.LinkProfiles, new LinkTarget { Device = device.Id }, Patience));

    /// <summary>
    /// Follows a configuration of the device as a new one here, called as it is there unless
    /// that is taken, and uses it from then on, as importing one does.
    /// </summary>
    public async Task Follow(LinkProfile profile)
    {
        if (Device is not { } device || Busy || profile.FollowedBy is not null) return;
        Fetching = profile.Name;
        await Run(async () =>
        {
            var taken = (await _store.Connection.Call(Methods.ProfileList, new Empty())).Select(p => p.Name).ToHashSet();
            // A name kept for the kernel's own use gives way to the device's.
            string name = ImportPlan.Name(profile.Name, taken, device.Name);
            Followed = (await _store.Connection.Call(Methods.FollowStart, new FollowStart { Device = device.Id, Profile = profile.Name, Name = name == profile.Name ? null : name, Select = true }, Patience)).Name;
        });
    }

    private async Task Run(Func<Task> body)
    {
        (Busy, Error, Next) = (true, null, null);
        Changed?.Invoke();
        try
        {
            await body();
        }
        catch (Exception e) when (e is RpcException or JsonException or IOException)
        {
            (Error, Next) = (ReasonText.Of(e), ReasonText.Next(e));
        }
        (Busy, Fetching) = (false, null);
        Changed?.Invoke();
    }
}
