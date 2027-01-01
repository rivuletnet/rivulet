using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Automation;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Documents;
using Rivulet.Control;

namespace Rivulet.App;

/// <summary>A group: its members in order on the left, what there is to choose from on the right.</summary>
public sealed partial class GroupDialog : EditorDialog
{
    private readonly ComponentDraft _draft;
    private readonly FrameworkElement _from;
    private readonly TextBox _name = new() { IsSpellCheckEnabled = false, PlaceholderText = L.Get("Name") };
    private readonly Rows<GroupRow> _members;
    private readonly Rows<PickItem> _picks;
    private readonly SearchBox _search = new(L.Get("Search"), double.NaN);
    private readonly TextBlock _count = Build.Text("", 12, Theme.Caption), _none = Build.Text(L.Get("NoMembers"), 13, Theme.Caption);
    private readonly Grid _settings = new();
    private IReadOnlyDictionary<string, IReadOnlyList<string>> _given = new Dictionary<string, IReadOnlyList<string>>();
    private readonly HashSet<string> _open = [];

    protected override bool Dirty => _draft.Touched;
    protected override IReadOnlyList<string> Follows => _draft.Follows;

    private static TextBox Filter(NamePattern pattern) => new() { Text = pattern.Custom, IsSpellCheckEnabled = false, PlaceholderText = L.Get("Regex"), FontFamily = (Microsoft.UI.Xaml.Media.FontFamily)Application.Current.Resources["CodeFont"] };

    private GroupDialog(FrameworkElement from, KernelStore store, ComponentDraft draft)
        : base(new(new(store), () => draft.Edit, () => draft.Problem), draft.Original is null ? L.Get("AddGroup") : Nodes.GroupLabel(draft.Original), draft.Original is null ? L.Get("Add") : L.Get("Save"), 720, new EditDesk(store).CanKeep("groups", draft.Original))
    {
        (_from, _draft) = (from, draft);
        _members = new(() => new MemberCells(this), m => m.Key) { Movable = true };
        _members.Moved += (_, _) => Change(() => _draft.Group.Arrange(_members.Items.Select(m => m.Key)));
        _members.Clicked += Look;
        _picks = new(() => new PickCells(this), p => p.Key);
        _picks.Clicked += Toggle;
        _search.Changed += _ => Fill();
        _name.Text = draft.Name;
        _name.TextChanged += (_, _) =>
        {
            _draft.Name = _name.Text;
            Touch();
        };
        var types = new Choice<string>(L.Get("Type"), draft.Types.Select(t => (t.Type, t.Title)), draft.Type);
        types.Picked += type => Change(() =>
        {
            _draft.SetType(type);
            Settings();
        });
        static Border Sheet(FrameworkElement content) => Build.Card(content, "Tile");
        var left = Build.Rows("36,*", 0, Build.Columns("auto,*", 8, Build.Text(L.Get("Members"), 13, null, Build.Semibold), _count), Sheet(new Grid { Children = { _members, _none.Align(HorizontalAlignment.Center) } }));
        var right = Build.Rows("36,*", 0, _search.Margin(0, 0, 0, 4), Sheet(_picks));
        var head = Build.Columns("*,auto", 14, _name, types);
        Settings();
        var foot = Build.Gutter(new() { Content = _settings, MaxHeight = 190 });
        // As tall as the window lets it be, up to a height where nine rows show.
        var form = Build.Rows("auto,*,auto", 12, head, Build.Columns("*,*", 16, left, right), foot);
        form.MaxHeight = 540;
        Lay(form, scrolls: false);
        Fill();
    }

    private static Grid Labelled(string label, FrameworkElement control) => Build.Columns("112,*", 8, Build.Text(label, 12.5, Theme.Caption), control);

    private void Settings()
    {
        var form = new SchemaForm(Store.Catalog, [], Touch);
        string[] shown = [.. GroupMembers.Fields, "default"];
        form.More(L.Get("MoreSettings"), [.. (_draft.Spec?.Fields ?? []).Where(f => !shown.Contains(f.Name))], _draft.Value);
        if (_draft.Original is { } name) form.Children.Add(NodeDialog.Removing(L.Get("DeleteGroup"), () => Leave(() => _ = ChangeDialog.Remove(_from, Store, "groups", name))));
        _settings.Children.Clear();
        _settings.Children.Add(form);
    }

    private void Change(Action change)
    {
        change();
        Fill();
        Touch();
    }

    private void Toggle(PickItem item)
    {
        if (item.On is null && item.Source is null) return;
        Change(() =>
        {
            if (item.Source is null) _draft.ToggleMember(item.Key);
            else if (item.Name.Length == 0) _draft.Regroup(g => g.Toggle(item.Source));
            else _draft.Regroup(g => g.Toggle(item.Source, item.Name));
        });
    }

    /// <summary>Shows the nodes there are of a subscription among the members.</summary>
    private void Look(GroupRow row)
    {
        if (row.Source is not { Name: var source }) return;
        _open.Add(source);
        Fill();
        _picks.Reveal(source + "/");
    }

    /// <summary>What a subscription is narrowed by.</summary>
    private void Filters(GroupSource source, string key, FrameworkElement from)
    {
        TextBox include = Filter(source.Include), exclude = Filter(source.Exclude);
        foreach (var box in new[] { include, exclude }) box.TextChanged += (_, _) => Change(() => _draft.Group.Narrow(key, include.Text.Trim(), exclude.Text.Trim()));
        var form = Build.Column(8, Labelled(L.Get("IncludeMatchingNamesOnly"), include), Labelled(L.Get("ExcludeMatchingNames"), exclude));
        Build.Flyout(380, form, Microsoft.UI.Xaml.Controls.Primitives.FlyoutPlacementMode.BottomEdgeAlignedRight).ShowAt(from);
    }

    private void Unfold(string source)
    {
        if (!_open.Remove(source)) _open.Add(source);
        Fill();
    }

    private void Fill()
    {
        var group = _draft.Group;
        var members = group.Names;
        _given = group.Given;
        _count.Text = L.F("ItemCount", members.Count + _given.Values.Sum(g => g.Count));
        _members.Show(group.Rows);
        _members.Refresh();
        _none.Visibility = group.Rows.Count > 0 ? Visibility.Collapsed : Visibility.Visible;

        string q = _search.Text.Trim();
        bool Found(string name) => q.Length == 0 || name.Contains(q, StringComparison.OrdinalIgnoreCase);
        var items = new List<PickItem>();
        foreach (string c in _draft.Candidates.Where(c => Found(c) || Found(Store.Summary.Label(c)))) items.Add(new(c, null, Store.Summary.Label(c), members.Contains(c), Store.TypeLabel(c) ?? "", false));
        foreach (string source in _draft.Sources)
        {
            var nodes = _draft.NodesOf(source);
            var found = nodes.Where(Found).ToList();
            if (q.Length > 0 && found.Count == 0 && !Found(source)) continue;
            var inside = group.Taken(source).ToHashSet();
            bool open = _open.Contains(source) || q.Length > 0 && found.Count > 0;
            items.Add(new(source + "/", source, "", group.State(source), inside.Count > 0 && inside.Count < nodes.Count ? L.F("SelectedCount", inside.Count, nodes.Count) : L.F("ItemCount", nodes.Count), open));
            if (open) foreach (string node in found.Distinct()) items.Add(new($"{source}/{node}", source, node, inside.Contains(node), "", false));
        }
        _picks.Show(items);
    }

    /// <summary>Something that can be a member.</summary>
    /// <param name="Source">The subscription it comes from.</param>
    /// <param name="Name">Empty for the whole subscription.</param>
    /// <param name="On">Null when only a part is in.</param>
    private sealed record PickItem(string Key, string? Source, string Name, bool? On, string About, bool Open);

    private sealed partial class PickCells : Grid, IRow<PickItem>
    {
        private readonly CheckBox _box = new() { IsHitTestVisible = false, IsTabStop = false, MinWidth = 0, MinHeight = 0, IsThreeState = true, Padding = new(0), Width = 22, Height = 22 };
        private readonly TextBlock _name = Build.Text(), _about = Build.Text("", 12, Theme.Caption);
        private readonly Button _fold;
        private readonly FontIcon _arrow = (FontIcon)Symbol.Right.View(9, Theme.T2);
        private readonly Grid _row;
        private PickItem? _item;

        public PickCells(GroupDialog dialog)
        {
            // The row says whether it is in.
            AutomationProperties.SetAccessibilityView(_box, Microsoft.UI.Xaml.Automation.Peers.AccessibilityView.Raw);
            Height = 32;
            _fold = Build.Quiet(_arrow, () => { if (_item?.Source is { } source) dialog.Unfold(source); }, 7);
            _fold.Margin = new(0);
            _fold.Height = 24;
            _row = Build.Columns("auto,*,auto,auto", 8, _box, _name, _about, _fold);
            Children.Add(_row);
        }

        public void Show(PickItem item)
        {
            _item = item;
            bool whole = item.Source is not null && item.Name.Length == 0;
            _row.Margin = new(item.Source is not null && !whole ? 32 : 10, 0, whole ? 12 : Build.Bar, 0);
            _box.IsChecked = item.On;
            _name.Text = whole ? item.Source! : item.Name;
            _name.FontWeight = whole ? Build.Medium : Microsoft.UI.Text.FontWeights.Normal;
            _about.Text = item.About;
            _fold.Visibility = whole ? Visibility.Visible : Visibility.Collapsed;
            _arrow.Glyph = (item.Open ? Symbol.Expand : Symbol.Right).Font;
            _fold.Tip(item.Open ? L.Get("Collapse") : L.Get("Expand"));
            AutomationProperties.SetName(this, string.Join(L.Get("Comma"), new[] { _name.Text, item.About, item.On switch { true => L.Get("SelectedState"), null => L.Get("PartiallySelected"), _ => "" } }.Where(t => t.Length > 0)));
        }
    }

    private sealed partial class MemberCells : Grid, IRow<GroupRow>
    {
        private readonly GroupDialog _dialog;
        private readonly TextBlock _name = Build.Text(), _about = Build.Text("", 12, Theme.Caption);
        private readonly Button _first, _filter, _drop;
        private readonly FontIcon _star = (FontIcon)Symbol.Star.View(13, Theme.T3), _funnel = (FontIcon)Symbol.Filter.View(13, Theme.T3);
        private GroupRow _member = new("", null);

        public MemberCells(GroupDialog dialog)
        {
            _dialog = dialog;
            Height = 32;
            _first = Build.Quiet(_star, () => dialog.Change(() => dialog._draft.SetDefault(dialog._draft.Default == _member.Name ? null : _member.Name)), 7);
            _filter = Build.Quiet(_funnel, () => { if (_member.Source is { } source) dialog.Filters(source, _member.Key, _filter!); }, 7);
            _filter.Tip(L.Get("FilterByName"));
            _drop = Build.IconButton(Symbol.Close, L.Get("Exclude"), () => dialog.Change(() => dialog._draft.Regroup(g => g.Remove(_member.Key))), 9, 24);
            foreach (var button in new[] { _first, _filter }) (button.Margin, button.Height) = (new(0), 24);
            var row = Build.Columns("*,auto,auto,auto", 6, _name, _about, new Grid { Children = { _first, _filter } }, _drop);
            row.Margin = new(12, 0, 12, 0);
            Children.Add(row);
        }

        public void Show(GroupRow member)
        {
            _member = member;
            var source = member.Source;
            bool chosen = source is null && _dialog._draft.Default == member.Name;
            string name = source?.Name ?? _dialog.Store.Summary.Label(member.Name);
            var given = _dialog._given.GetValueOrDefault(member.Key) ?? [];
            // The nodes tell one place of a subscription from another.
            string nodes = string.Join(L.Get("ListSeparator"), given);
            _name.Inlines.Clear();
            _name.Inlines.Add(new Run { Text = name });
            if (nodes.Length > 0) _name.Inlines.Add(new Run { Text = "  " + nodes, FontSize = 12, Foreground = Theme.Caption.Brush });
            ToolTipService.SetToolTip(_name, nodes.Length > 0 ? nodes : null);
            _about.Text = source is null ? _dialog.Store.TypeLabel(member.Name) ?? "" : L.F("SelectedCount", given.Count, _dialog._draft.NodesOf(source.Name).Count);
            _first.Visibility = source is null && _dialog._draft.HasDefault ? Visibility.Visible : Visibility.Collapsed;
            _filter.Visibility = source is null ? Visibility.Collapsed : Visibility.Visible;
            _funnel.Foreground = (source is { Include.Custom: "", Exclude.Custom: "" } ? Theme.T4 : Theme.AccentText).Brush;
            _star.Glyph = chosen ? "\uE735" : Symbol.Star.Font;
            _star.Foreground = (chosen ? Theme.AccentText : Theme.T4).Brush;
            _first.Tip(chosen ? L.Get("Default") : L.Get("SetAsDefault"));
            AutomationProperties.SetName(this, string.Join(L.Get("Comma"), new[] { name, _about.Text, nodes, chosen ? L.Get("Default") : "" }.Where(t => t.Length > 0)));
        }
    }

    public static void Edit(FrameworkElement from, KernelStore store, string name)
    {
        if (ComponentDraft.Of(store, name) is { IsGroup: true } draft) _ = new GroupDialog(from, store, draft).Open(from);
    }

    public static void Add(FrameworkElement from, KernelStore store) => _ = new GroupDialog(from, store, ComponentDraft.NewGroup(store)).Open(from);
}
