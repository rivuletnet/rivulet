using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Automation;
using Microsoft.UI.Xaml.Controls;
using Microsoft.Windows.Storage.Pickers;
using Rivulet.Control;

namespace Rivulet.App;

/// <summary>Where a subscription comes from, and the steps its nodes go through.</summary>
public sealed partial class SourceDialog : EditorDialog
{
    /// <summary>How often something downloaded is looked at again.</summary>

    private readonly SourceDraft _draft;
    private readonly FrameworkElement _from;
    private readonly StackPanel _steps = new() { Spacing = 8 };
    private readonly List<TextBlock> _said = [];
    private readonly TextBlock _failed = Build.Wrapping("", 12.5, Theme.Danger);

    protected override IReadOnlyList<string> Follows => _draft.Follows;

    private SourceDialog(FrameworkElement from, KernelStore store, SourceDraft draft, ulong? every = null)
        : base(new(new(store), () => draft.Edit, () => draft.Problem), draft.Original, L.Get("Save"), 540, new EditDesk(store).CanKeep("subscriptions", draft.Original))
    {
        (_from, _draft) = (from, draft);
        var form = new SchemaForm(store.Catalog, [], Touch);
        var name = new TextBox { Text = FieldText.Text(draft.Value["name"]), IsSpellCheckEnabled = false }.Watched();
        void Named() => name.PlaceholderText = draft.Suggested;
        if (draft.IsRemote)
            form.Text(L.Get("Address"), FieldText.Text(draft.Value["url"]), "https://", t =>
            {
                draft.Set("url", t);
                Named();
            });
        else form.Row(L.Get("FileLabel"), FileBox(this, FieldText.Text(draft.Value["path"]), t =>
        {
            draft.Set("path", t);
            Touch();
        }));
        name.TextChanged += (_, _) =>
        {
            draft.Set("name", name.Text);
            Touch();
        };
        Named();
        form.Row(L.Get("Name"), name);
        if (draft.IsRemote) Downloads(form, store, FieldText.Text(draft.Value["update_interval"]), FieldText.Text(draft.Value["download_detour"]), draft.Name, draft.Set, Touch,
            Words.Join(L.Get("Default"), every is { } given && FieldText.Empty(draft.Value["update_interval"]) ? Format.Interval(given) : null));
        if (draft.IsRemote) form.Text("User-Agent", FieldText.Text(draft.Value["user_agent"]), L.Get("Default"), t => draft.Set("user_agent", t));
        var own = new ToggleSwitch { IsOn = draft.OwnGroup, OnContent = "", OffContent = "", MinWidth = 0 };
        own.Toggled += (_, _) =>
        {
            draft.OwnGroup = own.IsOn;
            Touch();
        };
        form.Row(L.Get("GroupWithTheSameName"), own);
        NodeDialog.Groups(form, draft.TakenBy, _ => false, Touch);
        var add = Build.Quiet(Build.Row(5, Symbol.Add.View(11, Theme.AccentText), Build.Text(L.Get("AddStep"), 12.5, Theme.AccentText)), null, 8);
        add.Height = 26;
        add.Flyout = new MenuFlyout();
        foreach (var kind in Enum.GetValues<CleaningStep.Kind>())
            ((MenuFlyout)add.Flyout).Items.Add(Build.Item(CleaningStep.Title(kind), () =>
            {
                draft.Steps.Add(new(kind));
                Changed(again: true);
            }));
        form.Heading(L.Get("Cleanup"), add);
        form.Children.Add(_steps);
        form.Children.Add(_failed);
        form.Children.Add(NodeDialog.Removing(L.Get("DeleteSubscription"), () => Leave(() => _ = ChangeDialog.Remove(_from, Store, "subscriptions", draft.Original))));
        draft.Previewed += Tell;
        Steps();
        _ = draft.Preview();
        Lay(form);
    }

    /// <summary>The interval and the way of something the kernel downloads; `unset` is how often without an interval.</summary>
    internal static void Downloads(SchemaForm form, KernelStore store, string interval, string through, string own, Action<string, string> set, Action changed, string? unset = null)
    {
        void Set(string key, string value)
        {
            set(key, value);
            changed();
        }
        var intervals = RuleSetDraft.Intervals.ToList();
        if (interval.Length > 0 && intervals.All(i => i.Key != interval)) intervals.Add((interval, interval));
        form.Row(L.Get("UpdateInterval"), SchemaForm.Pick([("", unset ?? RuleSetDraft.Daily), .. intervals], interval, v => Set("update_interval", v)));
        form.Row(L.Get("DownloadVia"), SchemaForm.Pick([("", RuleSetDraft.ByRules), .. store.Summary.Ways([own])], through, v => Set("download_detour", v)));
    }

    /// <summary>A path to type, or to pick.</summary>
    internal static Grid FileBox(FrameworkElement within, string path, Action<string> set)
    {
        var box = new TextBox { Text = path, IsSpellCheckEnabled = false };
        box.TextChanged += (_, _) => set(box.Text);
        return Build.Columns("*,auto", 6, box, Build.IconButton(Symbol.Folder, L.Get("ChooseFileAction"), async () =>
        {
            var picker = new FileOpenPicker(within.XamlRoot.ContentIslandEnvironment.AppWindowId) { FileTypeFilter = { "*" } };
            if (await picker.PickSingleFileAsync() is { } picked) box.Text = picked.Path;
        }, 14, 30));
    }

    private void Changed(bool again = false)
    {
        if (again) Steps();
        Touch();
        _ = _draft.Preview();
    }

    private void Tell()
    {
        for (int i = 0; i < _said.Count; i++) _said[i].Text = i < _draft.Effects.Count ? CleaningStep.Said(_draft.Effects[i]) ?? "" : "";
        _failed.Text = _draft.PreviewError ?? "";
        _failed.Visibility = _failed.Text.Length > 0 ? Visibility.Visible : Visibility.Collapsed;
    }

    private static TextBox Pattern(string text, string hint, Action<string> set)
    {
        var box = new TextBox { Text = text, PlaceholderText = hint, IsSpellCheckEnabled = false, FontFamily = (Microsoft.UI.Xaml.Media.FontFamily)Application.Current.Resources["CodeFont"] };
        box.TextChanged += (_, _) => set(box.Text);
        return box;
    }

    private FrameworkElement Values(CleaningStep step)
    {
        switch (step.What)
        {
            case CleaningStep.Kind.Include or CleaningStep.Kind.Exclude:
                return Pattern(step.Pattern, L.Get("Regex"), t =>
                {
                    step.Pattern = t;
                    Changed();
                });
            case CleaningStep.Kind.Rename:
                var rules = Build.Column(4);
                for (int i = 0; i < step.Renames.Count; i++)
                {
                    int at = i;
                    var row = Build.Columns("*,auto,*,28", 6, Pattern(step.Renames[at].Pattern, L.Get("Regex"), t =>
                    {
                        step.Renames[at] = (t, step.Renames[at].Replace);
                        Changed();
                    }), Symbol.Right.View(9, Theme.T3), Pattern(step.Renames[at].Replace, L.Get("ReplaceWith"), t =>
                    {
                        step.Renames[at] = (step.Renames[at].Pattern, t);
                        Changed();
                    }));
                    row.Children.Add((at == step.Renames.Count - 1 ? Build.IconButton(Symbol.Add, L.Get("AddAnother"), () =>
                    {
                        step.Renames.Add(("", ""));
                        Changed(again: true);
                    }, 11, 28) : Build.IconButton(Symbol.Close, L.Get("Exclude"), () =>
                    {
                        step.Renames.RemoveAt(at);
                        Changed(again: true);
                    }, 9, 28)).At(column: 3));
                    rules.Children.Add(row);
                }
                return rules;
            case CleaningStep.Kind.Sort:
                return SchemaForm.Pick([(SortOrder.Name.Name(), L.Get("ByName")), (SortOrder.Original.Name(), L.Get("OriginalOrder"))], step.Order.Name(), key =>
                {
                    step.Order = WireEnum<SortOrder>.Parse(key);
                    Changed();
                });
            default: return new Border();
        }
    }

    private void Steps()
    {
        _steps.Children.Clear();
        _said.Clear();
        for (int i = 0; i < _draft.Steps.Count; i++)
        {
            int at = i;
            var step = _draft.Steps[at];
            void Move(int to)
            {
                _draft.Steps.RemoveAt(at);
                if (to >= 0) _draft.Steps.Insert(to, step);
                Changed(again: true);
            }
            var said = Build.Text("", 12, Theme.Caption).Align(HorizontalAlignment.Right);
            _said.Add(said);
            Button up = Build.IconButton(Symbol.Up, L.Get("MoveUp"), () => Move(at - 1), 11, 28), down = Build.IconButton(Symbol.Down, L.Get("MoveDown"), () => Move(at + 1), 11, 28);
            (up.IsEnabled, down.IsEnabled) = (at > 0, at < _draft.Steps.Count - 1);
            var tools = Build.Row(0, up, down, Build.IconButton(Symbol.Close, L.Get("Exclude"), () => Move(-1), 9, 28));
            var row = Build.Columns("38,*,72,auto", 8, Build.Text(CleaningStep.Title(step.What), 13, null, Build.Medium), Values(step), said, tools);
            row.MinHeight = 32;
            AutomationProperties.SetName(row, CleaningStep.Title(step.What));
            _steps.Children.Add(row);
        }
        Tell();
    }

    /// <param name="every">How often it is downloaded now.</param>
    public static void Edit(FrameworkElement from, KernelStore store, string name, ulong? every)
    {
        if (SourceDraft.Of(store, name) is { } draft) _ = new SourceDialog(from, store, draft, every).Open(from);
    }
}
