using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Automation;
using Microsoft.UI.Xaml.Controls;
using Rivulet.Control;

namespace Rivulet.App;

/// <summary>A node's settings and the groups it is in. A share link can fill in a new one.</summary>
public sealed partial class NodeDialog : EditorDialog
{
    private readonly ComponentDraft _draft;
    private readonly FrameworkElement _from;
    private readonly TextBox _link = new() { PlaceholderText = L.Get("VlessSsHysteria"), IsSpellCheckEnabled = false };
    private readonly TextBlock _unread = Build.Text("", 12, Theme.Danger).Margin(162, -6, 0, 0);
    private readonly Grid _settings = new();
    private int _read;

    protected override bool Dirty => _draft.Touched;
    protected override IReadOnlyList<string> Follows => _draft.Follows;

    private NodeDialog(FrameworkElement from, KernelStore store, ComponentDraft draft, string title)
        : base(new(new(store), () => draft.Edit, () => draft.Problem), title, draft.Original is null ? L.Get("Add") : L.Get("Save"), 540, new EditDesk(store).CanKeep("nodes", draft.Original))
    {
        (_from, _draft) = (from, draft);
        if (draft.Original is null)
        {
            // It stays while the settings under it follow what is typed into it.
            var link = new SchemaForm(store.Catalog, [], Touch);
            link.Row(L.Get("ShareLink"), _link);
            link.Children.Add(_unread);
            Say("");
            _link.TextChanged += (_, _) => Read(_link.Text.Trim());
            Lay(Build.Column(9, link, _settings));
        }
        else Lay(_settings);
        Fill();
    }

    private void Fill()
    {
        var barred = _draft.Barred;
        var form = new SchemaForm(Store.Catalog, Store.Summary.Ways(barred), Touch);
        if (_draft.Original is null)
            form.Row(L.Get("Type"), SchemaForm.Pick([.. _draft.Types.Select(t => (t.Type, t.Title))], _draft.Type, type =>
            {
                _draft.SetType(type);
                Fill();
                Touch();
            }));
        form.Text(L.Get("Name"), _draft.Name, "", t => _draft.Name = t);
        if (_draft.Spec is { } spec)
        {
            foreach (var f in spec.Primary) form.Field(f, _draft.Value);
            form.More(L.Get("MoreSettings"), spec.More, _draft.Value);
        }
        Groups(form, _draft.MemberOf, _draft.IsOnlyMember, Touch);
        if (_draft.Original is { } name) form.Children.Add(Removing(L.Get("DeleteNode"), () => Leave(() => _ = ChangeDialog.Remove(_from, Store, "nodes", name))));
        Put(form, _settings);
    }

    /// <summary>The groups something is in, to tick.</summary>
    /// <param name="held">Whether it cannot leave a group: one has to have a member.</param>
    internal static void Groups(SchemaForm form, Dictionary<string, bool> of, Func<string, bool> held, Action changed)
    {
        if (of.Count == 0) return;
        form.Heading(L.Get("Groups"));
        var grid = Build.Columns("*,*,*", 12);
        grid.RowSpacing = 2;
        int i = 0;
        foreach (var (group, on) in of.ToList())
        {
            if (i % 3 == 0) grid.RowDefinitions.Add(new() { Height = GridLength.Auto });
            var box = new CheckBox { Content = Build.Text(Nodes.GroupLabel(group)), IsChecked = on, IsEnabled = !on || !held(group), MinWidth = 0 };
            box.Click += (_, _) =>
            {
                of[group] = box.IsChecked == true;
                changed();
            };
            grid.Children.Add(box.Named(group).At(i / 3, i % 3));
            i++;
        }
        form.Children.Add(grid);
    }

    /// <summary>What is wrong with the link.</summary>
    private void Say(string wrong)
    {
        _unread.Text = wrong;
        _unread.Visibility = wrong.Length > 0 ? Visibility.Visible : Visibility.Collapsed;
    }

    /// <summary>The red words at the end of a form that lead to deleting what it is about.</summary>
    internal static Button Removing(string text, Action act)
    {
        var button = Build.Quiet(Build.Text(text, 13, Theme.Danger), act, 8);
        button.Height = 30;
        button.HorizontalAlignment = HorizontalAlignment.Left;
        return button.Margin(-8, 8, 0, 0);
    }

    private async void Read(string text)
    {
        int read = ++_read;
        Say("");
        if (!text.Contains("://")) return;
        try
        {
            var found = await Store.Connection.Call(Methods.SubscriptionParse, new SubscriptionParse { Text = text });
            if (read != _read) return;
            if (found.Nodes.Count == 0)
            {
                Say(found.Skipped.FirstOrDefault() is { } skipped ? ReasonText.Of(skipped.Code, skipped.Params, Words.Skipped(skipped.Reason)) : L.Get("NoNodesOrRulesFound"));
                return;
            }
            _draft.Take(found.Nodes[0]);
            Fill();
            Touch();
        }
        catch (Exception e) when (e is RpcException or IOException or System.Text.Json.JsonException)
        {
            if (read == _read) Say(ReasonText.Of(e));
        }
    }

    public static void Edit(FrameworkElement from, KernelStore store, string name)
    {
        if (ComponentDraft.Of(store, name) is { Section: "nodes" } draft) _ = new NodeDialog(from, store, draft, $"{name} · {store.Catalog.Label(draft.Type)}").Open(from);
    }

    /// <param name="group">The group it goes into at first.</param>
    /// <param name="like">A node whose settings it starts with.</param>
    public static void Add(FrameworkElement from, KernelStore store, string? group, string? like = null)
    {
        if ((like is null ? ComponentDraft.NewNode(store, group) : ComponentDraft.Like(store, like)) is { } draft) _ = new NodeDialog(from, store, draft, L.Get("AddNode")).Open(from);
    }
}
