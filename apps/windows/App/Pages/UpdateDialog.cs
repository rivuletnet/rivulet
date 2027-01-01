using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Rivulet.Control;

namespace Rivulet.App;

/// <summary>The newer version that is here: what changed in it, and putting it in place.</summary>
public sealed partial class UpdateDialog : ContentDialog
{
    private readonly SoftwareUpdate _update;
    private readonly TextBlock _said = Build.Wrapping("", 13, Theme.Danger);
    private readonly ProgressRing _ring = new() { Width = 16, Height = 16, MinWidth = 0, MinHeight = 0, Margin = new(0, 0, 10, 0) };
    private readonly Grid _state;
    private bool _put;

    /// <param name="holds">Whether something is changed and not saved, which is asked about on its page.</param>
    private UpdateDialog(SoftwareUpdate update, AppRelease release, Func<bool> holds)
    {
        _update = update;
        var icon = new Border { Width = 40, Height = 40, CornerRadius = new(8), Background = Theme.T1.Fade(0.06, 0.09).Brush, Child = Signs.Rivulet.View(22, Theme.T1).Align(HorizontalAlignment.Center) };
        Title = Build.Row(14, icon, Build.Text($"Rivulet {release.Version}", 20, null, Build.Semibold));
        var notes = Build.Column(8);
        foreach (var line in NoteLine.Of(release.Summary)) notes.Children.Add(Line(line, notes.Children.Count > 0));
        _state = Build.Columns("auto,*", 0, _ring, _said).Margin(0, 14, 0, 0);
        var body = Build.Rows("*,auto", 0, Build.Gutter(new ScrollViewer { Content = notes, MaxHeight = 300 }), _state);
        body.Width = 420;
        Content = body;
        DefaultButton = ContentDialogButton.Primary;
        PrimaryButtonStyle = Build.Style("AccentButtonStyle");
        PrimaryButtonClick += (sender, e) =>
        {
            _put = holds();
            if (_put) return;
            _ = _update.Install();
            // Installing shows here how it goes; the installer has a window of its own.
            e.Cancel = Stays(_update);
        };
        Closing += (_, e) => e.Cancel = _update.Busy;
        Opened += (_, _) =>
        {
            _update.Changed += Fill;
            Fill();
        };
        Closed += (_, _) => _update.Changed -= Fill;
        Fill();
    }

    protected override void OnApplyTemplate()
    {
        base.OnApplyTemplate();
        // Only now there is a button to turn off.
        Fill();
    }

    private static FrameworkElement Line(NoteLine line, bool follows)
    {
        if (line.Kind == NoteKind.Heading)
        {
            var heading = Build.Wrapping(line.Text, 14).Margin(0, follows ? 6 : 0, 0, 0);
            heading.FontWeight = Build.Semibold;
            return heading;
        }
        var text = Build.Wrapping(line.Text, 13.5);
        if (line.Kind == NoteKind.Text) return text;
        var row = Build.Columns("auto,*", 9, Build.Text("•", 13.5, Theme.T3), text);
        ((FrameworkElement)row.Children[0]).VerticalAlignment = VerticalAlignment.Top;
        return row;
    }

    private static bool Stays(SoftwareUpdate update) => update.Busy || update.Error is not null;

    private void Fill()
    {
        if (!Stays(_update) && _update.Release is null)
        {
            // It is this version now, or was taken back.
            Hide();
            return;
        }
        // The label of a button that is there goes on being read while it cannot be pressed.
        PrimaryButtonText = !_update.Installs ? L.Get("OpenInstaller") : _update.Error is not null ? Words.Text(TextTable.Button, "retry_managed") : L.Get("UpdateAction");
        CloseButtonText = L.Get("UpdateLater");
        IsPrimaryButtonEnabled = _update.CanInstall;
        if (GetTemplateChild("CloseButton") is Button close) close.IsEnabled = !_update.Busy;
        _ring.IsActive = _update.Busy;
        _ring.Visibility = _update.Busy ? Visibility.Visible : Visibility.Collapsed;
        _said.Text = _update.Busy ? L.Get("Updating") : _update.Error is { } error ? L.F("UpdateFailed", error) : _update.NeedsConsent ? L.Get("LicenseTermsHaveChanged") : "";
        _said.Foreground = (_update.Error is null ? Theme.Caption : Theme.Danger).Brush;
        _state.Visibility = _said.Text.Length > 0 ? Visibility.Visible : Visibility.Collapsed;
    }

    /// <summary>Shows it over a window.</summary>
    /// <param name="go">The user pressed the button already, before a page asked.</param>
    /// <returns>Whether a page has to ask first.</returns>
    public static async Task<bool> Open(FrameworkElement from, SoftwareUpdate update, AppRelease release, Func<bool> holds, bool go)
    {
        var dialog = new UpdateDialog(update, release, holds) { XamlRoot = from.XamlRoot, RequestedTheme = from.ActualTheme };
        if (go)
        {
            _ = update.Install();
            if (!Stays(update)) return false;
        }
        await dialog.ShowAsync();
        return dialog._put;
    }
}

/// <summary>Beside the app's version: how the update stands, and what can be done about it now.</summary>
public sealed partial class UpdateState : StackPanel
{
    private readonly AppContext _app;
    private readonly TextBlock _text = Build.Text("", 12, Theme.Caption);
    private readonly Button _act = new() { Padding = new(10, 3, 10, 4), MinHeight = 0, FontSize = 12.5, HorizontalAlignment = HorizontalAlignment.Right };

    public UpdateState(AppContext app)
    {
        _app = app;
        (Spacing, VerticalAlignment, _text.HorizontalAlignment) = (4, VerticalAlignment.Center, HorizontalAlignment.Right);
        Children.Add(_text);
        Children.Add(_act);
        _act.Click += (_, _) => Act();
    }

    private void Act()
    {
        var update = _app.Update;
        switch (update.Look?.Stage)
        {
            case UpdateStage.Ready or UpdateStage.Failed: _app.ShowUpdate(); break;
            case UpdateStage.Found or UpdateStage.Incomplete: _ = update.Download(); break;
            case UpdateStage.Downloading: _ = update.Cancel(); break;
            default: _ = update.Check(); break;
        }
    }

    public void Fill()
    {
        var update = _app.Update;
        Visibility = update.Look is null ? Visibility.Collapsed : Visibility.Visible;
        if (update.Look is not { } look) return;
        _text.Text = look.Text ?? "";
        _text.Visibility = look.Text is null ? Visibility.Collapsed : Visibility.Visible;
        _act.Content = look.Stage switch
        {
            UpdateStage.Ready or UpdateStage.Failed => L.Get("Update"),
            UpdateStage.Found or UpdateStage.Incomplete => Words.Text(TextTable.Message, "update.download"),
            UpdateStage.Downloading => L.Get("Cancel"),
            _ => L.Get("CheckForUpdates"),
        };
        _act.IsEnabled = update.CanAsk && look.Stage != UpdateStage.Checking;
    }
}
