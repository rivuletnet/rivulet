using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Rivulet.Control;

namespace Rivulet.App;

/// <summary>What Tailscale does, over the button to log in. It stays while the browser has the login page, and closes when somebody has logged in.</summary>
public sealed partial class TailscaleDialog : ContentDialog
{
    private readonly EndpointsModel _model;
    private readonly TailscaleJoin _join;
    private readonly ProgressRing _busy = new() { Width = 16, Height = 16, MinWidth = 0, MinHeight = 0 };
    private readonly TextBlock _state = Build.Text("", 13, Theme.T2);
    private readonly StackPanel _waiting;
    private bool _asked;

    private TailscaleDialog(EndpointsModel model, string? existing)
    {
        (_model, _join) = (model, new(model, existing));
        Title = "Tailscale";
        PrimaryButtonText = Words.Text(TextTable.Button, "login");
        CloseButtonText = L.Get("Cancel");
        DefaultButton = ContentDialogButton.Primary;
        PrimaryButtonStyle = Build.Style("AccentButtonStyle");
        _waiting = Build.Row(8, _busy, _state);
        Content = new Grid { Width = 380, Children = { Build.Rows("auto,22", 16, Build.Wrapping(Words.Text(TextTable.Message, "tailscale_about"), 14), _waiting) } };
        PrimaryButtonClick += async (_, e) =>
        {
            e.Cancel = true;
            _asked = true;
            _model.Store.SetError(null);
            var work = _join.LogIn();
            Update();
            await work;
            Update();
        };
        _model.Changed += Update;
        Closed += (_, _) => _model.Changed -= Update;
        Update();
    }

    /// <summary>The endpoint somebody logged in to, or null when they went away without.</summary>
    /// <param name="existing">The endpoint there already, for one that only lacks its login.</param>
    public static async Task<string?> Show(FrameworkElement from, EndpointsModel model, string? existing = null)
    {
        if (!EditorDialog.CanOpen(from)) return null;
        var dialog = new TailscaleDialog(model, existing) { XamlRoot = from.XamlRoot, RequestedTheme = from.ActualTheme };
        await dialog.ShowAsync();
        return await dialog._join.Leave() ? dialog._join.Name : null;
    }

    private void Update()
    {
        if (_join.Done)
        {
            Hide();
            return;
        }
        IsPrimaryButtonEnabled = !_join.Busy;
        string? error = _asked && !_join.Busy ? _model.Store.ActionError : null;
        _busy.IsActive = _asked && error is null;
        _busy.Visibility = _busy.IsActive ? Visibility.Visible : Visibility.Collapsed;
        _waiting.Visibility = _asked ? Visibility.Visible : Visibility.Collapsed;
        _state.Text = error ?? TailnetText.State(_join.State ?? TailscaleState.Starting);
        _state.Foreground = (error is null ? Theme.T2 : Theme.Danger).Brush;
    }
}
