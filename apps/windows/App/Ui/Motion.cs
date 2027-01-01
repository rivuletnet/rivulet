using System.Runtime.CompilerServices;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Media;
using Microsoft.UI.Xaml.Media.Animation;
using Windows.UI.ViewManagement;

namespace Rivulet.App;

/// <summary>
/// Moves something to where it is to be, from wherever it is at that moment: another word in the
/// middle of the way turns it around there. At once where Windows is told not to animate.
/// </summary>
public static class Motion
{
    private sealed record Way(Storyboard Board, double From, double To, long Began, double Seconds, bool Late)
    {
        /// <summary>Where it is by now. The system does not say so of an animation it runs by itself.</summary>
        public double Now
        {
            get
            {
                double gone = Math.Clamp(System.Diagnostics.Stopwatch.GetElapsedTime(Began).TotalSeconds / Seconds, 0, 1), left = 1 - gone;
                return Late ? From + (To - From) * gone * gone * gone : To + (From - To) * left * left * left;
            }
        }
    }

    private static readonly ConditionalWeakTable<DependencyObject, Dictionary<string, Way>> s_going = [];
    private static readonly UISettings s_settings = new();

    public static bool IsOn => s_settings.AnimationsEnabled;

    /// <param name="now">Where it stands while nothing moves it.</param>
    /// <param name="set">Puts it there.</param>
    /// <param name="done">Called where it arrives, not when it is turned around before.</param>
    /// <param name="late">Most of it comes at the end, and not at the beginning.</param>
    private static void Go(DependencyObject what, string property, double now, double to, double seconds, Action<double> set, Action? done, double? from, bool late = false)
    {
        var going = s_going.GetValue(what, _ => []);
        if (going.TryGetValue(property, out var way))
        {
            if (from is null && way.To == to) return;
            now = way.Now;
            going.Remove(property);
            way.Board.Stop();
        }
        double start = from ?? now;
        set(to);
        if (!IsOn || seconds == 0 || start == to)
        {
            done?.Invoke();
            return;
        }
        var move = new DoubleAnimation { From = start, To = to, Duration = TimeSpan.FromSeconds(seconds), EnableDependentAnimation = true, EasingFunction = new CubicEase { EasingMode = late ? EasingMode.EaseIn : EasingMode.EaseOut } };
        Storyboard.SetTarget(move, what);
        Storyboard.SetTargetProperty(move, property);
        var board = new Storyboard { FillBehavior = FillBehavior.Stop, Children = { move } };
        var gone = new Way(board, start, to, System.Diagnostics.Stopwatch.GetTimestamp(), seconds, late);
        going[property] = gone;
        board.Completed += (_, _) =>
        {
            if (!going.TryGetValue(property, out var last) || last != gone) return;
            going.Remove(property);
            done?.Invoke();
        };
        board.Begin();
    }

    /// <param name="from">Where it begins; without it, where it is.</param>
    public static void Fade(UIElement what, double to, double seconds = 0.15, Action? done = null, double? from = null) =>
        Go(what, nameof(UIElement.Opacity), what.Opacity, to, seconds, v => what.Opacity = v, done, from);

    /// <summary>Has it come up where others are just leaving: it is hardly seen before they are gone.</summary>
    public static void Appear(UIElement what, double seconds) => Go(what, nameof(UIElement.Opacity), what.Opacity, 1, seconds, v => what.Opacity = v, null, 0, true);

    public static void Height(FrameworkElement what, double to, double seconds, Action? done = null) =>
        Go(what, nameof(FrameworkElement.Height), double.IsNaN(what.Height) ? what.ActualHeight : what.Height, to, seconds, v => what.Height = v, done, null);

    private static TranslateTransform Shift(UIElement what) => what.RenderTransform as TranslateTransform ?? (TranslateTransform)(what.RenderTransform = new TranslateTransform());

    public static void Across(UIElement what, double to, double seconds, Action? done = null, double? from = null)
    {
        var shift = Shift(what);
        Go(shift, nameof(TranslateTransform.X), shift.X, to, seconds, v => shift.X = v, done, from);
    }

    public static void Down(UIElement what, double to, double seconds, double? from = null, Action? done = null)
    {
        var shift = Shift(what);
        Go(shift, nameof(TranslateTransform.Y), shift.Y, to, seconds, v => shift.Y = v, done, from);
    }

    /// <summary>Grows it from smaller around its middle: it is there anew.</summary>
    public static void Pop(FrameworkElement what, double from = 0.4)
    {
        what.RenderTransformOrigin = new(0.5, 0.5);
        Zoom(what, 1, 0.3, from);
    }

    public static void Zoom(FrameworkElement what, double to, double seconds, double? from = null)
    {
        var scale = what.RenderTransform as ScaleTransform ?? (ScaleTransform)(what.RenderTransform = new ScaleTransform());
        Go(scale, nameof(ScaleTransform.ScaleX), scale.ScaleX, to, seconds, v => scale.ScaleX = v, null, from);
        Go(scale, nameof(ScaleTransform.ScaleY), scale.ScaleY, to, seconds, v => scale.ScaleY = v, null, from);
    }

    /// <summary>How far from its place it is now.</summary>
    public static double Off(UIElement what, bool across = false) => what.RenderTransform is not TranslateTransform shift ? 0
        : s_going.TryGetValue(shift, out var going) && going.TryGetValue(across ? nameof(TranslateTransform.X) : nameof(TranslateTransform.Y), out var way) ? way.Now : across ? shift.X : shift.Y;

    /// <summary>In its place at once, whole.</summary>
    public static void Rest(UIElement what)
    {
        if (what.RenderTransform is TranslateTransform shift)
        {
            Halt(shift);
            (shift.X, shift.Y) = (0, 0);
        }
        Halt(what);
        what.Opacity = 1;
    }

    private static void Halt(DependencyObject what)
    {
        if (!s_going.TryGetValue(what, out var going)) return;
        s_going.Remove(what);
        foreach (var way in going.Values) way.Board.Stop();
    }
}
