using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Microsoft.Windows.Storage.Pickers;
using Rivulet.Control;

namespace Rivulet.App;

/// <summary>Takes an address, text or a file and keeps it; only what it could not take whole, or where bare nodes go, is asked about first.</summary>
public sealed partial class ImportDialog : ContentDialog
{
    private readonly ImportModel _model;
    private readonly TextBox _input = new() { PlaceholderText = L.Get("SubscriptionURLNodeLinkOrConfigurationText"), AcceptsReturn = true, TextWrapping = TextWrapping.Wrap, Height = 132, IsSpellCheckEnabled = false };
    private readonly ComboBox _group = new() { HorizontalAlignment = HorizontalAlignment.Stretch };
    private string[] _groups = [];
    private readonly ProgressRing _busy = new() { Width = 16, Height = 16, MinWidth = 0, MinHeight = 0 };
    private readonly TextBlock _problem = Build.Wrapping("", 12.5, Theme.Danger), _question = Build.Wrapping("", 14);
    private readonly NearbyNote? _note;
    private readonly Grid _body = new() { Width = 460 };
    private readonly TextBox _passphrase = new() { IsSpellCheckEnabled = false, FontFamily = ShareDialog.Code };
    private readonly StackPanel _asking, _found = Build.Column(12);
    // Rows of kept controls are kept too: a control in two rows ends the app.
    private readonly Grid _groupRow, _sealed;
    private ImportModel.Found? _laid;
    /// <summary>Somebody nearby gave a configuration instead.</summary>
    private bool _given;

    /// <summary>What was read is in the configurations now.</summary>
    public bool Kept { get; private set; }
    public ImportModel Model => _model;

    /// <param name="into">The configuration of `store` that takes only the nodes; null to make one.</param>
    public ImportDialog(AppContext app, KernelStore store, string? file, string? into = null)
    {
        _model = new(store, into, app.Share);
        CloseButtonText = L.Get("Cancel");
        DefaultButton = ContentDialogButton.Primary;
        // The dialog drops its own accent when the button was off for a while.
        PrimaryButtonStyle = Build.Style("AccentButtonStyle");
        _input.Named(L.Get("ContentToImport"));
        _input.TextChanged += (_, _) =>
        {
            // There is nothing to look over in what somebody shared: its passphrase is next.
            if (ShareText.Is(_input.Text)) Press(); else Update();
        };
        _passphrase.Named(L.Get("Passphrase")).TextChanged += (_, _) => Update();
        _sealed = Labelled(L.Get("Passphrase"), _passphrase);
        var pick = new Button { Content = L.Get("ChooseFile") };
        pick.Click += (_, _) => Pick();
        _asking = Build.Column(10, _input, Build.Row(12, pick, _busy));
        // What somebody gives is a whole configuration, not nodes for one.
        if (into is null) _asking.Children.Add(_note = new(app.Nearby));
        _groupRow = Labelled(L.Get("AddToGroup"), _group);
        _body.Children.Add(Build.Column(10, _asking, _sealed, _found, _question, _problem));
        Content = Build.Gutter(new() { Content = _body });
        PrimaryButtonClick += (_, e) =>
        {
            e.Cancel = true;
            Press();
        };
        Closing += (_, e) =>
        {
            if (_model.Question is null || Kept || _given) return;
            e.Cancel = true;
            _model.Decline();
        };
        SecondaryButtonClick += (_, e) =>
        {
            e.Cancel = true;
            _model.Clear();
        };
        _model.Changed += Update;
        void Given()
        {
            if (_model.Busy) return;
            _given = true;
            Hide();
        }
        Closed += (_, _) =>
        {
            _model.Changed -= Update;
            app.Nearby.Came -= Given;
            if (_note is not null) app.Nearby.Add(false);
        };
        Opened += (_, _) =>
        {
            app.Nearby.Came += Given;
            if (_note is not null) app.Nearby.Add(true);
            if (file is not null) Read(file);
        };
        Update();
    }

    private async void Pick()
    {
        var picker = new FileOpenPicker(XamlRoot.ContentIslandEnvironment.AppWindowId) { FileTypeFilter = { "*" } };
        if (await picker.PickSingleFileAsync() is { } picked) Read(picked.Path);
    }

    private async void Read(string path)
    {
        try
        {
            // A configuration is text of a few megabytes at the most.
            if (new FileInfo(path).Length > 16 << 20) throw new IOException(Words.Reason("download.too_large"));
            await _model.Read(await File.ReadAllTextAsync(path), Path.GetFileNameWithoutExtension(path));
        }
        catch (Exception e) when (e is IOException or UnauthorizedAccessException)
        {
            _model.Fail(e.Message);
        }
    }

    private async void Press()
    {
        if (_model.Sealed is not null)
        {
            await _model.Unseal(_passphrase.Text);
            return;
        }
        if (_model.Result is not { } found)
        {
            await _model.Read(_input.Text);
            return;
        }
        if (found.Joins) await _model.KeepNodes(_groups[_group.SelectedIndex], agreed: _model.Question is not null); else await _model.KeepProfile();
    }

    private void Update()
    {
        if (Kept) return;
        if (_model.Kept)
        {
            Kept = true;
            // How it went is said on the page.
            Hide();
            return;
        }
        var found = _model.Result;
        bool asks = _model.Question is not null, closed = _model.Sealed is not null;
        Title = asks ? Words.Text(TextTable.Message, "customize_title") : _model.Heading;
        _question.Text = _model.Question ?? "";
        _question.Visibility = asks ? Visibility.Visible : Visibility.Collapsed;
        if (closed && _sealed.Visibility == Visibility.Collapsed)
        {
            _passphrase.Text = "";
            DispatcherQueue.TryEnqueue(() => _passphrase.Focus(FocusState.Programmatic));
        }
        // Back from there it begins anew.
        if (!closed && found is null && !_model.Busy && ShareText.Is(_input.Text)) _input.Text = "";
        _sealed.Visibility = closed ? Visibility.Visible : Visibility.Collapsed;
        _passphrase.IsReadOnly = _model.Busy;
        _asking.Visibility = found is null && !closed ? Visibility.Visible : Visibility.Collapsed;
        _found.Visibility = found is null || asks ? Visibility.Collapsed : Visibility.Visible;
        _busy.IsActive = _model.Busy;
        _input.IsReadOnly = _model.Busy;
        if (!ReferenceEquals(found, _laid))
        {
            _laid = found;
            if (found is not null)
            {
                Lay(found);
                // Else the focus falls on 取消, and Enter with it.
                if (found.Joins && !_model.There) DispatcherQueue.TryEnqueue(() => _group.Focus(FocusState.Programmatic));
            }
        }
        PrimaryButtonText = asks ? L.Get("Change") : closed ? L.Get("Open") : found is null ? L.Get("Import") : found.Joins ? L.Get("Add") : L.Get("ContinueImport");
        SecondaryButtonText = found is null && !closed || asks ? "" : L.Get("Back");
        IsPrimaryButtonEnabled = !_model.Busy && (found is not null || (closed ? _passphrase : _input).Text.Trim().Length > 0);
        _problem.Text = _model.Error ?? "";
        _problem.Visibility = _problem.Text.Length > 0 ? Visibility.Visible : Visibility.Collapsed;
    }

    private static Grid Labelled(string label, FrameworkElement content) => Build.Columns("88,*", 12, Build.Text(label, 13, Theme.Caption), content);

    private void Lay(ImportModel.Found found)
    {
        _found.Children.Clear();
        if (found.Preview is { } p)
        {
            var f = p.Fragment;
            if (ConfigText.Format(p.Format) is { } format) _found.Children.Add(Labelled(L.Get("Format"), Build.Text(format)));
            string holds = Words.Join(new (string Name, int Count)[]
            {
                (L.Get("Nodes"), f.Nodes.Count), (L.Get("NodeSources"), f.Subscriptions.Count), (Words.Kind(ConclusionObjectKind.Group), f.Groups.Count), (L.Get("Rules"), f.Rules.Count), (L.Get("RuleSets"), f.RuleSets.Count),
            }.Where(c => c.Count > 0).Select(c => $"{c.Name} {c.Count}"));
            _found.Children.Add(Labelled(L.Get("Contents"), Build.Wrapping(holds)));
        }
        else _found.Children.Add(Labelled(L.Get("Contents"), Build.Text($"{L.Get("Nodes")} {found.Nodes.Count}")));
        if (found.Expired is { } expired) _found.Children.Add(Build.Row(7, Symbol.WarningFilled.View(13, Theme.Danger), Build.Text(expired, 13, Theme.Danger)));
        if (found.Left.Count > 0)
        {
            var list = Build.Column(8);
            foreach (var (what, why) in found.Left) list.Children.Add(Build.Column(1, Build.Wrapping(what, 12.5), Build.Wrapping(why, 12, Theme.Caption)));
            var shown = new Expander { Header = Build.Text(L.F("NotImported", found.Left.Count), 13, Theme.Warning), Content = new ScrollViewer { Content = list, MaxHeight = 180, Padding = new(0, 0, Build.Bar, 0) }, HorizontalAlignment = HorizontalAlignment.Stretch, HorizontalContentAlignment = HorizontalAlignment.Stretch };
            _found.Children.Add(shown);
        }
        if (!found.Joins) return;
        // By the names the page beside it has for them.
        _groups = [.. _model.Groups];
        _group.ItemsSource = _groups.Select(Nodes.GroupLabel).ToList();
        _group.SelectedIndex = Array.IndexOf(_groups, _model.Offered);
        if (!_model.There) _found.Children.Add(_groupRow);
    }
}
