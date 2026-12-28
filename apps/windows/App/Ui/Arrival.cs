using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Media;
using Microsoft.UI.Xaml.Media.Animation;
using Windows.UI.ViewManagement;

namespace Rivulet.App;

/// <summary>Parts that come one after another, from the top, when a page has something to show for the first time.</summary>
public sealed class Arrival
{
    private const double Rise = 8;
    private static readonly TimeSpan Each = TimeSpan.FromMilliseconds(240), Apart = TimeSpan.FromMilliseconds(40);

    private readonly UIElement[] _parts;
    private Storyboard? _playing;
    private bool _waiting;

    public Arrival(params UIElement[] parts)
    {
        _parts = parts;
        foreach (var part in parts) part.RenderTransform = new TranslateTransform();
        Wait();
    }

    /// <summary>Has them out of sight until <see cref="Play"/>.</summary>
    public void Wait()
    {
        if (_waiting) return;
        Settle();
        _waiting = true;
        foreach (var part in _parts) part.Opacity = 0;
    }

    /// <summary>Has them come, once after each <see cref="Wait"/>; at once where Windows is told not to animate.</summary>
    public void Play()
    {
        if (!_waiting) return;
        _waiting = false;
        foreach (var part in _parts) part.Opacity = 1;
        if (!new UISettings().AnimationsEnabled) return;
        _playing = new() { FillBehavior = FillBehavior.Stop };
        foreach (var (at, part) in _parts.Index())
        {
            Add(part, "Opacity", 0, 1, at * Apart);
            Add(part.RenderTransform, "Y", Rise, 0, at * Apart);
        }
        _playing.Completed += (_, _) => _playing = null;
        _playing.Begin();
    }

    /// <summary>Has those on their way where they belong.</summary>
    public void Settle()
    {
        _playing?.Stop();
        _playing = null;
    }

    private void Add(DependencyObject what, string property, double from, double to, TimeSpan after)
    {
        var frames = new DoubleAnimationUsingKeyFrames
        {
            KeyFrames =
            {
                new DiscreteDoubleKeyFrame { KeyTime = KeyTime.FromTimeSpan(TimeSpan.Zero), Value = from },
                new DiscreteDoubleKeyFrame { KeyTime = KeyTime.FromTimeSpan(after), Value = from },
                new EasingDoubleKeyFrame { KeyTime = KeyTime.FromTimeSpan(after + Each), Value = to, EasingFunction = new CubicEase { EasingMode = EasingMode.EaseOut } },
            },
        };
        Storyboard.SetTarget(frames, what);
        Storyboard.SetTargetProperty(frames, property);
        _playing!.Children.Add(frames);
    }
}
