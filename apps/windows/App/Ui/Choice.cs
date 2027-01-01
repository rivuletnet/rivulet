using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Automation;
using Microsoft.UI.Xaml.Controls;

namespace Rivulet.App;

/// <summary>A setting that is one of a few values.</summary>
public sealed partial class Choice<T> : Grid where T : notnull
{
    private readonly ComboBox _box = new() { MinWidth = 120, HorizontalAlignment = HorizontalAlignment.Stretch };
    private readonly List<T> _values;
    private T _value;

    public event Action<T>? Picked;

    public Choice(string name, IEnumerable<(T Value, string Label)> options, T value)
    {
        _value = value;
        HorizontalAlignment = HorizontalAlignment.Left;
        VerticalAlignment = VerticalAlignment.Center;
        var all = options.ToList();
        _values = [.. all.Select(o => o.Value)];
        _box.ItemsSource = all.Select(o => o.Label).ToList();
        _box.SelectedIndex = _values.IndexOf(value);
        AutomationProperties.SetName(_box, name);
        _box.SelectionChanged += (_, _) =>
        {
            if (_box.SelectedIndex < 0 || Equals(_values[_box.SelectedIndex], _value)) return;
            _value = _values[_box.SelectedIndex];
            Picked?.Invoke(_value);
        };
        Children.Add(_box);
    }

    public T Value
    {
        get => _value;
        set
        {
            _value = value;
            _box.SelectedIndex = _values.IndexOf(value);
        }
    }

    public string HelpText { set => AutomationProperties.SetHelpText(_box, value); }
    public bool IsEnabled { set => _box.IsEnabled = value; }
}
