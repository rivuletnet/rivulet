using System.Text.Json.Nodes;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Microsoft.Windows.Storage.Pickers;
using Rivulet.Control;

namespace Rivulet.App;

/// <summary>An endpoint's whole set of parameters. A wg-quick file can fill in a new tunnel.</summary>
public sealed partial class EndpointDialog : ContentDialog
{
    private readonly KernelStore _store;
    private readonly EndpointEditor _editor;
    private readonly Grid _holder = new() { Width = 540 };
    private readonly TextBlock _problem = Build.Wrapping("", 12.5, Theme.Danger);
    private TextBlock _public = new();
    private readonly Component? _endpoint;
    private readonly TextBox _name = new() { IsSpellCheckEnabled = false };
    private bool _saved, _leaving;

    /// <summary>The user asked to remove the endpoint instead.</summary>
    private bool _removing;

    private EndpointDialog(KernelStore store, EndpointEditor editor, Component? endpoint)
    {
        (_store, _editor, _endpoint) = (store, editor, endpoint);
        string type = store.Catalog.Label(editor.Draft.Type);
        if (editor.OwnServer) type = Words.Text(TextTable.Message, "endpoint_own_server").TrimEnd('…');
        Title = endpoint is null ? L.Get("AddPrefix") + type : $"{endpoint.Name} · {type}";
        PrimaryButtonText = endpoint is null ? L.Get("Add") : L.Get("Save");
        CloseButtonText = L.Get("Cancel");
        DefaultButton = ContentDialogButton.Primary;
        PrimaryButtonStyle = Build.Style("AccentButtonStyle");
        Resources["ContentDialogMaxWidth"] = 640.0;
        Content = Build.Rows("*,auto", 10, Build.Gutter(new() { Content = _holder }), _problem);
        PrimaryButtonClick += (_, e) =>
        {
            e.Cancel = true;
            Save();
        };
        Closing += (_, e) =>
        {
            if (_saved || _removing || _leaving || !_editor.Touched) return;
            // The next press means it.
            e.Cancel = true;
            _leaving = true;
            CloseButtonText = L.Get("DiscardChanges");
            Update();
        };
        Lay();
    }

    private void Lay()
    {
        var draft = _editor.Draft;
        // Of the outbounds, those an endpoint can go through or name.
        var form = new SchemaForm(_store.Catalog, _store.Summary.Ways([draft.Name]), Update);
        if (_endpoint is null)
        {
            if (draft.HasPeers)
            {
                var import = new DropDownButton
                {
                    Content = L.Get("Import"), HorizontalAlignment = HorizontalAlignment.Left,
                    Flyout = new MenuFlyout { Placement = Microsoft.UI.Xaml.Controls.Primitives.FlyoutPlacementMode.BottomEdgeAlignedLeft, Items = { Build.Item(L.Get("FileDialog"), Import, Signs.Config), Build.Item(L.Get("Clipboard"), Paste, Symbol.Copy) } },
                };
                form.Children.Add(import);
            }
            form.Text(L.Get("Name"), draft.Name, EndpointKind.BaseName(draft.Type), t => draft.Name = t);
        }
        var (primary, more) = EndpointDraft.Layout(draft.Type, _store.Catalog, _editor.OwnServer);
        var own = _store.Catalog.DeviceFieldsOf(draft.Type).Select(f => f.Name).ToHashSet();
        // Of a followed configuration's endpoint, only what is this computer's is set here.
        if (_editor.Theirs) (primary, more) = ([.. primary.Where(f => own.Contains(f.Name))], [.. more.Where(f => own.Contains(f.Name))]);
        JsonObject Of(Catalog.Field f) => own.Contains(f.Name) ? draft.Device : draft.Shared;
        string? Hint(string name) => _editor.OwnServer && name == "control_url" ? EndpointKind.OwnServerExample : EndpointDraft.Hint(name);
        foreach (var f in primary)
        {
            form.Field(f, Of(f), Hint(f.Name));
            if (f.Name != "private_key") continue;
            var renew = new Button { Content = L.Get("RegenerateKey") };
            renew.Click += (_, _) =>
            {
                draft.Device["private_key"] = WireGuardKey.Generate();
                Lay();
            };
            _public = Build.Text("", 12.5, Theme.T2);
            form.Row(L.Get("LocalPublicKey"), Build.Columns("*,auto", 8, Build.Copyable(_public), renew));
        }
        if (draft.HasPeers) Peers(form);
        // The other device's rules do not name it: this is how traffic gets to it. A tailnet's
        // own addresses find Tailscale without that.
        void Groups(SchemaForm into) => NodeDialog.Groups(into, _editor.MemberOf, _ => false, Update);
        if (draft.HasPeers) Groups(form);
        form.More(L.Get("MoreOptions"), more.Count > 0, inner =>
        {
            foreach (var f in more) inner.Field(f, Of(f), Hint(f.Name));
            if (!draft.HasPeers) Groups(inner);
        });
        if (_endpoint is not null && !_editor.Theirs)
        {
            var remove = Build.Quiet(Build.Text(L.Get("DeleteEndpoint"), 13, Theme.Danger), () =>
            {
                _removing = true;
                Hide();
            }, 8);
            remove.Height = 30;
            remove.HorizontalAlignment = HorizontalAlignment.Left;
            form.Children.Add(remove.Margin(-8, 8, 0, 0));
        }
        _holder.Children.Clear();
        _holder.Children.Add(form);
        Update();
    }

    private void Peers(SchemaForm form)
    {
        var draft = _editor.Draft;
        string[] order = ["public_key", "address", "port", "allowed_ips", "persistent_keepalive_interval", "reserved"];
        var spec = _store.Catalog.Spec(draft.Type)?.Fields.FirstOrDefault(f => f.Name == "peers");
        var fields = _store.Catalog.Fields(DeviceShape.Get(spec?.Schema, "items")).OrderBy(f => Array.IndexOf(order, f.Name) is >= 0 and var i ? i : order.Length).ToList();
        for (int i = 0; i < draft.Peers.Count; i++)
        {
            var peer = draft.Peers[i];
            form.Heading(draft.Peers.Count > 1 ? L.F("Peer", i + 1) : L.Get("PeerLabel"), draft.Peers.Count < 2 || _editor.Theirs ? null : Build.IconButton(Symbol.Delete, L.Get("DeletePeer"), () =>
            {
                draft.Peers.Remove(peer);
                Lay();
            }, 13, 28));
            // Which one the key is for.
            if (_editor.Theirs) form.Row(L.Get("PublicKey"), Build.Copyable(Build.Text(FieldText.Text(peer.Value["public_key"]), 12.5, Theme.T2)));
            else foreach (var f in fields) form.Field(f, peer.Value);
            var key = new JsonObject();
            if (peer.PreSharedKey is { } shared) key["pre_shared_key"] = shared;
            var secret = new SchemaForm(_store.Catalog, [], () =>
            {
                peer.PreSharedKey = FieldText.Text(key["pre_shared_key"]) is { Length: > 0 } typed ? typed : null;
                Update();
            });
            secret.Field(new("pre_shared_key", L.Get("PreSharedKey"), "", false, true, false, Wire.Write(new { type = "string" })), key);
            form.Children.Add(secret);
        }
        if (_editor.Theirs) return;
        var add = Build.Link(L.Get("AddPeer"), () =>
        {
            draft.Peers.Add(new([]));
            Lay();
        });
        add.HorizontalAlignment = HorizontalAlignment.Left;
        form.Children.Add(add);
    }

    private void Update()
    {
        _public.Text = WireGuardKey.Public(FieldText.Text(_editor.Draft.Device["private_key"])) ?? "—";
        IsPrimaryButtonEnabled = _editor.Ready;
        string? ignored = _editor.Ignored.Count > 0 ? L.Get("IgnoredPrefix") + string.Join(L.Get("ListSeparator"), _editor.Ignored) : null;
        _problem.Text = _editor.Error ?? (_editor.Touched ? _editor.Problem : null) ?? (_leaving ? L.Get("UnsavedChanges") : ignored) ?? "";
        _problem.Foreground = (_editor.Error is not null ? Theme.Danger : Theme.Caption).Brush;
        _problem.Visibility = _problem.Text.Length > 0 ? Visibility.Visible : Visibility.Collapsed;
    }

    private async void Import()
    {
        var picker = new FileOpenPicker(XamlRoot.ContentIslandEnvironment.AppWindowId) { FileTypeFilter = { ".conf", "*" } };
        if (await picker.PickSingleFileAsync() is not { } picked) return;
        string file = Path.GetFileName(picked.Path);
        try
        {
            if (new FileInfo(picked.Path).Length > 1 << 20) throw new FormatException(Words.Reason("download.too_large"));
            _editor.Load(await File.ReadAllTextAsync(picked.Path), file);
            _editor.Error = null;
        }
        catch (Exception e) when (e is IOException or UnauthorizedAccessException or FormatException)
        {
            _editor.Error = L.F("WithDetail", file, e.Message);
        }
        Lay();
    }

    private async void Paste()
    {
        var there = Windows.ApplicationModel.DataTransfer.Clipboard.GetContent();
        string text = there.Contains(Windows.ApplicationModel.DataTransfer.StandardDataFormats.Text) ? await there.GetTextAsync() : "";
        try
        {
            _editor.Load(text, null);
            _editor.Error = null;
        }
        catch (FormatException e)
        {
            _editor.Error = e.Message;
        }
        Lay();
    }

    private async void Save()
    {
        IsPrimaryButtonEnabled = false;
        _holder.IsHitTestVisible = false;
        _saved = await _editor.Save();
        _holder.IsHitTestVisible = true;
        if (_saved) Hide(); else Update();
    }

    /// <param name="idle">The one added here to a followed configuration, without effect.</param>
    public static async void Edit(FrameworkElement from, AppContext app, string name, bool idle = false)
    {
        if ((idle ? EndpointEditor.Added(app.Store, name) : app.Store.Summary.Find(name)) is not { } endpoint || !EditorDialog.CanOpen(from)) return;
        var dialog = new EndpointDialog(app.Store, EndpointEditor.Of(app.Store, endpoint, idle), endpoint) { XamlRoot = from.XamlRoot, RequestedTheme = from.ActualTheme };
        await dialog.ShowAsync();
        if (dialog._removing) Remove(from, app, endpoint);
    }

    /// <summary>Opens a form; Tailscale asks for the login instead.</summary>
    public static async void Add(FrameworkElement from, AppContext app, EndpointAddition addition)
    {
        if (addition == EndpointAddition.Tailscale)
        {
            if (await TailscaleDialog.Show(from, app.Endpoints) is { } added) app.Go(PageKind.Tailscale, added);
            return;
        }
        void Show(string name, string type)
        {
            if (type == EndpointKind.Tailscale) _ = app.Endpoints.LogIn(name);
            app.Go(Pages.For(type), name);
        }
        if (!EditorDialog.CanOpen(from)) return;
        var dialog = new EndpointDialog(app.Store, EndpointEditor.New(app.Store, addition), null) { XamlRoot = from.XamlRoot, RequestedTheme = from.ActualTheme };
        await dialog.ShowAsync();
        if (dialog._saved) Show(dialog._editor.Draft.Name, dialog._editor.Draft.Type);
    }

    public static async void Remove(FrameworkElement from, AppContext app, Component endpoint)
    {
        if (!EditorDialog.CanOpen(from)) return;
        var removal = new EndpointRemoval(app.Store, endpoint);
        var busy = new ProgressRing { Width = 18, Height = 18, MinWidth = 0, MinHeight = 0, HorizontalAlignment = HorizontalAlignment.Left };
        var said = Build.Wrapping("", 13);
        var dialog = new ContentDialog
        {
            XamlRoot = from.XamlRoot, RequestedTheme = from.ActualTheme, Title = Words.Text(TextTable.Message, "endpoint_remove", new Dictionary<string, string> { ["type"] = app.Store.Catalog.Label(endpoint.Type), ["endpoint"] = endpoint.Name }), Content = new Grid { Width = 380, Children = { said, busy } },
            PrimaryButtonText = L.Get("Delete"), CloseButtonText = L.Get("Cancel"), DefaultButton = ContentDialogButton.Close, IsPrimaryButtonEnabled = false,
        };
        async void Check()
        {
            busy.IsActive = true;
            await removal.Check();
            busy.IsActive = false;
            said.Text = removal.Error ?? (removal.AffectedFlows is > 0 and var n ? L.F("ActiveConnectionsWillFinishNormally", n) : L.Get("NoConnectionsAreUsingThis"));
            said.Foreground = (removal.Error is null ? Theme.T1 : Theme.Danger).Brush;
            dialog.IsPrimaryButtonEnabled = removal.Error is null;
        }
        dialog.PrimaryButtonClick += async (_, e) =>
        {
            e.Cancel = true;
            dialog.IsPrimaryButtonEnabled = false;
            if (await removal.Remove()) dialog.Hide();
            else
            {
                said.Text = removal.Error ?? "";
                said.Foreground = Theme.Danger.Brush;
            }
        };
        dialog.Opened += (_, _) => Check();
        await dialog.ShowAsync();
    }
}
