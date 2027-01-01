using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Rivulet.Control;
using Windows.ApplicationModel.DataTransfer;

namespace Rivulet.App;

/// <summary>
/// Pairing with the computer that shows a code, then the configurations it has to follow when
/// that is what it is for; only those for a computer that was paired before.
/// </summary>
public sealed partial class JoinDialog : ContentDialog
{
    private readonly JoinModel _model;
    private readonly TextBox _code = new() { PlaceholderText = "rivulet://pair", IsSpellCheckEnabled = false }, _name = new() { IsSpellCheckEnabled = false };
    private readonly TextBlock _whose = Build.Text("", 13).Whole(), _problem = Build.Wrapping("", 12.5, Theme.Danger), _next = Build.Wrapping("", 12.5, Theme.T2);
    private readonly Grid _from;
    private readonly StackPanel _asking, _said, _list = new();
    private readonly FrameworkElement _sign = Symbol.Warning.View(38, Theme.Warning).Align(HorizontalAlignment.Center);
    private readonly ScrollViewer _listed;
    private readonly ProgressRing _busy = new() { Width = 20, Height = 20, MinWidth = 0, MinHeight = 0 };

    private JoinDialog(JoinModel model)
    {
        _model = model;
        PrimaryButtonStyle = Build.Style("AccentButtonStyle");
        _name.Text = model.Name;
        _code.Named(L.Get("PairingCode")).TextChanged += (_, _) => model.Edit(_code.Text);
        _name.Named(L.Get("NameOfThisPC")).TextChanged += (_, _) =>
        {
            model.Name = _name.Text;
            Update();
        };
        var paste = new Button { Content = L.Get("Paste") };
        paste.Click += async (_, _) =>
        {
            var there = Clipboard.GetContent();
            if (there.Contains(StandardDataFormats.Text)) _code.Text = (await there.GetTextAsync()).Trim();
        };
        _from = Build.Columns("auto,*", 8, Signs.Laptop.View(15, Theme.AccentText), _whose);
        static StackPanel Labelled(string label, params UIElement[] parts) => Build.Column(6, [Build.Text(label, 12, Theme.Caption), .. parts]);
        _asking = Build.Column(16, Labelled(L.Get("PairingCode"), Build.Columns("*,auto", 8, _code, paste), _from), Labelled(L.Get("NameOfThisPC"), _name));
        _listed = Build.Gutter(new() { Content = _list });
        _problem.IsTextSelectionEnabled = _next.IsTextSelectionEnabled = true;
        _said = Build.Column(4, _sign, _problem, _next);
        Content = new Grid { Width = 380, Height = 220, Children = { Build.Rows("*,auto", 10, new Grid { Children = { _asking, _listed, _busy.Align(HorizontalAlignment.Center) } }, _said) } };
        PrimaryButtonClick += async (_, e) =>
        {
            e.Cancel = true;
            if (_model.Device is null) await _model.Pair(); else await _model.List();
        };
        // What was asked of the other device goes on without the dialog, and nobody would see it.
        Closing += (_, e) => e.Cancel = _model.Busy && _model.Followed is null && !_model.Done;
        _model.Changed += Update;
        Opened += (_, _) =>
        {
            if (_model.WasPaired) _ = _model.List(); else _code.Focus(FocusState.Programmatic);
        };
        Update();
    }

    /// <param name="device">One that was paired before, to follow a configuration of; null to pair with one.</param>
    /// <param name="follow">It is paired with to follow one of its configurations, which it is asked for next.</param>
    public static async void Show(FrameworkElement from, AppContext app, LinkedDevice? device, bool follow = true)
    {
        if (!EditorDialog.CanOpen(from)) return;
        var model = device is null ? new JoinModel(app.Store, Environment.MachineName, follow) : new(app.Store, device);
        await new JoinDialog(model) { XamlRoot = from.XamlRoot, RequestedTheme = from.ActualTheme }.ShowAsync();
        // What was just followed is the configuration in use: its page says how current it is.
        if (model.Followed is not null) app.Go(PageKind.Config, null);
        else if (model is { Done: true, Device: { } paired }) app.Go(PageKind.Settings, SettingsPage.DeviceTarget + paired.Id);
    }

    private void Update()
    {
        static Visibility On(bool on) => on ? Visibility.Visible : Visibility.Collapsed;
        if (_model.Followed is not null || _model.Done)
        {
            Hide();
            return;
        }
        bool asking = _model.Device is null;
        Title = _model.Device?.Name ?? Words.Text(TextTable.Message, "link_enter_code");
        _asking.Visibility = On(asking);
        _asking.Opacity = _model.Busy ? 0.5 : 1;
        _asking.IsHitTestVisible = !_model.Busy;
        _whose.Text = _model.ValidCode is { } code ? DeviceLinks.CodeDevice(code) ?? "" : "";
        _from.Visibility = On(_whose.Text.Length > 0);
        _listed.Visibility = On(_model.Profiles is not null);
        _busy.IsActive = _model.Busy && _model.Fetching is null;
        _problem.Text = _model.Error ?? "";
        _next.Text = _model.Next ?? "";
        _next.Visibility = On(_model.Next is not null);
        _said.Visibility = On(_model.Error is not null);
        // With nothing else to show, the reason has the dialog to itself.
        bool alone = !asking && _model.Profiles is null;
        _sign.Visibility = On(alone);
        _problem.Foreground = (alone ? Theme.T1 : Theme.Danger).Brush;
        _problem.FontSize = alone ? 13.5 : 12.5;
        _problem.TextAlignment = _next.TextAlignment = alone ? TextAlignment.Center : TextAlignment.Left;
        _said.Spacing = alone ? 10 : 4;
        Grid.SetRow(_said, alone ? 0 : 1);
        _said.VerticalAlignment = alone ? VerticalAlignment.Center : VerticalAlignment.Bottom;
        PrimaryButtonText = asking ? L.Get("Pair") : _model.Profiles is null && _model.Error is not null ? Words.Button(ConclusionButton.RetryManaged) : "";
        IsPrimaryButtonEnabled = asking ? _model.Ready : !_model.Busy;
        DefaultButton = PrimaryButtonText.Length > 0 ? ContentDialogButton.Primary : ContentDialogButton.None;
        CloseButtonText = _model.Profiles is null || _model.WasPaired ? L.Get("Cancel") : L.Get("Done");
        if (_model.Profiles is { } profiles) List(profiles);
    }

    private void List(IReadOnlyList<LinkProfile> profiles)
    {
        _list.Children.Clear();
        if (profiles.Count == 0) _list.Children.Add(Build.Text(L.Get("NoConfiguration"), 13, Theme.Caption));
        foreach (var profile in profiles)
        {
            if (_list.Children.Count > 0) _list.Children.Add(Build.Rule());
            var words = Build.Column(1, Build.Text(profile.Name, 13.5).Whole());
            if (profile.Current) words.Children.Add(Build.Text(L.Get("InUse"), 12, Theme.Caption));
            words.VerticalAlignment = VerticalAlignment.Center;
            FrameworkElement end;
            if (_model.Fetching == profile.Name) end = new ProgressRing { Width = 16, Height = 16, MinWidth = 0, MinHeight = 0, IsActive = true };
            else if (profile.FollowedBy is { } here) end = Build.Text(Words.Join(L.Get("Following"), here == profile.Name ? null : here), 13, Theme.Caption);
            else
            {
                var follow = new Button { Content = L.Get("Follow"), IsEnabled = !_model.Busy }.Named(DeviceLinks.Follows(profile.Name));
                follow.Click += (_, _) => _ = _model.Follow(profile);
                end = follow;
            }
            var row = Build.Columns("*,auto", 12, words, end);
            row.MinHeight = 48;
            _list.Children.Add(row);
        }
    }
}
