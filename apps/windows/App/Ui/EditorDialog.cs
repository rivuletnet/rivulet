using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Input;
using Microsoft.UI.Xaml.Media;
using Rivulet.Control;
using Box = Microsoft.UI.Xaml.Controls.Control;

namespace Rivulet.App;

/// <summary>
/// A change to the configuration in a form: under it stand how long it holds, what still keeps
/// it from being saved, and what it would do.
/// </summary>
public abstract partial class EditorDialog : ContentDialog
{
    private const int Shown = 4;

    private readonly EditSession _session;
    private readonly string _action;
    private readonly double _width;
    private readonly TextBlock _said = Build.Wrapping("", 12.5);
    private readonly StackPanel _ways = new() { Spacing = 5 };
    private readonly ScrollViewer _more;
    private readonly Grid _holder = new();
    private readonly Grid _form;
    private readonly TextBlock _question = Build.Wrapping("", 14);
    private readonly string _title;
    private bool _leaving;

    protected KernelStore Store => _session.Desk.Store;
    public bool Saved { get; private set; }
    /// <summary>What to go on with once this dialog is closed, instead of saving.</summary>
    protected Action? Next { get; private set; }
    /// <summary>Whether there is a change to talk about.</summary>
    protected virtual bool Dirty => _session.Touched;
    /// <summary>Whether closing would lose something typed.</summary>
    protected virtual bool Loses => Dirty;

    /// <summary>What else the change alters because it names the same thing.</summary>
    protected virtual IReadOnlyList<string> Follows => [];

    /// <param name="keep">Whether the change can go into the file; otherwise it only holds for a while.</param>
    protected EditorDialog(EditSession session, string title, string action, double width, bool keep)
    {
        (_session, _action, _width) = (session, action, width);
        Title = _title = title;
        CloseButtonText = L.Get("Cancel");
        DefaultButton = ContentDialogButton.Primary;
        PrimaryButtonStyle = Build.Style("AccentButtonStyle");
        Resources["ContentDialogMaxWidth"] = width + 100;
        Life[] lives = keep ? [Life.HalfHour, Life.Hour, Life.Day, Life.Always] : [Life.HalfHour, Life.Hour, Life.Day];
        if (!keep) session.Life = Life.Hour;
        var life = SchemaForm.Pick([.. lives.Select(l => ($"{l}", l.Label()))], $"{session.Life}", key => _session.Life = Enum.Parse<Life>(key)).Named(L.Get("Keep"));
        var foot = Build.Columns("auto,136,*", 12, Build.Text(L.Get("Keep"), 13, Theme.Caption), life, _said);
        foot.MinHeight = 34;
        // How long a change holds is a matter of the configuration in use.
        if (!Store.Runs) foreach (var part in foot.Children.Cast<FrameworkElement>().Take(2)) part.Visibility = Visibility.Collapsed;
        if (!Store.Runs) foot.ColumnDefinitions[1].Width = GridLength.Auto;
        _more = new() { Content = _ways, MaxHeight = 116 };
        Build.Gutter(_more);
        _form = Build.Rows("*,auto,auto", 12, _holder, _more, foot);
        Content = new Grid { Children = { _form, _question } };
        PrimaryButtonClick += (_, e) =>
        {
            e.Cancel = true;
            Save();
        };
        Closing += (_, e) =>
        {
            if (_session.Question is not null)
            {
                // Back to the form, with everything that was typed.
                e.Cancel = true;
                _session.Decline();
                return;
            }
            if (Saved || Next is not null || _leaving || !Loses) return;
            // The next press means it.
            e.Cancel = true;
            _leaving = true;
            Update();
        };
        _session.Changed += Update;
        Opened += (_, _) => _session.Touch();
        Closed += (_, _) => _session.Changed -= Update;
    }

    /// <summary>Puts the form in, or another one in its place.</summary>
    protected void Lay(FrameworkElement form, bool scrolls = true)
    {
        _holder.Width = _width;
        if (scrolls) form = Build.Gutter(new() { Content = form, VerticalScrollBarVisibility = ScrollBarVisibility.Auto });
        Put(form, _holder);
    }

    /// <summary>Puts a part of the form in, or another one in its place. What stands beside it stays as it is.</summary>
    protected void Put(FrameworkElement part, Grid place)
    {
        if (Stop(place) is { } at)
            part.Loaded += (_, _) => DispatcherQueue.TryEnqueue(Microsoft.UI.Dispatching.DispatcherQueuePriority.Low, () => Stops(place).ElementAtOrDefault(at)?.Focus(FocusState.Pointer));
        place.Children.Clear();
        place.Children.Add(part);
        Update();
    }

    /// <summary>
    /// Which control of a part that is about to go has the focus: the one in its place takes it over,
    /// or it would leave the dialog for the page under it.
    /// </summary>
    private int? Stop(Grid place)
    {
        if (XamlRoot is null || FocusManager.GetFocusedElement(XamlRoot) is not Box focused) return null;
        // The open list of a choice has the focus itself.
        if (ItemsControl.ItemsControlFromItemContainer(focused) is { } list) focused = list;
        return Stops(place).IndexOf(focused) is >= 0 and var at ? at : null;
    }

    private static List<Box> Stops(DependencyObject from)
    {
        var found = new List<Box>();
        for (int i = 0; i < VisualTreeHelper.GetChildrenCount(from); i++)
        {
            var child = VisualTreeHelper.GetChild(from, i);
            if (child is Box { IsTabStop: true } control) found.Add(control);
            found.AddRange(Stops(child));
        }
        return found;
    }

    /// <summary>The form changed.</summary>
    protected void Touch()
    {
        _leaving = false;
        _session.Touch();
    }

    /// <summary>Closes this and does something else.</summary>
    protected void Leave(Action next)
    {
        Next = next;
        Hide();
    }

    private void Update()
    {
        bool asks = _session.Question is not null;
        Title = asks ? Words.Text(TextTable.Message, "customize_title") : _title;
        _question.Text = _session.Question ?? "";
        _question.Width = _width;
        _question.Visibility = asks ? Visibility.Visible : Visibility.Collapsed;
        _form.Visibility = asks ? Visibility.Collapsed : Visibility.Visible;
        PrimaryButtonText = asks ? L.Get("Change") : _action;
        CloseButtonText = _leaving && !asks ? L.Get("DiscardChanges") : L.Get("Cancel");
        IsPrimaryButtonEnabled = _session.Ready && _session.Error is null;
        _holder.IsHitTestVisible = !_session.Busy;
        var (text, tint) = _session.Error is { } error ? (error, Theme.Danger)
            : _leaving ? (L.Get("UnsavedChanges"), Theme.Warning)
            : (Dirty ? _session.Problem ?? (_session.Route is { } route ? RouteText.Count(route) : _session.Effect ?? (_session.Plan is null || !Store.Runs ? null : L.Get("ExistingConnectionsAreUnaffected"))) : null) is { } said ? (said, Theme.Caption) : ("", Theme.Caption);
        _said.Text = text;
        _said.Foreground = tint.Brush;
        _ways.Children.Clear();
        if (_session.Route is { Changed.Count: > 0 } changed)
        {
            var all = RouteText.Changes(Store, changed);
            foreach (var (what, change, times) in all.Take(all.Count > Shown ? Shown - 1 : Shown))
                _ways.Children.Add(Build.Columns("*,auto,30", 12, Build.Text(what, 12.5), Build.Text(change, 12.5, Theme.AccentText), Build.Text(times > 1 ? $"×{times}" : "", 12, Theme.Caption)));
            if (all.Count > Shown) _ways.Children.Add(Build.Text(L.F("More", all.Count - Shown + 1), 12.5, Theme.Caption));
        }
        if (_session.Problem is null && Follows is { Count: > 0 } follows)
        {
            _ways.Children.Add(Build.Text(L.Count("AlsoUpdateReference", follows.Count), 12.5, Theme.Caption));
            foreach (string place in follows) _ways.Children.Add(Build.Row(9, Symbol.Link.View(12, Theme.T3), Build.Text(place, 12.5)));
        }
        _more.Visibility = _ways.Children.Count > 0 ? Visibility.Visible : Visibility.Collapsed;
    }

    private async void Save()
    {
        Saved = await (_session.Question is null ? _session.Save() : _session.Agree());
        if (Saved) Hide();
    }

    /// <summary>One dialog at a time is all the framework allows.</summary>
    public static bool CanOpen(FrameworkElement from) =>
        from.XamlRoot is { } root && !VisualTreeHelper.GetOpenPopupsForXamlRoot(root).Any(p => p.Child is ContentDialog);

    /// <summary>Shows the dialog over an element's window, then whatever it asked for.</summary>
    /// <returns>Whether the change was made.</returns>
    public async Task<bool> Open(FrameworkElement from)
    {
        if (!CanOpen(from)) return false;
        (XamlRoot, RequestedTheme) = (from.XamlRoot, from.ActualTheme);
        await ShowAsync();
        Next?.Invoke();
        return Saved;
    }
}

/// <summary>Asks before a provider's configuration becomes the user's own.</summary>
public static class CustomizeDialog
{
    /// <param name="consequence">What becomes of its rules and nodes.</param>
    public static async Task<bool> Ask(FrameworkElement from, string consequence)
    {
        if (!EditorDialog.CanOpen(from)) return false;
        var text = Build.Wrapping(consequence, 14);
        text.Width = 380;
        return await new ContentDialog
        {
            XamlRoot = from.XamlRoot, RequestedTheme = from.ActualTheme, Title = Words.Text(TextTable.Message, "customize_title"), Content = text,
            PrimaryButtonText = L.Get("Change"), CloseButtonText = L.Get("Cancel"), DefaultButton = ContentDialogButton.Primary, PrimaryButtonStyle = Build.Style("AccentButtonStyle"),
        }.ShowAsync() == ContentDialogResult.Primary;
    }
}

/// <summary>Asks before a change that has no form: what stands in its way, and what it would do.</summary>
public sealed partial class ChangeDialog : EditorDialog
{
    protected override bool Loses => false;

    private ChangeDialog(EditDesk desk, Edit edit, string title, string action, bool keep, IReadOnlyList<string> obstacles, bool routes, string says = "")
        : base(new(desk, () => edit, () => obstacles.Count > 0 ? L.Get("UpdateTheseReferencesFirst") : null, routes), title, action, 420, keep)
    {
        DefaultButton = ContentDialogButton.Close;
        PrimaryButtonStyle = Build.Style("DefaultButtonStyle");
        var list = Build.Column(6);
        if (says.Length > 0) list.Children.Add(Build.Wrapping(says));
        foreach (string o in obstacles) list.Children.Add(Build.Row(9, Symbol.Link.View(12, Theme.T3), Build.Wrapping(o)));
        Lay(list);
    }

    /// <summary>Removes a component after asking.</summary>
    public static Task<bool> Remove(FrameworkElement from, KernelStore store, string section, string name)
    {
        var desk = new EditDesk(store);
        var removal = section == "rule_sets" ? null : Removal.Look(store, section, name);
        IReadOnlyList<string> obstacles = removal?.Places ?? (section == "rule_sets" ? RuleSetDraft.Uses(store, name) : []);
        return new ChangeDialog(desk, Removal.Of(store, section, name), L.F("ConfirmDelete", (section == "groups" ? Nodes.GroupLabel(name) : name)), L.Get("Delete"), desk.CanKeep(section, name), obstacles, false,
            // What stands in the way is listed by itself.
            obstacles.Count > 0 ? removal?.Empty ?? "" : removal?.Says ?? "").Open(from);
    }

    /// <summary>Asks about a change to the rules by what it does to the connections there were.</summary>
    public static Task<bool> Ask(FrameworkElement from, KernelStore store, Edit edit, string title, string action)
    {
        var desk = new EditDesk(store);
        return new ChangeDialog(desk, edit, title, action, desk.CanKeep(edit), [], true).Open(from);
    }
}
