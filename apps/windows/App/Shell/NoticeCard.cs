using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Automation;
using Microsoft.UI.Xaml.Automation.Peers;
using Microsoft.UI.Xaml.Controls;
using Rivulet.Control;

namespace Rivulet.App;

/// <summary>The words lead to the subject. Its actions are separate, immediately available buttons.</summary>
public sealed partial class NoticeCard : Grid
{
    private readonly AppContext _app;
    private readonly NoticeLayer _layer;
    private readonly TextBlock _title = Build.Text("", 13.5, null, Build.Semibold).Whole(), _detail = Build.Text("", 12, Theme.T2).Whole();
    private readonly Button _body;
    private readonly Border _icon = new();
    private readonly List<(Button Button, ConclusionButton? Kind)> _actions = [];
    private ActivityItem _item;

    public static (Symbol Sign, Tint Color) Mark(ActivityItem item) => item switch
    {
        { Viewer: not null } => (Signs.Viewer, Theme.Temporary),
        { Topic: NoticeTopic.Update } => (Symbol.Download, Theme.T2),
        { Tone: NoticeTone.Problem } => (Symbol.WarningFilled, Theme.Reject),
        { Tone: NoticeTone.Action } => (Symbol.Info, Theme.AccentText),
        { Tone: NoticeTone.Watch } => (Symbol.Clock, Theme.Temporary),
        _ => (Symbol.Edit, Theme.T2),
    };

    public NoticeCard(AppContext app, NoticeLayer layer, ActivityItem item)
    {
        (_app, _layer, _item) = (app, layer, item);
        CornerRadius = new(24);
        BorderThickness = new(1);
        MinHeight = 46;
        foreach (var text in new[] { _title, _detail })
        {
            text.TextWrapping = TextWrapping.Wrap;
            text.MaxLines = 2;
        }
        _body = Build.Quiet(Build.Columns("22,*", 10, _icon, Build.Column(1, _title, _detail)), Open, 0);
        _body.CornerRadius = new(10);
        _body.Padding = new(4, 1, 4, 1);
        _body.Margin = new(-4, 0, -4, 0);
        AutomationProperties.SetLiveSetting(_body, AutomationLiveSetting.Polite);
        Draw();
        Update(item);
    }

    public void Announce() => FrameworkElementAutomationPeer.CreatePeerForElement(_body)?.RaiseAutomationEvent(AutomationEvents.LiveRegionChanged);

    public void Update(ActivityItem item)
    {
        var before = _item;
        _item = item;
        if (Mark(before) != Mark(item) || before.Undoable != item.Undoable || !before.Buttons.SequenceEqual(item.Buttons)
            || NoticeAim.Of(before) != NoticeAim.Of(item)) Draw();
        _title.Text = item.Text;
        _detail.Text = item.Detail ?? "";
        _detail.Visibility = _detail.Text.Length == 0 ? Visibility.Collapsed : Visibility.Visible;
        _body.Named(Words.Join(item.Text, item.Detail));
        if (before.Detail != item.Detail) Motion.Fade(_detail, 1, 0.16, from: 0.4);
        foreach (var (button, kind) in _actions)
            button.IsEnabled = _app.Store.Status.IsOpen && kind switch
            {
                ConclusionButton.RestoreCapture => _app.Store.CaptureLook is not null && !_app.Store.CaptureBusy,
                _ when item.Undoable == true => _app.Store.Undoing is null,
                _ when item.Viewer is not null => !_app.Store.LinkBusy,
                _ => true,
            };
    }

    private void Draw()
    {
        var (sign, color) = Mark(_item);
        Background = Paper.Mix(color, 0.13, 0.17).Brush;
        BorderBrush = color.Fade(0.45).Brush;
        _actions.Clear();
        foreach (var kind in _item.Buttons)
            if (KernelButtons.For(_app, kind, NoticeAim.Of(_item)) is { } act) Add(Words.Button(kind), act, kind);
        if (_item.Viewer is { } viewer) Add(NoticeAim.EndViewing, async () =>
        {
            await _app.Store.LetLook(viewer, false);
            if (_app.Store.LinkError is not null) _app.Go(PageKind.Settings, SettingsPage.DeviceTarget + viewer);
        });
        if (_item.Undoable is { } undo && _item.Change is { } id)
            Add(undo ? L.Get("Undo") : L.Get("View"), async () =>
            {
                if (!undo || await _app.Store.UndoAgent(id)) _app.ShowChange(id);
            });
        if (_item.Topic == NoticeTopic.Update) Add(L.Get("Update"), () => { _app.ShowUpdate(); return Task.CompletedTask; });

        if (_body.Parent is Panel parent) parent.Children.Remove(_body);
        Children.Clear();
        _icon.Child = sign.View(16, color);
        FrameworkElement inside = _body;
        if (_actions.Count == 1 && Build.TextScale <= 1.3 && _actions[0].Button.Content is TextBlock { Text.Length: <= 16 })
            inside = Build.Columns("*,auto", 8, _body, _actions[0].Button);
        else if (_actions.Count > 0)
        {
            var buttons = Build.Column(5);
            foreach (var (button, _) in _actions) buttons.Children.Add(button);
            inside = Build.Column(6, _body, buttons.Margin(32, 0, 0, 3));
        }
        Padding = new(14, 7, 10, 7);
        Children.Add(inside);
    }

    internal static readonly Tint Paper = new(0xffffffff, 0xff28282c);

    private void Add(string title, Func<Task> act, ConclusionButton? kind = null)
    {
        var press = new Button
        {
            Content = Build.Wrapping(title, 12.5), MinWidth = 0, MinHeight = 28, Padding = new(12, 4, 12, 5),
            CornerRadius = new(15), HorizontalAlignment = HorizontalAlignment.Left,
        }.Named(title);
        press.Click += async (_, _) =>
        {
            if (_layer.Dragging) return;
            _layer.Close();
            await act();
        };
        _actions.Add((press, kind));
    }

    private void Open()
    {
        if (_layer.Dragging) return;
        var aim = NoticeAim.Of(_item);
        var (page, target) = Pages.For(aim, name => _app.Endpoints.All.FirstOrDefault(e => e.Name == name)?.Type);
        bool update = _item.Topic == NoticeTopic.Update;
        if (_layer.Stacked || page == PageKind.Home && !update && !_item.Managed && aim.Change is null)
        {
            _layer.Expand();
            return;
        }
        _layer.Close();
        if (update) _app.ShowUpdate();
        else if (aim.Change is { } id) _app.ShowChange(id);
        else if (_item.Managed) _app.Go(PageKind.Config, null);
        else _app.Go(page, target);
    }
}
