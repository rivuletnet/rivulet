using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Automation;
using Microsoft.UI.Xaml.Automation.Peers;
using Microsoft.UI.Xaml.Controls;
using Microsoft.Windows.Storage.Pickers;
using Rivulet.Control;

namespace Rivulet.App;

/// <summary>The endpoint's inbox, including arrivals whose sender is no longer on the network.</summary>
internal sealed partial class TaildropPanel : Grid
{
    private readonly AppContext _app;
    private readonly TaildropRows _rows;
    private readonly Button _all, _settings;
    private readonly TextBlock _title = Build.Text("", 14, null, Build.Semibold), _hint = Build.Wrapping("", 12.5, Theme.Caption);
    private string _endpoint = "";
    private string? _focus;

    public TaildropPanel(AppContext app, Action close)
    {
        _app = app;
        _rows = new(app);
        Visibility = Visibility.Collapsed;
        Margin = new(0, 12, 0, 0);
        _all = Build.Link(L.Get("TaildropSaveAll"), () => _ = app.Files.SaveAll(_endpoint));
        _settings = Build.IconButton(Signs.Settings, L.Get("TaildropSettings"), Settings, 14);
        var head = Build.Columns("*,auto,auto,auto", 6, _title, _all, _settings, Build.IconButton(Symbol.Close, L.Get("Close"), close, 12));
        var content = Build.Column(6, head, new ScrollViewer { MaxHeight = 150, Content = Build.Column(6, _hint, _rows), Padding = new(0, 0, Build.Bar, 2) });
        Children.Add(new Border { Style = Build.Style("Card"), Child = content, Padding = new(14, 6, 8, 10) });
        AutomationProperties.SetLiveSetting(_title, AutomationLiveSetting.Polite);
    }

    public void Open(string? id)
    {
        _focus = id;
        Visibility = Visibility.Visible;
        Motion.Appear(this, 0.2);
    }

    public void Show(string endpoint, TaildropStatus? status)
    {
        _endpoint = endpoint;
        if (Visibility != Visibility.Visible) return;
        var files = _app.Files;
        var arrivals = files.Files.Where(a => a.File.Name == endpoint).OrderByDescending(a => a.Waiting).ToList();
        int count = arrivals.Count(a => a.Waiting);
        _all.Visibility = count > 1 ? Visibility.Visible : Visibility.Collapsed;
        _all.IsEnabled = !arrivals.Any(files.Busy);
        _settings.Visibility = status?.ToDirectory == true ? Visibility.Collapsed : Visibility.Visible;
        _title.Text = count > 0 ? L.F("TaildropWaiting", count) : L.Get("FilesReceived");
        _hint.Text = files.Problem ?? (status switch
        {
            { ToDirectory: true } => L.Get("TaildropDirect"),
            { Enabled: false } => L.Get("TaildropDisabled"),
            _ => arrivals.Count == 0 ? L.Get("TaildropEmpty") : "",
        });
        _hint.Visibility = _hint.Text.Length > 0 ? Visibility.Visible : Visibility.Collapsed;
        _rows.Show(arrivals, []);
        if (_focus is { } id && _rows.Find(id) is { } button)
        {
            _focus = null;
            DispatcherQueue.TryEnqueue(() =>
            {
                button.Focus(FocusState.Programmatic);
                button.StartBringIntoView(new() { AnimationDesired = Motion.IsOn });
            });
        }
    }

    private void Settings()
    {
        var files = _app.Files;
        var save = new ToggleSwitch { Header = L.Get("TaildropAuto"), IsOn = files.Automatic };
        static string Name(string path) => Path.GetFileName(Path.TrimEndingDirectorySeparator(path)) is { Length: > 0 } leaf ? leaf : Path.GetPathRoot(path) ?? "";
        var name = Build.Text(Name(files.Folder), 13).Whole();
        var choose = new Button { Content = L.Get("Choose") };
        var folder = Build.Columns("*,auto", 12, name, choose);
        AutomationProperties.SetName(choose, L.Get("TaildropChoose"));
        save.Toggled += (_, _) => files.Configure(save.IsOn, _app.Preferences.TaildropFolder);
        choose.Click += async (_, _) =>
        {
            try
            {
                var picker = new FolderPicker(XamlRoot.ContentIslandEnvironment.AppWindowId);
                if (await picker.PickSingleFolderAsync() is not { } picked) return;
                name.Text = Name(picked.Path);
                files.Configure(save.IsOn, picked.Path);
            }
            catch (Exception e) when (TaildropShell.Unavailable(e)) { _app.Store.SetError(L.Get("TaildropDenied")); }
        };
        var content = Build.Column(10, save, Build.Wrapping(L.Get("TaildropAutoHint"), 12, Theme.Caption), folder);
        content.Width = 264;
        new Flyout { Content = content }.ShowAt(_settings);
    }
}

/// <summary>Keep the buttons and progress bars in place as byte counts change.</summary>
internal sealed partial class TaildropRows(AppContext app) : StackPanel
{
    private readonly Dictionary<string, (TaildropArrival Arrival, FrameworkElement Row, Button Action)> _received = [];
    private readonly Dictionary<(string, string), TransferRow> _sent = [];

    public Button? Find(string id) => _received.GetValueOrDefault(id).Action;

    public void Show(IReadOnlyList<TaildropArrival> files, IReadOnlyList<TaildropSending> transfers)
    {
        Spacing = 8;
        int index = 0;
        foreach (var t in transfers)
        {
            var key = (t.Name, t.Id);
            if (!_sent.TryGetValue(key, out var row)) _sent[key] = row = new(app.Files);
            row.Show(t);
            Put(row);
        }
        foreach (var a in files)
        {
            if (!_received.TryGetValue(a.Id, out var entry) || entry.Arrival != a)
                _received[a.Id] = entry = Row(a);
            entry.Row.IsHitTestVisible = !app.Files.Busy(a);
            entry.Action.IsEnabled = !app.Files.Busy(a);
            Put(entry.Row);
        }
        while (Children.Count > index) Children.RemoveAt(index);
        foreach (var key in _received.Keys.Where(k => !Children.Contains(_received[k].Row)).ToList()) _received.Remove(key);
        foreach (var key in _sent.Keys.Where(k => !Children.Contains(_sent[k])).ToList()) _sent.Remove(key);

        void Put(FrameworkElement row)
        {
            if (index >= Children.Count || Children[index] != row)
            {
                if (Children.Contains(row)) Children.Remove(row);
                Children.Insert(index, row);
                if (IsLoaded) Motion.Appear(row, 0.2);
            }
            index++;
        }
    }

    private (TaildropArrival, FrameworkElement, Button) Row(TaildropArrival a)
    {
        string from = a.From.Split('.', 2)[0];
        var title = Build.Text(a.Title, 13, null, Build.Medium).Whole();
        var meta = Build.Text(Words.Join(from, Format.Bytes(a.File.Size), Format.Ago(a.File.ReceivedMs, Clock.Now)), 12, Theme.Caption).Whole();
        var words = Build.Column(1, title, meta);
        if (a.Problem is { } problem) words.Children.Add(Build.Wrapping(problem, 12, Theme.Danger));
        if (a.Path is { } path && a.Problem is not null)
            words.Children.Add(new TextBlock { Text = path, IsTextSelectionEnabled = true, TextWrapping = TextWrapping.Wrap, FontSize = 12 });
        var action = Build.IconButton(a.Waiting ? Symbol.Download : Symbol.Folder,
            L.Get(a.Waiting ? "TaildropDownload" : "ShowInFolder") + " · " + a.Title, async () =>
            {
                if (a.Waiting) await app.Files.Save(a);
                else if (a.Path is { } saved && !await TaildropShell.Reveal(saved)) app.Store.SetError(L.Get("TaildropMissing"));
            });
        action.Visibility = a.Direct ? Visibility.Collapsed : Visibility.Visible;
        var remove = Build.IconButton(Symbol.Delete, L.Get("Delete") + " · " + a.Title);
        remove.Visibility = a.Waiting ? Visibility.Visible : Visibility.Collapsed;
        var sure = new Button { Content = L.Get("Delete") };
        var ask = new Flyout { Content = Build.Column(10, Build.Wrapping(L.F("ConfirmDelete", a.Title)), sure) };
        sure.Click += (_, _) => { ask.Hide(); _ = app.Files.Delete(a); };
        remove.Flyout = ask;
        return (a, Build.Columns("*,auto,auto", 3, words, action, remove), action);
    }
}

internal sealed partial class TransferRow : StackPanel
{
    private readonly TextBlock _title = Build.Text().Whole(), _progress = Build.Text("", 12, Theme.Caption).Whole();
    private readonly ProgressBar _bar = new() { Maximum = 100 };
    private readonly Button _cancel;
    private TaildropSending? _transfer;

    public TransferRow(TaildropModel files)
    {
        _cancel = Build.IconButton(Symbol.Close, L.Get("Cancel"), () =>
        {
            if (_transfer is { } transfer) _ = files.Cancel(transfer);
        });
        Children.Add(Build.Columns("*,auto", 6, Build.Column(1, _title, _progress), _cancel));
        Children.Add(_bar);
        AutomationProperties.SetLiveSetting(_progress, AutomationLiveSetting.Polite);
    }

    public void Show(TaildropSending t)
    {
        if (_transfer == t) return;
        _transfer = t;
        _title.Text = Taildrop.Leaf(t.Filename);
        _progress.Text = Words.Join(Taildrop.Progress(t), Format.Bytes(t.Size));
        _progress.Foreground = (t.State == TaildropSendState.Failed ? Theme.Danger : Theme.Caption).Brush;
        _bar.Value = Taildrop.Percent(t);
        _bar.Visibility = _cancel.Visibility = t.State == TaildropSendState.Sending ? Visibility.Visible : Visibility.Collapsed;
        AutomationProperties.SetName(_bar, _title.Text);
        AutomationProperties.SetName(_cancel, L.Get("Cancel") + " · " + _title.Text);
    }
}
