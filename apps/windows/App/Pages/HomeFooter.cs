using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Automation;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Shapes;
using Rivulet.Control;

namespace Rivulet.App;

/// <summary>The network the device is on and how direct connections do, with the kernel's own figures at the end.</summary>
public sealed partial class HomeFooter : Grid
{
    /// <summary>`IPv6` with a dot: green when it works, the warning color when it cannot be reached.</summary>
    private sealed class Family
    {
        private readonly string _name;
        private readonly Ellipse _dot = new() { Width = 6, Height = 6, VerticalAlignment = VerticalAlignment.Center };
        private readonly TextBlock _label;
        public readonly StackPanel View;

        public Family(string name)
        {
            _name = name;
            _label = Build.Text(name, 12);
            View = Build.Row(6, _dot, _label);
        }

        public void Show(FamilyState state)
        {
            View.Visibility = state == FamilyState.Unused ? Visibility.Collapsed : Visibility.Visible;
            _dot.Visibility = state == FamilyState.Handled ? Visibility.Collapsed : Visibility.Visible;
            _dot.Fill = (state == FamilyState.Unreachable ? Theme.Reject : Theme.Ok).Brush;
            _label.Text = state == FamilyState.Handled ? _name + L.Get("BypassedSuffix") : _name;
            _label.Foreground = (state == FamilyState.Handled ? Theme.Caption : Theme.T1).Brush;
        }
    }

    private readonly AppContext _app;
    private readonly HomeModel _model;
    private readonly Button _network, _runtime;
    private readonly Grid _identity;
    private readonly ContentControl _symbol = new() { IsTabStop = false, VerticalAlignment = VerticalAlignment.Center };
    private readonly TextBlock _name = Build.Text("", 13, null, Build.Medium).Whole(), _direct = Build.Text("", 13.5, null, Build.Medium), _usual = Build.Text("", 11.5, Theme.Caption);
    private readonly TextBlock _memory = Build.Text("", 12, Theme.Caption), _uptime = Build.Text("", 12, Theme.Caption);
    private readonly Family _v4 = new("IPv4"), _v6 = new("IPv6");
    private readonly Meter _meter = new(88);
    private readonly Grid _body, _left;
    private readonly StackPanel _right;
    private HomeReadings? _readings;
    private (NetworkKind?, bool)? _drawn;
    private bool _narrow;

    public HomeFooter(AppContext app, HomeModel model)
    {
        (_app, _model) = (app, model);
        _identity = Build.Columns("auto,auto,auto", 8, _symbol, _name, Symbol.Right.View(8, Theme.Faint));
        _left = Build.Columns("auto,auto,auto", 12, _identity, _v4.View, _v6.View);
        _right = Build.Row(12, Build.Text(Words.Direct, 12, Theme.Caption), _direct.Margin(-5, 0, 0, 0), _meter, _usual);
        _network = Build.Quiet(Build.Columns("*,auto", 12, _left, _right), NetworkDetails);
        _network.Height = 32;
        _runtime = Build.Quiet(Build.Row(11, _memory, Divider(11), _uptime), RuntimeDetails);
        _runtime.Height = 30;
        _body = Build.Columns("*,auto,auto", 19, _network, Divider(16), _runtime);
        Children.Add(Build.Card(_body));
    }

    private static Border Divider(double height) => new() { Width = 1, Height = height, Background = Theme.Rail.Brush, VerticalAlignment = VerticalAlignment.Center };

    public void Arrange(HomeLayout layout)
    {
        Height = layout.Footer;
        _narrow = layout.Narrow;
        _body.Margin = new(layout.ContentInset, 0, layout.ContentInset, 0);
        _body.ColumnSpacing = _narrow ? 13 : 19;
        _meter.Width = _narrow ? 64 : 88;
        _name.MaxWidth = Math.Max(80, _body.ActualWidth * 0.24);
    }

    public void Update(HomeReadings readings)
    {
        _readings = readings;
        var n = readings.Network;
        bool problem = readings.NetworkNotes.Any(x => x.Tone == HomeTone.Orange);
        if (_drawn != (n.Identity?.Kind, problem))
        {
            _drawn = (n.Identity?.Kind, problem);
            _symbol.Content = Signs.Of(n.Identity?.Kind).View(15, problem ? Theme.Reject : Theme.Caption);
        }
        _name.Text = n.Name ?? L.Get("UnknownNetwork");
        _v4.Show(n.Ipv4);
        _v6.Show(n.Ipv6);
        Build.Figure(_direct, n.Direct is { } d ? Format.Ms(d.Median) : "—", 11);
        double top = Math.Max(n.Direct?.Median ?? 0, n.Direct?.Reference ?? 0);
        _meter.Show(n.Direct, Math.Max(100, Math.Ceiling(top / 50) * 50), Theme.LegLocal);
        _usual.Text = n.Direct?.Reference is { } usual ? L.Get("TypicalPrefix") + Format.Ms(usual) : "";
        _usual.Visibility = _narrow || _usual.Text.Length == 0 ? Visibility.Collapsed : Visibility.Visible;
        _memory.Text = L.Get("Memory") + Memory;
        _uptime.Text = Uptime is { } up ? L.Get("UptimePrefix") + up : "";
        AutomationProperties.SetName(_network, Words.Join(_name.Text, L.Get("DirectLatencyPrefix") + (n.Direct is { } m ? Format.Ms(m.Median) : "—")));
        AutomationProperties.SetName(_runtime, L.F("CommaPair", _memory.Text, _uptime.Text));
    }

    private string Memory => _model.Stats is { ResidentBytes: > 0 and var bytes } ? Format.Bytes(bytes) : "—";
    private string? Uptime => _app.Store.ActiveSince is { } at ? Format.Elapsed(at, Clock.Now) : null;

    private void NetworkDetails()
    {
        if (_readings is not { } r) return;
        var n = r.Network;
        var details = Build.Column(9);
        var flyout = Build.Flyout(340, details, Microsoft.UI.Xaml.Controls.Primitives.FlyoutPlacementMode.TopEdgeAlignedLeft);
        // An input method does not reach a box in a popup with a window of its own.
        flyout.Grounded(inside: true);
        void Fact(string name, string value) => details.Children.Add(Build.Fact(name, value));
        if (n.Identity is { } id)
        {
            var name = new TextBox { Text = NetworkNames.Given(id) ?? "", PlaceholderText = _app.Store.NetworkFallback(id), Header = L.Get("NetworkName"), IsSpellCheckEnabled = false }.Watched();
            void Save()
            {
                if (name.Text.Trim() != (NetworkNames.Given(id) ?? "")) _ = _app.Store.RenameNetwork(id.Id, name.Text);
            }
            name.KeyDown += (_, e) =>
            {
                if (Composing.IsActive || e.Key != Windows.System.VirtualKey.Enter) return;
                flyout.Hide();
            };
            flyout.Closed += (_, _) => Save();
            details.Children.Add(name);
        }
        else details.Children.Add(Build.Text(L.Get("UnknownNetwork"), 14, null, Build.Semibold));
        details.Children.Add(Build.Rule());
        Fact(L.Get("DirectLatency"), n.Direct is { } d ? Format.Ms(d.Median) : "—");
        if (n.Direct?.Reference is { } usual) Fact(L.Get("Typical"), Format.Ms(usual));
        if (n.Share is { } share) Fact(L.Get("DirectTrafficShareInTheLastMinutes"), Format.Percent(share));
        Fact(L.Get("DirectConnectionsInTheLastMinutes"), $"TCP {n.TcpFlows}   UDP {n.UdpFlows}");
        foreach (var note in r.NetworkNotes)
            details.Children.Add(Build.Wrapping(note.Line, 12.5, note.Tone == HomeTone.Orange ? Theme.Warning : Theme.Caption));
        flyout.ShowAt(_network);
    }

    private void RuntimeDetails()
    {
        var details = Build.Column(9);
        if (Uptime is { } up) details.Children.Add(Build.Fact(L.Get("Uptime"), up));
        details.Children.Add(Build.Fact(L.Get("CoreResidentMemory"), Memory));
        details.Children.Add(Build.Fact(L.Get("AppMemoryUsage"), Format.Bytes(Environment.WorkingSet)));
        if (_app.Store.Info is { } info) details.Children.Add(Build.Fact(L.Get("CoreVersion"), info.Version));
        Build.Flyout(260, details, Microsoft.UI.Xaml.Controls.Primitives.FlyoutPlacementMode.TopEdgeAlignedRight).ShowAt(_runtime);
    }
}
