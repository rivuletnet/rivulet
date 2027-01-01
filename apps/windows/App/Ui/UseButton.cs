using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Input;
using Microsoft.UI.Xaml.Media;

namespace Rivulet.App;

/// <summary>使用这份配置: busy in its place while the kernel changes over, a check there for a moment, and then it goes. When it fails it is as it was.</summary>
public sealed partial class UseButton : Grid
{
    private enum Step { Gone, Offered, Busy, Done }

    private static readonly string Label = L.Get("UseThisConfiguration");
    private static readonly TimeSpan Said = TimeSpan.FromSeconds(1.2), Fade = TimeSpan.FromMilliseconds(200);

    private readonly Button _button;
    private readonly TextBlock _word = new() { Text = Label };
    private readonly ProgressRing _ring = new() { Width = 20, Height = 20, MinWidth = 0, MinHeight = 0, IsActive = false };
    /// <summary>The same words twice, one over the other: as they are on the button, which goes with it, and as they are without.</summary>
    private readonly StackPanel _on = Build.Row(6, Symbol.Check.View(13, Theme.OnAccent), Build.Text(L.Get("InUse"), 12.5, Theme.OnAccent)), _check = Build.Row(6, Symbol.Check.View(13, Theme.Ok), Build.Text(L.Get("InUse"), 12.5));
    private Step _step;
    private bool _offered;
    private int _turn;

    /// <summary>It did what it says.</summary>
    public event Action? Used;
    /// <summary>It has said so for long enough.</summary>
    public event Action? Left;

    /// <param name="use">Whether it came about.</param>
    /// <param name="may">Asked first, while nothing has begun.</param>
    public UseButton(Button button, Func<Task<bool>> use, Func<Task<bool>>? may = null)
    {
        _button = button;
        // All in one place: it stays as wide as its words.
        button.Content = new Grid { Children = { _word, _ring.Align(HorizontalAlignment.Center), _on.Align(HorizontalAlignment.Center) } };
        Children.Add(button);
        // It lies over the button, also while it is not seen.
        _check.IsHitTestVisible = false;
        Children.Add(_check.Align(HorizontalAlignment.Center));
        button.Click += async (_, _) =>
        {
            if (_step != Step.Offered || may is not null && !await may() || _step != Step.Offered) return;
            Turn(Step.Busy);
            bool used = await use();
            // Another one may be looked at by now.
            Turn(_offered ? Step.Offered : used ? Step.Done : Step.Gone);
            if (_step != Step.Done) return;
            Used?.Invoke();
            int turn = _turn;
            await Task.Delay(Said);
            if (turn != _turn) return;
            Build.Glide(this, nameof(Opacity), 1, 0, Fade);
            Opacity = 0;
            await Task.Delay(Fade);
            if (turn != _turn) return;
            Turn(Step.Gone);
            Left?.Invoke();
        };
        Turn(Step.Gone);
    }

    /// <summary>Whether it is still at it, or says that it did.</summary>
    public bool Playing => _step is Step.Busy or Step.Done;

    /// <param name="offered">What is shown can be used, and is not.</param>
    public void Show(bool offered, bool able)
    {
        _offered = offered;
        _button.IsEnabled = able || _step == Step.Busy;
        if (_step == Step.Busy) return;
        if (offered) Turn(Step.Offered); else if (_step == Step.Offered) Turn(Step.Gone);
    }

    /// <summary>The ring takes the colour of a brush and not its opacity.</summary>
    private static Brush? Track(Brush of) => of is SolidColorBrush { Color: var c } ? new SolidColorBrush(Windows.UI.Color.FromArgb((byte)(c.A * 0.3), c.R, c.G, c.B)) : null;

    private void Turn(Step step)
    {
        if (step == _step && step != Step.Gone) return;
        var was = _step;
        _step = step;
        _turn++;
        bool busy = step == Step.Busy, done = step == Step.Done;
        if (busy)
        {
            _ring.Foreground = _button.Foreground;
            // Its arc takes a while to grow; the track is seen at once.
            _ring.Background = Track(_button.Foreground);
        }
        _ring.IsActive = busy;
        _button.IsHitTestVisible = !busy && !done;
        // Where the ring was there are words in the same frame.
        _on.Opacity = done ? 1 : 0;
        (_word.Opacity, _button.Opacity, _check.Opacity, Opacity) = (busy || done ? 0 : 1, done ? 0 : 1, done ? 1 : 0, 1);
        if (done)
        {
            Build.Glide(_button, nameof(Opacity), 1, 0, Fade);
            Build.Glide(_check, nameof(Opacity), 0, 1, Fade);
        }
        else if (was == Step.Gone && step == Step.Offered) Build.Glide(this, nameof(Opacity), 0, 1, Fade);
        _button.Named(busy ? L.Get("Switching") : done ? L.Get("InUse") : Label);
        // The focus of a button that goes would jump to the window's first one.
        if (step == Step.Gone && _button.FocusState != FocusState.Unfocused) FocusManager.TryMoveFocus(FocusNavigationDirection.Next, new FindNextElementOptions { SearchRoot = XamlRoot.Content });
        Visibility = step == Step.Gone ? Visibility.Collapsed : Visibility.Visible;
    }
}
