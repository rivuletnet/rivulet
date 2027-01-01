using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Shapes;
using Rivulet.Control;

namespace Rivulet.App;

/// <summary>
/// The other device's configuration this one follows: whose, how current, why the newest is
/// not in use, and what was added here and has no effect, which opens to be changed.
/// </summary>
public sealed partial class FollowBar : Grid
{
    private readonly KernelStore _store;
    private readonly Action<FollowLeftOut> _edit;
    private readonly TextBlock _whose = Build.Text("", 13.5, null, Build.Medium).Whole(), _state = Build.Text("", 12.5).Whole(), _when = Build.Text("", 12.5, Theme.Caption), _error = Build.Wrapping("", 12.5, Theme.Danger);
    private readonly Ellipse _dot = new() { Width = 7, Height = 7, Fill = Theme.Ok.Brush, VerticalAlignment = VerticalAlignment.Center };
    private readonly FrameworkElement _warning = Symbol.Warning.View(12, Theme.Warning);
    private readonly ProgressRing _busy = new() { Width = 16, Height = 16, MinWidth = 0, MinHeight = 0 };
    private readonly Button _check = Small(L.Get("Check")), _stop = Small(L.Get("StopFollowingDialog")), _left;
    private readonly TextBlock _leftText = Build.Text("", 12.5, Theme.Temporary.Mix(Theme.T1, 0.45, 0));

    private static Button Small(string text) => new() { Content = text, FontSize = 12.5, Height = 28, Padding = new(12, 0, 12, 0) };

    public FollowBar(KernelStore store, Action<FollowLeftOut> edit, Action<string> stop)
    {
        (_store, _edit) = (store, edit);
        Background = Theme.Accent.Fade(0.07, 0.12).Brush;
        BorderBrush = Theme.Line.Brush;
        BorderThickness = new(0, 0, 0, 1);
        Padding = new(24, 10, 16, 10);
        _check.Click += (_, _) => _ = store.UpdateFollow();
        _stop.Click += (_, _) => { if (store.Follow is { } f) stop(f.Name); };
        _left = Build.Quiet(Build.Row(5, _leftText, Symbol.Expand.View(8, Theme.T2)), null, 6);
        _left.Margin = new(0);
        _left.Height = 28;
        _left.Click += (_, _) => Left().ShowAt(_left);
        var words = Build.Column(3, _whose, Build.Columns("auto,auto,*", 12, Build.Row(6, _dot, _warning, _state), _when), _error);
        words.VerticalAlignment = VerticalAlignment.Center;
        Children.Add(Build.Columns("20,*,auto,auto,auto,auto", 10, Signs.Followed.View(16, Theme.AccentText).Align(HorizontalAlignment.Center), words, _busy, _left, _check, _stop));
    }

    public void Show(bool on)
    {
        static Visibility On(bool on) => on ? Visibility.Visible : Visibility.Collapsed;
        var follow = on ? _store.Follow : null;
        Visibility = On(follow is not null);
        if (follow is null) return;
        ulong now = Clock.Now;
        string? problem = DeviceLinks.Problem(follow);
        bool quiet = DeviceLinks.IsQuiet(follow.State);
        _whose.Text = DeviceLinks.Follows(DeviceLinks.Source(follow.Source, follow.Name));
        _dot.Visibility = On(problem is null);
        _warning.Visibility = On(!quiet);
        _state.Text = problem ?? Words.Word("follow_state.current");
        _state.Foreground = (quiet ? Theme.T2 : Theme.Warning).Brush;
        _when.Text = Words.Join(follow.Version is { } v ? L.F("UpdatedAt", Format.Ago(v.ModifiedAtMs ?? v.ReceivedAtMs, now)) : null, follow.CheckedAtMs is { } at ? L.F("Checked", Format.Ago(at, now)) : null);
        string? next = DeviceLinks.Next(follow);
        _error.Text = _store.FollowError ?? next ?? "";
        _error.Foreground = (_store.FollowError is null ? Theme.T2 : Theme.Danger).Brush;
        _error.Visibility = On(_error.Text.Length > 0);
        _busy.IsActive = _store.FollowBusy;
        _check.IsEnabled = _stop.IsEnabled = !_store.FollowBusy && _store.Status.IsOpen;
        int left = follow.LeftOut?.Count ?? 0;
        _left.Visibility = On(left > 0);
        _leftText.Text = L.F("NotApplied", left);
    }

    private Flyout Left()
    {
        var rows = Build.Column(0);
        var flyout = Build.Flyout(400, rows, Microsoft.UI.Xaml.Controls.Primitives.FlyoutPlacementMode.BottomEdgeAlignedRight);
        foreach (var item in _store.Follow?.LeftOut ?? [])
        {
            var kind = Build.Text(item.Kind switch { FollowAdded.Node => Words.Node, FollowAdded.Subscription => Words.Subscription, _ => Words.Kind(ConclusionObjectKind.Endpoint) }, 12, Theme.Caption);
            var words = Build.Column(2, Build.Row(8, Build.Text(item.Name, 13.5), kind), Build.Text(DeviceLinks.LeftOut(item), 12, Theme.Caption).Whole());
            var row = Build.Quiet(Build.Columns("*,auto", 10, words, Symbol.Right.View(9, Theme.T3)), () =>
            {
                flyout.Hide();
                _edit(item);
            }, 8);
            row.HorizontalAlignment = HorizontalAlignment.Stretch;
            row.HorizontalContentAlignment = HorizontalAlignment.Stretch;
            row.Height = 50;
            rows.Children.Add(row);
        }
        return flyout;
    }
}
