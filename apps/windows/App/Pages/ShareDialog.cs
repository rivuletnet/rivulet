using System.Runtime.InteropServices;
using Microsoft.UI.Windowing;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Controls.Primitives;
using Microsoft.UI.Xaml.Input;
using Microsoft.UI.Xaml.Media;
using Microsoft.Windows.Storage.Pickers;
using Rivulet.Control;

namespace Rivulet.App;

/// <summary>A configuration for somebody else: the devices nearby, and a sealed copy for any other app.</summary>
public sealed partial class ShareDialog : ContentDialog
{
    internal static readonly FontFamily Code = (FontFamily)Application.Current.Resources["CodeFont"];

    private readonly ShareModel _model;
    private readonly StackPanel _list = new();
    private readonly Dictionary<string, NearbyRow> _rows = [];
    private readonly Grid _none;
    private readonly TextBlock _trouble = Build.Wrapping("", 13, Theme.Danger), _problem = Build.Wrapping("", 12.5, Theme.Danger);
    private readonly TextBlock _passphrase = Build.Text("", 16);
    private readonly Grid _apart;
    private readonly Button _send = new() { Content = L.Get("Send"), MinWidth = 88 }, _copy = new() { Content = L.Get("Copy"), MinWidth = 88 }, _save = new() { Content = L.Get("SaveToFile") };

    private ShareDialog(ShareModel model)
    {
        _model = model;
        Title = model.Title;
        CloseButtonText = L.Get("Done");
        _passphrase.FontFamily = Code;
        _none = Build.Columns("*,auto", 12, Build.Wrapping(L.Get("NearbyImportHint"), 13, Theme.Caption), new ProgressRing { Width = 16, Height = 16, MinWidth = 0, MinHeight = 0 });
        _none.MinHeight = NearbyRow.Tall;
        _none.Padding = new(14, 0, 14, 0);
        _trouble.Margin = new(14, 14, 14, 14);
        _none.VerticalAlignment = VerticalAlignment.Top;
        // Room for two from the start: a dialog that grows moves its rows from under the pointer.
        var near = Build.Card(new ScrollViewer { Content = new Grid { Children = { _list, _none, _trouble } }, MinHeight = NearbyRow.Tall * 2, MaxHeight = NearbyRow.Tall * 4 }, "Tile");
        _apart = Build.Columns("auto,*", 14, Build.Copyable(_passphrase), Build.Wrapping(L.Get("ShareThePassphraseSeparately"), 12.5, Theme.Caption));
        _apart.Margin = new(4, 0, 0, 0);
        _send.Click += (_, _) => Try(() =>
        {
            Outbox.Send(_model, Window);
            return Task.CompletedTask;
        });
        _copy.Click += (_, _) => Try(async () =>
        {
            await Outbox.Copy(_model);
            _copy.Content = L.Get("ClipboardCopied");
            await Task.Delay(1400);
            _copy.Content = L.Get("Copy");
        });
        _save.Click += (_, _) => Try(Save);
        static TextBlock Heading(string text) => Build.Text(text, 14, null, Build.Semibold);
        Content = new Grid
        {
            Width = 400,
            Children = { Build.Column(20, Build.Column(8, Heading(L.Get("Nearby")), near), Build.Column(10, Heading(L.Get("SendToAnotherApp")), _apart, new Wrap { Children = { _send, _copy, _save } }, _problem)) },
        };
        _model.Changed += Update;
        Opened += async (_, _) => await _model.Open();
        Closed += (_, _) =>
        {
            _model.Changed -= Update;
            _model.Close();
        };
        Update();
    }

    private AppWindow Window => AppWindow.GetFromWindowId(XamlRoot.ContentIslandEnvironment.AppWindowId);

    public static async void Show(FrameworkElement from, AppContext app, string profile)
    {
        if (!EditorDialog.CanOpen(from)) return;
        Outbox.Clear();
        await new ShareDialog(new(app.Store, app.Nearby, app.Share, profile)) { XamlRoot = from.XamlRoot, RequestedTheme = from.ActualTheme }.ShowAsync();
    }

    private async void Try(Func<Task> act)
    {
        string? wrong = null;
        try
        {
            await act();
        }
        catch (Exception e) when (e is IOException or UnauthorizedAccessException or COMException)
        {
            wrong = e.Message;
        }
        Say(wrong);
    }

    private async Task Save()
    {
        var picker = new FileSavePicker(XamlRoot.ContentIslandEnvironment.AppWindowId)
        {
            SuggestedFileName = _model.FileName, DefaultFileExtension = ShareText.Extension, FileTypeChoices = { ["Rivulet"] = [ShareText.Extension] },
        };
        if (await picker.PickSaveFileAsync() is { } picked) await File.WriteAllTextAsync(picked.Path, _model.Sealed!.Text);
    }

    private void Say(string? wrong)
    {
        _problem.Text = wrong ?? _model.Error ?? "";
        _problem.Visibility = _problem.Text.Length > 0 ? Visibility.Visible : Visibility.Collapsed;
    }

    private void Update()
    {
        static Visibility On(bool on) => on ? Visibility.Visible : Visibility.Collapsed;
        var devices = _model.Devices;
        // A row stays the same while its device does: one that is replaced under the pointer loses its click.
        foreach (string gone in _rows.Keys.Except(devices.Select(d => d.Id)).ToList())
        {
            _list.Children.Remove(_rows[gone]);
            _rows.Remove(gone);
        }
        foreach (var device in devices)
        {
            if (!_rows.TryGetValue(device.Id, out var row)) _list.Children.Add(_rows[device.Id] = row = new(() => _model.Press(device)));
            row.Show(device, _model.Asked == device.Id, _model.Digits, _model.Result(device.Id));
            row.IsEnabled = _model.Ready;
        }
        _trouble.Text = _model.Trouble ?? "";
        _trouble.Visibility = On(devices.Count == 0 && _model.Trouble is not null);
        _none.Visibility = On(devices.Count == 0 && _model.Trouble is null);
        _passphrase.Text = _model.Sealed?.Passphrase ?? "";
        _apart.Opacity = _model.Sealed is null ? 0 : 1;
        _send.IsEnabled = _copy.IsEnabled = _save.IsEnabled = _model.Sealed is not null;
        Say(null);
    }
}

/// <summary>A device nearby, and how it stands with what it was offered.</summary>
public sealed partial class NearbyRow : UserControl
{
    public static readonly double Tall = 52 * Math.Max(1, Build.TextScale);

    private readonly Border _icon = new(), _end = new() { Width = 16 };
    private readonly TextBlock _name = Build.Text("", 13.5).Whole(), _state = Build.Text("", 12, Theme.Caption).Whole(), _digits = Build.Text("", 20, null, Build.Semibold);
    private LinkPlatform? _platform;

    public NearbyRow(Action press)
    {
        _digits.FontFamily = ShareDialog.Code;
        _digits.CharacterSpacing = 60;
        var words = Build.Column(1, _name, _state);
        words.VerticalAlignment = VerticalAlignment.Center;
        var button = Build.Quiet(Build.Columns("22,*,auto,16", 12, _icon, words, _digits, _end), press, 14);
        (button.Margin, button.Height) = (new(0), Tall);
        Content = button;
        IsTabStop = false;
    }

    public void Show(NearbyDevice device, bool asked, string? digits, (string Said, bool? Done)? result)
    {
        if (_platform != device.Platform) _icon.Child = DevicesCard.Icon((_platform = device.Platform).Value, 17, Theme.T2);
        _name.Text = device.Name;
        _state.Text = asked ? L.Get("WaitingForTheRecipient") : result?.Said ?? "";
        _state.Foreground = (result is { Done: false } ? Theme.Danger : Theme.Caption).Brush;
        _state.Visibility = _state.Text.Length > 0 ? Visibility.Visible : Visibility.Collapsed;
        _digits.Text = asked ? digits ?? "" : "";
        _digits.Visibility = _digits.Text.Length > 0 ? Visibility.Visible : Visibility.Collapsed;
        _end.Child = asked ? Symbol.Close.View(12, Theme.T3) : result is { Done: true } ? Symbol.Check.View(14, Theme.Ok) : null;
    }
}

/// <summary>Where a configuration is added: that somebody nearby can give one. Its line is kept free while there is nothing to say.</summary>
public sealed partial class NearbyNote : Grid
{
    public NearbyNote(NearbyModel nearby)
    {
        var text = Build.Text("", 12, Theme.Caption);
        Children.Add(text);
        void Fill() => (text.Text, text.Foreground) = (nearby.Note ?? "", (nearby.Lost ? Theme.Danger : Theme.Caption).Brush);
        Loaded += (_, _) =>
        {
            nearby.Changed -= Fill;
            nearby.Changed += Fill;
            Fill();
        };
        Unloaded += (_, _) => nearby.Changed -= Fill;
    }
}

/// <summary>
/// Asks about what another device offers, whatever else is open: a dialog of the user's own
/// stays under it as it is.
/// </summary>
public sealed class OfferLayer
{
    private readonly NearbyModel _nearby;
    private readonly FrameworkElement _root;
    private readonly Action _asking;
    private string? _shown;
    private ContentDialog? _dialog;

    /// <param name="asking">Told before it asks.</param>
    public OfferLayer(NearbyModel nearby, Lifetime life, FrameworkElement root, Action asking)
    {
        (_nearby, _root, _asking) = (nearby, root, asking);
        life.Hears(Update, on => nearby.Changed += on, on => nearby.Changed -= on);
    }

    private void Update()
    {
        var offer = _nearby.Offer;
        if (offer?.Offer == _shown) return;
        _shown = offer?.Offer;
        _dialog?.Hide();
        if (offer is null) return;
        _asking();
        Ask(offer);
    }

    private async void Ask(NearbyEvent.Offered offer)
    {
        var digits = Build.Text(offer.Digits, 32, null, Build.Semibold).Align(HorizontalAlignment.Center);
        (digits.FontFamily, digits.CharacterSpacing) = (ShareDialog.Code, 120);
        var same = Build.Wrapping(L.Get("ConfirmMatchingNumbers"), 13, Theme.T2);
        same.HorizontalAlignment = HorizontalAlignment.Center;
        var dialog = _dialog = new ContentDialog
        {
            RequestedTheme = _root.ActualTheme, Title = offer.Name.Length > 0 ? L.F("WantsToShareWithYou", offer.Device, offer.Name) : L.F("WantsToShareAConfigurationWithYou", offer.Device),
            Content = new Grid { Width = 340, Children = { Build.Column(10, digits, same) } },
            PrimaryButtonText = L.Get("Accept"), CloseButtonText = L.Get("Decline"), DefaultButton = ContentDialogButton.Primary,
        };
        // Only a dialog in a layer of its own comes over another one; it does not darken the rest itself.
        var ground = new Grid { Background = (Brush)Application.Current.Resources["ContentDialogSmokeFill"], Width = _root.ActualWidth, Height = _root.ActualHeight, Children = { dialog } };
        var layer = new Popup { XamlRoot = _root.XamlRoot, Child = ground, IsOpen = true };
        void Fit(object sender, SizeChangedEventArgs e) => (ground.Width, ground.Height) = (e.NewSize.Width, e.NewSize.Height);
        _root.SizeChanged += Fit;
        // Under it everything goes on where it was.
        var focused = FocusManager.GetFocusedElement(_root.XamlRoot) as Microsoft.UI.Xaml.Controls.Control;
        var said = await dialog.ShowAsync(ContentDialogPlacement.InPlace);
        _root.SizeChanged -= Fit;
        layer.IsOpen = false;
        focused?.Focus(FocusState.Programmatic);
        if (_dialog == dialog) _dialog = null;
        // Taken back, or another one is there: nothing to answer.
        if (_nearby.Offer?.Offer == offer.Offer) _nearby.Answer(said == ContentDialogResult.Primary);
    }
}
