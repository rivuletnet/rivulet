using Microsoft.UI.Windowing;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Windows.Foundation;
using Windows.System;

namespace Rivulet.App;

/// <summary>
/// The insight, in a window of its own: what is being worked on stays where it is. Closed, it
/// only goes out of sight, and a while later it is let go; what was looked at is in the model,
/// which the next window shows.
/// </summary>
public sealed partial class InsightWindow : Window
{
    private readonly KernelStore _store;
    private readonly Preferences _preferences;
    private readonly Grid _root = new() { Language = L.Current.Name };
    private readonly InsightPage _page;
    private readonly Unavailable _unavailable;
    private readonly Foot _foot;
    private readonly StackPanel _title;
    private FrameworkElement? _showing;
    /// <summary>What the page is to show when it opens with the window.</summary>
    private object? _target;
    /// <summary>The page is open.</summary>
    private bool _reading;
    private bool _ended;
    private readonly AppContext _app;
    private readonly Resident _host;

    public WindowFrame Frame { get; }

    /// <param name="model">What was looked at last.</param>
    /// <param name="over">The window it opens from.</param>
    public InsightWindow(AppContext app, Resident host, InsightModel model, AppWindow? over, (int Width, int Height)? size)
    {
        (_app, _host, _store, _preferences) = (app, host, app.Store, app.Preferences);
        _foot = new(_store, () => _store.SetError(null));
        _page = new(app with { Say = _foot.Say }, model);
        _unavailable = new(app, () =>
        {
            // First use is in the main window.
            app.First.Resume();
            host.Show();
        }, () => app.Go(PageKind.Config, null));
        Frame = new(this, _root, Pages.Title(PageKind.Insight), _preferences, app.Life, WashReach.Near, () => _showing == _page ? _page.Controls : [], width => _page.Beside = width) { Reach = Pages.Wash(PageKind.Insight) };
        _title = Build.Row(10, Signs.Rivulet.View(18, Theme.T1), Build.Text(Title, 12.5));
        _title.VerticalAlignment = VerticalAlignment.Center;
        _title.Margin = new(16, 0, 0, 0);
        _title.IsHitTestVisible = false;
        _root.ColumnDefinitions.Add(new() { Width = new(InsightPage.ColumnWidth) });
        _root.ColumnDefinitions.Add(new());
        _root.RowDefinitions.Add(new() { Height = new(WindowFrame.BarHeight) });
        _root.RowDefinitions.Add(new());
        foreach (var part in new FrameworkElement[] { Frame.Side, Frame.Ground, _page, _unavailable, _foot }) Grid.SetRowSpan(part, 2);
        foreach (var part in new FrameworkElement[] { _page, _unavailable, Frame.Bar }) Grid.SetColumnSpan(part, 2);
        foreach (var part in new FrameworkElement[] { Frame.Side, Frame.Ground, Frame.Bar, _title, _foot.At(column: 1) }) _root.Children.Add(part);
        Frame.Fill(host.Look);
        Frame.Place(size is null ? _preferences.InsightWindow : null, size is null && _preferences.InsightMaximized, size is { } s ? (s.Width, s.Height) : (1220, 738), (900, 520), over);
        Frame.Keys(new Dictionary<VirtualKey, Action>
        {
            [VirtualKey.Number1] = () => _page.Visit(InsightView.Connections), [VirtualKey.Number2] = () => _page.Visit(InsightView.Discoveries),
            [VirtualKey.F] = _page.Find, [VirtualKey.W] = () => Native.PostClose(AppWindow),
        });
        app.Life.Hears<TypedEventHandler<AppWindow, AppWindowChangedEventArgs>>((_, _) => Watch(), on => AppWindow.Changed += on, on => AppWindow.Changed -= on);
        app.Life.Hears<TypedEventHandler<AppWindow, AppWindowClosingEventArgs>>((_, e) =>
        {
            if (_ended) return;
            e.Cancel = true;
            Remember();
            _preferences.Save();
            Frame.Hide();
            Watch();
            host.Closed();
        }, on => AppWindow.Closing += on, on => AppWindow.Closing -= on);
        app.Life.Hears(Update, on => _store.Changed += on, on => _store.Changed -= on);
        Update();
        Activated += Begin;
    }

    /// <summary>Something has the focus from the start, or no key would arrive.</summary>
    private void Begin(object sender, WindowActivatedEventArgs e)
    {
        if (e.WindowActivationState == WindowActivationState.Deactivated) return;
        Activated -= Begin;
        DispatcherQueue.TryEnqueue(Microsoft.UI.Dispatching.DispatcherQueuePriority.Low, _page.Take);
    }

    /// <summary>Brings it to the front, as it was left when there is nothing to show.</summary>
    public void Show(object? target)
    {
        if (target is not null)
        {
            _target = target;
            if (_reading) _page.Exit();
            _reading = false;
        }
        Frame.Show();
        Watch();
    }

    /// <summary>The page reads only while the window is in sight.</summary>
    private void Watch()
    {
        if (_ended) return;
        _unavailable.Watch(Frame.InSight);
        if (Frame.InSight == _reading) return;
        _reading = !_reading;
        if (!_reading)
        {
            _page.Exit();
            return;
        }
        object? target = _target;
        _target = null;
        _page.Enter(target);
    }

    private void Update()
    {
        // Stopped, the kernel still has its records.
        FrameworkElement showing = _store.Status.IsOpen ? _page : _unavailable;
        if (_showing != showing)
        {
            if (_showing is not null) _root.Children.Remove(_showing);
            _showing = showing;
            _root.Children.Insert(_root.Children.IndexOf(_title), showing);
            // Without the page there is no column beside the ground.
            Grid.SetColumn(Frame.Ground, showing == _page ? 1 : 0);
            Grid.SetColumnSpan(Frame.Ground, showing == _page ? 1 : 2);
            Frame.Side.Visibility = showing == _page ? Visibility.Visible : Visibility.Collapsed;
        }
        _foot.Update(_store.ActionError);
    }

    private void Remember() => (_preferences.InsightWindow, _preferences.InsightMaximized) = Frame.Kept(_preferences.InsightWindow);

    /// <summary>It goes with the app.</summary>
    public void End()
    {
        if (Frame.IsOpen) Remember();
        if (_reading) _page.Exit();
        _reading = false;
        _ended = true;
        _app.Life.End();
    }

    /// <summary>Closes it for good, unless a dialog in it still waits for an answer. Whether it went.</summary>
    public bool Release()
    {
        if (!EditorDialog.CanOpen(_root)) return false;
        End();
        Frame.Close();
        return true;
    }
}
