using System.Diagnostics;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Automation;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Controls.Primitives;
using Microsoft.UI.Xaml.Documents;
using Microsoft.UI.Xaml.Media;
using Rivulet.Control;
using Windows.ApplicationModel.DataTransfer;

namespace Rivulet.App;

/// <summary>The configuration in use, or another one looked at: what it holds, its text and its history.</summary>
public sealed partial class ConfigPage : Page
{
    private readonly ConfigModel _model;
    private readonly Segments<bool> _views = new(L.Get("Show"), [(false, L.Get("Overview")), (true, L.Get("Raw"))], false);
    private readonly ProfileStrip _strip;
    private readonly UseButton _use;
    private readonly Button _add, _more;
    private readonly Border _sign = new();
    private readonly StackPanel _single;
    private readonly TextBlock _name = Build.Text("", 16, null, Build.Semibold), _state = Build.Text("", 12, Theme.Caption);
    private readonly NoticeBar _changed;
    private readonly ProviderCard _provider;
    private readonly FollowBar _followed;
    private readonly ConfigOverview _overview;
    private readonly CodeEditor _editor = new();
    private readonly DraftBar _draft;
    private readonly Grid _text;
    private readonly ProgressRing _reading = Build.Reading(22);
    private readonly TextBlock _why = Build.Wrapping("", 13);
    private readonly StackPanel _unread;
    private readonly Grid _head, _body;
    /// <summary>How long what showed stands while another configuration is read, before the page says that it reads.</summary>
    private readonly Ticker _patience;
    private bool _stands;
    private int _version = -1;
    private string? _drafted;

    public ConfigPage(AppContext app) : base(app)
    {
        _model = new(app.Store);
        _strip = new(_model, async name => { if (name != _model.Shown && await Leave()) _model.Look(name); }, MoreMenu);
        _single = Build.Row(9, _sign, _name);
        _use = new(new() { Style = Build.Style("AccentButtonStyle"), Height = 32, Padding = new(12, 0, 12, 0) }, async () => _model.Looking is { } looked && await _model.Use(looked), Leave);
        _add = Build.IconButton(Symbol.Add, L.Get("NewOrImport"), null, 13);
        _add.Click += (_, _) => AddMenu().ShowAt(_add, new FlyoutShowOptions { Placement = FlyoutPlacementMode.BottomEdgeAlignedRight });
        _more = Build.IconButton(Symbol.More, L.Get("MoreOptions"), null, 14);
        _more.Click += (_, _) => MoreMenu(_model.Shown).ShowAt(_more, new FlyoutShowOptions { Placement = FlyoutPlacementMode.BottomEdgeAlignedRight });
        var bar = Build.Row(2, _add, _more);
        _head = Build.Columns("auto,*,auto,auto,auto", 14, _single, _state, _use, _views, bar.Align(HorizontalAlignment.Right));
        _head.Padding = new(24, 0, 16, 0);
        _views.Picked += _ => Fill();

        _changed = new(L.Get("ApplyFile"), async () => { if (await Leave()) await _model.ApplyFile(); });
        _provider = new(() => _ = _model.UpdateManaged(), Customize, name => _ = _model.UpdateSource(name), FollowAgain, Correct);
        _followed = new(app.Store, Mend, StopFollowing);
        _overview = new(app, _model, Compare, TakeBack, FollowAgain);
        _editor.Edited += _model.Draft.Edit;
        _draft = new(_model.Draft, _editor);
        _text = Build.Rows("*,auto", 0, _editor, _draft);
        var save = Build.Key(Windows.System.VirtualKey.S, Windows.System.VirtualKeyModifiers.Control, () => _ = _model.Draft.Save());
        _text.KeyboardAccelerators.Add(save);
        _text.KeyboardAcceleratorPlacementMode = Microsoft.UI.Xaml.Input.KeyboardAcceleratorPlacementMode.Hidden;
        (_why.TextAlignment, _why.IsTextSelectionEnabled) = (TextAlignment.Center, true);
        _unread = Build.Column(6, _why, Build.Link(Words.Button(ConclusionButton.RetryManaged), _model.Again).Align(HorizontalAlignment.Center));
        _unread.MaxWidth = 460;
        _body = Build.Rows("auto,auto,auto,*", 0, _changed, _followed, _provider, new Grid { Children = { _overview, _text, _reading.Align(HorizontalAlignment.Center), _unread.Align(HorizontalAlignment.Center) } });
        RowDefinitions.Add(new() { Height = GridLength.Auto });
        RowDefinitions.Add(new() { Height = new(50) });
        RowDefinitions.Add(new());
        Children.Add(_strip);
        Children.Add(_head.At(row: 1));
        Children.Add(Build.Sheet(_body).At(row: 2));

        _patience = new(TimeSpan.FromMilliseconds(400), () =>
        {
            _stands = false;
            Fill();
            // It has been waited for already.
            _reading.Opacity = 1;
        });

        AllowDrop = true;
        DragOver += (_, e) =>
        {
            if (!e.DataView.Contains(StandardDataFormats.StorageItems)) return;
            e.AcceptedOperation = DataPackageOperation.Copy;
            e.DragUIOverride.Caption = L.Get("Import");
        };
        Drop += async (_, e) =>
        {
            if (e.DataView.Contains(StandardDataFormats.StorageItems) && (await e.DataView.GetStorageItemsAsync()).OfType<Windows.Storage.StorageFile>().FirstOrDefault() is { } file)
            {
                // The keyboard stays with the window the file came from otherwise.
                Native.Raise(Microsoft.UI.Windowing.AppWindow.GetFromWindowId(XamlRoot.ContentIslandEnvironment.AppWindowId));
                Import(file.Path);
            }
        };
    }

    /// <summary>Opens the page with the import dialog.</summary>
    public const string ImportTarget = "import";
    /// <summary>The same, with a file in it.</summary>
    public sealed record ImportFile(string Path);

    protected override void Open(object? target)
    {
        _model.Changed += Fill;
        _model.Draft.Changed += Draft;
        Store.Changed += Fill;
        _model.Open();
        if (target is "text") _views.Value = true;
        else if (target is ImportTarget or ImportFile)
        {
            if (IsLoaded) Import((target as ImportFile)?.Path); else Loaded += Once;
        }
        else if (target is VersionAim aim)
        {
            _views.Value = false;
            if (!_model.Draft.Dirty) _model.Seek(aim);
        }
        else if (target is string name && !_model.Draft.Dirty) _model.Look(name);
        Fill();

        void Once(object sender, RoutedEventArgs e)
        {
            Loaded -= Once;
            Import((target as ImportFile)?.Path);
        }
    }

    protected override void Close()
    {
        _model.Changed -= Fill;
        _model.Draft.Changed -= Draft;
        Store.Changed -= Fill;
        _patience.Stop();
        _model.Close();
    }

    protected override void Age()
    {
        // What is on its way in says it when it is there.
        if (!_stands) return;
        Supplied(Store.Status.IsOpen && !_model.Busy);
        _overview.Age();
    }

    public override void Find()
    {
        _views.Value = true;
        Fill();
        _editor.Find();
    }

    /// <summary>The text shown as it is being edited.</summary>
    private void Draft()
    {
        var draft = _model.Draft;
        if (draft.Version != _version)
        {
            _editor.Load(draft.Text, _version >= 0 && draft.Profile == _drafted);
            (_version, _drafted) = (draft.Version, draft.Profile);
        }
        _editor.IsReadOnly = draft.ReadOnly;
        _editor.Mark(draft.Issues.Select(i => i.Line).OfType<int>().ToHashSet());
        _draft.Show();
    }

    public override bool Keeps => _model.Draft.Dirty;

    /// <summary>Whether what was typed can go: nothing was, or the user gives it up.</summary>
    public override async Task<bool> Leave()
    {
        if (!_model.Draft.Dirty) return true;
        if (!EditorDialog.CanOpen(this) || await Dialog(L.Get("DiscardUnsavedChanges"), null, L.Get("Discard"), ContentDialogButton.Close).ShowAsync() != ContentDialogResult.Primary) return false;
        _model.Draft.Discard();
        return true;
    }

    private void Fill()
    {
        static Visibility On(bool on) => on ? Visibility.Visible : Visibility.Collapsed;
        bool open = Store.Status.IsOpen, able = open && !_model.Busy, inUse = _model.InUse, ready = _model.View is not null && (inUse || _model.LookedText is not null), text = _views.Value;
        var profile = _model.Profiles.FirstOrDefault(p => p.Name == _model.Shown);
        bool wrong = !ready && _model.Unread is not null, reads = !ready && open && !wrong;
        // Configurations are the kernel's: without it none can be read, chosen or added.
        _strip.Show(open);
        _body.IsHitTestVisible = !reads;
        if (reads && _stands)
        {
            // What showed goes when all that takes its place is there.
            _editor.IsReadOnly = true;
            if (!_patience.Runs) _patience.Start();
            return;
        }
        _patience.Stop();
        _stands = ready;
        // Until the first is read there is nothing to say of it.
        (_head.Opacity, _head.IsHitTestVisible) = reads && _model.View is null ? (0, false) : (1, true);
        _name.Text = _model.Shown ?? L.Get("CurrentConfiguration");
        if (_signed != Signs.Of(profile)) _sign.Child = (_signed = Signs.Of(profile)).View(16, Theme.AccentText);
        // The strip above names it.
        _single.Visibility = On(_model.Profiles.Count <= 1);
        _state.Margin = new(_model.Profiles.Count <= 1 ? 0 : -14, 0, 0, 0);
        _state.Text = _model.View is null ? "" : Words.Join(inUse ? Store.State == RunState.Running ? L.Get("InUse") : L.Get("Stopped") : Words.Text(TextTable.Message, "profile_unused"), open ? DeviceLinks.Followed(_model.Shown, Store.Links) : null);
        _use.Show(!inUse, able);
        _add.IsEnabled = open;
        _changed.Show(inUse ? _model.FileNotice : null, null, able);
        Supplied(able);
        _reading.IsActive = reads;
        _reading.Visibility = On(_reading.IsActive);
        _why.Text = wrong ? L.F("ReadFailure", _model.Unread) : "";
        _unread.Visibility = On(wrong);
        _overview.Visibility = On(ready && !text);
        _text.Visibility = On(ready && text);
        if (ready && !text) _overview.Show();
        if (ready && text) Draft();
    }

    /// <summary>Where it comes from.</summary>
    private void Supplied(bool able)
    {
        _provider.Show(_model, _stands, able);
        _followed.Show(_model.InUse);
    }

    private Symbol? _signed;

    // Menus

    private MenuFlyout AddMenu()
    {
        var menu = new MenuFlyout { Items = { Build.Item(L.Get("ImportDialog"), () => Import(null), Symbol.Import), Build.Item(Words.Text(TextTable.Message, "guide_follow") + "…", () => JoinDialog.Show(this, App, null), Signs.Followed), new MenuFlyoutSeparator(), Build.Item(L.Get("BlankConfiguration"), () => Ask(L.Get("BlankConfigurationTitle"), L.Get("New"), "", _model.Blank), Signs.Config) } };
        if (_model.Shown is { } name) menu.Items.Add(Copying(name));
        return menu;
    }

    private MenuFlyoutItem Copying(string name) => Build.Item(L.F("Duplicate", name), () => Ask(L.Get("DuplicateConfiguration"), L.Get("Copy"), ImportPlan.Unique(name, _model.Names), to => _model.Copy(name, to)), Symbol.Copy);

    private MenuFlyout MoreMenu(string? name)
    {
        var menu = new MenuFlyout();
        if (_model.InUse && name == _model.Shown && _model.Path is { } path)
        {
            bool there = File.Exists(path);
            menu.Items.Add(Build.Item(L.Get("OpenFile"), () => Shell(path), Symbol.Open, there));
            menu.Items.Add(Build.Item(L.Get("ShowInFolder"), () => Shell("explorer.exe", $"/select,\"{path}\""), Symbol.Folder, there));
            menu.Items.Add(Build.Item(L.Get("CopyPath"), () => Build.Copy(path)));
            menu.Items.Add(new MenuFlyoutSeparator());
        }
        if (name is not null && _model.Profiles.FirstOrDefault(p => p.Name == name) is { } shown)
        {
            menu.Items.Add(Build.Item(L.Get("Rename"), () => Ask(L.Get("RenameConfiguration"), L.Get("RenameAction"), name, to => _model.Rename(name, to)), Symbol.Rename));
            menu.Items.Add(Copying(name));
            menu.Items.Add(Build.Item(L.Get("Share"), () => ShareDialog.Show(this, App, name), Symbol.Send));
            menu.Items.Add(Build.Item(shown.Current ? L.Get("CannotDeleteWhileInUse") : L.Get("DeleteDialog"), () => Delete(name), Symbol.Delete, !shown.Current));
        }
        if (name == _model.Shown && _model.Text is { } text) menu.Items.Add(Build.Item(L.Get("CopyFullText"), () => Build.Copy(text)));
        return menu;
    }

    /// <summary>Opens something with the program Windows has for it.</summary>
    private void Shell(string what, string arguments = "")
    {
        try
        {
            Process.Start(new ProcessStartInfo(what, arguments) { UseShellExecute = true });
        }
        catch (System.ComponentModel.Win32Exception e)
        {
            Store.SetError(L.F("CannotOpen", e.Message));
        }
    }

    // Dialogs

    private async void Ask(string title, string action, string name, Func<string, Task> act)
    {
        var box = new TextBox { Text = name, PlaceholderText = L.Get("Name"), SelectionStart = name.Length, Width = 320, IsSpellCheckEnabled = false };
        var problem = Build.Text("", 12.5, Theme.Danger);
        var dialog = Dialog(title, Build.Column(8, box, problem), action);
        void Check()
        {
            string? wrong = box.Text.Trim() == name && action == L.Get("RenameAction") ? "" : _model.Problem(box.Text);
            dialog.IsPrimaryButtonEnabled = wrong is null;
            problem.Text = box.Text.Length > 0 && wrong is not null ? wrong : "";
        }
        box.TextChanged += (_, _) => Check();
        Check();
        if (await dialog.ShowAsync() == ContentDialogResult.Primary && await Leave()) await act(box.Text);
    }

    private ContentDialog Dialog(string title, UIElement? content, string action, ContentDialogButton normal = ContentDialogButton.Primary) => new()
    {
        XamlRoot = XamlRoot, RequestedTheme = ActualTheme, Title = title, Content = content, PrimaryButtonText = action, CloseButtonText = L.Get("Cancel"), DefaultButton = normal,
    };

    private async void Delete(string name)
    {
        if (await Dialog(L.F("ConfirmDelete", name), DeviceLinks.Followed(name, Store.Links) is { } followed ? Build.Wrapping(followed) : null, L.Get("Delete"), ContentDialogButton.Close).ShowAsync() == ContentDialogResult.Primary) await _model.Delete(name);
    }

    private async void StopFollowing(string name)
    {
        if (EditorDialog.CanOpen(this) && await Dialog(L.F("StopFollowingAndKeep", name), null, L.Get("StopFollowing"), ContentDialogButton.Close).ShowAsync() == ContentDialogResult.Primary) await Store.StopFollowing(name);
    }

    /// <summary>Opens something added here that has no effect, to give it another name or group.</summary>
    private void Mend(FollowLeftOut item)
    {
        if (item.Kind == FollowAdded.Node) NodeDialog.Edit(this, Store, item.Name);
        else if (item.Kind == FollowAdded.Subscription) SourceDialog.Edit(this, Store, item.Name, _model.Sources.FirstOrDefault(s => s.Name == item.Name)?.Status.UpdateIntervalMs);
        else EndpointDialog.Edit(this, App, item.Name, item.Cause != FollowLeftOutCause.GroupGone);
    }

    /// <summary>Opens one of the subscriptions at its address.</summary>
    private void Correct(string name) => SourceDialog.Edit(this, _model.Subject, name, _model.Sources.FirstOrDefault(s => s.Name == name)?.Status.UpdateIntervalMs);

    private async void Customize()
    {
        if (await Leave() && await _model.Consequence() is { } consequence && await CustomizeDialog.Ask(this, consequence)) await _model.Customize();
    }

    private async void FollowAgain()
    {
        if (!await Leave() || !EditorDialog.CanOpen(this)) return;
        var drops = Build.Wrapping(Words.Text(TextTable.Message, "follow_again_drops"), 14);
        drops.Width = 380;
        if (await Dialog(Words.Text(TextTable.Message, "follow_again_title"), drops, L.Get("Revert"), ContentDialogButton.Close).ShowAsync() == ContentDialogResult.Primary) await _model.FollowAgain();
    }

    private async void Import(string? file)
    {
        if (XamlRoot is null || !Store.Status.IsOpen || !await Leave()) return;
        try
        {
            var dialog = new ImportDialog(App, Store, file) { XamlRoot = XamlRoot, RequestedTheme = ActualTheme };
            await dialog.ShowAsync();
            if (!dialog.Kept) return;
            _model.ShowCurrent();
            if (dialog.Model.Said is not { } said) return;
            if (dialog.Model.Replaced is { } before) App.Say(said, Words.Text(TextTable.Message, "use_again", new Dictionary<string, string> { ["name"] = before }), () => _ = _model.Use(before), dialog.Model.Created);
            else App.Say(said, null, null, dialog.Model.Created);
        }
        catch (System.Runtime.InteropServices.COMException)
        {
            // Another dialog is open.
        }
    }

    private async void TakeBack()
    {
        if (await Leave()) await _model.TakeBack();
    }

    /// <summary>What differs in a part of the configuration, a line for each way it does.</summary>
    internal static Grid Differs(ConfigDifference difference)
    {
        var lines = Build.Column(3, [.. difference.Lines.Select(l =>
        {
            var line = Build.Wrapping(l.Text).Tip(l.All);
            line.TextAlignment = TextAlignment.Right;
            return line;
        })]);
        return Build.Columns("auto,*", 24, Build.Text(ConfigContents.Title(difference.Part), 13, Theme.Caption), lines);
    }

    private async void Compare(HistoryEntry entry)
    {
        var subject = _model.Subject;
        if ((_model.InUse ? _model.Beside : subject.Config?.Config) is not { } now || await _model.Version(entry.Generation) is not { } then || subject != _model.Subject) return;
        var facts = Build.Column(9);
        var difference = ConfigDifference.Of(new(now, subject.Members), new(then.Config, subject.Members), versions: true);
        foreach (var part in difference) facts.Children.Add(Differs(part));
        if (difference.Count == 0) facts.Children.Add(Build.Text(L.Get("IdenticalToCurrentContents"), 13, Theme.Caption));
        facts.Width = 340;
        if (!EditorDialog.CanOpen(this)) return;
        string when = Format.Moment(entry.AppliedAtMs, Clock.Now);
        var dialog = Dialog(_model.Shown is { } name ? L.F("RestoreFrom", when, name) : L.F("RestoreContentsFrom", when), facts, _model.CanReturn ? L.Get("Restore") : "", ContentDialogButton.Close);
        // Meanwhile it may have come into use, or another one is shown.
        if (await dialog.ShowAsync() == ContentDialogResult.Primary && await Leave() && subject == _model.Subject) await _model.Rollback(entry.Generation);
    }
}

/// <summary>A line over the page's contents that says one thing and offers one.</summary>
public sealed partial class NoticeBar : Grid
{
    private readonly TextBlock _title = Build.Text("", 13, null, Build.Medium), _detail = Build.Text("", 12.5, Theme.Caption);
    private readonly Button _act;

    public NoticeBar(string action, Action act)
    {
        Height = 44;
        Background = Theme.Accent.Fade(0.07, 0.12).Brush;
        BorderBrush = Theme.Line.Brush;
        BorderThickness = new(0, 0, 0, 1);
        _act = new() { Content = action, FontSize = 12.5, Height = 28, Padding = new(12, 0, 12, 0) };
        _act.Click += (_, _) => act();
        var row = Build.Columns("auto,*,auto", 12, _title, _detail, _act);
        row.Margin = new(24, 0, 16, 0);
        Children.Add(row);
    }

    public void Show(string? title, string? detail, bool enabled)
    {
        Visibility = title is null ? Visibility.Collapsed : Visibility.Visible;
        _title.Text = title ?? "";
        _detail.Text = detail ?? "";
        _act.IsEnabled = enabled;
    }
}

/// <summary>What the configuration holds on the left; on the right its versions, or how it differs from the one in use.</summary>
public sealed partial class ConfigOverview : UserControl
{
    private const int Few = 8;
    /// <summary>The room inside a card, its column of icons and what lies between that and the words: the cards of the page line up.</summary>
    internal const double Inset = 14, Glyph = 20, Gap = 12;

    private readonly AppContext _app;
    private readonly ConfigModel _model;
    private readonly Action<HistoryEntry> _compare;
    private readonly Action _takeBack, _followAgain;
    private static readonly TimeSpan Slide = TimeSpan.FromMilliseconds(220);
    private readonly StackPanel _left = Build.Column(14), _right = new();
    /// <summary>One for all: it goes on moving while what it holds is read again.</summary>
    private readonly StackPanel _versions = new() { RenderTransform = new TranslateTransform() };
    private readonly Grid _columns = new() { Padding = new(24, 14, 20, 24) };
    private bool _all;
    private string? _allOf;
    /// <summary>The last one gone to of what was sought among the versions.</summary>
    private int _seeks;
    /// <summary>Writes the lines that say how long ago something was.</summary>
    private readonly List<Action> _ages = [];

    public ConfigOverview(AppContext app, ConfigModel model, Action<HistoryEntry> compare, Action takeBack, Action followAgain)
    {
        (_app, _model, _compare, _takeBack, _followAgain) = (app, model, compare, takeBack, followAgain);
        _columns.Children.Add(_left);
        _columns.Children.Add(_right);
        Content = new ScrollViewer { Content = _columns };
        SizeChanged += (_, e) => Arrange(e.NewSize.Width);
    }

    private void Arrange(double width)
    {
        bool wide = width >= 720;
        _columns.ColumnDefinitions.Clear();
        _columns.RowDefinitions.Clear();
        _columns.ColumnSpacing = wide ? 48 : 0;
        _columns.RowSpacing = wide ? 0 : 22;
        if (wide)
        {
            _columns.ColumnDefinitions.Add(new() { Width = new(1, GridUnitType.Star), MaxWidth = 560 });
            _columns.ColumnDefinitions.Add(new() { Width = new(1, GridUnitType.Star), MaxWidth = 620 });
        }
        else
        {
            _columns.RowDefinitions.Add(new() { Height = GridLength.Auto });
            _columns.RowDefinitions.Add(new() { Height = GridLength.Auto });
        }
        _right.At(wide ? 0 : 1, wide ? 1 : 0);
        // Its heading is level with the one in the card beside it.
        _right.Padding = new(0, wide ? Top + 1 : 0, 0, 0);
    }

    private static Grid Heading(string text, FrameworkElement? action = null)
    {
        var row = Build.Columns("*,auto", 8, Build.Text(text, 14, null, Build.Semibold));
        if (action is not null) row.Children.Add(action.At(column: 1));
        row.Height = 34;
        return row;
    }

    public void Show()
    {
        // Where the versions of the same one stood.
        double? stood = _allOf == _model.Shown && _versions.Parent is not null ? _versions.ActualOffset.Y : null;
        if (_allOf != _model.Shown) (_all, _allOf) = (false, _model.Shown);
        _ages.Clear();
        _versions.Children.Clear();
        _left.Children.Clear();
        _right.Children.Clear();
        if (_model.Config is not { } config)
        {
            _left.Children.Add(Build.Wrapping(_model.Unread is { } why ? L.F("CannotReadContents", why) : L.Get("UnreadableContents"), 13, Theme.Caption));
            return;
        }
        // With subscriptions the card above has it.
        var contents = Section(Heading(L.Get("Contents"), _model.Sources.Count == 0 && _model.CanFollowAgain ? Small(Words.Text(TextTable.Message, "follow_again"), _followAgain) : null));
        foreach (var count in ConfigContents.Of(config, _model.Store.Catalog, _model.Brought, _model.Managed?.Called)) contents.Children.Add(Part(count));
        if (!_model.InUse)
        {
            Differences(config);
            Versions(stood);
            return;
        }
        if (_model.View is { Overlays: { Count: > 0 } overlays })
        {
            var temporary = Section(Heading(Words.Word("state_store.overlays")));
            foreach (var o in overlays) temporary.Children.Add(Temporary(o));
        }
        Versions(stood);
    }

    /// <summary>Only those lines: made anew, a row would lose the click it is getting.</summary>
    public void Age() => _ages.ForEach(write => write());

    private TextBlock Aging(Func<string> say)
    {
        var line = Build.Wrapping(say(), 12, Theme.Caption);
        _ages.Add(() => line.Text = say());
        return line;
    }

    private const double Top = 6;

    /// <summary>A card of the left column.</summary>
    private StackPanel Section(Grid heading)
    {
        var column = Build.Column(0, heading);
        column.Padding = new(Inset, Top, Inset, 8);
        _left.Children.Add(Build.Card(column));
        return column;
    }

    private Button Part(ConfigCount c)
    {
        Action? To(PageKind page, object? target = null) => _model.Looking is not { } name ? () => _app.Go(page, target) : _model.Other?.Config is null ? null : () => _app.Visit(name, page, target);
        Action? go = c.Count == 0 && _model.InUse ? null : c.Part switch
        {
            ConfigPart.Subscriptions when _model.Managed is not null => To(PageKind.Nodes, new NodeScope.Provider()),
            ConfigPart.Subscriptions or ConfigPart.Nodes or ConfigPart.Groups => To(PageKind.Nodes),
            ConfigPart.Rules => To(PageKind.Rules),
            ConfigPart.RuleSets => To(PageKind.Rules, RulesPage.SetsTarget),
            _ => null,
        };
        var names = Build.Text(c.Names, 12.5, Theme.Caption).Align(HorizontalAlignment.Right);
        var number = Build.Text($"{c.Count}", 14, c.Count > 0 ? Theme.T1 : Theme.T3).Align(HorizontalAlignment.Right);
        number.MinWidth = 26;
        number.TextAlignment = TextAlignment.Right;
        var arrow = Symbol.Right.View(9, Theme.T3);
        arrow.Opacity = go is null ? 0 : 1;
        var sign = Signs.Of(c.Part);
        var row = Build.Columns("20,auto,*,auto,10", 12, sign.View(sign.Beside(15), c.Count > 0 ? Theme.AccentText : Theme.T3), Build.Text(ConfigContents.Title(c.Part), 13.5), names, number, arrow);
        var button = Build.Quiet(row, go, 8);
        button.Height = 40;
        button.IsHitTestVisible = button.IsTabStop = go is not null;
        return button.Named($"{ConfigContents.Title(c.Part)} {c.Count}");
    }

    private Grid Temporary(Overlay o)
    {
        var undo = Build.Quiet(Build.Text(L.Get("Undo"), 12.5, Theme.AccentText), () => _ = _model.Undo(o.Id), 8);
        undo.Height = 28;
        undo.Margin = new(0);
        var acts = Build.Row(4, undo);
        if (new Rerouting(_app.Store).Keeping(o) is not null) acts.Children.Insert(0, Small(Life.Always.Label(), () => RerouteMenu.Keeping(this, _app, o)));
        acts.VerticalAlignment = VerticalAlignment.Center;
        var words = Build.Column(2, Build.Text(o.Note ?? $"{Words.Word("state_store.overlays")} {o.Id}", 13.5),
            Aging(() => Words.Join(Format.Ago(o.CreatedAtMs, Clock.Now), LogWords.Who(o.Actor, o.Account), o.ExpiresAtMs is { } end ? Words.Expires(Format.Until(end, Clock.Now)) : null)));
        var row = Build.Columns("20,*,auto", 12, Symbol.Clock.View(15, Theme.Temporary.Mix(Theme.T1, 0.45, 0)), words, acts);
        row.Padding = new(0, 6, 0, 6);
        return row;
    }

    private static Button Small(string text, Action act)
    {
        var button = Build.Quiet(Build.Text(text, 12.5, Theme.AccentText), act, 8);
        button.Height = 26;
        return button.Margin(0, 0, 0, 0);
    }

    /// <summary>The versions of the one shown, the same whether it is in use or not. They move to where they stand once it is.</summary>
    private void Versions(double? stood)
    {
        var entries = _model.Versions;
        // With none to go back to there is nothing to say.
        if (entries.All(_model.IsNow)) return;
        var (mine, sought) = (Mine, _model.Sought);
        if (sought is not null) _all |= entries.Take(Few).All(e => e != sought);
        FrameworkElement? goes = null;
        var rows = _versions;
        rows.Children.Add(Heading(L.Get("VersionHistory")).Margin(0, _right.Children.Count == 0 ? 0 : 22, 0, 0));
        foreach (var e in _all ? entries : entries.Take(Few))
        {
            var end = Build.Row(8);
            if (e == mine) end.Children.Add(Small(L.Get("Undo"), _takeBack));
            // What never was in the file cannot be gone back to.
            if (_model.History.Contains(e)) end.Children.Add(_model.IsNow(e) ? Build.Text(L.Get("Current"), 12.5, Theme.Caption) : Small(L.Get("Compare"), () => _compare(e)));
            var (title, detail) = ConfigText.Kept(e, e == _model.History[^1]);
            var words = Build.Column(3, Build.Wrapping(title), Aging(() => Words.Join(Format.Ago(e.AppliedAtMs, Clock.Now), detail)));
            var row = Build.Columns("*,auto", 12, words, end);
            end.VerticalAlignment = VerticalAlignment.Top;
            row.Padding = new(0, 9, 0, 10);
            row.BorderBrush = Theme.Line.Brush;
            row.BorderThickness = new(0, 0, 0, 1);
            if (e == sought)
            {
                (row.Background, row.CornerRadius, row.BorderThickness) = (Theme.Accent.Fade(0.1).Brush, new(6), new(0));
                (row.Margin, row.Padding) = (new(-10, 0, -10, 0), new(10, 9, 10, 11));
                goes = row;
            }
            rows.Children.Add(row);
        }
        if (entries.Count > Few && !_all)
            rows.Children.Add(Build.Link(L.F("Versions", entries.Count), () =>
            {
                _all = true;
                Show();
            }).Align(HorizontalAlignment.Left).Margin(-6, 8, 0, 0));
        _right.Children.Add(rows);
        if (_model.Seeking && _seeks != _model.Seeks)
        {
            _seeks = _model.Seeks;
            _right.UpdateLayout();
            (goes ?? rows).StartBringIntoView(new() { VerticalAlignmentRatio = goes is null ? 0 : 0.5, AnimationDesired = false });
            return;
        }
        if (stood is not { } was) return;
        _right.UpdateLayout();
        Build.Glide(rows.RenderTransform, nameof(TranslateTransform.Y), was - rows.ActualOffset.Y, 0, Slide);
    }

    /// <summary>The version this app's last change made, while that can be taken back.</summary>
    private HistoryEntry? Mine => _model.CanTakeBack ? _model.History.FirstOrDefault(e => e.Source is HistorySource.Write or HistorySource.Takeover) : null;

    private void Differences(System.Text.Json.JsonElement config)
    {
        _right.Children.Add(Heading(L.F("DifferencesFrom", _model.Current), _model.CanTakeBack && Mine is null ? Small(L.Get("UndoChanges"), _takeBack) : null));
        if (_model.View is not { } view) return;
        var difference = ConfigDifference.Of(new(_model.Beside ?? view.File.Config, _app.Store.Members), new(config, _model.Members));
        foreach (var part in difference)
        {
            var fact = ConfigPage.Differs(part);
            fact.Padding = new(0, 10, 0, 10);
            fact.BorderBrush = Theme.Line.Brush;
            fact.BorderThickness = new(0, 0, 0, 1);
            _right.Children.Add(fact);
        }
        if (difference.Count == 0) _right.Children.Add(Build.Text(L.Get("IdenticalContents"), 13, Theme.Caption).Margin(0, 8, 0, 0));
        if (view.Overlays.Count > 0) _right.Children.Add(Build.Text(L.F("SwitchingWillUndoChanges", view.Overlays.Count, Words.Word("state_store.overlays")), 12.5, Theme.Temporary.Mix(Theme.T1, 0.45, 0)).Margin(0, 14, 0, 0));
    }
}

/// <summary>What is wrong with a text being edited, or what it would change, and saving it.</summary>
public sealed partial class DraftBar : StackPanel
{
    private const int Most = 5;

    private readonly ConfigDraft _draft;
    private readonly CodeEditor _editor;
    private readonly StackPanel _issues = new();
    private readonly TextBlock _state = Build.Text("", 12.5);
    private readonly ProgressRing _busy = new() { Width = 14, Height = 14, MinWidth = 0, MinHeight = 0 };
    private readonly Button _save = new() { Content = L.Get("Save"), FontSize = 12.5, Height = 28, Padding = new(14, 0, 14, 0), Style = Build.Style("AccentButtonStyle") };
    private IReadOnlyList<ConfigIssue>? _shown;

    public DraftBar(ConfigDraft draft, CodeEditor editor)
    {
        (_draft, _editor) = (draft, editor);
        BorderBrush = Theme.Line.Brush;
        BorderThickness = new(0, 1, 0, 0);
        var discard = new Button { Content = L.Get("DiscardChanges"), FontSize = 12.5, Height = 28, Padding = new(12, 0, 12, 0) };
        discard.Click += (_, _) => _draft.Discard();
        _save.Click += (_, _) => _ = _draft.Save();
        var row = Build.Columns("auto,*,auto,auto", 10, _busy, _state, discard, _save);
        row.Height = 44;
        row.Padding = new(16, 0, 16, 0);
        Children.Add(_issues);
        Children.Add(row);
    }

    public void Show()
    {
        Visibility = _draft.Dirty ? Visibility.Visible : Visibility.Collapsed;
        bool busy = _draft.Checking || _draft.Saving;
        _busy.IsActive = busy;
        _busy.Visibility = busy ? Visibility.Visible : Visibility.Collapsed;
        _save.IsEnabled = _draft.Ready;
        var (text, tint) = _draft.Overtaken ? (L.Get("ConfigurationChangedElsewhere"), Theme.Danger)
            : _draft.Error is { } error ? (error, Theme.Danger)
            : _draft.Issues.Count > 0 ? (L.F("Errors", _draft.Issues.Count), Theme.Danger)
            : _draft.Plan is { AffectedFlows: > 0 } plan ? (L.F("AffectedConnections", plan.AffectedFlows), Theme.Caption)
            : (L.Get("UnsavedChanges"), Theme.Caption);
        _state.Text = text;
        _state.Foreground = tint.Brush;
        if (ReferenceEquals(_shown, _draft.Issues)) return;
        _shown = _draft.Issues;
        _issues.Children.Clear();
        foreach (var issue in _shown.Take(Most))
        {
            var line = Build.Columns("auto,auto,*", 10, Symbol.Warning.View(12, Theme.Danger), Build.Text(issue.Line is { } at ? Words.Line(at) : "", 12.5, Theme.Danger, Build.Medium), Build.Wrapping(Words.Join(issue.Path.Length > 0 ? issue.Path : null, issue.Message), 12.5));
            line.Padding = new(0, 6, 0, 6);
            var button = Build.Quiet(line, issue.Line is null ? null : () => _editor.Reveal(issue.Line.Value, issue.Column), 16);
            button.Margin = new(0);
            button.CornerRadius = new(0);
            _issues.Children.Add(button.Named(issue.Text));
        }
    }
}
