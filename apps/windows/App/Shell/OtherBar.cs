using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Rivulet.Control;

namespace Rivulet.App;

/// <summary>Over a page while it shows a configuration that is not in use: which one, and the ways out of it. Once it is in use the bar says so, and goes.</summary>
public sealed partial class OtherBar : Grid
{
    private static readonly TimeSpan Slide = TimeSpan.FromMilliseconds(220);

    private readonly TextBlock _text = Build.Text("", 13).Whole();
    private readonly UseButton _use;
    private readonly Button _done = Small();
    private KernelStore? _other;
    private string? _name;
    private int _turn;

    private static Button Small() => new() { FontSize = 12.5, Padding = new(12, 3, 12, 4) };

    /// <param name="use">Whether it came about.</param>
    public OtherBar(Func<Task<bool>> use, Action done)
    {
        Background = Theme.Accent.Fade(0.09, 0.14).Brush;
        BorderBrush = Theme.Line.Brush;
        BorderThickness = new(0, 1, 0, 1);
        MinHeight = Least;
        Padding = new(20, 5, 16, 5);
        _use = new(Small(), async () =>
        {
            _done.IsEnabled = false;
            bool used = await use();
            _done.IsEnabled = !used;
            return used;
        });
        _use.Used += () =>
        {
            // Not there any more, but its place is: what is said beside it stays where the button was.
            (_done.Opacity, _done.IsHitTestVisible, _done.IsTabStop) = (0, false, false);
            _text.Text = Said("profile_other_used");
            _text.Foreground = Theme.T1.Brush;
        };
        _use.Left += Leave;
        _done.Content = L.Get("Done");
        _done.Click += (_, _) => done();
        Children.Add(Build.Columns("auto,*,auto,auto", 10, Symbol.Edit.View(14, Theme.AccentText), _text, _use, _done));
        Visibility = Visibility.Collapsed;
    }

    private const double Least = 42;

    private string Said(string key) => Words.Text(TextTable.Message, key, new Dictionary<string, string> { ["name"] = _name! });

    /// <summary>What is under it comes up to its place without a jump.</summary>
    private async void Leave()
    {
        if (_other is not null) return;
        int turn = ++_turn;
        double height = ActualHeight;
        (MinHeight, Height, Opacity) = (0, 0, 0);
        Build.Glide(this, nameof(Height), height, 0, Slide);
        Build.Glide(this, nameof(Opacity), 1, 0, Slide);
        await Task.Delay(Slide);
        if (turn == _turn) Visibility = Visibility.Collapsed;
    }

    public void Show(KernelStore? other)
    {
        _other = other;
        _use.Show(other is { Ended: null }, other?.Status.IsOpen == true);
        // It ends what it began first.
        if (_use.Playing && (other is null || other.Profile == _name)) return;
        if (other is null)
        {
            if (Height is not 0) Visibility = Visibility.Collapsed;
            return;
        }
        _turn++;
        (MinHeight, Height, Opacity, Visibility) = (Least, double.NaN, 1, Visibility.Visible);
        _name = other.Profile;
        _text.Text = other.Ended ?? Words.Join(Said("profile_editing"), Words.Text(TextTable.Message, "profile_unused"));
        _text.Foreground = (other.Ended is null ? Theme.T1 : Theme.Danger).Brush;
        (_done.Opacity, _done.IsHitTestVisible, _done.IsTabStop, _done.IsEnabled) = (1, true, true, true);
    }
}
