using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Automation;
using Microsoft.UI.Xaml.Automation.Peers;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Media;
using Rivulet.Control;

namespace Rivulet.App;

/// <summary>
/// What the command line switch is for, shown and not told: one exchange with an agent, the
/// change it leaves to take back, and things to say to it.
/// </summary>
public static class CommandIntro
{
    public static Flyout Flyout() => Build.Flyout(412, Body());

    /// <summary>The same in the guide, with the button that turns the command on; it closes once that is done.</summary>
    public static async Task Show(FrameworkElement from, CommandModel command)
    {
        if (!EditorDialog.CanOpen(from)) return;
        var problem = Build.Wrapping("", 12.5, Theme.Danger);
        problem.Visibility = Visibility.Collapsed;
        var body = Build.Column(12, Body(), problem);
        body.Width = 412;
        var dialog = new ContentDialog
        {
            XamlRoot = from.XamlRoot, RequestedTheme = from.ActualTheme, Title = Agents, Content = body, PrimaryButtonText = L.Get("EnableCommandLine"), IsPrimaryButtonEnabled = command.CanSet,
            CloseButtonText = L.Get("Cancel"), DefaultButton = ContentDialogButton.Primary, PrimaryButtonStyle = Build.Style("AccentButtonStyle"),
        };
        dialog.PrimaryButtonClick += (_, e) =>
        {
            command.Set(true);
            e.Cancel = !command.On;
            (problem.Text, problem.Visibility) = (command.Error ?? "", command.Error is null ? Visibility.Collapsed : Visibility.Visible);
        };
        await dialog.ShowAsync();
    }

    /// <summary>`Claude Code · Codex`.</summary>
    public static string Agents => Words.Join(new[] { "claude-code", "codex" }.Select(AgentText.Known));

    private static StackPanel Body() => Build.Column(10,
        Said("ask"), Answered("finding", "rivulet why github.com"), Said("agree"), Answered("done", "rivulet groups select proxy osaka"), Change(),
        Build.Rule().Margin(0, 4, 0, 4), Build.Text(Text("try"), 12, Theme.Caption), Build.Column(2, Sentence("try_1"), Sentence("try_2"), Sentence("try_3")));

    private static string Text(string key) => Words.Text(TextTable.Message, "command_intro_" + key);

    private static Border Said(string key) => new()
    {
        Background = Theme.Accent.Fade(0.14).Brush, CornerRadius = new(8), Padding = new(11, 6, 11, 7), HorizontalAlignment = HorizontalAlignment.Right, Child = Build.Wrapping(Text(key)),
    };

    private static StackPanel Answered(string key, string line)
    {
        var typed = Build.Text(line, 12, Theme.Caption);
        typed.FontFamily = (FontFamily)Application.Current.Resources["CodeFont"];
        return Build.Column(4, Build.Row(6, Symbol.Terminal.View(12, Theme.Caption), typed), Build.Wrapping(Text(key)));
    }

    /// <summary>The notice the app gives of what an agent did. A picture of it: nothing here can be pressed.</summary>
    private static Border Change() => new()
    {
        Background = Theme.Fill.Brush, CornerRadius = new(6), Padding = new(11, 7, 11, 8),
        Child = Build.Columns("auto,*,auto", 9, Symbol.Edit.View(13, Theme.T2), Build.Text($"{AgentText.Known("claude-code")} {Text("change")}", 12), Build.Text(L.Get("Undo"), 12, Theme.AccentText)),
    };

    private static Button Sentence(string key)
    {
        string text = Text(key);
        var icon = (FontIcon)Symbol.Copy.View(12, Theme.T3);
        var button = Build.Quiet(Build.Columns("*,auto", 8, Build.Text(text), icon), null, 8);
        button.Height = 30;
        button.HorizontalAlignment = HorizontalAlignment.Stretch;
        button.HorizontalContentAlignment = HorizontalAlignment.Stretch;
        ToolTipService.SetToolTip(button, L.Get("Copy"));
        button.Click += async (_, _) =>
        {
            Build.Copy(text);
            (icon.Glyph, icon.Foreground) = (Symbol.Check.Font, Theme.Ok.Brush);
            await Task.Delay(1200);
            (icon.Glyph, icon.Foreground) = (Symbol.Copy.Font, Theme.T3.Brush);
        };
        return button;
    }
}
