using System.Diagnostics;
using System.Text.Json;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Automation;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Shapes;
using Microsoft.Windows.AppNotifications;
using Rivulet.Control;

namespace Rivulet.App;

/// <summary>What this app does on its own, the versions, the remote panel, and what is worth a notification.</summary>
public sealed partial class SettingsPage : Page
{
    /// <summary>Before the identifier of a paired device the page is opened on.</summary>
    public const string DeviceTarget = "device:";

    private readonly StackPanel _left = Build.Column(14), _right = Build.Column(14);
    private readonly Grid _columns = new() { Padding = new(24, 8, 24, 24), HorizontalAlignment = HorizontalAlignment.Left };
    private readonly ToggleSwitch _startup, _panel, _command, _daily;
    private readonly TextBlock _commandNote = Build.Text("", 12, Theme.Caption);
    private readonly TextBlock _memory = Build.Text("", 12, Theme.Caption), _state = Build.Text("", 12.5, Theme.Caption), _version = Build.Text("", 12.5, Theme.Caption);
    private readonly TextBlock _listening = Build.Text("", 12.5, Theme.Caption), _accounts = Build.Text("", 13, Theme.Caption);
    private readonly Ellipse _dot = new() { Width = 8, Height = 8 };
    private readonly StackPanel _panelMore = new(), _checks, _told = new();
    private readonly UpdateState _software;
    private readonly Choice<bool> _reach = new(L.Get("ListenOn"), [(false, Words.Kind(ConclusionObjectKind.Device)), (true, Words.Word("link_path", "lan"))], false);
    private readonly PortField _port;
    private readonly TextBlock _service = Build.Text("", 12.5, Theme.Caption);
    private readonly TroubleLine _failed = new() { Margin = new(16, 0, 16, 10) };
    private readonly ProgressRing _working = new() { Width = 14, Height = 14, MinWidth = 0, MinHeight = 0 };
    private readonly Button _update, _install, _manage, _noticeSettings;
    private readonly TextBlock _permission = Build.Text("", 12.5, Theme.Caption);
    private readonly FrameworkElement _blocked = Symbol.NotificationsOff.View(15, Theme.Danger);
    private readonly DevicesCard _devices;
    private readonly Ticker _again, _keep;
    private bool _filling;

    public SettingsPage(AppContext app) : base(app)
    {
        var mine = app.Preferences;
        var language = new Choice<string>(L.Get("Language"),
            [("system", L.Get("SystemDefault")), ("zh", "简体中文"), ("en", "English"), ("ru", "Русский")], mine.Language);
        var restart = Build.Wrapping(L.Get("Restart"), 12, Theme.Caption).Margin(16, 0, 16, 8);
        restart.Visibility = Visibility.Collapsed;
        language.Picked += code =>
        {
            mine.Language = code;
            mine.Save();
            restart.Visibility = Visibility.Visible;
            AutomationProperties.SetHelpText(language, restart.Text);
        };
        var look = new Choice<Preferences.Looks>(L.Get("Appearance"), [(Preferences.Looks.System, L.Get("SystemDefault")), (Preferences.Looks.Light, L.Get("Light")), (Preferences.Looks.Dark, L.Get("Dark"))], mine.Look);
        look.Picked += v =>
        {
            mine.Look = v;
            mine.Save();
            app.Repaint();
        };
        _startup = Switch(L.Get("OpenAtSignIn"), mine.Kept && Startup.On, on =>
        {
            Startup.On = on;
            Fill();
        });
        // A sample leaves the computer as it is.
        _startup.IsEnabled = mine.Kept;
        var tray = Switch(L.Get("KeepInTrayWhenClosed"), mine.KeepInTray, on =>
        {
            mine.KeepInTray = on;
            mine.Save();
        });
        var colors = new WashColors(mine.Wash.Color);
        colors.Picked += color => Wash(mine.Wash with { Color = color });
        var strength = new WashStrength(mine.Wash.Strength) { Width = 204 };
        strength.Picked += v => Wash(mine.Wash with { Strength = v });
        var strong = Line(L.Get("Intensity"), strength);
        strong.Height = 62;
        _left.Children.Add(Card(Line(L.Get("Language"), language), restart, Line(L.Get("Appearance"), look), Line(L.Get("Gradient"), colors), strong, Line(L.Get("OpenAtSignIn"), _startup), Line(L.Get("KeepInTrayWhenClosed"), tray)));

        var copied = Build.IconButton(Symbol.Copy, L.Get("CopyVersionInfo"), null, 14, 30);
        copied.Click += (_, _) =>
        {
            Build.Copy(L.F("VersionInfo", Pages.Version, KernelVersion ?? "—", Environment.OSVersion.Version));
            Mark(copied);
        };
        var icon = new Border { Width = 40, Height = 40, CornerRadius = new(8), Background = Theme.T1.Fade(0.06, 0.09).Brush, Child = Signs.Rivulet.View(22, Theme.T1).Align(HorizontalAlignment.Center) };
        _software = new(app);
        var about = Build.Columns("auto,*,auto,auto", 12, icon, Build.Column(2, Build.Row(8, Build.Text("Rivulet", 14, null, Build.Semibold), Build.Text(Pages.Version, 12.5, Theme.Caption)), _memory).Align(HorizontalAlignment.Left), _software, copied);
        about.Padding = new(16, 12, 12, 12);
        var kernel = Build.Columns("auto,auto,auto,*", 8, Build.Text(L.Get("Core"), 13.5), _dot, _state, _version.Align(HorizontalAlignment.Right));
        kernel.Height = 44;
        kernel.Padding = new(16, 0, 16, 0);
        _version.IsTextSelectionEnabled = true;
        var service = app.Service;
        _update = new() { Padding = new(10, 3, 10, 4) };
        _update.Click += (_, _) => _ = service.Replace();
        _install = new() { Content = L.Get("Install"), Padding = new(10, 3, 10, 4) };
        // The page that stands in for a missing kernel asks what to start with.
        _install.Click += (_, _) => app.Go(PageKind.Home, null);
        _manage = Build.IconButton(Symbol.More, L.Get("SystemService"), null, 14, 30);
        _manage.Click += (_, _) => Manage().ShowAt(_manage);
        var installed = Line(L.Get("SystemService"), Build.Row(10, _working, _service, _update, _install, _manage));
        installed.Padding = new(16, 0, 10, 0);
        _command = Switch(L.Get("CommandLine"), false, app.Command.Set);
        // Whether terminals, and the agents that work in them, can run `rivulet`.
        var intro = Build.IconButton(Symbol.Info, L.Get("About"), null, 13, 26).Named(L.Get("AboutTheCommandLine"));
        intro.Click += (_, _) => CommandIntro.Flyout().ShowAt(intro);
        var command = Build.Columns("auto,auto,*,auto", 6, Build.Text(L.Get("CommandLine"), 13.5), _commandNote, intro.Align(HorizontalAlignment.Left), _command);
        command.Height = 44;
        command.Padding = new(16, 0, 16, 0);
        var guide = Build.Link(L.Get("Manual"), () => Native.OpenLink(L.Manual));
        guide.Margin = new(12, 4, 12, 4);
        var licenseTitle = Words.Text(TextTable.Message, "open_source_licenses");
        var licenses = Build.Quiet(Build.Columns("*,10", 8, Build.Text(licenseTitle, 13.5), Symbol.Right.View(9, Theme.T3)), ShowLicenses, 16);
        licenses.Margin = new(0);
        licenses.Height = 44;
        licenses.HorizontalAlignment = HorizontalAlignment.Stretch;
        licenses.HorizontalContentAlignment = HorizontalAlignment.Stretch;
        _daily = Switch(Words.Text(TextTable.Message, "update.daily"), false, on => _ = app.Update.SetDaily(on));
        _checks = new() { Children = { Build.Rule().Margin(16, 0, 16, 0), Line(Words.Text(TextTable.Message, "update.daily"), _daily) } };
        _left.Children.Add(Card(about, _checks, kernel, guide, licenses, installed, _failed, command));

        _panel = Switch(L.Get("RemotePanel"), false, TogglePanel);
        _port = new(Store.PanelPort, _panel, 84);
        _reach.Picked += wide => _port.Finish(listen: wide ? DeviceShape.AnyAddress : DeviceShape.Loopback);
        var reach = Line(L.Get("ListenOn"), Build.Row(12, _reach, Build.Text(L.Get("Port"), 13, Theme.Caption), _port.Box));
        var people = Build.Columns("*,auto,10", 8, Build.Text(L.Get("Accounts"), 13.5), _accounts, Symbol.Right.View(9, Theme.T3));
        var open = Build.Quiet(people, Accounts, 16);
        open.Margin = new(0);
        open.Height = 44;
        open.HorizontalAlignment = HorizontalAlignment.Stretch;
        open.HorizontalContentAlignment = HorizontalAlignment.Stretch;
        foreach (var part in new FrameworkElement[] { Build.Rule().Margin(16, 0, 16, 0), reach, Build.Rule().Margin(16, 0, 16, 0), open.Named(L.Get("Accounts")) }) _panelMore.Children.Add(part);
        _left.Children.Add(Card(Line(L.Get("RemotePanel"), Build.Row(12, _listening, _panel)), _panelMore));

        _noticeSettings = Build.Link(L.Get("OpenSettings"), OpenNoticeSettings);
        ToolTipService.SetToolTip(_noticeSettings, L.Get("WindowsSettingsSystemNotifications"));
        _right.Children.Add(Notices());
        _right.Children.Add(_devices = new(app));

        _columns.Children.Add(_left);
        _columns.Children.Add(_right);
        Children.Add(new ScrollViewer { Content = _columns });
        SizeChanged += (_, e) => Arrange(e.NewSize.Width);
        _keep = new(TimeSpan.FromMilliseconds(500), app.Preferences.Save, once: true);
        _again = new(TimeSpan.FromSeconds(5), () =>
        {
            Measure();
            App.Service.Refresh();
            App.Command.Refresh();
            _devices.Fill();
        });
    }

    /// <summary>It shows at once; a drag is kept when it rests.</summary>
    private void Wash(WashChoice choice)
    {
        App.Preferences.Wash = choice;
        _keep.Start();
    }

    private string? KernelVersion => Store.Info is { } i ? i.Build.Length > 0 ? i.Build : i.Version : null;

    protected override void Open(object? target)
    {
        Store.Changed += Fill;
        if (Store.Status.IsOpen) _ = Store.LoadLinks();
        App.Service.Changed += Fill;
        App.Command.Changed += Fill;
        App.Update.Changed += Fill;
        App.Service.Refresh();
        App.Command.Refresh();
        _again.Start();
        Fill();
        Measure();
        if (target is string t && t.StartsWith(DeviceTarget, StringComparison.Ordinal)) _devices.Reveal(t[DeviceTarget.Length..]);
        if (target is "accounts") Loaded += Once;

        void Once(object sender, RoutedEventArgs e)
        {
            Loaded -= Once;
            Accounts();
        }
    }

    protected override void Close()
    {
        _port.Finish();
        Store.Changed -= Fill;
        App.Service.Changed -= Fill;
        App.Command.Changed -= Fill;
        App.Update.Changed -= Fill;
        _again.Stop();
    }

    private void Arrange(double width)
    {
        bool wide = width >= (L.Language == "zh" ? 652 : 868);
        double whole = Math.Min(width, wide ? 968 : 568);
        _columns.Width = whole;
        _columns.Margin = new((width - whole) / 2, 0, 0, 0);
        _columns.ColumnDefinitions.Clear();
        _columns.RowDefinitions.Clear();
        _columns.ColumnSpacing = wide ? 16 : 0;
        _columns.RowSpacing = wide ? 0 : 14;
        if (wide)
        {
            _columns.ColumnDefinitions.Add(new());
            _columns.ColumnDefinitions.Add(new());
        }
        else
        {
            _columns.RowDefinitions.Add(new() { Height = GridLength.Auto });
            _columns.RowDefinitions.Add(new() { Height = GridLength.Auto });
        }
        _right.At(wide ? 0 : 1, wide ? 1 : 0);
    }

    // Parts

    private static Border Card(params FrameworkElement[] rows)
    {
        var column = new StackPanel { Padding = new(0, 4, 0, 4) };
        foreach (var row in rows)
        {
            if (column.Children.Count > 0 && row is not StackPanel && column.Children[^1] is not TextBlock) column.Children.Add(Build.Rule().Margin(16, 0, 16, 0));
            column.Children.Add(row);
        }
        return Build.Card(column);
    }

    /// <summary>What needs the user, what tells why, and the messages, each under a line of its own.</summary>
    private Border Notices()
    {
        var column = new StackPanel { Padding = new(0, 8, 0, 4) };
        var head = Build.Columns("auto,*,auto", 10, Build.Text(L.Get("Notifications"), 14, null, Build.Semibold),
            Build.Columns("auto,*", 5, _blocked, _permission).Align(HorizontalAlignment.Right), _noticeSettings);
        head.MinHeight = 32;
        head.Margin = new(16, 0, 12, 2);
        column.Children.Add(head);
        void Group(string? heading, params IEnumerable<NoticeTopic> topics)
        {
            if (column.Children.Count > 1) column.Children.Add(Build.Rule().Margin(16, 4, 16, 4));
            if (heading is not null) column.Children.Add(Heading(heading));
            foreach (var (i, topic) in topics.Index())
            {
                var part = topic == NoticeTopic.Update ? _told : new StackPanel();
                if (i > 0) part.Children.Add(Build.Rule().Margin(46, 0, 16, 0));
                part.Children.Add(Topic(topic));
                column.Children.Add(part);
            }
        }
        Group(Words.Level(ConclusionLevel.NeedsYou), NoticeTopics.NeedsYou);
        Group(null, NoticeTopic.TellsWhy);
        Group(L.Get("AppMessages"), NoticeTopics.Messages);
        return Build.Card(column);
    }

    private static (string Label, string Hint, bool Blocked, bool Settings) Permission(AppNotificationSetting? setting) => setting switch
    {
        AppNotificationSetting.Enabled => (L.Get("Allowed"), L.Get("WindowsAllowsNotificationsFromRivulet"), false, false),
        AppNotificationSetting.DisabledForApplication => (L.Get("OffInWindows"), L.Get("WindowsHasDisabledNotificationsFromRivulet"), true, true),
        AppNotificationSetting.DisabledForUser => (L.Get("OffInWindows"), L.Get("WindowsHasDisabledAllAppNotifications"), true, true),
        AppNotificationSetting.DisabledByGroupPolicy => (L.Get("BlockedByPolicy"), L.Get("YourAdministratorDisabledNotificationsViaGroupPolicy"), true, true),
        AppNotificationSetting.DisabledByManifest => (L.Get("DisabledInApp"), L.Get("TheAppManifestDoesNotEnableNotifications"), true, false),
        AppNotificationSetting.Unsupported => (L.Get("Unsupported"), L.Get("AppNotificationsAreUnavailableInThisEnvironment"), false, false),
        _ => (L.Get("PermissionUnknown"), L.Get("CouldNotReadWindowsNotificationSettings"), false, true),
    };

    public void RefreshPermission()
    {
        var (label, hint, blocked, settings) = Permission(App.NoticeSetting());
        _permission.Text = label;
        _permission.Foreground = (blocked ? Theme.Danger : Theme.Caption).Brush;
        ToolTipService.SetToolTip(_permission, hint);
        AutomationProperties.SetHelpText(_permission, hint);
        _blocked.Visibility = blocked ? Visibility.Visible : Visibility.Collapsed;
        _noticeSettings.Visibility = settings ? Visibility.Visible : Visibility.Collapsed;
    }

    private async void OpenNoticeSettings()
    {
        try
        {
            if (await Windows.System.Launcher.LaunchUriAsync(new("ms-settings:notifications"))) return;
        }
        catch (Exception e)
        {
            Debug.WriteLine(e);
        }
        App.Say(L.Get("OpenWindowsSettingsSystemNotifications"), null, null);
    }

    private static TextBlock Heading(string text) => Build.Text(text, 12, Theme.Caption, Build.Medium).Margin(16, 6, 16, 2);

    private static Grid Line(string name, FrameworkElement control)
    {
        var row = Build.Columns("*,auto", 12, Build.Wrapping(name, 13.5), control);
        row.MinHeight = 44;
        row.Padding = new(16, 0, 16, 0);
        return row;
    }

    private ToggleSwitch Switch(string name, bool on, Action<bool> set)
    {
        // Its own width leaves room for the words it does not have.
        var control = new ToggleSwitch { OnContent = "", OffContent = "", MinWidth = 0, Width = 40, IsOn = on, VerticalAlignment = VerticalAlignment.Center };
        control.Toggled += (_, _) =>
        {
            if (!_filling) set(control.IsOn);
        };
        return control.Named(name);
    }

    private Grid Topic(NoticeTopic topic)
    {
        var sign = Signs.Of(topic);
        string name = NoticeTopics.Title(topic);
        var control = Switch(name, App.Preferences.Allows(topic), on => App.Preferences.Allow(topic, on));
        var row = Build.Columns("20,*,auto", 10, sign.View(sign.Beside(15), Theme.T2).Align(HorizontalAlignment.Center), Build.Wrapping(name, 13.5), control);
        row.MinHeight = 42;
        row.Padding = new(16, 0, 16, 0);
        // Keep the example in the app, even when Windows allows notifications.
        string example = NoticeTopics.Example(topic);
        AutomationProperties.SetHelpText(control, L.F("SampleNotification", example));
        row.Background = Theme.T1.Fade(0).Brush;
        var title = Build.Columns("*,auto", 8, Build.Text(name, 13, null, Build.Semibold), Build.Text(L.Get("Example"), 11.5, Theme.Caption));
        var preview = new ToolTip
        {
            Content = Build.Columns("auto,*", 10, Signs.Rivulet.View(24, Theme.AccentText), Build.Column(3, title, Build.Wrapping(example, 12.5))),
            Width = 282, Padding = new(12, 9, 12, 9), PlacementTarget = row,
        };
        ToolTipService.SetToolTip(row, preview);
        control.GotFocus += (_, _) => { if (control.FocusState == FocusState.Keyboard) preview.IsOpen = true; };
        control.LostFocus += (_, _) => preview.IsOpen = false;
        return row;
    }

    private static async void Mark(Button button)
    {
        button.Content = Symbol.Check.View(14, Theme.Ok);
        await Task.Delay(1400);
        button.Content = Symbol.Copy.View(14, Theme.T2);
    }

    // State

    private void Fill()
    {
        _filling = true;
        bool open = Store.Status.IsOpen;
        if (App.Preferences.Kept) _startup.IsOn = Startup.On;
        _dot.Fill = (Store.State == RunState.Running ? Theme.Ok : Theme.T3).Brush;
        _state.Text = Store.State switch { RunState.Running => Words.Word("tailscale_state.running"), RunState.Starting => L.Get("Connecting"), _ => open ? L.Get("Stopped") : L.Get("NotConnected") };
        _version.Text = open ? KernelVersion ?? "" : "";
        _software.Fill();
        _checks.Visibility = _told.Visibility = App.Update.Look is null ? Visibility.Collapsed : Visibility.Visible;
        (_daily.IsOn, _daily.IsEnabled) = (App.Update.Daily, open);
        Serve();
        _devices.Fill();
        var command = App.Command;
        (_command.IsOn, _command.IsEnabled) = (command.On, command.CanSet);
        _commandNote.Text = command.Error ?? command.Other ?? CommandIntro.Agents;
        _commandNote.Foreground = (command.Error is null ? Theme.Caption : Theme.Danger).Brush;
        _commandNote.IsTextSelectionEnabled = command.Error is not null || command.Other is not null;
        ToolTipService.SetToolTip(_commandNote, command.Error ?? (command.Other is { } other ? L.F("AlreadyInstalledAt", other) : null));
        var settings = open ? Store.Device?.Settings : null;
        var panel = settings is { } s ? DeviceShape.Panel(s) : null;
        // Not while a change is on its way: a switch that is off for a moment hands the focus to the next one.
        _panel.IsEnabled = settings is not null;
        _panel.IsOn = panel is not null;
        _panelMore.Visibility = panel is null ? Visibility.Collapsed : Visibility.Visible;
        _listening.Text = panel is { } p && p.Listen is not (DeviceShape.Loopback or DeviceShape.AnyAddress) ? p.Listen : "";
        if (panel is not null)
        {
            _reach.Value = !panel.IsLocal;
            _port.Fill(panel.Port);
            int count = DeviceShape.Accounts(settings!.Value).Count;
            _accounts.Text = count == 0 ? L.Get("NoAccounts") : L.F("ItemCount", count);
        }
        _filling = false;
    }

    // The service

    private void Serve()
    {
        static Visibility On(bool on) => on ? Visibility.Visible : Visibility.Collapsed;
        var service = App.Service;
        bool busy = service.Busy is not null;
        _working.Visibility = On(busy);
        _service.Text = service.Busy switch
        {
            ServiceVerb.Install => L.Get("Installing"), ServiceVerb.Start => L.Get("Starting"), ServiceVerb.Stop => L.Get("Stopping"), ServiceVerb.Uninstall => L.Get("Uninstalling"),
            _ => service.Phase switch { ServicePhase.Missing => L.Get("NotInstalled"), ServicePhase.Stopped => L.Get("Stopped"), _ => L.Get("Installed") },
        };
        // The commit is what tells two builds of one version apart.
        _update.Content = L.F("UpdateTo", service.Update?.Split('+')[^1]);
        _update.Visibility = On(service.Update is not null);
        _install.Visibility = On(!busy && service.Phase == ServicePhase.Missing && service.CanInstall && !Store.Status.IsOpen);
        _manage.Visibility = On(!busy && service.Phase != ServicePhase.Missing);
        _failed.Show(service.Failed);
    }

    private MenuFlyout Manage()
    {
        var service = App.Service;
        var menu = new MenuFlyout { Placement = Microsoft.UI.Xaml.Controls.Primitives.FlyoutPlacementMode.BottomEdgeAlignedRight };
        if (service.Phase == ServicePhase.Stopped) menu.Items.Add(Build.Item(L.Get("StartService"), () => _ = service.Start(), Symbol.Administrator));
        else menu.Items.Add(Build.Item(L.Get("StopService"), () => _ = service.Stop(), Symbol.Administrator));
        if (service.CanInstall) menu.Items.Add(Build.Item(L.Get("Reinstall"), () => _ = service.Replace(), Symbol.Administrator));
        menu.Items.Add(new MenuFlyoutSeparator());
        menu.Items.Add(Build.Item(L.Get("UninstallService"), Uninstall, Symbol.Delete));
        return menu;
    }

    private async void Uninstall()
    {
        if (!EditorDialog.CanOpen(this)) return;
        var dialog = new ContentDialog
        {
            XamlRoot = XamlRoot, RequestedTheme = ActualTheme, Title = L.Get("UninstallTheSystemService"), Content = L.Get("ConnectionsWillCloseYourConfigurationWillBe"), PrimaryButtonText = L.Get("Uninstall"), CloseButtonText = L.Get("Cancel"), DefaultButton = ContentDialogButton.Close,
        };
        if (await dialog.ShowAsync() == ContentDialogResult.Primary) await App.Service.Uninstall();
    }

    private void Measure()
    {
        using var own = Process.GetCurrentProcess();
        _memory.Text = L.F("AppMemory", Format.Bytes(own.PrivateMemorySize64));
        RefreshPermission();
    }

    private void TogglePanel(bool on) => _port.Finish(on);

    private async void ShowLicenses()
    {
        if (XamlRoot is null) return;
        try
        {
            await new LicensesDialog { XamlRoot = XamlRoot, RequestedTheme = ActualTheme }.ShowAsync();
        }
        catch (System.Runtime.InteropServices.COMException)
        {
            // Another dialog is open.
        }
    }

    private async void Accounts()
    {
        if (XamlRoot is null || Store.Device is null) return;
        try
        {
            await new AccountsDialog(Store) { XamlRoot = XamlRoot, RequestedTheme = ActualTheme }.ShowAsync();
        }
        catch (System.Runtime.InteropServices.COMException)
        {
            // Another dialog is open.
        }
        Fill();
    }
}

/// <summary>Who may sign in to the remote panel, and how far they may go.</summary>
public sealed partial class AccountsDialog : ContentDialog
{
    private readonly KernelStore _store;
    private readonly StackPanel _list = new() { Width = 420 };
    private readonly ScrollViewer _listed;
    private readonly TextBox _name = new() { PlaceholderText = L.Get("Username"), IsSpellCheckEnabled = false };
    private readonly PasswordBox _password = new() { PlaceholderText = L.Get("Password") };
    private readonly ComboBox _level = Levels(DeviceShape.AccountLevels[0].Level);
    private readonly TextBlock _problem = Build.Wrapping("", 12.5, Theme.Danger);
    private readonly StackPanel _adding;
    private bool _add, _busy;
    private string? _error;

    public AccountsDialog(KernelStore store)
    {
        _store = store;
        CloseButtonText = L.Get("Done");
        _level.HorizontalAlignment = HorizontalAlignment.Stretch;
        _level.Named(L.Get("Permissions"));
        _name.Named(L.Get("Username")).TextChanged += (_, _) => Update();
        _password.Named(L.Get("Password")).PasswordChanged += (_, _) => Update();
        _adding = Build.Column(10, _name, _password, _level);
        _adding.Width = 420;
        _listed = Build.Gutter(new() { Content = _list, MaxHeight = 300 });
        Content = Build.Column(10, _listed, _adding, _problem);
        PrimaryButtonClick += (_, e) =>
        {
            e.Cancel = true;
            if (_add) Add();
            else Turn(true);
        };
        SecondaryButtonClick += (_, e) =>
        {
            e.Cancel = true;
            Turn(false);
        };
        Turn(Accounts.Count == 0);
    }

    private IReadOnlyList<DeviceShape.PanelAccount> Accounts => _store.Device is { } d ? DeviceShape.Accounts(d.Settings) : [];

    private static ComboBox Levels(string level)
    {
        var box = new ComboBox { ItemsSource = DeviceShape.AccountLevels.Select(l => l.Title).ToList(), VerticalAlignment = VerticalAlignment.Center };
        box.SelectedIndex = DeviceShape.AccountLevels.ToList().FindIndex(l => l.Level == level);
        return box;
    }

    private void Turn(bool add)
    {
        _add = add;
        _error = null;
        _name.Text = _password.Password = "";
        Title = add ? L.Get("AddAccount") : L.Get("PanelAccounts");
        PrimaryButtonText = add ? L.Get("Add") : L.Get("AddAccountDialog");
        SecondaryButtonText = add && Accounts.Count > 0 ? L.Get("Back") : "";
        DefaultButton = add ? ContentDialogButton.Primary : ContentDialogButton.Close;
        _adding.Visibility = add ? Visibility.Visible : Visibility.Collapsed;
        _listed.Visibility = add ? Visibility.Collapsed : Visibility.Visible;
        Update();
    }

    private void Update()
    {
        string name = _name.Text;
        string? wrong = !_add ? null : KernelProgram.Path is null ? L.Get("CoreNotFoundCannotHashThePassword")
            : name.Length > 0 && !DeviceShape.ValidUser(name) ? L.Get("UseLatinLettersDigitsOr") : Accounts.Any(a => a.Name == name) ? L.Get("UsernameAlreadyTaken") : null;
        IsPrimaryButtonEnabled = !_busy && (!_add || wrong is null && name.Length > 0 && _password.Password.Length > 0);
        _problem.Text = _error ?? wrong ?? "";
        _problem.Visibility = _problem.Text.Length > 0 ? Visibility.Visible : Visibility.Collapsed;
        if (!_add) Lay();
    }

    private void Lay()
    {
        _list.Children.Clear();
        foreach (var account in Accounts)
        {
            if (_list.Children.Count > 0) _list.Children.Add(Build.Rule());
            var level = Levels(account.Level).Named(Words.Whose(account.Name, L.Get("Permissions")));
            level.IsEnabled = !_busy;
            level.SelectionChanged += (_, _) => Save(d => DeviceShape.SetLevel(account.Name, DeviceShape.AccountLevels[level.SelectedIndex].Level, d));
            var remove = Build.IconButton(Symbol.Delete, L.F("DeleteAccount", account.Name), null, 14, 30);
            var sure = new Button { Content = L.Get("Delete") };
            var ask = new Flyout { Content = Build.Row(12, Build.Text(L.F("ConfirmDelete", account.Name)), sure) };
            sure.Click += (_, _) =>
            {
                ask.Hide();
                Save(d => DeviceShape.RemoveAccount(account.Name, d));
            };
            remove.Flyout = ask;
            var row = Build.Columns("20,*,auto,auto", 10, Symbol.Person.View(15, Theme.T2), Build.Text(account.Name, 13.5), level, remove);
            row.Height = 48;
            _list.Children.Add(row);
        }
        if (_list.Children.Count == 0) _list.Children.Add(Build.Text(L.Get("NoAccounts"), 13, Theme.Caption));
    }

    private async void Save(Func<JsonElement, Dictionary<string, JsonElement>> edit) => await Keep(edit);

    private async Task<bool> Keep(Func<JsonElement, Dictionary<string, JsonElement>> edit)
    {
        if (_store.Device is null) return false;
        _busy = true;
        Update();
        bool done = await _store.SetDevice(edit);
        _busy = false;
        _error = done ? null : _store.ActionError;
        Update();
        return done;
    }

    private async void Add()
    {
        string name = _name.Text, level = DeviceShape.AccountLevels[_level.SelectedIndex].Level;
        (_busy, _error) = (true, null);
        Update();
        try
        {
            string hash = await KernelProgram.Hash(_password.Password);
            if (await Keep(d => DeviceShape.AddAccount(name, hash, level, d))) Turn(false);
        }
        catch (Exception e) when (e is IOException or System.ComponentModel.Win32Exception)
        {
            (_busy, _error) = (false, e.Message);
            Update();
        }
    }
}
