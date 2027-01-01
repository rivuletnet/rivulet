using System.Globalization;
using System.Text;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Rivulet.Control;
using Path = Microsoft.UI.Xaml.Shapes.Path;

namespace Rivulet.App;

/// <summary>The code a phone scans, until it does; then who it was, and what it may do here. A device without a camera gets it as text.</summary>
public sealed partial class PairingDialog : ContentDialog
{
    private readonly KernelStore _store;
    private readonly PairingModel _model;
    private readonly ToggleSwitch _follow, _look;
    private readonly TextBlock _wrong = Build.Wrapping("", 12.5, Theme.Danger);
    private bool _filling;
    private readonly Grid _body = new() { Width = 300, Height = 276 };
    private readonly TextBlock _left = Build.Text("", 13, Theme.T2);
    private readonly Ticker _clock;
    private PairingModel.Phase? _laid;

    private PairingDialog(KernelStore store)
    {
        (_store, _model) = (store, new(store));
        _follow = Switch("link_allow_follow", store.LetFollow);
        _look = Switch("link_lets_look", store.LetLook);
        Title = Words.Text(TextTable.Message, "link_add");
        Content = _body;
        PrimaryButtonClick += async (_, e) =>
        {
            e.Cancel = true;
            if (_model.Now is not PairingModel.Phase.Waiting { Code.Code: var code })
            {
                await _model.Make();
                return;
            }
            Build.Copy(code);
            PrimaryButtonText = L.Get("Copied");
            await Task.Delay(1400);
            if (_model.Now is PairingModel.Phase.Waiting) PrimaryButtonText = Words.Text(TextTable.Message, "link_copy_code");
        };
        _clock = new(TimeSpan.FromMilliseconds(500), () =>
        {
            _model.Read();
            Tell();
        });
        _model.Changed += Lay;
        store.Changed += _model.Read;
        store.Changed += Allowed;
        Opened += (_, _) =>
        {
            _clock.Start();
            _ = _model.Make();
        };
        Closed += async (_, _) =>
        {
            _clock.Stop();
            store.Changed -= _model.Read;
            store.Changed -= Allowed;
            await _model.Close();
        };
        Lay();
    }

    public static async void Show(FrameworkElement from, KernelStore store)
    {
        if (EditorDialog.CanOpen(from)) await new PairingDialog(store) { XamlRoot = from.XamlRoot, RequestedTheme = from.ActualTheme }.ShowAsync();
    }

    private void Tell()
    {
        if (_model.Now is not PairingModel.Phase.Waiting { Code.ExpiresMs: var until }) return;
        _left.Text = _model.Problem ?? Words.Text(TextTable.Word, "link_pairing.waiting", new Dictionary<string, string> { ["left"] = DeviceLinks.Left(until, Clock.Now) });
        _left.Foreground = (_model.Problem is null ? Theme.T2 : Theme.Danger).Brush;
        _left.TextWrapping = TextWrapping.Wrap;
        _left.TextAlignment = TextAlignment.Center;
    }

    private void Lay()
    {
        if (ReferenceEquals(_laid, _model.Now)) return;
        _laid = _model.Now;
        _body.Children.Clear();
        PrimaryButtonText = _laid switch
        {
            PairingModel.Phase.Waiting => Words.Text(TextTable.Message, "link_copy_code"), PairingModel.Phase.Ended => Words.Text(TextTable.Message, "link_new_code"),
            PairingModel.Phase.Failed => Words.Button(ConclusionButton.RetryManaged), _ => "",
        };
        CloseButtonText = _laid is PairingModel.Phase.Paired ? L.Get("Done") : L.Get("Cancel");
        DefaultButton = _laid is PairingModel.Phase.Ended or PairingModel.Phase.Failed ? ContentDialogButton.Primary : _laid is PairingModel.Phase.Paired ? ContentDialogButton.Close : ContentDialogButton.None;
        FrameworkElement shown = _laid switch
        {
            PairingModel.Phase.Waiting { Code.Code: var code } => Build.Column(16, Code(code).Align(HorizontalAlignment.Center), _left.Align(HorizontalAlignment.Center)),
            PairingModel.Phase.Paired => Paired(),
            PairingModel.Phase.Ended { Text: var text } => Message(Symbol.QrCode, Theme.T3, text),
            PairingModel.Phase.Failed { Error: var text } => Message(Symbol.Warning, Theme.Danger, text),
            _ => new ProgressRing { Width = 24, Height = 24 },
        };
        _body.Children.Add(shown.Align(HorizontalAlignment.Center));
        Tell();
    }

    private static StackPanel Message(Symbol symbol, Tint tint, string text)
    {
        var said = Build.Wrapping(text, 13, Theme.T2);
        said.TextAlignment = TextAlignment.Center;
        return Build.Column(14, symbol.View(38, tint), said);
    }

    private ToggleSwitch Switch(string name, Func<string, bool, Task> let)
    {
        var control = new ToggleSwitch { OnContent = "", OffContent = "", MinWidth = 0, Width = 40, VerticalAlignment = VerticalAlignment.Center };
        control.Toggled += (_, _) =>
        {
            if (!_filling && _model.Device is { } device) _ = let(device.Id, control.IsOn);
        };
        return control.Named(Words.Text(TextTable.Message, name));
    }

    /// <summary>What the device may do here, as the kernel has it.</summary>
    private void Allowed()
    {
        if (_model.Device is not { } device) return;
        _filling = true;
        (_follow.IsOn, _look.IsOn) = (device.MayFollow == true, device.Access is not null);
        _filling = false;
        _wrong.Text = _store.LinkError ?? "";
        _wrong.Visibility = _wrong.Text.Length > 0 ? Visibility.Visible : Visibility.Collapsed;
    }

    private StackPanel Paired()
    {
        var device = _model.Device;
        static Grid Line(string name, ToggleSwitch control)
        {
            var row = Build.Columns("*,auto", 12, Build.Text(Words.Text(TextTable.Message, name), 13.5), control);
            row.Height = 44;
            row.Padding = new(14, 0, 14, 0);
            return row;
        }
        Allowed();
        var who = Build.Column(8, DevicesCard.Icon(device?.Platform ?? LinkPlatform.Ios, 48, Theme.T2), Build.Text(device?.Name ?? "", 16, null, Build.Semibold).Align(HorizontalAlignment.Center),
            Build.Row(6, Symbol.Check.View(13, Theme.Ok), Build.Text(Words.Word("link_pairing.paired"), 13, Theme.T2)).Align(HorizontalAlignment.Center));
        var may = Build.Card(new StackPanel { Children = { Line("link_allow_follow", _follow), Build.Rule().Margin(14, 0, 14, 0), Line("link_lets_look", _look) } });
        var all = Build.Column(20, who, may, _wrong);
        all.Width = 280;
        return all;
    }

    /// <summary>The code on white, in the dark too: a camera needs the light around it. Every module is the same whole number of pixels.</summary>
    private Border Code(string text)
    {
        const double side = 220, quiet = 16;
        var plate = new Border { Width = side, Height = side, CornerRadius = new(8), Background = Theme.CodePaper.Brush, BorderBrush = Theme.Line.Brush, BorderThickness = new(1) }.Named(L.Get("QRCode"));
        if (QrCode.Of(text) is not { } code) return plate;
        double scale = XamlRoot?.RasterizationScale ?? 1, module = Math.Max(1, Math.Floor((side - quiet) * scale / code.Size)) / scale;
        var runs = new StringBuilder();
        for (int y = 0; y < code.Size; y++)
            for (int x = 0; x < code.Size; x++)
            {
                if (!code[x, y]) continue;
                int from = x;
                while (x < code.Size && code[x, y]) x++;
                runs.Append(CultureInfo.InvariantCulture, $"M{from * module},{y * module} H{x * module} V{(y + 1) * module} H{from * module} Z ");
            }
        plate.Child = new Path { Data = Symbols.Geometry(runs.ToString()), Fill = Theme.CodeInk.Brush, Width = code.Size * module, Height = code.Size * module }.Align(HorizontalAlignment.Center);
        return plate;
    }
}
