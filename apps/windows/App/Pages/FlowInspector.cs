using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Rivulet.Control;

namespace Rivulet.App;

/// <summary>One connection in full, under the table.</summary>
public sealed partial class FlowInspector : Grid
{
    private readonly KernelStore _store;
    private readonly InsightModel _model;
    private readonly AppIcon _icon = new(28);
    private readonly TextBlock _source = Build.Text("", 14, null, Build.Semibold), _number = Build.Text("", 12, Theme.T3), _target = Build.Text("", 13, Theme.T2), _slow = Build.Text("", 13, Theme.Reject), _error = Build.Wrapping("", 12, Theme.Danger);
    private readonly ProtocolTag _protocol = new();
    private readonly Button _end;
    private readonly Part _problem = new(), _test = new(), _tested = new();
    private readonly Grid _facts = new() { ColumnSpacing = 28, RowSpacing = 14 };
    private readonly List<(string Name, TextBlock Value)> _shown = [];
    private IReadOnlyList<Flows.Section> _sections = [];
    private FlowRow? _row;
    private int _columns;

    public FlowInspector(AppContext app, InsightModel model, Action close)
    {
        (_store, _model) = (app.Store, model);
        BorderBrush = Theme.Line.Brush;
        BorderThickness = new(0, 1, 0, 0);
        Padding = new(16, 10, 12, 10);
        MaxHeight = 268;
        _target.IsTextSelectionEnabled = _error.IsTextSelectionEnabled = true;
        _error.FontFamily = (Microsoft.UI.Xaml.Media.FontFamily)Application.Current.Resources["CodeFont"];
        var names = Build.Column(2, Build.Row(8, _source, _number), Build.Row(8, _protocol, _target, _slow));
        _end = Build.Quiet(Build.Text(L.Get("Disconnect"), 12.5, Theme.Danger), () => { if (_row is { } row) _ = model.Connections.End([row]); }, 10);
        _end.Height = 28;
        _end.Margin = new(0);
        var head = Build.Columns("auto,*,auto,auto,auto,auto", 11, _icon, names, _problem, _test, _end, Build.IconButton(Symbol.Close, L.Get("Close"), close, 12, 28));
        var body = new ScrollViewer { Content = Build.Column(10, _error, _facts), Padding = new(0, 0, Build.Bar, 0) };
        RowSpacing = 10;
        RowDefinitions.Add(new() { Height = GridLength.Auto });
        RowDefinitions.Add(new() { Height = GridLength.Auto });
        RowDefinitions.Add(new());
        Children.Add(head);
        Children.Add(_tested.At(row: 1));
        Children.Add(body.At(row: 2));
        SizeChanged += (_, e) =>
        {
            int columns = e.NewSize.Width >= 820 ? 4 : 2;
            if (columns == _columns) return;
            _columns = columns;
            Lay();
        };
    }

    public void Show(FlowRow row)
    {
        _row = row;
        _icon.Show(row.Flow.Origin?.Kind, _model.Connections.ProgramOf(row));
        _source.Text = row.Source;
        _number.Text = $"#{row.Id}";
        _target.Text = row.Target;
        _protocol.Show(row.Protocol);
        _slow.Text = Flows.Slow(row) ?? "";
        _end.Visibility = row.Active ? Visibility.Visible : Visibility.Collapsed;
        _error.Text = row.Disconnect ?? "";
        _error.Foreground = (_model.Discovery.Troubles.Of(row) is null ? Theme.T2 : Theme.Danger).Brush;
        _error.Visibility = _error.Text.Length > 0 ? Visibility.Visible : Visibility.Collapsed;
        var problem = _model.Discovery.Covering(row);
        _problem.Show((problem?.Id, problem?.Tone), () => problem is null ? null : Build.Quiet(Build.Row(7, problem.View(12), Build.Text(_model.Discovery.Say(problem).Title, 12.5)), () => _model.ShowProblem(problem.Id), 10).Sized(height: 28).Margin(0, 0, 0, 0));
        var (testing, tested) = (_model.Connections.Test.Testing == row.Key, _model.Connections.Test.Of(row.Key));
        _test.Show((row.Key, row.TestTarget, testing), () =>
        {
            if (row.TestTarget is not { } target) return null;
            var button = Build.Quiet(testing ? Build.Spinner(13) : Build.Text(L.Get("TestAction"), 12.5), () => _ = _model.Connections.Test.Run(row.Key, target), 10).Sized(64, 28).Margin(0, 0, 0, 0);
            button.IsEnabled = !testing;
            return button.Named(L.Get("TestAction"));
        });
        _tested.Show((row.Key, tested), () => tested is null ? null : NodeActions.Result(_store, tested));
        var before = _sections;
        _sections = Flows.Facts(row, _model.Connections.At, _store.NetworkName, _model.Subject.IsDirect(row.Flow.Route.Outbound), _model.Connections.Rules.Condition(row));
        // The same facts with new figures keep their places, and a selection in them.
        if (before.SelectMany(Names).SequenceEqual(_sections.SelectMany(Names)))
        {
            foreach (var (block, value) in _shown.Zip(_sections.SelectMany(s => s.Facts))) if (block.Value.Text != value.Value) block.Value.Text = value.Value;
        }
        else Lay();
    }

    private static IEnumerable<string> Names(Flows.Section s) => s.Facts.Select(f => f.Name).Prepend(s.Title);

    private void Lay()
    {
        _facts.Children.Clear();
        _facts.ColumnDefinitions.Clear();
        _facts.RowDefinitions.Clear();
        _shown.Clear();
        if (_columns == 0) return;
        for (int i = 0; i < _columns; i++) _facts.ColumnDefinitions.Add(new());
        for (int i = 0; i < (_sections.Count + _columns - 1) / _columns; i++) _facts.RowDefinitions.Add(new() { Height = GridLength.Auto });
        for (int i = 0; i < _sections.Count; i++)
        {
            var column = Build.Column(4, Build.Text(_sections[i].Title, 12, Theme.T3, Build.Medium));
            foreach (var (name, value) in _sections[i].Facts)
            {
                var label = Build.Text(name, 12.5, Theme.Caption);
                var figure = Build.Text(value, 12.5);
                figure.IsTextSelectionEnabled = true;
                // What it asked for needs more than a line.
                if (name == Flows.RuleFact) figure.TextWrapping = TextWrapping.Wrap;
                label.VerticalAlignment = VerticalAlignment.Top;
                _shown.Add((name, figure));
                column.Children.Add(Build.Columns("66,*", 6, label, figure));
            }
            _facts.Children.Add(column.At(i / _columns, i % _columns));
        }
    }
}
