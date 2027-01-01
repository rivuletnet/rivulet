using System.Text.Json;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Rivulet.Control;

namespace Rivulet.App;

/// <summary>
/// What an agent changed, entry by entry, and the button that puts it back. What the configuration
/// was before and after comes from what ran, which the kernel keeps.
/// </summary>
public sealed partial class AgentDialog : ContentDialog
{
    private readonly KernelStore _store;
    private readonly StackPanel _lines = Build.Column(14);
    private readonly TextBlock _when = Build.Text("", 12.5, Theme.Caption), _detail = Build.Wrapping("", 13, Theme.T2), _problem = Build.Wrapping("", 12.5, Theme.Danger);
    private AgentChange _change;
    private ulong? _read;
    private string? _error;

    private AgentDialog(KernelStore store, AgentChange change)
    {
        (_store, _change) = (store, change);
        CloseButtonText = L.Get("Close");
        var body = Build.Column(14, _when, _lines, _detail, _problem);
        body.Width = 420;
        Content = Build.Gutter(new ScrollViewer { Content = body, MaxHeight = 360 });
        PrimaryButtonClick += async (_, e) =>
        {
            // It closes once nothing is left to show.
            e.Cancel = true;
            _error = null;
            await _store.UndoAgent(_change.Id);
            TakeError();
            Fill();
        };
        Opened += (_, _) => store.Changed += Fill;
        Closed += (_, _) => store.Changed -= Fill;
        TakeError();
        Fill();
    }

    /// <summary>What went wrong with undoing is said here, not in the window behind as well.</summary>
    private void TakeError()
    {
        _error = _store.ActionError;
        _store.SetError(null);
    }

    /// <summary>Shows one over a window; nothing when it is no longer listed.</summary>
    public static async Task Open(KernelStore store, ulong id, FrameworkElement from)
    {
        if (store.AgentChanges.FirstOrDefault(c => c.Id == id) is not { } change || !EditorDialog.CanOpen(from)) return;
        await new AgentDialog(store, change) { XamlRoot = from.XamlRoot, RequestedTheme = from.ActualTheme }.ShowAsync();
    }

    private void Fill()
    {
        if (_store.AgentChanges.FirstOrDefault(c => c.Id == _change.Id) is not { } now)
        {
            // Undone here or elsewhere.
            if (_store.Status.IsOpen) Hide();
            IsPrimaryButtonEnabled = false;
            return;
        }
        _change = now;
        Title = AgentText.Title(now);
        _when.Text = Format.HourMinute(now.AtMs);
        PrimaryButtonText = now.Undoable ? L.Get("Undo") : "";
        DefaultButton = now.Undoable ? ContentDialogButton.Primary : ContentDialogButton.Close;
        IsPrimaryButtonEnabled = _store.Undoing is null;
        Say(_detail, AgentText.Detail(now));
        Say(_problem, _error ?? (now.Undoable ? null : L.Get("CannotUndoAfterSubsequentChanges")));
        if (_read != now.Generation) Read(now);
    }

    private static void Say(TextBlock block, string? text)
    {
        block.Text = text ?? "";
        block.Visibility = text is null ? Visibility.Collapsed : Visibility.Visible;
    }

    private async void Read(AgentChange c)
    {
        _read = c.Generation;
        var (from, to) = (_store.Try(Methods.ConfigGet, c.FromGeneration), _store.Try(Methods.ConfigGet, c.Generation));
        await Task.WhenAll(from, to);
        if (_read != c.Generation) return;
        _lines.Children.Clear();
        if (await from is { } before && await to is { } after)
            foreach (var section in ConfigLine.Between(before.Config, after.Config).GroupBy(l => l.Section)) _lines.Children.Add(Section(section));
        _lines.Visibility = _lines.Children.Count > 0 ? Visibility.Visible : Visibility.Collapsed;
    }

    private static StackPanel Section(IGrouping<string, ConfigLine> lines)
    {
        var column = Build.Column(6, Build.Text(lines.Key, 13.5, null, Build.Semibold));
        foreach (var line in lines)
        {
            var (symbol, tint, word) = line.Change switch
            {
                LineChange.Added => (Symbol.Add, Theme.AccentText, Words.Reason("component.added")),
                LineChange.Removed => (Symbol.Remove, Theme.Danger, L.Get("RemoveAction")),
                _ => (Symbol.Edit, Theme.T3, L.Get("EditAction")),
            };
            var text = Build.Wrapping(line.Text, 13, line.Change == LineChange.Removed ? Theme.T2 : null);
            if (line.Change == LineChange.Removed) text.TextDecorations = Windows.UI.Text.TextDecorations.Strikethrough;
            var row = Build.Columns("14,*,auto", 9, symbol.View(11, tint).Named(word), text);
            if (line.Target is { } target) row.Children.Add(Build.Row(7, Symbol.Right.View(9, Theme.T3), Build.Text(target, 13, Theme.T2)).At(column: 2));
            column.Children.Add(row);
        }
        return column;
    }
}
