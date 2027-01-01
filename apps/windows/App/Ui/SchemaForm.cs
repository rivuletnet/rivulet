using System.Text.Json;
using System.Text.Json.Nodes;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Automation;
using Microsoft.UI.Xaml.Controls;
using Kind = Rivulet.Catalog.InputKind;

namespace Rivulet.App;

/// <summary>Settings to fill in, each field edited the way its schema says. What is typed goes straight into the object given.</summary>
public sealed partial class SchemaForm : StackPanel
{
    private readonly double _labels;
    private readonly Catalog _catalog;
    private readonly IReadOnlyList<(string Key, string Title)> _outbounds;
    private readonly Action _changed;

    public SchemaForm(Catalog catalog, IReadOnlyList<(string Key, string Title)> outbounds, Action changed, double labels = 148)
    {
        (_catalog, _outbounds, _changed, _labels) = (catalog, outbounds, changed, labels);
        Spacing = 9;
    }

    public void Heading(string title, FrameworkElement? action = null) =>
        Children.Add(Build.Columns("*,auto", 8, Build.Text(title, 12.5, Theme.Caption, Build.Semibold), action ?? new Border()).Margin(0, Children.Count == 0 ? 0 : 12, 0, 1));

    public void Row(string label, FrameworkElement control, string? about = null)
    {
        var name = Build.Wrapping(label, 13);
        // The field itself, not what it is laid out with.
        var field = control is Panel { Children: [TextBox or PasswordBox, ..] } together ? together.Children[0] : control;
        AutomationProperties.SetName(field, label);
        if (about is { Length: > 0 })
        {
            string description = about.Replace("`", "");
            ToolTipService.SetToolTip(name, new ToolTip { Content = Build.Wrapping(description, 12), MaxWidth = 360 });
            AutomationProperties.SetHelpText(field, description);
        }
        control.VerticalAlignment = VerticalAlignment.Center;
        Children.Add(Build.Columns(FormattableString.Invariant($"{_labels},*"), 14, name, control));
    }

    public void Text(string label, string value, string hint, Action<string> set)
    {
        var box = Box(value, hint);
        box.TextChanged += (_, _) =>
        {
            set(box.Text);
            _changed();
        };
        Row(label, box);
    }

    private static TextBox Box(string value, string? hint) => new TextBox { Text = value, PlaceholderText = hint ?? "", IsSpellCheckEnabled = false }.Watched();

    /// <summary>Fields that are seldom needed, folded away.</summary>
    public void More(string title, IReadOnlyList<Catalog.Field> fields, JsonObject target) => More(title, fields.Count > 0, form =>
    {
        foreach (var f in fields) form.Field(f, target);
    });

    /// <param name="any">Whether there is anything to fold.</param>
    /// <param name="turned">Told when it is opened or folded.</param>
    public void More(string title, bool any, Action<SchemaForm> fill, bool open = false, Action<bool>? turned = null)
    {
        if (any) Fold(title, fill, open, turned);
    }

    private void Fold(string title, Action<SchemaForm> fill, bool open, Action<bool>? turned)
    {
        var inner = new SchemaForm(_catalog, _outbounds, _changed, _labels);
        var fold = new Expander
        {
            Header = Build.Text(title, 13), Content = inner, IsExpanded = open, HorizontalAlignment = HorizontalAlignment.Stretch, HorizontalContentAlignment = HorizontalAlignment.Stretch,
        };
        // Its fields are made when it first opens: some types have dozens.
        bool filled = false;
        void Fill()
        {
            if (filled) return;
            filled = true;
            fill(inner);
        }
        if (open) Fill();
        fold.Expanding += (_, _) =>
        {
            Fill();
            turned?.Invoke(true);
        };
        fold.Collapsed += (_, _) => turned?.Invoke(false);
        Children.Add(fold);
    }

    public void Field(Catalog.Field field, JsonObject target, string? hint = null)
    {
        var (kind, choices) = _catalog.Input(field);
        string label = field.Title + (field.Required ? " *" : "");
        string? empty = hint ?? _catalog.DefaultText(field);
        var value = target[field.Name];
        void Set(JsonNode? v)
        {
            if (v is null) target.Remove(field.Name); else target[field.Name] = v;
            _changed();
        }
        switch (kind)
        {
            case Kind.Nested:
                // An object without settings is left out, and comes back with the first one.
                var nested = value as JsonObject ?? [];
                var inner = new SchemaForm(_catalog, _outbounds, () =>
                {
                    if (nested.Count == 0) target.Remove(field.Name);
                    else if (nested.Parent is null) target[field.Name] = nested;
                    _changed();
                });
                Children.Add(new Expander
                {
                    Header = Build.Text(field.Title, 13), Content = inner, HorizontalAlignment = HorizontalAlignment.Stretch, HorizontalContentAlignment = HorizontalAlignment.Stretch,
                    IsExpanded = nested.Count > 0 && field.Required,
                });
                foreach (var f in _catalog.Nested(field)) inner.Field(f, nested);
                break;
            case Kind.Toggle:
                var toggle = new ToggleSwitch { IsOn = value is not null ? value.GetValueKind() == JsonValueKind.True : Catalog.Default(field)?.ValueKind == JsonValueKind.True, OnContent = "", OffContent = "", MinWidth = 0 };
                toggle.Toggled += (_, _) => Set(toggle.IsOn);
                Row(label, toggle, field.Description);
                break;
            case Kind.Choice:
                string now = value?.ToJsonString() ?? "";
                var options = choices.Select(c => (Key: JsonNode.Parse(c.Value.GetRawText())!.ToJsonString(), c.Title)).ToList();
                if (value is not null && options.All(o => o.Key != now)) options.Add((now, FieldText.Text(value)));
                if (value is null || !field.Required) options.Insert(0, ("", empty ?? (field.Required ? L.Get("Choose") : L.Get("LeaveUnset"))));
                Row(label, Pick(options, now, key => Set(key.Length == 0 ? null : JsonNode.Parse(key))), field.Description);
                break;
            case Kind.Reference:
                string to = FieldText.Text(value);
                var names = _outbounds.Any(o => o.Key == to) || to.Length == 0 ? _outbounds : [.. _outbounds, (to, to)];
                Row(label, Pick([("", L.Get("None")), .. names.OrderBy(o => o.Title, StringComparer.CurrentCultureIgnoreCase)], to, key => Set(key.Length == 0 ? null : key)), field.Description);
                break;
            case Kind.Secret:
                Row(label, Secret(FieldText.Text(value), empty ?? (field.Required ? L.Get("Required") : ""), t => Set(FieldText.Parse(Kind.Text, t))), field.Description);
                break;
            case Kind.Json:
                var json = Box(value?.ToJsonString(new() { WriteIndented = true, Encoder = System.Text.Encodings.Web.JavaScriptEncoder.UnsafeRelaxedJsonEscaping }) ?? "", "JSON");
                json.AcceptsReturn = true;
                json.MaxHeight = 160;
                json.FontFamily = (Microsoft.UI.Xaml.Media.FontFamily)Application.Current.Resources["CodeFont"];
                var wrong = Build.Text(L.Get("InvalidJSON"), 12, Theme.Danger);
                wrong.Visibility = Visibility.Collapsed;
                json.TextChanged += (_, _) =>
                {
                    try
                    {
                        Set(FieldText.Parse(Kind.Json, json.Text));
                        wrong.Visibility = Visibility.Collapsed;
                    }
                    catch (JsonException)
                    {
                        wrong.Visibility = Visibility.Visible;
                    }
                };
                Row(label, Build.Column(3, json, wrong), field.Description);
                break;
            default:
                string hinted = kind is Kind.List or Kind.Numbers ? empty ?? L.Get("SeparateWithCommas") : empty ?? "";
                var box = Box(kind is Kind.List or Kind.Numbers ? FieldText.List(value) : FieldText.Text(value), hinted);
                box.TextChanged += (_, _) => Set(FieldText.Parse(kind, box.Text));
                Row(label, box, field.Description);
                break;
        }
    }

    public static ComboBox Pick(IReadOnlyList<(string Key, string Title)> options, string now, Action<string> set)
    {
        // Two groups may have the same friendly name.
        var twice = options.GroupBy(o => o.Title).Where(g => g.Count() > 1).Select(g => g.Key).ToHashSet();
        var box = new ComboBox { HorizontalAlignment = HorizontalAlignment.Stretch, ItemTemplate = (DataTemplate)Application.Current.Resources["Choice"], ItemsSource = options.Select(o => twice.Contains(o.Title) ? L.F("Parentheses", o.Title, o.Key) : o.Title).ToList(), SelectedIndex = Math.Max(0, options.ToList().FindIndex(o => o.Key == now)) };
        box.SelectionChanged += (_, _) =>
        {
            if (box.SelectedIndex >= 0) set(options[box.SelectedIndex].Key);
        };
        return box;
    }

    private static Grid Secret(string value, string hint, Action<string> set)
    {
        var box = new PasswordBox { Password = value, PlaceholderText = hint, PasswordRevealMode = PasswordRevealMode.Hidden };
        box.PasswordChanged += (_, _) => set(box.Password);
        var eye = Build.IconButton(Signs.Viewer, L.Get("Show"), null, 14, 30);
        eye.Click += (_, _) =>
        {
            bool shown = box.PasswordRevealMode == PasswordRevealMode.Visible;
            box.PasswordRevealMode = shown ? PasswordRevealMode.Hidden : PasswordRevealMode.Visible;
            eye.Tip(shown ? L.Get("Show") : L.Get("Hide"));
        };
        return Build.Columns("*,auto", 4, box, eye);
    }
}
