using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Automation;
using Microsoft.UI.Xaml.Controls;
using Rivulet.Control;

namespace Rivulet.App;

/// <summary>A tunnel: this device's end of it, and its peers with their last handshakes.</summary>
public sealed partial class WireGuardPage : Page
{
    private readonly EndpointsModel _model;
    private readonly EndpointHeading _heading;
    private readonly PeerList<WireGuardView.Peer> _list;
    private readonly Details _details = new();
    private readonly TextBlock _peer = Build.Text("", 17, null, Build.Semibold), _flows = Build.Text("", 12, Theme.Caption);
    private readonly PeerTraffic _traffic = new(0);
    private readonly Button _fill = new() { Content = "填写…", Style = Build.Style("AccentButtonStyle") };
    private readonly StackPanel _numbers;
    private readonly Ticker _clock;
    private string _name = "";

    public WireGuardPage(AppContext app) : base(app)
    {
        _model = app.Endpoints;
        _traffic.HorizontalAlignment = HorizontalAlignment.Right;
        _flows.HorizontalAlignment = HorizontalAlignment.Right;
        _numbers = Build.Column(3, _traffic, _flows);
        _numbers.VerticalAlignment = VerticalAlignment.Center;
        _fill.Click += (_, _) => EndpointDialog.Edit(this, app, _name);
        _heading = new(Signs.WireGuard, null, new Grid { Children = { _numbers, _fill.Align(HorizontalAlignment.Right) } }, () => EndpointDialog.Edit(this, app, _name));
        var inspector = Build.Column(18, Build.Columns("*,auto", 8, _peer, Build.IconButton(Symbol.Close, "关闭", () => _list!.CloseInspector(), 11, 28)), _details);
        _list = new("对端", [PeerScope.All, PeerScope.Online, PeerScope.Offline], room => new TunnelRow(room), p => p.PublicKey, inspector, null, Menu);
        _list.Changed += Fill;
        Padding = new(18, 14, 18, 18);
        Children.Add(Build.Rows("auto,*", 16, _heading, _list));
        _clock = new(TimeSpan.FromSeconds(3), () => _ = _model.Refresh(wireGuard: true));
    }

    /// <param name="target">The endpoint's name.</param>
    protected override void Open(object? target)
    {
        string name = target as string ?? _name;
        if (name != _name)
        {
            _name = name;
            _list.Selected = null;
            _list.Scope = PeerScope.All;
            _list.Search = "";
        }
        _model.Changed += Fill;
        _clock.Start();
        _ = _model.Refresh(wireGuard: true);
        Fill();
    }

    protected override void Close()
    {
        _model.Changed -= Fill;
        _clock.Stop();
    }

    public override void Find() => _list.Find();

    private void Fill()
    {
        if (_model.WireGuard(_name) is not { } w) return;
        _heading.Show(w.Status, !w.Works ? Theme.Reject : w.Error is not null ? Theme.Danger : w.Running ? Theme.Ok : Theme.T4,
            w.Addresses.FirstOrDefault(), w.Works ? $"端口 {w.Port?.ToString() ?? "自动"}" : "缺" + string.Join(L.Get("ListSeparator"), w.Missing.Select(Title)), w.Error);
        _fill.Visibility = w.Works ? Visibility.Collapsed : Visibility.Visible;
        _numbers.Visibility = w.Running ? Visibility.Visible : Visibility.Collapsed;
        _traffic.Show(w.Traffic?.DownloadedBytes, w.Traffic?.UploadedBytes);
        _flows.Text = w.Traffic is { } t ? $"{t.ActiveFlows} 条连接" : "";
        _list.Show(w.Directory(_list.Search, _list.Scope), w.Peers.Count);
        if (w.Peers.FirstOrDefault(p => p.PublicKey == _list.Selected) is { } chosen) Show(chosen);
    }

    private string Title(string field) => Store.Catalog.DeviceFields.FirstOrDefault(f => f.Name == field)?.Title ?? field;

    private void Show(WireGuardView.Peer p)
    {
        _peer.Text = WireGuardKey.Short(p.PublicKey);
        List<Detail> peer = [new("公钥", p.PublicKey, Copy: true)];
        if (p.Endpoint is { } endpoint) peer.Add(new(Words.Kind(ConclusionObjectKind.Endpoint), endpoint, Copy: true));
        peer.Add(new("预共享密钥", p.PreShared ? "有" : "无"));
        peer.Add(new("保活", p.Keepalive is { } k ? $"每 {k} 秒" : "不发"));
        if (p.Reserved is { } reserved) peer.Add(new("保留字节", reserved));
        _details.Show(
        [
            new("对端", peer),
            new("允许的地址", [.. p.Allowed.Select(a => new Detail("", a))]),
            new("状态",
            [
                new(L.Get("Connect"), State(p), p.Online == true ? Theme.Ok.Mix(Theme.T1, 0.34, 0.1) : Theme.T3), new("最近握手", p.Live?.LastHandshakeMs is { } at ? Format.Ago(at, Clock.Now) : "—"),
                new("接收", p.Live is { } r ? Format.Bytes(r.RxBytes) : "—"), new("发送", p.Live is { } s ? Format.Bytes(s.TxBytes) : "—"),
            ]),
        ]);
    }

    internal static string State(WireGuardView.Peer p) => p.Online switch { true => "在线", false => "离线", null => "状态未知" };

    private static MenuFlyout Menu(WireGuardView.Peer p) => new()
    {
        Items = { Build.Item("复制公钥", () => Build.Copy(p.PublicKey), Symbol.Copy), Build.Item("复制端点", () => Build.Copy(p.Endpoint ?? ""), null, p.Endpoint is not null) },
    };
}

/// <summary>A peer of a tunnel: where it is, what it is let through, and when it last shook hands.</summary>
public sealed partial class TunnelRow : Grid, IRow<WireGuardView.Peer>
{
    private readonly PeerList<WireGuardView.Peer>.Room _room;
    private readonly TextBlock _name = Build.Text("", 13, null, Build.Medium), _line = Build.Text("", 11.5, Theme.Caption), _state = Build.Text("", 12.5), _shaken = Build.Text("", 11.5, Theme.Caption);
    private readonly PeerTraffic _traffic = new();

    public TunnelRow(PeerList<WireGuardView.Peer>.Room room)
    {
        _room = room;
        Height = 46;
        var names = Build.Column(1, _name, _line);
        names.VerticalAlignment = VerticalAlignment.Center;
        _state.HorizontalAlignment = _shaken.HorizontalAlignment = HorizontalAlignment.Right;
        var state = Build.Column(1, _state, _shaken);
        state.VerticalAlignment = VerticalAlignment.Center;
        state.MinWidth = 104;
        var row = Build.Columns("24,*,auto,auto", 12, Signs.Server.View(18, Theme.T2).Align(HorizontalAlignment.Left), names, _traffic, state);
        row.Margin = new(8, 0, Build.Bar, 0);
        Children.Add(row);
    }

    public void Show(WireGuardView.Peer p)
    {
        _name.Text = p.Title;
        string allowed = string.Join(L.Get("ListSeparator"), p.Allowed);
        _line.Text = p.Endpoint is not null && _room.Width >= 480 ? Words.Join(WireGuardKey.Short(p.PublicKey), allowed) : allowed;
        ToolTipService.SetToolTip(_line, allowed);
        _state.Text = WireGuardPage.State(p);
        _state.Foreground = (p.Online == true ? Theme.Ok.Mix(Theme.T1, 0.34, 0.1) : Theme.T3).Brush;
        _shaken.Text = p.Handshake(Clock.Now) ?? "";
        _shaken.Visibility = _shaken.Text.Length > 0 ? Visibility.Visible : Visibility.Collapsed;
        _traffic.Visibility = _room.Width >= 600 ? Visibility.Visible : Visibility.Collapsed;
        _traffic.Show(p.Live?.RxBytes, p.Live?.TxBytes);
        AutomationProperties.SetName(this, $"{_name.Text}，{_state.Text}，{_shaken.Text}");
    }
}
