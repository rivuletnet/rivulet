using Microsoft.UI.Input;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Automation;
using Microsoft.UI.Xaml.Automation.Peers;
using Microsoft.UI.Xaml.Automation.Provider;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Controls.Primitives;
using Microsoft.UI.Xaml.Shapes;
using Windows.System;

namespace Rivulet.App;

/// <summary>The gradient's color: the ones offered, then the system's picker for any other.</summary>
public sealed partial class WashColors : StackPanel
{
    private const double Side = 28;

    private readonly List<(uint Color, Dot Dot)> _offered = [];
    private readonly Dot _own;
    private uint _color;

    public event Action<uint>? Picked;

    public WashColors(uint color)
    {
        Orientation = Orientation.Horizontal;
        VerticalAlignment = VerticalAlignment.Center;
        foreach (var (tint, name) in new[]
        {
            (Theme.PresetBlue, L.Get("RivuletBlue")), (Theme.PresetTeal, L.Get("Teal")), (Theme.PresetAmber, L.Get("Amber")), (Theme.PresetRose, L.Get("Rose")), (Theme.PresetViolet, L.Get("Purple")), (Theme.PresetGraphite, L.Get("Graphite")),
        })
        {
            uint rgb = tint.Color.Rgb();
            var dot = new Dot(name);
            dot.Click += (_, _) => Pick(rgb);
            _offered.Add((rgb, dot));
            Children.Add(dot);
        }
        _own = new(L.Get("OtherColor"));
        _own.Click += (_, _) => Choose();
        Children.Add(_own);
        Show(color);
    }

    private void Show(uint color)
    {
        _color = color;
        foreach (var (offered, dot) in _offered) dot.Show(offered, offered == color);
        // Without a color of its own it is a way in, not a seventh choice.
        bool own = _offered.All(o => o.Color != color);
        _own.Show(own ? color : null, own);
    }

    private void Pick(uint color)
    {
        if (color == _color) return;
        Show(color);
        Picked?.Invoke(color);
    }

    private void Choose()
    {
        var picker = new ColorPicker { Color = Tint.Of(_color), IsAlphaEnabled = false, IsMoreButtonVisible = false, IsColorChannelTextInputVisible = false };
        picker.ColorChanged += (_, e) => Pick(e.NewColor.Rgb());
        new Flyout { Content = picker, Placement = FlyoutPlacementMode.BottomEdgeAlignedRight, ShouldConstrainToRootBounds = false }.ShowAt(_own);
    }

    /// <summary>A color to choose, ringed when it is chosen.</summary>
    private sealed partial class Dot : ToggleButton
    {
        private readonly Ellipse _fill = new() { Width = 16, Height = 16 }, _ring = new() { Width = 23, Height = 23, StrokeThickness = 1.5, Stroke = Theme.T3.Brush };
        private readonly FrameworkElement _more = new Symbol("\uE790").View(16, Theme.T2);

        public Dot(string name)
        {
            Template = (ControlTemplate)Application.Current.Resources["BareButton"];
            Width = Height = Side;
            UseSystemFocusVisuals = true;
            _more.HorizontalAlignment = HorizontalAlignment.Center;
            _more.VerticalAlignment = VerticalAlignment.Center;
            Content = new Grid { Width = Side, Height = Side, Background = Theme.T1.Fade(0).Brush, Children = { _ring, _fill, _more } };
            AutomationProperties.SetName(this, name);
            ToolTipService.SetToolTip(this, name);
        }

        /// <summary>What is chosen decides, not the click.</summary>
        protected override void OnToggle() { }

        public void Show(uint? color, bool chosen)
        {
            if (color is { } rgb) _fill.Fill = new Microsoft.UI.Xaml.Media.SolidColorBrush(Tint.Of(rgb));
            _fill.Visibility = color is null ? Visibility.Collapsed : Visibility.Visible;
            _more.Visibility = color is null ? Visibility.Visible : Visibility.Collapsed;
            _ring.Visibility = chosen ? Visibility.Visible : Visibility.Collapsed;
            IsChecked = chosen;
        }
    }
}

/// <summary>How strongly the gradient shows. The named strengths and the usual one hold on to the thumb.</summary>
public sealed partial class WashStrength : Grid
{
    private const double Thumb = 20;

    private readonly Stepped _slider = new() { Minimum = 0, Maximum = 100, StepFrequency = 0.1, SmallChange = 5, LargeChange = 20, IsThumbToolTipEnabled = false, VerticalAlignment = VerticalAlignment.Top };
    private readonly Canvas _marks = new() { Height = 26, VerticalAlignment = VerticalAlignment.Bottom };
    private readonly List<(double Strength, Rectangle Tick, TextBlock? Name)> _stops = [];
    private double _strength;

    public event Action<double>? Picked;

    public WashStrength(double strength)
    {
        _strength = strength;
        Height = 54;
        foreach (double stop in WashScale.Stops)
        {
            var tick = new Rectangle { Width = 1, Height = 4, Fill = Theme.T3.Brush };
            _marks.Children.Add(tick);
            TextBlock? text = null;
            if (WashScale.Name(stop) is { } name)
            {
                string label = L.Language == "zh" || stop == 0 ? name : L.Get(stop == 1 ? "Maximum" : "Minimum");
                text = Build.Text(label, 12, Theme.Caption);
                text.Padding = new(4, 2, 4, 2);
                text.Tapped += (_, _) =>
                {
                    // The arrows go on from here.
                    _slider.Focus(FocusState.Pointer);
                    Go(stop);
                };
                AutomationProperties.SetAccessibilityView(text, AccessibilityView.Raw);
                _marks.Children.Add(text);
            }
            _stops.Add((stop, tick, text));
        }
        AutomationProperties.SetName(_slider, L.Get("Intensity"));
        _slider.Value = _strength * 100;
        _slider.ValueChanged += (_, e) =>
        {
            if (Math.Abs(e.NewValue - _strength * 100) > 1e-6) Go(WashScale.Snap(e.NewValue / 100));
        };
        _slider.Asked += by => Go(WashScale.Step(_strength, by / 100));
        _slider.PreviewKeyDown += (_, e) =>
        {
            double? to = e.Key switch
            {
                VirtualKey.Left or VirtualKey.Down => WashScale.Step(_strength, -0.05), VirtualKey.Right or VirtualKey.Up => WashScale.Step(_strength, 0.05),
                VirtualKey.PageDown => WashScale.Step(_strength, -0.2), VirtualKey.PageUp => WashScale.Step(_strength, 0.2), VirtualKey.Home => 0, VirtualKey.End => 1, _ => null,
            };
            if (to is not { } next) return;
            e.Handled = true;
            Go(next);
        };
        Children.Add(_slider);
        Children.Add(_marks);
        _marks.SizeChanged += (_, _) => Lay();
        Mark();
    }

    private void Go(double strength)
    {
        bool moved = strength != _strength;
        _strength = strength;
        _slider.Value = strength * 100;
        if (!moved) return;
        Mark();
        Picked?.Invoke(strength);
    }

    private void Mark()
    {
        foreach (var (stop, _, name) in _stops)
        {
            if (name is null) continue;
            name.FontWeight = stop == _strength ? Build.Semibold : Microsoft.UI.Text.FontWeights.Normal;
            name.Foreground = (stop == _strength ? Theme.T1 : Theme.Caption).Brush;
        }
        Lay();
    }

    /// <summary>Each mark stands under where the thumb's middle is at it.</summary>
    private void Lay()
    {
        double room = _marks.ActualWidth - Thumb;
        if (room <= 0) return;
        foreach (var (stop, tick, name) in _stops)
        {
            double x = Thumb / 2 + stop * room;
            Canvas.SetLeft(tick, Math.Round(x) - 0.5);
            if (name is null) continue;
            name.Measure(new(double.PositiveInfinity, double.PositiveInfinity));
            double left = x - name.DesiredSize.Width / 2;
            Canvas.SetLeft(name, Math.Min(left, _marks.ActualWidth - name.DesiredSize.Width + 4));
            Canvas.SetTop(name, 5);
        }
    }

    /// <summary>
    /// A slider in percent that a screen reader moves by steps as the arrows do. It asks for the value a step
    /// away, which a drag to there would give back to the stop it came from.
    /// </summary>
    private sealed partial class Stepped : Slider
    {
        public event Action<double>? Asked;

        private static string Words(double value) => WashScale.Said(WashScale.Snap(value / 100));

        protected override void OnValueChanged(double before, double now)
        {
            base.OnValueChanged(before, now);
            FrameworkElementAutomationPeer.FromElement(this)?.RaisePropertyChangedEvent(ValuePatternIdentifiers.ValueProperty, Words(before), Words(now));
        }

        protected override AutomationPeer OnCreateAutomationPeer() => new Peer(this);

        private sealed partial class Peer(Stepped slider) : SliderAutomationPeer(slider)
        {
            private readonly Range _range = new(slider);
            private readonly Said _said = new(slider);

            protected override object GetPatternCore(PatternInterface pattern) => pattern switch
            {
                PatternInterface.RangeValue => _range, PatternInterface.Value => _said, _ => base.GetPatternCore(pattern),
            };
        }

        /// <summary>The strength in words, which is read out in place of the number.</summary>
        private sealed partial class Said(Stepped slider) : IValueProvider
        {
            public bool IsReadOnly => !slider.IsEnabled;
            public string Value => Words(slider.Value);

            public void SetValue(string value)
            {
                foreach (double stop in WashScale.Stops)
                    if (value == WashScale.Said(stop)) slider.Value = stop * 100;
                if (double.TryParse(value.TrimEnd('%', ' '), out double percent)) slider.Value = Math.Clamp(percent, 0, 100);
            }
        }

        /// <summary>Not the peer itself: the system's own answers for that one, whatever it says here.</summary>
        private sealed partial class Range(Stepped slider) : IRangeValueProvider
        {
            public bool IsReadOnly => !slider.IsEnabled;
            public double Minimum => slider.Minimum;
            public double Maximum => slider.Maximum;
            public double SmallChange => slider.SmallChange;
            public double LargeChange => slider.LargeChange;
            public double Value => slider.Value;

            public void SetValue(double value)
            {
                double by = value - slider.Value;
                if (Math.Abs(by) <= slider.LargeChange + 1e-6) slider.Asked?.Invoke(by);
                else slider.Value = value;
            }
        }
    }
}
